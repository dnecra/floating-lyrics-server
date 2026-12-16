import {
	argbFromHex,
	Hct,
	hexFromArgb,
	MaterialDynamicColors,
	QuantizerCelebi,
	SchemeExpressive,
	Score
} from '@material/material-color-utilities';
import type { ColorTheme } from './types';

const SEEDS = { rose: '#d8436b', amber: '#d98e04', mint: '#1f9d6b', sky: '#2e86de', violet: '#7b5cd6' };
const WHITE = { ink: '#ffffff', bg: '#121212' };

/** Lyric and text background colors: Material 3 Expressive (2025 spec), dark scheme. */
export function themeColors(theme: ColorTheme, coverSeed: number | null): { ink: string; bg: string } {
	if (theme === 'white') return WHITE;
	const seed = theme === 'dynamic' ? coverSeed : argbFromHex(SEEDS[theme]);
	if (seed === null) return WHITE;
	const source = Hct.fromInt(seed);
	if (source.chroma < 8) return WHITE; // greyscale cover: no meaningful hue
	const scheme = new SchemeExpressive(source, true, 0, '2025');
	const roles = new MaterialDynamicColors();
	// a paired role set keeps contrast; the darker tone is always the background
	const [bg, ink] = [roles.primaryContainer(), roles.onPrimaryContainer()]
		.map((role) => role.getArgb(scheme))
		.sort((a, b) => Hct.fromInt(a).tone - Hct.fromInt(b).tone)
		.map((argb) => hexFromArgb(argb));
	return { ink, bg };
}

/** The most suitable theme color in the cover's RGBA pixels. */
export function seedFromPixels(data: Uint8ClampedArray): number | null {
	const pixels: number[] = [];
	for (let i = 0; i < data.length; i += 4) {
		if (data[i + 3] < 128) continue;
		pixels.push(((0xff << 24) | (data[i] << 16) | (data[i + 1] << 8) | data[i + 2]) >>> 0);
	}
	if (!pixels.length) return null;
	const counts = QuantizerCelebi.quantize(pixels, 128);
	return Score.score(counts, { fallbackColorARGB: 0xff808080 })[0];
}
