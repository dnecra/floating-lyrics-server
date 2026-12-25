import { lyricsToLines } from './lrc';
import { LYRICS_RETRY_DELAYS_MS, nextTickDelay, resolveActive } from './timing';
import type { Line, SongData } from './types';

/** A position this far behind our clock (seconds) on pause is stale, not a seek. */
const PAUSE_STALE_MAX_S = 10;

export type LyricsState = 'idle' | 'loading' | 'ready' | 'missing';

export type LyricsFetchInfo = {
	state: 'idle' | 'pending' | 'done' | 'failed' | 'pushed';
	provider: string;
	cached: boolean | null;
	http: string;
	ms: number | null;
	retry: number;
	retryMax: number;
	candidateOffset: number | null;
	totalCandidates: number | null;
	candidatePending: boolean;
	matchedCandidate: string;
	cycle: number;
	revision: number;
};

export type LyricsPush = {
	videoId?: string;
	lyrics?: unknown;
	provider?: string;
	matchedCandidate?: string | null;
	candidateOffset?: number;
	totalCandidates?: number;
};

const EMPTY_FETCH_INFO: LyricsFetchInfo = {
	state: 'idle',
	provider: '',
	cached: null,
	http: '',
	ms: null,
	retry: 0,
	retryMax: LYRICS_RETRY_DELAYS_MS.length,
	candidateOffset: null,
	totalCandidates: null,
	candidatePending: false,
	matchedCandidate: '',
	cycle: 0,
	revision: 0
};

export type LyricsSyncOptions = {
	baseUrl?: () => URL;
	excludedLanguages?: () => string[];
	onSong?: (song: SongData, changed: boolean) => void;
	onFetch?: (status: string) => void;
	onLog?: (text: string) => void;
	onSample?: (sampleAgeMs: number | null, driftMs: number | null) => void;
};

/**
 * Authoritative client playback clock and lyrics state.
 * Because the Rust server (`SongState`) owns SMTC debouncing and stale-position
 * guarding, this clock trusts confirmed song updates immediately without extra settle timers.
 */
export class LyricsSync {
	song = $state.raw<SongData | null>(null);
	elapsed = $state(0);
	duration = $state(0);
	paused = $state(true);
	lines = $state.raw<Line[]>([]);
	active = $state(-1);
	lastSongChangeAt = $state(0);
	state = $state<LyricsState>('idle');
	fetchInfo = $state<LyricsFetchInfo>({ ...EMPTY_FETCH_INFO });

	#options: LyricsSyncOptions;
	#clock: ReturnType<typeof setTimeout> | undefined;
	#baseElapsed = 0;
	#baseAt = 0;
	#stalePause: number | null = null;
	#forcePosition = false;
	#fetchKey = '';
	#fetchId = 0;
	#fetchController: AbortController | null = null;
	#candidateController: AbortController | null = null;
	#candidateId = 0;
	#rawLyrics: unknown = null;
	#retryTimer: ReturnType<typeof setTimeout> | undefined;
	#retryCount = 0;

	constructor(options: LyricsSyncOptions = {}) {
		this.#options = options;
	}

	get videoId(): string {
		return (this.song?.videoId ?? '').trim();
	}

	applySong(data: unknown): void {
		if (!data || typeof data !== 'object') return;
		const next = data as SongData;
		if (next.isMusicEligible === false) return;
		const videoId = typeof next.videoId === 'string' ? next.videoId.trim() : '';
		if (!videoId) {
			if (this.song && typeof next.isPaused === 'boolean') this.setPaused(next.isPaused);
			return;
		}

		const changed = this.song?.videoId !== videoId;
		if (changed) {
			this.lastSongChangeAt = performance.now();
			this.#baseAt = 0;
			this.#forcePosition = true;
			this.#stalePause = null;
			this.#options.onFetch?.('not requested');
			this.#log(`song ${videoId}`);
			this.lines = [];
			this.active = -1;
			this.state = 'loading';
			this.#fetchKey = '';
			this.#fetchId++;
			this.#abortRequests();
			this.#candidateId++;
			this.#dropLyricsSource();
			this.#setFetchInfo({ ...EMPTY_FETCH_INFO, revision: this.fetchInfo.revision + 1 });
		}
		const merged: SongData = { ...(changed ? {} : this.song), ...next, videoId };
		this.song = merged;
		this.#setDuration(Number(merged.songDuration) || 0);
		this.#options.onSong?.(merged, changed);
		this.#anchor(
			Number(merged.elapsedSeconds) || 0,
			Number(merged.sampledAtMs) || 0,
			!!merged.isPaused
		);
		this.setPaused(!!merged.isPaused);
		this.#syncActive(this.elapsed);
		if (changed) void this.fetchLyrics(merged);
	}

	applyProgress(data: unknown): void {
		if (!data || typeof data !== 'object') return;
		const progress = data as SongData;
		if (progress.videoId && this.song && progress.videoId !== this.song.videoId) return;
		if (Number(progress.songDuration) > 0) this.#setDuration(Number(progress.songDuration));
		const isPaused = typeof progress.isPaused === 'boolean' ? progress.isPaused : this.paused;
		this.#anchor(
			Number(progress.elapsedSeconds) || 0,
			Number(progress.sampledAtMs) || 0,
			isPaused
		);
		this.setPaused(isPaused);
		this.#syncActive(this.elapsed);
	}

	/** Handles `lyrics_updated` pushes (including Option A streamed translations) in place. */
	handleLyricsPush(data: LyricsPush | undefined): void {
		if (!data?.videoId || data.videoId !== this.song?.videoId) return;
		this.#log('lyrics pushed by server');
		const hasCandidate =
			typeof data.candidateOffset === 'number' && typeof data.totalCandidates === 'number';
		this.#setFetchInfo({
			state: 'pushed',
			provider: data.provider ?? this.fetchInfo.provider,
			matchedCandidate: data.matchedCandidate ?? this.fetchInfo.matchedCandidate,
			candidateOffset: hasCandidate ? data.candidateOffset! : this.fetchInfo.candidateOffset,
			totalCandidates: hasCandidate ? data.totalCandidates! : this.fetchInfo.totalCandidates
		});
		this.setLyrics(data.lyrics);
	}

	#setFetchInfo(patch: Partial<LyricsFetchInfo>): void {
		this.fetchInfo = { ...this.fetchInfo, ...patch, revision: this.fetchInfo.revision + 1 };
	}

	markCandidatePending(pending: boolean): void {
		this.#setFetchInfo({ candidatePending: pending });
	}

	async fetchLyrics(song: SongData): Promise<void> {
		const videoId = song.videoId?.trim() ?? '';
		const artist = song.artist?.trim() ?? '';
		const title = song.title?.trim() ?? '';
		if (!videoId || !artist || !title) {
			this.state = this.lines.length ? 'ready' : 'idle';
			this.#options.onFetch?.('skipped: missing videoId, artist or title');
			return;
		}
		const key = JSON.stringify([videoId, artist, title, song.album ?? '', song.songDuration ?? 0]);
		if (key === this.#fetchKey) return;
		this.#fetchKey = key;
		this.#fetchController?.abort();
		const controller = (this.#fetchController = new AbortController());
		const request = ++this.#fetchId;
		this.state = 'loading';

		const base =
			this.#options.baseUrl?.() ??
			new URL(typeof window === 'undefined' ? 'http://localhost' : window.location.origin);
		const url = new URL('/api/v1/lyrics', base);
		const params = new URLSearchParams({
			videoId,
			artist,
			title,
			album: song.album ?? '',
			duration: String(song.songDuration ?? 0)
		});
		const excluded = this.#options.excludedLanguages?.() ?? [];
		if (excluded.length) params.set('translationExclude', excluded.join(','));
		url.search = params.toString();

		const started = performance.now();
		this.#options.onFetch?.('pending');
		this.#setFetchInfo({ state: 'pending', http: '', ms: null, provider: this.fetchInfo.provider });
		try {
			const response = await fetch(url, {
				signal: AbortSignal.any([controller.signal, AbortSignal.timeout(15000)])
			});
			if (request !== this.#fetchId || controller.signal.aborted) return;
			const elapsed = Math.round(performance.now() - started);
			const status = `HTTP ${response.status}, ${elapsed} ms`;
			this.#options.onFetch?.(status);
			this.#log(`lyrics ${status}`);
			this.#setFetchInfo({ http: `HTTP ${response.status}`, ms: elapsed });
			if (!response.ok) {
				this.#setFetchInfo({ state: 'failed' });
				this.state = this.lines.length ? 'ready' : 'missing';
				if (response.status >= 500 || response.status === 429) this.#retryLater(song, request);
				return;
			}
			const payload = (await response.json()) as {
				success?: boolean;
				data?: unknown;
				cached?: boolean;
				provider?: string;
			};
			if (request !== this.#fetchId || controller.signal.aborted) return;
			this.#setFetchInfo({
				state: 'done',
				cached: typeof payload?.cached === 'boolean' ? payload.cached : null,
				provider: payload?.provider ?? this.fetchInfo.provider
			});
			if (payload?.success && payload.data) this.setLyrics(payload.data);
			else this.state = this.lines.length ? 'ready' : 'missing';
		} catch (error) {
			if (request !== this.#fetchId || controller.signal.aborted) return;
			this.#options.onFetch?.(`failed: ${error}`);
			this.#log(`lyrics failed: ${error}`);
			this.#setFetchInfo({ state: 'failed' });
			this.#fetchKey = '';
			this.state = this.lines.length ? 'ready' : 'missing';
			this.#retryLater(song, request);
		}
	}

	async nextCandidate(): Promise<void> {
		const song = this.song;
		const videoId = song?.videoId?.trim() ?? '';
		const artist = song?.artist?.trim() ?? '';
		const title = song?.title?.trim() ?? '';
		if (!song || !videoId || !artist || !title) return;
		const total = this.fetchInfo.totalCandidates;
		const offset =
			total != null && total > 0 ? ((this.fetchInfo.candidateOffset ?? -1) + 1) % total : 0;
		this.#candidateController?.abort();
		const controller = (this.#candidateController = new AbortController());
		const request = ++this.#candidateId;
		const base =
			this.#options.baseUrl?.() ??
			new URL(typeof window === 'undefined' ? 'http://localhost' : window.location.origin);
		const url = new URL('/api/v1/lyrics/candidate', base);
		const params = new URLSearchParams({
			videoId,
			artist,
			title,
			album: song.album ?? '',
			duration: String(song.songDuration ?? 0),
			offset: String(offset)
		});
		const excluded = this.#options.excludedLanguages?.() ?? [];
		if (excluded.length) params.set('translationExclude', excluded.join(','));
		url.search = params.toString();

		const started = performance.now();
		this.#setFetchInfo({ state: 'pending', http: '', ms: null, candidatePending: true });
		this.#options.onFetch?.(`candidate ${offset + 1} pending`);
		try {
			const response = await fetch(url, {
				signal: AbortSignal.any([controller.signal, AbortSignal.timeout(15000)])
			});
			if (request !== this.#candidateId || controller.signal.aborted) return;
			const elapsed = Math.round(performance.now() - started);
			this.#options.onFetch?.(`candidate HTTP ${response.status}, ${elapsed} ms`);
			this.#log(`candidate HTTP ${response.status}`);
			const payload = (await response.json().catch(() => null)) as {
				success?: boolean;
				data?: unknown;
				provider?: string;
				candidateOffset?: number;
				totalCandidates?: number;
				matchedCandidate?: string | null;
			} | null;
			if (request !== this.#candidateId || controller.signal.aborted) return;
			const ok = response.ok && payload?.success === true;
			this.#setFetchInfo({
				state: ok ? 'done' : 'failed',
				candidatePending: false,
				http: `HTTP ${response.status}`,
				ms: elapsed,
				provider: payload?.provider ?? this.fetchInfo.provider,
				matchedCandidate: payload?.matchedCandidate ?? this.fetchInfo.matchedCandidate,
				candidateOffset: payload?.candidateOffset ?? this.fetchInfo.candidateOffset,
				totalCandidates: payload?.totalCandidates ?? this.fetchInfo.totalCandidates,
				cycle: this.fetchInfo.cycle + (ok ? 1 : 0)
			});
			if (ok && payload?.data) this.setLyrics(payload.data);
		} catch (error) {
			if (request !== this.#candidateId || controller.signal.aborted) return;
			this.#options.onFetch?.(`candidate failed: ${error}`);
			this.#log(`candidate failed: ${error}`);
			this.#setFetchInfo({ state: 'failed', candidatePending: false });
		}
	}

	#retryLater(song: SongData, request: number): void {
		const delay = LYRICS_RETRY_DELAYS_MS[this.#retryCount];
		if (delay === undefined || this.lines.length) return;
		this.#retryCount++;
		this.#setFetchInfo({ retry: this.#retryCount });
		this.#log(`lyrics retry ${this.#retryCount}/${LYRICS_RETRY_DELAYS_MS.length} in ${delay / 1000} s`);
		clearTimeout(this.#retryTimer);
		this.#retryTimer = setTimeout(() => {
			if (request !== this.#fetchId || this.lines.length) return;
			this.#fetchKey = '';
			void this.fetchLyrics(song);
		}, delay);
	}

	#abortRequests(): void {
		this.#fetchController?.abort();
		this.#candidateController?.abort();
		this.#fetchController = this.#candidateController = null;
	}

	#dropLyricsSource(): void {
		this.#rawLyrics = null;
		this.#retryCount = 0;
		clearTimeout(this.#retryTimer);
		this.#retryTimer = undefined;
	}

	setLyrics(data: unknown): void {
		clearTimeout(this.#retryTimer);
		this.#retryCount = 0;
		this.#rawLyrics = data;
		this.#applyLines(data);
	}

	#applyLines(data: unknown): void {
		this.lines = lyricsToLines(data, this.duration);
		this.state = this.lines.length ? 'ready' : 'missing';
		this.#syncActive(this.elapsed);
		if (!this.paused) this.#startClock();
	}

	#setDuration(seconds: number): void {
		const known = this.duration > 0;
		this.duration = seconds;
		if (!known && seconds > 0 && this.#rawLyrics) this.#applyLines(this.#rawLyrics);
	}

	cancelPending(): void {
		this.#fetchId++;
		this.#candidateId++;
		this.#abortRequests();
		this.#fetchKey = '';
		clearTimeout(this.#retryTimer);
		this.#retryTimer = undefined;
		this.#setFetchInfo({ candidatePending: false });
	}

	onSocketClosed(): void {
		this.#stopClock();
		this.paused = true;
	}

	wake(): void {
		if (typeof document !== 'undefined' && !document.hidden && !this.paused) this.#startClock();
	}

	#anchor(elapsed: number, sampledAtMs: number, paused: boolean): void {
		const age =
			!paused && sampledAtMs > 0
				? Math.max(0, Math.min(5, (Date.now() - sampledAtMs) / 1000))
				: 0;
		let next = Math.max(0, (Number.isFinite(elapsed) ? elapsed : 0) + age);
		if (!paused) this.#stalePause = null;
		else if (!this.paused && this.#baseAt) {
			const ours = this.#estimate(performance.now());
			if (ours > next && ours - next < PAUSE_STALE_MAX_S) {
				this.#stalePause = next;
				next = ours;
			}
		} else if (this.#stalePause !== null && Math.abs(next - this.#stalePause) < 0.5) {
			next = this.#baseElapsed;
		}
		const drift = this.#baseAt ? Math.round((this.#estimate(performance.now()) - next) * 1000) : null;
		this.#options.onSample?.(sampledAtMs > 0 ? Math.round(Date.now() - sampledAtMs) : null, drift);
		if (drift !== null && Math.abs(drift) > 1000) {
			this.#forcePosition = true;
			this.#log(`jump ${drift} ms`);
		}
		this.#baseElapsed = next;
		this.#baseAt = performance.now();
		this.elapsed = this.#baseElapsed;
	}

	#estimate(now: number): number {
		if (this.paused) return this.#baseElapsed;
		const value = this.#baseElapsed + (now - this.#baseAt) / 1000;
		return this.duration > 0 ? Math.min(value, this.duration) : value;
	}

	setPaused(paused: boolean): void {
		if (this.paused === paused) {
			if (!paused) this.#startClock();
			return;
		}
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

	#tick = (): void => {
		const value = this.#estimate(performance.now());
		this.elapsed = value;
		this.#syncActive(value);
		this.#clock = setTimeout(this.#tick, nextTickDelay(this.lines, this.active, value * 1000));
	};

	#startClock(): void {
		this.#stopClock();
		this.#tick();
	}

	#stopClock(): void {
		clearTimeout(this.#clock);
		this.#clock = undefined;
	}

	#syncActive(seconds: number): void {
		const index = resolveActive(this.lines, this.#forcePosition ? -1 : this.active, seconds * 1000);
		this.#forcePosition = false;
		if (index !== this.active) this.active = index;
	}

	#log(text: string): void {
		this.#options.onLog?.(text);
	}
}
