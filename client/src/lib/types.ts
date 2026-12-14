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

export type LyricMode = 'scroll' | 'single';
export type LyricAnimation = 'bounce' | 'none';
export type Place = 'left' | 'middle' | 'right';
export type RomanizationMode = 'both' | 'romanized' | 'translated' | 'off';
export type FontWeightPreset = 'thin' | 'regular' | 'bold';
export type BackgroundPreset = 'none' | 'solid';
export type ColorTheme = 'white' | 'rose' | 'amber' | 'mint' | 'sky' | 'violet' | 'dynamic';

export type LyricFont = 'inter-tight' | 'geist-mono';
