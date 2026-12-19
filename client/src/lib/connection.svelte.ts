import { LyricsSync } from '#lyrics/lyrics-sync.svelte';
import type { LyricsPush } from '#lyrics/lyrics-sync.svelte';
import { seedFromPixels } from '#lyrics/theme.svelte';

type Status = 'connecting' | 'open' | 'closed';

type ServerMessage = { type?: string; data?: unknown };

/** The lyrics server this page talks to. `?server=` wins, then the build env. */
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
 * Live connection to the lyrics server: song + playback state over `/ws`,
 * lyrics over `/api/v1/lyrics`. The playback clock and lyrics state live in
 * the shared `LyricsSync`; this class owns the socket, the cover theme seed
 * and the debug panel bookkeeping.
 */
class LyricsConnection {
	status = $state<Status>('connecting');
	/**
	 * True once this socket has told us the playback state (playing or paused). Before that the
	 * sync's `paused` is only its default, so the page must not act on it.
	 */
	playbackKnown = $state(false);
	/** Theme color taken from the current cover, used by the dynamic theme. */
	coverSeed = $state<number | null>(null);
	/** Bumped on every song change so the stage can be rebuilt. */
	songId = $state(0);
	/** Diagnostics for the debug panel. */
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
		onSong: (song, changed) => {
			if (changed) this.songId++;
			this.#sampleCover(this.coverSrc);
		},
		onFetch: (status) => (this.debug.fetch = status),
		onLog: (text) => this.log(text),
		onSample: (sampleAgeMs, driftMs) => {
			this.debug.sampleAgeMs = sampleAgeMs;
			this.debug.driftMs = driftMs;
		}
	});

	get song() {
		return this.#sync.song;
	}

	get lines() {
		return this.#sync.lines;
	}

	get active() {
		return this.#sync.active;
	}

	/** False until the playback position of a newly changed song can be trusted (see LyricsSync). */
	get positionSettled() {
		return this.#sync.positionSettled;
	}

	/** performance.now() of the last song change, for pause-hide decisions. */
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

	/** Where the current lyrics came from (cache/provider/candidate counts). */
	get fetchInfo() {
		return this.#sync.fetchInfo;
	}

	/** Cycles to the next alternative lyrics version. */
	nextCandidate(): Promise<void> {
		return this.#sync.nextCandidate();
	}

	/** The wrapper started a candidate switch (tray action): show the loader. */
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
	#lastCover = '';

	/** Album cover URL: data URLs pass through, remote ones go via the server proxy. */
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

	/** Connects and returns a cleanup function (for `onMount`). */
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

	#sampleCover(src: string): void {
		if (src === this.#lastCover) return;
		this.#lastCover = src;
		if (!src) {
			this.coverSeed = null;
			return;
		}
		const image = new Image();
		image.crossOrigin = 'anonymous';
		// Only a fully loaded cover is sampled; one that never finishes must not
		// keep the previous song's theme forever.
		const timer = setTimeout(() => {
			if (src === this.#lastCover) this.coverSeed = null;
		}, 5000);
		image.onerror = () => {
			clearTimeout(timer);
			if (src === this.#lastCover) this.coverSeed = null;
		};
		image.onload = async () => {
			clearTimeout(timer);
			if (src !== this.#lastCover) return;
			const canvas = document.createElement('canvas');
			canvas.width = canvas.height = 64;
			const context = canvas.getContext('2d', { willReadFrequently: true });
			if (!context) return;
			context.drawImage(image, 0, 0, 64, 64);
			const seed = await seedFromPixels(context.getImageData(0, 0, 64, 64).data);
			if (src === this.#lastCover) this.coverSeed = seed;
		};
		image.src = src;
	}

	// timers are slowed down in hidden tabs: catch up as soon as the page is seen again
	#wake = (): void => this.#sync.wake();
}

export const server = new LyricsConnection();
