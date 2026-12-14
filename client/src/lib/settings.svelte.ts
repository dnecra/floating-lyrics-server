import { clampZoom } from './font-size';
import { readStoredJson, writeStoredJson } from './storage';
import type { LyricAnimation, BackgroundPreset, ColorTheme, FontWeightPreset, LyricMode, Place, RomanizationMode } from './types';

/**
 * Scroller settings, persisted under their own key. The full player and the
 * legacy client share `lyricsSettings` on this origin; using a separate key
 * keeps the scroller from clobbering their schema.
 */
const STORAGE_KEY = 'lyricScrollerSettings';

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
	romanizationMode?: RomanizationMode;
	fontWeightPreset?: FontWeightPreset;
	backgroundPreset?: BackgroundPreset;
	position?: Place;
	lyricMode?: LyricMode;
	colorTheme?: ColorTheme;
	width?: number;
	zoom?: number;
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
	width = $state(90);
	zoom = $state(1);
	karaoke = $state(true);
	lyricAnimation = $state<LyricAnimation>('bounce');

	private saveTimer: ReturnType<typeof setTimeout> | null = null;

	load(): void {
		const saved = readStoredJson(STORAGE_KEY) as SavedSettings | null;
		if (!saved || typeof saved !== 'object') return;
		if (ROMANIZATION_MODES.includes(saved.romanizationMode as RomanizationMode)) {
			this.romanizationMode = saved.romanizationMode as RomanizationMode;
		}
		if (FONT_WEIGHT_PRESETS.includes(saved.fontWeightPreset as FontWeightPreset)) {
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
		if (LYRIC_MODES.includes(saved.lyricMode as LyricMode)) {
			this.lyricMode = saved.lyricMode as LyricMode;
		}
		if (typeof saved.karaoke === 'boolean') this.karaoke = saved.karaoke;
		if (LYRIC_ANIMATIONS.includes(saved.lyricAnimation as LyricAnimation)) {
			this.lyricAnimation = saved.lyricAnimation as LyricAnimation;
		}
		if (Number.isFinite(saved.width)) this.width = Math.min(98, Math.max(10, Number(saved.width)));
		if (Number.isFinite(saved.zoom)) this.zoom = clampZoom(Number(saved.zoom));
	}

	save(): void {
		const snapshot: SavedSettings = {
			romanizationMode: this.romanizationMode,
			fontWeightPreset: this.fontWeightPreset,
			backgroundPreset: this.backgroundPreset,
			position: this.position,
			lyricMode: this.lyricMode,
			colorTheme: this.colorTheme,
			width: this.width,
			zoom: this.zoom,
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
