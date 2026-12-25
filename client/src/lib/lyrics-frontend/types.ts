/** One word (or whitespace run) carrying its own timestamp, in ms. */
export type TimedWord = { t: number; text: string };

/** Pre-tokenized display word for plain/roma/tr lines (computed once per payload). */
export type DisplayWord = { text: string; space: boolean; loose: boolean; note: boolean; delayMs: number };

/** Pre-tokenized syllable part for word-synced karaoke lines. */
export type TimedPart = { text: string; t: number; k: number; loose: boolean; note: boolean; delayMs: number };
export type TimedGroup = TimedPart[] | string;

/** Song and playback state as pushed by the server over `/ws`. */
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

export type Line = {
	t: number;
	text?: string;
	roma?: string;
	tr?: string;
	/** Per-word timings from enhanced LRC. */
	words?: TimedWord[];
	/** Blank/instrumental line (rendered as ♪). */
	blank?: boolean;
	/** Set on blanks injected by gap-fill. */
	injected?: 'leading' | 'mid' | 'trailing';
	/** Pre-computed display tokens (never recomputed during playback ticks). */
	displayWords?: DisplayWord[];
	romaWords?: DisplayWord[];
	trWords?: DisplayWord[];
	timedGroups?: TimedGroup[];
};

export type LyricMode = 'scroll' | 'single';
export type LyricAnimation = 'bounce' | 'none';
export type Place = 'left' | 'middle' | 'right';
export type RomanizationMode = 'both' | 'romanized' | 'translated' | 'off';
export type FontWeightPreset = 'thin' | 'regular' | 'bold';
export type BackgroundPreset = 'none' | 'solid';
export type ColorTheme = 'white' | 'rose' | 'amber' | 'mint' | 'sky' | 'violet' | 'dynamic';
export type LyricFont = 'inter-tight' | 'geist-mono';
