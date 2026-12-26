/**
 * Decides how much of a word wave (bounce / float / swell / glow) a line can afford.
 *
 * A wave takes `fullMs` at normal speed: the stagger of its last word plus that word's own
 * animation. A line is only on screen as the active line until the next one takes over, so
 * `roomMs` can be less than that. Playing the wave anyway means it gets cut off or hurried
 * mid-motion, which shows as a jiggle. Instead the whole wave is squeezed to fit, and when
 * the squeeze would make it frantic it is skipped altogether.
 */

/** Time kept free at the end, so the last word is back at rest before the next line starts. */
export const WAVE_MARGIN_MS = 80;

/**
 * Below this share of its normal length a wave is skipped instead of squeezed. In fast lyrics
 * (a line every second or so) the line is still scrolling into place while its words would
 * hop, and the two motions add up to a wobble: the words overshoot their resting place and
 * settle back, on every line. A wave that can keep 70% of its length is still a clean hop;
 * anything shorter reads better as just the scroll and the highlight.
 */
export const WAVE_MIN_SCALE = 0.7;

/**
 * @param fullMs how long the wave takes at normal speed
 * @param roomMs time left before the next line takes over (`Infinity` when nothing limits it)
 * @returns 1 for the full wave, a value in [WAVE_MIN_SCALE, 1) to speed it up by that factor
 *          (delays and duration are multiplied by it), or 0 to skip the wave
 */
export function waveScale(fullMs: number, roomMs: number): number {
	if (!(fullMs > 0)) return 1;
	const usable = roomMs - WAVE_MARGIN_MS;
	if (usable >= fullMs) return 1;
	const scale = usable / fullMs;
	return scale >= WAVE_MIN_SCALE ? scale : 0;
}

/**
 * How much of its height / size a squeezed wave keeps. Going faster with the same reach looks
 * frantic, so the reach shrinks a little with the time: 1 at full length, about 0.82 for the
 * shortest wave that still plays.
 */
export const waveReach = (scale: number): number => 0.4 + 0.6 * Math.min(1, Math.max(0, scale));
