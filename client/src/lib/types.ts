/** One word (or whitespace run) carrying its own timestamp, in ms. */
export type TimedWord = { t: number; text: string };

export type Line = {
	t: number;
	text?: string;
	roma?: string;
	tr?: string;
	/** Per-word timings parsed from word-synced LRC. */
	words?: TimedWord[];
	/** Blank/instrumental line (rendered as ♪). */
	blank?: boolean;
	/** Set on blanks injected by gap-fill. */
	injected?: 'leading' | 'mid' | 'trailing';
};

export type LyricAnimation = 'bounce' | 'float' | 'swell' | 'glow';
export type Place = 'left' | 'middle' | 'right';
/** scroll: a window of lines · single: the active line · double: previous + active · triple: previous + active + next */
export type LyricMode = 'scroll' | 'single' | 'double' | 'triple';
export type RomanizationMode = 'both' | 'romanized' | 'translated' | 'off';
export type FontWeightPreset = 'thin' | 'regular' | 'bold';
export type BackgroundPreset = 'none' | 'solid';
export type ColorTheme = 'white' | 'rose' | 'amber' | 'mint' | 'sky' | 'violet' | 'dynamic';
