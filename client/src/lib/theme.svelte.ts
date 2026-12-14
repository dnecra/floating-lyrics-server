import type { ColorTheme } from './types';

const SEEDS = { rose: '#d8436b', amber: '#d98e04', mint: '#1f9d6b', sky: '#2e86de', violet: '#7b5cd6' };
const WHITE = { ink: '#ffffff', bg: '#121212' };

type Library = typeof import('@material/material-color-utilities');
let library = $state.raw<Library | null>(null);
let pending: Promise<Library | null> | undefined;

// Browser only: the package's ES module paths don't resolve in Node, which would
// break dev server rendering and the prerender step of the build.
function loadLibrary(): Promise<Library | null> {
	pending ??= import('@material/material-color-utilities').then(
		(loaded) => (library = loaded),
		() => {
			pending = undefined; // try again next time
			return null;
		}
	);
	return pending;
}
if (typeof window !== 'undefined') void loadLibrary();

/** Lyric and text background colors: Material 3 Expressive (2025 spec), dark scheme. */
export function themeColors(theme: ColorTheme, coverSeed: number | null): { ink: string; bg: string } {
	if (theme === 'white' || !library) return WHITE;
	const { argbFromHex, Hct, hexFromArgb, MaterialDynamicColors, SchemeExpressive } = library;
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
export async function seedFromPixels(data: Uint8ClampedArray): Promise<number | null> {
	const loaded = await loadLibrary();
	if (!loaded) return null;
	const { QuantizerCelebi, Score } = loaded;
	const pixels: number[] = [];
	for (let i = 0; i < data.length; i += 4) {
		if (data[i + 3] < 128) continue;
		pixels.push(((0xff << 24) | (data[i] << 16) | (data[i + 1] << 8) | data[i + 2]) >>> 0);
	}
	if (!pixels.length) return null;
	const counts = QuantizerCelebi.quantize(pixels, 128);
	return Score.score(counts, { fallbackColorARGB: 0xff808080 })[0];
}
