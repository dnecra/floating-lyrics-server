import { LyricsSync } from '#lyrics/lyrics-sync.svelte';
import type { LyricsPush } from '#lyrics/lyrics-sync.svelte';
import { seedFromPixels } from '#lyrics/theme.svelte';

type Status = 'connecting' | 'open' | 'closed';

export type Presented = {
	/** Increments only when a new track card appears (triggers slide animation). */
	card: number;
	songId: number;
	title: string;
	artist: string;
	album: string;
	cover: string;
	coverOk: boolean;
	seed: number | null;
};

const NOTHING: Presented = {
	card: 0,
	songId: 0,
	title: '',
	artist: '',
	album: '',
	cover: '',
	coverOk: false,
	seed: null
};

type CoverResult = { ok: boolean; seed: number | null };
const coverCache = new Map<string, Promise<CoverResult>>();

function remember<T>(map: Map<string, T>, key: string, value: T): T {
	map.set(key, value);
	if (map.size > 12) map.delete(map.keys().next().value!);
	return value;
}

/**
 * Single-pass cover loader: decodes the image ONCE and samples a 32x32 canvas
 * for the Material HCT theme seed (replaces the previous double `new Image()` decode).
 */
function loadCoverAndSeed(src: string): Promise<CoverResult> {
	if (!src) return Promise.resolve({ ok: false, seed: null });
	const cached = coverCache.get(src);
	if (cached) return cached;

	const work = (async (): Promise<CoverResult> => {
		const attempts = src.startsWith('data:') ? 1 : 2;
		for (let attempt = 1; attempt <= attempts; attempt++) {
			const image = new Image();
			if (!src.startsWith('data:')) image.crossOrigin = 'anonymous';
			image.src = src;
			try {
				await image.decode();
				let seed: number | null = null;
				try {
					const canvas = document.createElement('canvas');
					canvas.width = canvas.height = 32;
					const ctx = canvas.getContext('2d', { willReadFrequently: true });
					if (ctx && image.naturalWidth && image.naturalHeight) {
						const side = Math.min(image.naturalWidth, image.naturalHeight);
						ctx.drawImage(
							image,
							(image.naturalWidth - side) / 2,
							(image.naturalHeight - side) / 2,
							side,
							side,
							0,
							0,
							32,
							32
						);
						seed = seedFromPixels(ctx.getImageData(0, 0, 32, 32).data);
					}
				} catch {
					// Tainted canvas or decode quirk: still show the cover without dynamic seed.
				}
				return { ok: true, seed };
			} catch {
				if (attempt < attempts) await new Promise((r) => setTimeout(r, 250));
			}
		}
		return { ok: false, seed: null };
	})();

	void work.then((res) => {
		if (!res.ok && coverCache.get(src) === work) coverCache.delete(src);
	});
	return remember(coverCache, src, work);
}

type ServerMessage = { type?: string; data?: unknown };

function baseUrl(): URL {
	if (typeof window === 'undefined') return new URL('http://localhost');
	const env = (import.meta as ImportMeta & { env?: Record<string, string | undefined> }).env;
	const override =
		new URLSearchParams(window.location.search).get('server') ?? env?.VITE_LYRICS_SERVER ?? '';
	return override ? new URL(override, window.location.href) : new URL(window.location.origin);
}

function wsUrl(): string {
	const url = new URL('/ws', baseUrl());
	url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';
	return url.toString();
}

/**
 * Live WebSocket connection to `lyric-server`.
 * Because the backend `SongState` is authoritative and already debounces track
 * changes, the client publishes confirmed tracks immediately and cross-fades
 * cover artwork & theme color asynchronously as soon as the single decode finishes.
 */
class LyricsConnection {
	status = $state<Status>('connecting');
	playbackKnown = $state(false);
	presented = $state.raw<Presented>(NOTHING);
	songId = $state(0);
	debug = $state({
		url: '',
		retries: 0,
		messages: 0,
		lastType: '',
		lastAt: 0,
		sampleAgeMs: null as number | null,
		driftMs: null as number | null,
		fetch: 'not requested',
		log: [] as string[]
	});

	#sync = new LyricsSync({
		baseUrl,
		onSong: (_song, changed) => {
			if (changed) this.songId++;
			this.#applyMetadata();
		},
		onFetch: (status) => (this.debug.fetch = status),
		onLog: (text) => this.log(text),
		onSample: (sampleAgeMs, driftMs) => {
			this.debug.sampleAgeMs = sampleAgeMs;
			this.debug.driftMs = driftMs;
		}
	});

	get coverSeed(): number | null {
		return this.presented.seed;
	}
	get song() {
		return this.#sync.song;
	}
	get lines() {
		return this.#sync.lines;
	}
	get active() {
		return this.#sync.active;
	}
	get lastSongChangeAt() {
		return this.#sync.lastSongChangeAt;
	}
	get elapsed() {
		return this.#sync.elapsed;
	}
	get duration() {
		return this.#sync.duration;
	}
	get paused() {
		return this.#sync.paused;
	}
	get lyricsState() {
		return this.#sync.state;
	}
	get fetchInfo() {
		return this.#sync.fetchInfo;
	}

	nextCandidate(): Promise<void> {
		return this.#sync.nextCandidate();
	}

	markCandidatePending(pending: boolean): void {
		this.#sync.markCandidatePending(pending);
	}

	log(text: string): void {
		const time = new Date().toLocaleTimeString('en-GB');
		this.debug.log = [`${time} ${text}`, ...this.debug.log].slice(0, 30);
	}

	#socket: WebSocket | null = null;
	#retry: ReturnType<typeof setTimeout> | undefined;
	#attempt = 0;
	#stopped = true;
	#coverRequestId = 0;

	get coverSrc(): string {
		const raw = (this.song?.imageSrc ?? '').trim();
		if (!raw) return '';
		if (raw.startsWith('data:')) return raw;
		const absolute = raw.startsWith('//')
			? `https:${raw}`
			: raw.startsWith('http')
				? raw
				: '';
		if (!absolute) return '';
		return new URL(
			`/api/v1/image-proxy?url=${encodeURIComponent(absolute)}`,
			baseUrl()
		).toString();
	}

	connect(): () => void {
		if (typeof window === 'undefined') return () => {};
		this.#stopped = false;
		if (!this.#socket) this.#open();
		document.addEventListener('visibilitychange', this.#wake);
		return () => this.disconnect();
	}

	disconnect(): void {
		this.#stopped = true;
		clearTimeout(this.#retry);
		this.#retry = undefined;
		const socket = this.#socket;
		this.#socket = null;
		socket?.close();
		this.#sync.onSocketClosed();
		this.#sync.cancelPending();
		document.removeEventListener('visibilitychange', this.#wake);
		this.status = 'closed';
	}

	#open(): void {
		this.status = 'connecting';
		this.playbackKnown = false;
		this.debug.url = wsUrl();
		const socket = new WebSocket(this.debug.url);
		this.#socket = socket;

		socket.onopen = () => {
			if (this.#socket !== socket) return;
			this.status = 'open';
			this.#attempt = 0;
			this.debug.retries = 0;
			this.log('socket open');
		};
		socket.onmessage = (event) => {
			if (typeof event.data === 'string') this.#receive(event.data);
		};
		socket.onclose = (event) => {
			if (this.#socket !== socket) return;
			this.log(`socket closed ${event.code} ${event.reason}`);
			this.#socket = null;
			this.status = 'closed';
			this.#sync.onSocketClosed();
			this.#scheduleReconnect();
		};
		socket.onerror = () => socket.close();
	}

	#scheduleReconnect(): void {
		if (this.#stopped) return;
		const delay = Math.min(1000 * 2 ** Math.min(this.#attempt, 4), 15000);
		this.#attempt++;
		this.debug.retries = this.#attempt;
		clearTimeout(this.#retry);
		this.#retry = setTimeout(() => this.#open(), delay);
	}

	#receive(raw: string): void {
		let message: ServerMessage;
		try {
			message = JSON.parse(raw) as ServerMessage;
		} catch {
			this.log(`bad JSON: ${raw.slice(0, 60)}`);
			return;
		}
		this.debug.messages++;
		this.debug.lastType = message.type ?? '(none)';
		this.debug.lastAt = Date.now();
		switch (message.type) {
			case 'song_updated':
			case 'playback_updated':
				this.#sync.applySong(message.data);
				this.playbackKnown = true;
				break;
			case 'song_progress':
				this.#sync.applyProgress(message.data);
				this.playbackKnown = true;
				break;
			case 'lyrics_updated':
				this.#sync.handleLyricsPush(message.data as LyricsPush | undefined);
				break;
			default:
				break;
		}
	}

	#applyMetadata(): void {
		const song = this.song;
		const title = song?.title ?? '';
		const artist = song?.artist ?? '';
		const album = song?.album ?? '';
		const cover = this.coverSrc;
		const shown = this.presented;

		const sameTrack =
			title === shown.title &&
			(this.songId === shown.songId || (!!shown.title && artist === shown.artist));

		if (sameTrack) {
			if (
				shown.songId !== this.songId ||
				shown.artist !== artist ||
				shown.album !== album
			) {
				this.presented = { ...shown, songId: this.songId, artist, album };
			}
			if (cover && cover !== shown.cover) void this.#loadCoverFor(this.songId, title, cover);
			return;
		}

		// Publish the new track immediately (no 500ms-8000ms settle wait!).
		// Keep previous theme seed until the new cover finishes decoding so colors glide smoothly.
		const nextSongId = this.songId;
		this.presented = {
			card: shown.card + 1,
			songId: nextSongId,
			title,
			artist,
			album,
			cover,
			coverOk: false,
			seed: shown.seed
		};
		if (cover) void this.#loadCoverFor(nextSongId, title, cover);
	}

	async #loadCoverFor(songId: number, title: string, cover: string): Promise<void> {
		const req = ++this.#coverRequestId;
		const { ok, seed } = await loadCoverAndSeed(cover);
		if (req !== this.#coverRequestId) return;
		const now = this.presented;
		if (now.songId !== songId || now.title !== title) return;
		if (now.coverOk && !ok) return;
		this.presented = { ...now, cover, coverOk: ok, seed };
	}

	#wake = (): void => this.#sync.wake();
}

export const server = new LyricsConnection();
