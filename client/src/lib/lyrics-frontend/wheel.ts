/**
 * Wheel handling for font resizing.
 *
 * Instead of acting on every raw wheel event (trackpads fire dozens of tiny
 * deltas, mouse wheels fire one big notch), deltas are accumulated and drained
 * one step per animation frame. That makes one mouse notch exactly one step,
 * a trackpad flick a short predictable run of steps, and keeps the resize in
 * lockstep with rendering.
 */

/** A mouse notch in Chrome/Edge on Windows is ~100px; Firefox sends 3 lines. */
const STEP_THRESHOLD_PX = 100;
/** Never queue more than this many steps from one fling. */
const MAX_QUEUED_STEPS = 3;

/** Wheel deltas in pixels, whatever the event's delta mode. */
export function wheelDeltaPx(event: WheelEvent, viewportHeight = 800): number {
	if (event.deltaMode === 1) return event.deltaY * 16; // lines
	if (event.deltaMode === 2) return event.deltaY * viewportHeight; // pages
	return event.deltaY;
}

export interface WheelResizeOptions {
	/** Called once per applied step. Positive = wheel down = smaller. */
	onStep: (steps: number) => void;
	/** Return true to leave the event alone (e.g. a dialog is scrolling). */
	shouldIgnore?: (event: WheelEvent) => boolean;
}

/**
 * Listens for wheel events (capture, non-passive) and drains accumulated
 * delta one step per frame. Returns a cleanup function.
 */
export function attachWheelResize({ onStep, shouldIgnore }: WheelResizeOptions): () => void {
	let remainder = 0;
	let frame = 0;

	const drain = () => {
		frame = 0;
		if (Math.abs(remainder) < STEP_THRESHOLD_PX) return;
		const step = Math.sign(remainder);
		remainder -= step * STEP_THRESHOLD_PX;
		onStep(step);
		frame = requestAnimationFrame(drain);
	};

	const onWheel = (event: WheelEvent) => {
		if (event.ctrlKey) return; // pinch-zoom belongs to the browser
		if (shouldIgnore?.(event)) return;
		event.preventDefault();
		event.stopPropagation();
		const max = STEP_THRESHOLD_PX * MAX_QUEUED_STEPS;
		remainder = Math.max(-max, Math.min(max, remainder + wheelDeltaPx(event, window.innerHeight)));
		if (!frame) frame = requestAnimationFrame(drain);
	};

	window.addEventListener('wheel', onWheel, { passive: false, capture: true });
	return () => {
		window.removeEventListener('wheel', onWheel, { capture: true });
		if (frame) cancelAnimationFrame(frame);
		frame = 0;
		remainder = 0;
	};
}
