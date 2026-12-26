import type { ColorTheme } from './types';

const SEEDS = { rose: '#d8436b', amber: '#d98e04', mint: '#1f9d6b', sky: '#2e86de', violet: '#7b5cd6' };
const WHITE = { ink: '#ffffff', bright: '#ffffff', bg: '#121212' };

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

/** Lyric, title and text background colors: three tones of the cover's own hue. */
export function themeColors(theme: ColorTheme, coverSeed: number | null): { ink: string; bright: string; bg: string } {
	if (theme === 'white' || !library) return WHITE;
	const { argbFromHex, Hct, hexFromArgb } = library;
	const seed = theme === 'dynamic' ? coverSeed : argbFromHex(SEEDS[theme]);
	if (seed === null) return WHITE;
	const { hue, chroma } = Hct.fromInt(seed);
	if (chroma < 8) return WHITE; // greyscale cover: no meaningful hue
	// HCT keeps the hue and lowers the chroma only where the screen cannot show it
	const color = (maxChroma: number, tone: number) =>
		hexFromArgb(Hct.from(hue, Math.min(chroma, maxChroma), tone).toInt());
	return { ink: color(56, 78), bright: color(72, 92), bg: color(40, 22) };
}

/** The most suitable theme color in the cover's RGBA pixels. */
export async function seedFromPixels(data: Uint8ClampedArray): Promise<number | null> {
	const loaded = await loadLibrary();
	if (!loaded) return null;
	const { QuantizerCelebi, Hct } = loaded;
	const pixels: number[] = [];
	for (let i = 0; i < data.length; i += 4) {
		if (data[i + 3] < 128) continue;
		pixels.push(((0xff << 24) | (data[i] << 16) | (data[i + 1] << 8) | data[i + 2]) >>> 0);
	}
	if (!pixels.length) return null;
	// only real colors vote: black, white and grey areas say nothing about the hue
	const colors = [...QuantizerCelebi.quantize(pixels, 128)]
		.map(([argb, count]) => ({ argb, count, hct: Hct.fromInt(argb) }))
		.filter(({ hct }) => hct.chroma >= 10 && hct.tone > 10 && hct.tone < 95);
	if (colors.reduce((sum, c) => sum + c.count, 0) < pixels.length * 0.05) return null;
	// area decides, vividness only nudges, so a small bright detail cannot beat the main color
	const weight = (c: (typeof colors)[number]) => c.count * (0.5 + Math.min(c.hct.chroma, 60) / 60);
	const near = (hue: number) =>
		colors.filter((c) => Math.abs(((c.hct.hue - hue + 540) % 360) - 180) <= 20);
	const total = (list: typeof colors) => list.reduce((sum, c) => sum + weight(c), 0);
	const family = colors
		.map((c) => near(c.hct.hue))
		.reduce((best, list) => (total(list) > total(best) ? list : best));
	return family.reduce((best, c) => (weight(c) > weight(best) ? c : best)).argb;
}
