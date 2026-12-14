import {
	clampFontSize,
	clampWidth,
	FONT_SIZE_BASE,
	FONT_SIZE_DEFAULT,
	FONT_SIZE_MAX,
	FONT_SIZE_MIN,
	fontBoundsForWidth,
	stepFontSize,
	WIDTH_DEFAULT
} from './lyric-limits';
import { readStoredJson, writeStoredJson } from './storage';
import type { LyricAnimation, BackgroundPreset, ColorTheme, FontWeightPreset, LyricMode, Place, RomanizationMode } from './types';

/**
 * Scroller settings, persisted under their own key. The full player and the
 * legacy client share `lyricsSettings` on this origin; using a separate key
 * keeps the scroller from clobbering their schema.
 */
const STORAGE_KEY = 'lyricScrollerSettings';
/**
 * Bumped when the defaults of font size, font weight, lyric mode and width changed.
 * Settings saved by an older version would otherwise override the new defaults forever
 * (an old width of 90% is not even allowed any more), so those four are not carried over.
 * Everything else the user picked (theme, position, subtitles...) is kept.
 */
const SCHEMA_VERSION = 2;

export const FONT_WEIGHTS: Record<FontWeightPreset, { main: number; translation: number }> = {
	thin: { main: 400, translation: 400 },
	regular: { main: 600, translation: 500 },
	bold: { main: 800, translation: 600 }
};

export const ROMANIZATION_MODES: RomanizationMode[] = ['both', 'romanized', 'translated', 'off'];
export const FONT_WEIGHT_PRESETS: FontWeightPreset[] = ['thin', 'regular', 'bold'];
export const BACKGROUND_PRESETS: BackgroundPreset[] = ['none', 'solid'];
export const COLOR_THEMES: ColorTheme[] = ['white', 'rose', 'amber', 'mint', 'sky', 'violet', 'dynamic'];
export const LYRIC_ANIMATIONS: LyricAnimation[] = ['bounce', 'float', 'swell', 'glow'];
export const LYRIC_MODES: LyricMode[] = ['scroll', 'single', 'double', 'triple'];

type SavedSettings = {
	version?: number;
	romanizationMode?: RomanizationMode;
	fontWeightPreset?: FontWeightPreset;
	backgroundPreset?: BackgroundPreset;
	position?: Place;
	lyricMode?: LyricMode;
	colorTheme?: ColorTheme;
	width?: number;
	/** The size the user chose, in px. What is drawn may be different (see `effectiveFontSize`). */
	fontSize?: number;
	karaoke?: boolean;
	lyricAnimation?: LyricAnimation;
};

export function nextInCycle<T>(list: T[], value: T): T {
	return list[(Math.max(0, list.indexOf(value)) + 1) % list.length];
}

class ScrollerSettings {
	romanizationMode = $state<RomanizationMode>('both');
	fontWeightPreset = $state<FontWeightPreset>('bold');
	backgroundPreset = $state<BackgroundPreset>('solid');
	colorTheme = $state<ColorTheme>('dynamic');
	position = $state<Place>('middle');
	lyricMode = $state<LyricMode>('scroll');
	/** Lyric container width, % of the stage. */
	width = $state(WIDTH_DEFAULT);
	/**
	 * The font size the user asked for (px). It is never rewritten by the width, so
	 * dragging the container narrow and back again gives the same size back.
	 */
	fontSize = $state(FONT_SIZE_DEFAULT);
	karaoke = $state(true);
	lyricAnimation = $state<LyricAnimation>('bounce');

	/** What the current width allows, px. Moves continuously with `width`. */
	fontBounds = $derived(fontBoundsForWidth(this.width));
	/** What is actually drawn: the chosen size, pulled inside the bounds of the current width. */
	effectiveFontSize = $derived(clampFontSize(this.fontSize, this.fontBounds));
	/** The same size as a factor of the base size in app.css: what `--z` and the mover work in. */
	zoom = $derived(this.effectiveFontSize / FONT_SIZE_BASE);

	private saveTimer: ReturnType<typeof setTimeout> | null = null;

	/** One wheel notch. Starts from what is on screen, and never leaves the bounds of the current width. */
	stepFont(direction: number): void {
		const steps = Math.abs(Math.round(direction));
		const sign = Math.sign(direction);
		let size = this.effectiveFontSize;
		for (let i = 0; i < steps; i++) size = stepFontSize(size, sign, this.fontBounds);
		this.fontSize = size;
	}

	load(): void {
		const saved = readStoredJson(STORAGE_KEY) as SavedSettings | null;
		if (!saved || typeof saved !== 'object') return;
		const current = saved.version === SCHEMA_VERSION;
		if (ROMANIZATION_MODES.includes(saved.romanizationMode as RomanizationMode)) {
			this.romanizationMode = saved.romanizationMode as RomanizationMode;
		}
		if (current && FONT_WEIGHT_PRESETS.includes(saved.fontWeightPreset as FontWeightPreset)) {
			this.fontWeightPreset = saved.fontWeightPreset as FontWeightPreset;
		}
		if (BACKGROUND_PRESETS.includes(saved.backgroundPreset as BackgroundPreset)) {
			this.backgroundPreset = saved.backgroundPreset as BackgroundPreset;
		}
		if (COLOR_THEMES.includes(saved.colorTheme as ColorTheme)) {
			this.colorTheme = saved.colorTheme as ColorTheme;
		}
		if (saved.position === 'left' || saved.position === 'middle' || saved.position === 'right') {
			this.position = saved.position;
		}
		if (current && LYRIC_MODES.includes(saved.lyricMode as LyricMode)) {
			this.lyricMode = saved.lyricMode as LyricMode;
		}
		if (typeof saved.karaoke === 'boolean') this.karaoke = saved.karaoke;
		if (LYRIC_ANIMATIONS.includes(saved.lyricAnimation as LyricAnimation)) {
			this.lyricAnimation = saved.lyricAnimation as LyricAnimation;
		}
		if (current && Number.isFinite(saved.width)) this.width = clampWidth(Number(saved.width));
		// only the global range here: the size the user chose is kept even if today's width does not allow it
		if (current && Number.isFinite(saved.fontSize)) {
			this.fontSize = Math.min(FONT_SIZE_MAX, Math.max(FONT_SIZE_MIN, Number(saved.fontSize)));
		}
	}

	save(): void {
		const snapshot: SavedSettings = {
			version: SCHEMA_VERSION,
			romanizationMode: this.romanizationMode,
			fontWeightPreset: this.fontWeightPreset,
			backgroundPreset: this.backgroundPreset,
			position: this.position,
			lyricMode: this.lyricMode,
			colorTheme: this.colorTheme,
			width: this.width,
			fontSize: this.fontSize,
			karaoke: this.karaoke,
			lyricAnimation: this.lyricAnimation
		};
		writeStoredJson(STORAGE_KEY, snapshot);
	}

	/** Debounced save for values that change rapidly (wheel zoom). */
	scheduleSave(delay = 350): void {
		if (this.saveTimer) clearTimeout(this.saveTimer);
		this.saveTimer = setTimeout(() => {
			this.saveTimer = null;
			this.save();
		}, delay);
	}
}

export const settings = new ScrollerSettings();
if (typeof window !== 'undefined') settings.load();
