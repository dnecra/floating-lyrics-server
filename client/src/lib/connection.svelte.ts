import { SCROLL_LEAD_MS } from './timing';
import { lyricsToLines } from './lrc';
import { seedFromPixels } from './theme.svelte';
import type { Line } from './types';

export type SongData = {
	videoId?: string;
	title?: string;
	artist?: string;
	album?: string;
	imageSrc?: string;
	elapsedSeconds?: number;
	songDuration?: number;
	isPaused?: boolean;
	sampledAtMs?: number;
	isMusicEligible?: boolean | null;
};

type Status = 'connecting' | 'open' | 'closed';
type LyricsState = 'idle' | 'loading' | 'ready' | 'missing';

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
 * lyrics over `/api/v1/lyrics`. Playback position is interpolated locally from
 * the last server sample so lines advance smoothly between messages.
 */
class LyricsConnection {
	status = $state<Status>('connecting');
	song = $state<SongData | null>(null);
	lines = $state<Line[]>([]);
	active = $state(-1);
	elapsed = $state(0);
	duration = $state(0);
	paused = $state(true);
	lyricsState = $state<LyricsState>('idle');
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

	log(text: string): void {
		const time = new Date().toLocaleTimeString('en-GB');
		this.debug.log = [`${time} ${text}`, ...this.debug.log].slice(0, 30);
	}

	#socket: WebSocket | null = null;
	#retry: ReturnType<typeof setTimeout> | undefined;
	#clock: ReturnType<typeof setTimeout> | undefined;
	#attempt = 0;
	#stopped = true;
	#baseElapsed = 0;
	#baseAt = 0;
	#fetchKey = '';
	#fetchId = 0;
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
		this.#stopClock();
		document.removeEventListener('visibilitychange', this.#wake);
		this.status = 'closed';
	}

	#open(): void {
		this.status = 'connecting';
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
			this.paused = true;
			this.#stopClock();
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
				this.#applySong(message.data);
				break;
			case 'song_progress':
				this.#applyProgress(message.data);
				break;
			case 'lyrics_updated': {
				const data = message.data as { videoId?: string; lyrics?: unknown } | undefined;
				if (data?.videoId && data.videoId === this.song?.videoId) {
					this.log('lyrics pushed by server');
					this.#setLyrics(data.lyrics);
				}
				break;
			}
			default:
				break;
		}
	}

	#applySong(data: unknown): void {
		if (!data || typeof data !== 'object') return;
		const next = data as SongData;
		const videoId = typeof next.videoId === 'string' ? next.videoId.trim() : '';
		if (!videoId) {
			// Playback updates without a song only carry pause state.
			if (this.song && typeof next.isPaused === 'boolean') this.#setPaused(next.isPaused);
			return;
		}

		const changed = this.song?.videoId !== videoId;
		if (changed) {
			this.songId++;
			this.#baseAt = 0; // no drift across songs
			this.debug.fetch = 'not requested';
			this.log(`song ${videoId}`);
			this.lines = [];
			this.active = -1;
			this.lyricsState = 'loading';
			this.#fetchKey = '';
			this.#fetchId++; // invalidate any in-flight request for the previous song
		}
		const merged: SongData = { ...(changed ? {} : this.song), ...next, videoId };
		this.song = merged;
		this.duration = Number(merged.songDuration) || 0;
		this.#sampleCover(this.coverSrc);
		this.#anchor(
			Number(merged.elapsedSeconds) || 0,
			Number(merged.sampledAtMs) || 0,
			!!merged.isPaused
		);
		this.#setPaused(!!merged.isPaused);
		this.#syncActive(this.elapsed); // a seek while paused must still move the lyrics
		if (changed) void this.#fetchLyrics(merged);
	}

	#applyProgress(data: unknown): void {
		if (!data || typeof data !== 'object') return;
		const progress = data as SongData;
		if (progress.videoId && this.song && progress.videoId !== this.song.videoId) return;
		if (Number(progress.songDuration) > 0) this.duration = Number(progress.songDuration);
		const isPaused = typeof progress.isPaused === 'boolean' ? progress.isPaused : this.paused;
		this.#anchor(
			Number(progress.elapsedSeconds) || 0,
			Number(progress.sampledAtMs) || 0,
			isPaused
		);
		this.#setPaused(isPaused);
		this.#syncActive(this.elapsed); // a seek while paused must still move the lyrics
	}

	async #fetchLyrics(song: SongData): Promise<void> {
		const videoId = song.videoId?.trim() ?? '';
		const artist = song.artist?.trim() ?? '';
		const title = song.title?.trim() ?? '';
		if (!videoId || !artist || !title) {
			this.lyricsState = this.lines.length ? 'ready' : 'idle';
			this.debug.fetch = 'skipped: missing videoId, artist or title';
			return;
		}
		const key = JSON.stringify([videoId, artist, title, song.album ?? '', song.songDuration ?? 0]);
		if (key === this.#fetchKey) return;
		this.#fetchKey = key;
		const request = ++this.#fetchId;

		const url = new URL('/api/v1/lyrics', baseUrl());
		url.search = new URLSearchParams({
			videoId,
			artist,
			title,
			album: song.album ?? '',
			duration: String(song.songDuration ?? 0)
		}).toString();

		const started = performance.now();
		this.debug.fetch = 'pending';
		try {
			const response = await fetch(url, { signal: AbortSignal.timeout(15000) });
			if (request !== this.#fetchId) return;
			this.debug.fetch = `HTTP ${response.status}, ${Math.round(performance.now() - started)} ms`;
			this.log(`lyrics ${this.debug.fetch}`);
			if (!response.ok) {
				this.lyricsState = this.lines.length ? 'ready' : 'missing';
				return;
			}
			const payload = (await response.json()) as { success?: boolean; data?: unknown };
			if (request !== this.#fetchId) return;
			if (payload?.success && payload.data) this.#setLyrics(payload.data);
			else this.lyricsState = this.lines.length ? 'ready' : 'missing';
		} catch (error) {
			if (request !== this.#fetchId) return;
			this.debug.fetch = `failed: ${error}`;
			this.log(`lyrics ${this.debug.fetch}`);
			this.#fetchKey = ''; // allow a later retry
			this.lyricsState = this.lines.length ? 'ready' : 'missing';
		}
	}

	#setLyrics(data: unknown): void {
		this.lines = lyricsToLines(data, this.duration);
		this.lyricsState = this.lines.length ? 'ready' : 'missing';
		this.#syncActive(this.elapsed);
		if (!this.paused) this.#startClock(); // the next line's time may have changed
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
		image.onerror = () => {
			if (src === this.#lastCover) this.coverSeed = null;
		};
		image.onload = async () => {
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

	#anchor(elapsed: number, sampledAtMs: number, paused: boolean): void {
		const age =
			!paused && sampledAtMs > 0
				? Math.max(0, Math.min(5, (Date.now() - sampledAtMs) / 1000))
				: 0;
		const next = Math.max(0, (Number.isFinite(elapsed) ? elapsed : 0) + age);
		// positive drift: our clock was ahead of the server sample
		const drift = this.#baseAt ? Math.round((this.#estimate(performance.now()) - next) * 1000) : null;
		this.debug.driftMs = drift;
		this.debug.sampleAgeMs = sampledAtMs > 0 ? Math.round(Date.now() - sampledAtMs) : null;
		if (drift !== null && Math.abs(drift) > 1000) this.log(`jump ${drift} ms (seek or drift)`);
		this.#baseElapsed = next;
		this.#baseAt = performance.now();
		this.elapsed = this.#baseElapsed;
	}

	#estimate(now: number): number {
		if (this.paused) return this.#baseElapsed;
		const value = this.#baseElapsed + (now - this.#baseAt) / 1000;
		return this.duration > 0 ? Math.min(value, this.duration) : value;
	}

	#setPaused(paused: boolean): void {
		if (this.paused === paused) {
			if (!paused) this.#startClock();
			return;
		}
		// read before the flag flips, so pausing keeps the current position
		const position = this.#estimate(performance.now());
		this.paused = paused;
		if (paused) {
			this.#baseElapsed = this.elapsed = position;
			this.#stopClock();
			this.#syncActive(position);
		} else {
			this.#baseElapsed = this.elapsed;
			this.#baseAt = performance.now();
			this.#startClock();
		}
	}

	// No per-frame loop: sleep until something on screen can change, which is
	// the next lyric line or the next second of the clock.
	#tick = (): void => {
		const value = this.#estimate(performance.now());
		this.elapsed = value;
		this.#syncActive(value);
		const ms = value * 1000;
		const nextLine = this.lines[this.active + 1]?.t ?? Infinity;
		// Word-synced lines also need a tick at each line start and word boundary. The previous
		// line counts too: it is still being sung while the next one scrolls in early.
		let nextWord = Infinity;
		for (const line of [this.lines[this.active - 1], this.lines[this.active]]) {
			if (!line) continue;
			for (const t of [line.t, ...(line.words?.map((word) => word.t) ?? [])]) {
				if (t > ms && t < nextWord) nextWord = t;
			}
		}
		const wait = Math.min(nextLine - SCROLL_LEAD_MS - ms, nextWord - ms, 1000 - (ms % 1000));
		this.#clock = setTimeout(this.#tick, Math.max(10, wait) + 1);
	};

	#startClock(): void {
		this.#stopClock();
		this.#tick();
	}

	#stopClock(): void {
		clearTimeout(this.#clock);
	}

	// timers are slowed down in hidden tabs: catch up as soon as the page is seen again
	#wake = (): void => {
		if (!document.hidden && !this.paused) this.#startClock();
	};

	#syncActive(seconds: number): void {
		const ms = seconds * 1000 + SCROLL_LEAD_MS;
		const lines = this.lines;
		let low = 0;
		let high = lines.length - 1;
		let index = -1;
		while (low <= high) {
			const mid = (low + high) >> 1;
			if (lines[mid].t <= ms) {
				index = mid;
				low = mid + 1;
			} else {
				high = mid - 1;
			}
		}
		// a server sample can land slightly behind our own clock: don't flip back a line for that
		if (index === this.active - 1 && lines[this.active] && lines[this.active].t - ms < 400) return;
		if (index !== this.active) this.active = index;
	}
}

export const server = new LyricsConnection();
