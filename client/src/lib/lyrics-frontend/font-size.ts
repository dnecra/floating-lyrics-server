/**
 * Font-size values copied from the legacy client (in px). The scroller scales
 * from the 32px base, so the same values as zoom factors are 0.5 / 4 / 0.125.
 */
export const FONT_SIZE_MIN = 16;
export const FONT_SIZE_MAX = 128;
export const FONT_SIZE_STEP = 4;
export const FONT_SIZE_DEFAULT = 32;

export const FONT_ZOOM_MIN = FONT_SIZE_MIN / FONT_SIZE_DEFAULT; // 0.5
export const FONT_ZOOM_MAX = FONT_SIZE_MAX / FONT_SIZE_DEFAULT; // 4
export const FONT_ZOOM_STEP = FONT_SIZE_STEP / FONT_SIZE_DEFAULT; // 0.125

/** Clamps a zoom factor to the legacy range on the legacy step grid. */
export function clampZoom(value: number): number {
	const stepped = Math.round(value / FONT_ZOOM_STEP) * FONT_ZOOM_STEP;
	return Math.min(FONT_ZOOM_MAX, Math.max(FONT_ZOOM_MIN, stepped));
}
