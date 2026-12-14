<script lang="ts">
	import { animate, stagger } from 'motion';
	import { onMount } from 'svelte';
	import { clampZoom, FONT_ZOOM_MAX, FONT_ZOOM_MIN, FONT_ZOOM_STEP } from './font-size';
	import { BACKGROUND_PRESETS, COLOR_THEMES, FONT_WEIGHT_PRESETS, LYRIC_MODES, nextInCycle, ROMANIZATION_MODES } from './settings.svelte';
	import type { BackgroundPreset, ColorTheme, FontWeightPreset, LyricMode, Place, RomanizationMode } from './types';

	type Props = {
		romanizationMode?: RomanizationMode;
		fontWeightPreset?: FontWeightPreset;
		backgroundPreset?: BackgroundPreset;
		place?: Place;
		lyricMode?: LyricMode;
		colorTheme?: ColorTheme;
		zoom?: number;
		width?: number;
		/** Whether the controls are up. The page uses it to move the song info out of the way. */
		visible?: boolean;
	};

	let {
		romanizationMode = $bindable<RomanizationMode>('both'),
		fontWeightPreset = $bindable<FontWeightPreset>('bold'),
		backgroundPreset = $bindable<BackgroundPreset>('solid'),
		colorTheme = $bindable<ColorTheme>('dynamic'),
		place = $bindable<Place>('middle'),
		lyricMode = $bindable<LyricMode>('scroll'),
		zoom = $bindable(1),
		width = $bindable(90),
		visible = $bindable(false)
	}: Props = $props();

	// Width is a percentage of the stage, matching the legacy
	// --lyrics-min-width / --lyrics-max-width range.
	const MIN = 25;
	const MAX = 98;
	const IDLE_TOUCH = 4000; // touch has no hover: the controls go away after this long without a touch
	const EDGE = 56; // #lyric-container has 28px of padding on each side
	const PLACES: Place[] = ['left', 'middle', 'right'];
	const calm = () => matchMedia('(prefers-reduced-motion: reduce)').matches;

	const aligns = $derived(place === 'left' ? [1, 1, 1] : place === 'middle' ? [3, 1, 3] : [5, 1, 5]);

	// The mode button draws five line slots; how bright each one is shows which lines the mode keeps.
	// The middle slot is the active line.
	const MODE_SLOTS: Record<LyricMode, number[]> = {
		scroll: [0.3, 0.6, 1, 0.6, 0.3],
		single: [0.15, 0.15, 1, 0.15, 0.15],
		double: [0.15, 0.6, 1, 0.15, 0.15],
		triple: [0.15, 0.6, 1, 0.6, 0.15]
	};
	const SLOT_Y = [0.8, 4, 7.2, 10.4, 13.6];

	function cyclePlace() {
		place = PLACES[(PLACES.indexOf(place) + 1) % PLACES.length];
	}
	function resize(d: number) {
		zoom = clampZoom(zoom + d);
	}
	function clampWidth(value: number, max = MAX) {
		return Math.round(Math.min(max, Math.max(MIN, value)));
	}

	let bar: HTMLElement;
	let widthEl: HTMLElement;
	let inside = false; // a mouse or pen is somewhere over the page
	let hasFocus = false; // keyboard focus is on a control
	let hideTimer: ReturnType<typeof setTimeout> | undefined;
	let wasShown = false;
	let reveal = 0; // which button reveal is the latest
	let drag: { id: number; side: 'start' | 'end'; box: DOMRect; x: number } | null = null;
	let frame = 0;

	function show() {
		clearTimeout(hideTimer);
		visible = true;
	}
	function hideSoon(delay = 180) {
		clearTimeout(hideTimer);
		if (inside || hasFocus || drag) return;
		hideTimer = setTimeout(() => (visible = false), delay);
	}

	// The whole page is the hover area, not any one element: the pointer being
	// anywhere over the page shows the controls, leaving the page hides them.
	// (phones and tablets with no mouse attached can still report stray mouse events: ignore them)
	const hovers = (e: PointerEvent) => e.pointerType !== 'touch' && !matchMedia('(any-hover: none)').matches;
	function pointerSeen(e: PointerEvent) {
		if (!hovers(e)) return;
		inside = true;
		show();
	}
	function pointerGone(e: PointerEvent) {
		if (!hovers(e) || e.relatedTarget) return; // just moving between things on the page
		left();
	}
	function left() {
		inside = false;
		hideSoon();
	}
	// a tap brings the controls up for a while
	function touched(e: PointerEvent) {
		if (e.pointerType !== 'touch') return;
		show();
		hideSoon(IDLE_TOUCH);
	}
	function move(e: PointerEvent) {
		moveDrag(e);
		pointerSeen(e);
	}

	onMount(() => {
		// leaving the browser window does not always fire `pointerout` on the window
		const root = document.documentElement;
		const leave = (e: PointerEvent) => hovers(e) && left();
		root.addEventListener('pointerleave', leave);
		return () => {
			root.removeEventListener('pointerleave', leave);
			clearTimeout(hideTimer);
			cancelAnimationFrame(frame);
		};
	});

	// fade the rail in and out, and let the buttons settle in one after another
	$effect(() => {
		if (!bar) return;
		const on = visible;
		if (calm()) {
			bar.style.opacity = on ? '1' : '0';
			wasShown = on;
			return;
		}
		animate(
			bar,
			{ opacity: on ? 1 : 0, transform: on ? 'translateY(0px)' : 'translateY(10px)' },
			{ duration: 0.22, ease: 'easeOut' }
		);
		if (on && !wasShown) {
			const items = [...bar.querySelectorAll<HTMLElement>('.ctl-item')];
			if (items.length) {
				const run = ++reveal;
				animate(
					items,
					{ opacity: [0, 1], transform: ['translateY(6px)', 'translateY(0px)'] },
					{ duration: 0.3, delay: stagger(0.03), ease: 'easeOut' }
				).finished.then(() => {
					// Motion leaves its end values behind as inline styles, which beat the CSS for
					// :hover, :active and :disabled. Hand those back once the reveal is over.
					if (run !== reveal) return;
					items.forEach((item) => {
						item.style.removeProperty('opacity');
						item.style.removeProperty('transform');
					});
				});
			}
		}
		wasShown = on;
	});

	// Width dragging: the handle marks the edge of the lyric width, so the
	// pointer distance (plus the container padding) is the new width.
	function startDrag(e: PointerEvent, side: 'start' | 'end') {
		if (e.pointerType === 'mouse' && e.button !== 0) return;
		// the handle row does not move while dragging, so measure it only once
		drag = { id: e.pointerId, side, box: widthEl.getBoundingClientRect(), x: e.clientX };
		e.preventDefault();
		show();
	}
	// pointers can report faster than the screen draws: apply once per frame
	function moveDrag(e: PointerEvent) {
		if (!drag || e.pointerId !== drag.id) return;
		drag.x = e.clientX;
		frame ||= requestAnimationFrame(applyDrag);
	}
	function applyDrag() {
		frame = 0;
		if (!drag) return;
		const { box: r, x, side } = drag;
		let px: number;
		if (place === 'left') px = x - r.left;
		else if (place === 'right') px = r.right - x;
		else px = side === 'start' ? 2 * (r.left + r.width / 2 - x) : 2 * (x - (r.left + r.width / 2));
		const max = Math.min(MAX, ((r.width + EDGE) / r.width) * 100);
		// not rounded, so the edge follows the pointer instead of stepping
		width = Math.min(max, Math.max(MIN, ((px + EDGE) / r.width) * 100));
	}
	function endDrag(e: PointerEvent) {
		if (drag?.id !== e.pointerId) return;
		cancelAnimationFrame(frame);
		applyDrag();
		drag = null;
		if (e.pointerType === 'touch') hideSoon(IDLE_TOUCH);
		else hideSoon();
	}
	function nudge(e: KeyboardEvent) {
		const step = e.shiftKey ? 4 : 1;
		if (e.key === 'ArrowLeft' || e.key === 'ArrowDown') {
			width = clampWidth(width - step);
		} else if (e.key === 'ArrowRight' || e.key === 'ArrowUp') {
			width = clampWidth(width + step);
		} else if (e.key === 'Home') {
			width = MIN;
		} else if (e.key === 'End') {
			width = MAX;
		} else {
			return;
		}
		e.preventDefault();
	}
</script>

<svelte:window
	onpointermove={move}
	onpointerover={pointerSeen}
	onpointerout={pointerGone}
	onpointerdown={touched}
	onpointerup={endDrag}
	onpointercancel={endDrag}
/>

<div
	class="lyric-control"
	bind:this={bar}
	data-visible={visible}
	data-pos={place}
	role="toolbar"
	tabindex="-1"
	aria-label="Lyric controls"
	onfocusin={(e) => {
		// only keyboard focus keeps the controls up; a button that was just clicked stays focused
		hasFocus = (e.target as HTMLElement).matches(':focus-visible');
		if (hasFocus) show();
	}}
	onfocusout={() => {
		hasFocus = false;
		hideSoon();
	}}
>
	<div class="controls">
		<div class="rail" role="group" aria-label="Display controls">
			<button class="ctl-item" type="button" onclick={cyclePlace} aria-label={`Lyrics position: ${place}`}>
				<svg viewBox="0 0 16 16" aria-hidden="true">
					<rect x={aligns[0]} y="3" width="10" height="1.8" rx="0.9" fill="currentColor" />
					<rect x={aligns[1]} y="7.1" width="14" height="1.8" rx="0.9" fill="currentColor" />
					<rect x={aligns[2]} y="11.2" width="10" height="1.8" rx="0.9" fill="currentColor" />
				</svg>
				<span class="label">Position · {place}</span>
			</button>

			<button
				class="ctl-item"
				class:on={lyricMode !== 'scroll'}
				type="button"
				onclick={() => (lyricMode = nextInCycle(LYRIC_MODES, lyricMode))}
				aria-label={`Lyric mode: ${lyricMode}`}
			>
				<svg viewBox="0 0 16 16" aria-hidden="true">
					{#each SLOT_Y as y, i (i)}
						<rect x="2" {y} width="12" height="1.8" rx="0.9" fill="currentColor" opacity={MODE_SLOTS[lyricMode][i]} />
					{/each}
				</svg>
				<span class="label">Lyric mode · {lyricMode}</span>
			</button>

			<button
				class="ctl-item"
				class:on={romanizationMode !== 'off'}
				type="button"
				onclick={() => (romanizationMode = nextInCycle(ROMANIZATION_MODES, romanizationMode))}
				aria-pressed={romanizationMode !== 'off'}
				aria-label="Subtitle mode"
			>
				<span class="glyph" aria-hidden="true">Aa</span>
				<span class="label">Subtitles · {romanizationMode}</span>
			</button>

			<button
				class="ctl-item"
				type="button"
				onclick={() => (fontWeightPreset = nextInCycle(FONT_WEIGHT_PRESETS, fontWeightPreset))}
				aria-label="Font weight"
			>
				<span class="glyph" aria-hidden="true" style:font-weight={fontWeightPreset === 'thin' ? 400 : fontWeightPreset === 'regular' ? 600 : 800}>A</span>
				<span class="label">Weight · {fontWeightPreset}</span>
			</button>

			<button
				class="ctl-item"
				type="button"
				onclick={() => (colorTheme = nextInCycle(COLOR_THEMES, colorTheme))}
				aria-label={`Color theme: ${colorTheme}`}
			>
				<span class="swatch" class:dynamic={colorTheme === 'dynamic'} aria-hidden="true"></span>
				<span class="label">Color · {colorTheme}</span>
			</button>

			<button
				class="ctl-item"
				class:on={backgroundPreset !== 'none'}
				type="button"
				onclick={() => (backgroundPreset = nextInCycle(BACKGROUND_PRESETS, backgroundPreset))}
				aria-pressed={backgroundPreset !== 'none'}
				aria-label="Text background"
			>
				<svg viewBox="0 0 16 16" aria-hidden="true">
					<circle cx="8" cy="8" r="5.6" fill="none" stroke="currentColor" stroke-width="1.3" />
					<path d="M8 2.4a5.6 5.6 0 0 1 0 11.2Z" fill="currentColor" />
				</svg>
				<span class="label">Background · {backgroundPreset}</span>
			</button>

			<button class="ctl-item" type="button" onclick={() => resize(-FONT_ZOOM_STEP)} aria-label="Smaller text" disabled={zoom <= FONT_ZOOM_MIN}>
				<span class="glyph" aria-hidden="true">A−</span>
				<span class="label">Smaller</span>
			</button>

			<button class="ctl-item" type="button" onclick={() => resize(FONT_ZOOM_STEP)} aria-label="Larger text" disabled={zoom >= FONT_ZOOM_MAX}>
				<span class="glyph" aria-hidden="true">A+</span>
				<span class="label">Larger</span>
			</button>
		</div>

		<div class="width" bind:this={widthEl} data-side={place} style:--lyrics-width={`${width}%`} role="group" aria-label="Lyrics width">
			<div class="width-line" aria-hidden="true"></div>
			{#if place !== 'left'}
				<button
					class="width-handle start"
					type="button"
					aria-label="Resize lyrics width"
					title={`Lyrics width · ${Math.round(width)}%`}
					onpointerdown={(e) => startDrag(e, 'start')}
					onkeydown={nudge}
				></button>
			{/if}
			{#if place !== 'right'}
				<button
					class="width-handle end"
					type="button"
					aria-label="Resize lyrics width"
					title={`Lyrics width · ${Math.round(width)}%`}
					onpointerdown={(e) => startDrag(e, 'end')}
					onkeydown={nudge}
				></button>
			{/if}
		</div>
	</div>
</div>

<style>
	.lyric-control {
		position: absolute;
		left: 0;
		right: 0;
		bottom: var(--dock-bottom, 16px); /* the same line the song info sits on */
		z-index: 20;
		display: flex;
		justify-content: center;
		pointer-events: none;
	}
	.lyric-control[data-visible='false'] {
		opacity: 0;
	}
	.lyric-control[data-visible='false'],
	.lyric-control[data-visible='false'] .rail,
	.lyric-control[data-visible='false'] .width-handle {
		pointer-events: none;
	}

	.controls {
		display: flex;
		flex-direction: column;
		align-items: stretch;
		gap: 12px;
		width: 100%;
		padding: 0 28px;
		pointer-events: none;
	}

	/* Buttons follow the lyric side; centered lyrics keep a centered row. */
	.rail {
		pointer-events: auto;
		display: flex;
		align-items: center;
		justify-content: center;
		flex-wrap: wrap;
		gap: 8px;
	}
	.lyric-control[data-pos='left'] .rail {
		justify-content: flex-start;
	}
	.lyric-control[data-pos='right'] .rail {
		justify-content: flex-end;
	}

	.ctl-item {
		position: relative;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		flex: 0 0 auto;
		width: clamp(32px, 2.2vw, 40px);
		height: clamp(32px, 2.2vw, 40px);
		padding: 0;
		border-radius: 50%;
		border: 1px solid rgba(255, 255, 255, 0.16);
		background: rgba(28, 28, 28, 0.88);
		color: rgba(255, 255, 255, 0.78);
		cursor: pointer;
		font: inherit;
		-webkit-tap-highlight-color: transparent;
		transition:
			background 0.18s,
			border-color 0.18s,
			color 0.18s,
			transform 0.18s;
	}
	.ctl-item:hover {
		background: rgba(58, 58, 58, 0.95);
		border-color: rgba(255, 255, 255, 0.3);
		color: #fff;
		transform: translateY(-1px);
	}
	.ctl-item:active {
		transform: scale(0.94);
	}
	.ctl-item:focus-visible {
		outline: 2px solid rgba(255, 255, 255, 0.7);
		outline-offset: 2px;
	}
	.ctl-item:disabled {
		opacity: 0.4;
		cursor: default;
	}
	.ctl-item.on {
		background: rgba(255, 255, 255, 0.18);
		border-color: rgba(255, 255, 255, 0.5);
		color: #fff;
	}
	.ctl-item svg {
		display: block;
		width: clamp(13px, 0.9vw, 16px);
		height: clamp(13px, 0.9vw, 16px);
		pointer-events: none;
	}
	.swatch {
		width: 14px;
		height: 14px;
		border-radius: 50%;
		background: var(--ink);
		border: 3px solid var(--text-bg);
		box-sizing: content-box;
		scale: 0.85;
	}
	.swatch.dynamic {
		outline: 1px dashed var(--ink);
		outline-offset: 1px;
	}
	.glyph {
		font-size: clamp(11px, 0.8vw, 13px);
		font-weight: 600;
		line-height: 1;
		letter-spacing: -0.02em;
		pointer-events: none;
	}

	.label {
		position: absolute;
		bottom: calc(100% + 10px);
		left: 50%;
		z-index: 5;
		transform: translateX(-50%) translateY(4px);
		padding: 3px 7px;
		border-radius: 6px;
		background: rgba(18, 18, 18, 0.92);
		border: 1px solid rgba(255, 255, 255, 0.1);
		color: rgba(255, 255, 255, 0.92);
		font-size: 10px;
		font-weight: 600;
		white-space: nowrap;
		opacity: 0;
		pointer-events: none;
		transition:
			opacity 0.15s,
			transform 0.15s;
	}
	.ctl-item:hover .label,
	.ctl-item:focus-visible .label {
		opacity: 1;
		transform: translateX(-50%) translateY(0);
	}

	/* Width line: spans from the lyric corner to the current width edge. */
	.width {
		--line-w: min(calc(var(--lyrics-width, 90%) - 56px), 100%);
		position: relative;
		height: 14px;
	}
	.width-line {
		position: absolute;
		top: 50%;
		width: var(--line-w);
		height: 1px;
		background: rgba(210, 210, 210, 0.35);
		transform: translateY(-50%);
		pointer-events: none;
	}
	.width[data-side='left'] .width-line {
		left: 0;
	}
	.width[data-side='right'] .width-line {
		right: 0;
	}
	.width[data-side='middle'] .width-line {
		left: 50%;
		transform: translate(-50%, -50%);
	}

	.width-handle {
		position: absolute;
		top: 50%;
		width: 12px;
		height: 12px;
		padding: 0;
		transform: translate(-50%, -50%);
		border-radius: 999px;
		background: rgba(235, 235, 235, 0.9);
		border: 1px solid rgba(130, 130, 130, 0.8);
		box-shadow:
			0 0 0 1px rgba(0, 0, 0, 0.18),
			0 2px 8px rgba(0, 0, 0, 0.28);
		cursor: ew-resize;
		pointer-events: auto;
		touch-action: none;
		-webkit-tap-highlight-color: transparent;
	}
	.width-handle:focus-visible {
		outline: 2px solid rgba(255, 255, 255, 0.7);
		outline-offset: 2px;
	}
	.width[data-side='left'] .width-handle.end {
		left: var(--line-w);
	}
	.width[data-side='right'] .width-handle.start {
		left: calc(100% - var(--line-w));
	}
	.width[data-side='middle'] .width-handle.start {
		left: calc(50% - var(--line-w) * 0.5);
	}
	.width[data-side='middle'] .width-handle.end {
		left: calc(50% + var(--line-w) * 0.5);
	}

	@media (max-width: 640px) {
		.controls {
			gap: 10px;
		}
		.rail {
			gap: 6px;
		}
		.label {
			display: none;
		}
	}

	@media (prefers-reduced-motion: reduce) {
		.ctl-item,
		.label {
			transition: none;
		}
	}
</style>
