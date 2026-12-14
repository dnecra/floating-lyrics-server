<script lang="ts">
	import { animate, stagger } from 'motion';
	import { onMount } from 'svelte';
	import { clampWidth as limitWidth, WIDTH_DEFAULT, WIDTH_MAX, WIDTH_MIN } from './lyric-limits';
	import { BACKGROUND_PRESETS, COLOR_THEMES, FONT_WEIGHT_PRESETS, nextInCycle, ROMANIZATION_MODES, LYRIC_FONTS, FONT_FAMILY_NAMES } from './settings.svelte';
	import type { LyricMode, LyricAnimation, BackgroundPreset, ColorTheme, FontWeightPreset, Place, RomanizationMode, LyricFont } from './types';

	type Props = {
		romanizationMode?: RomanizationMode;
		fontWeightPreset?: FontWeightPreset;
		fontFamily?: LyricFont;
		backgroundPreset?: BackgroundPreset;
		place?: Place;
		colorTheme?: ColorTheme;
		width?: number;
		/** Whether the button bar is showing. The page uses it to move the song info out of the way. */
		visible?: boolean;
		/** Keeps the bar open regardless of hover (the Alt+Shift+F hold). */
		forceVisible?: boolean;
		hasSubs?: boolean;
		hasWords?: boolean;
		karaoke?: boolean;
		lyricAnimation?: LyricAnimation;
		lyricMode?: LyricMode;
	};

	let {
		romanizationMode = $bindable<RomanizationMode>('both'),
		fontWeightPreset = $bindable<FontWeightPreset>('bold'),
		fontFamily = $bindable<LyricFont>('inter-tight'),
		backgroundPreset = $bindable<BackgroundPreset>('solid'),
		colorTheme = $bindable<ColorTheme>('dynamic'),
		place = $bindable<Place>('middle'),
		width = $bindable(WIDTH_DEFAULT),
		visible = $bindable(false),
		forceVisible = false,
		hasSubs = false,
		hasWords = false,
		karaoke = $bindable(true),
		lyricAnimation = $bindable<LyricAnimation>('bounce'),
		lyricMode = $bindable<LyricMode>('scroll')
	}: Props = $props();

	// Width is a percentage of the stage. The font size limits follow it (see lyric-limits.ts)
	// unless the wheel has detached the size; changing the width ties it back.
	const MIN = WIDTH_MIN;
	const MAX = WIDTH_MAX;
	const IDLE_TOUCH = 4000; // touch has no hover: the controls go away after this long without a touch
	const PLACES: Place[] = ['left', 'middle', 'right'];
	const calm = () => matchMedia('(prefers-reduced-motion: reduce)').matches;

	const aligns = $derived(place === 'left' ? [1, 1, 1] : place === 'middle' ? [3, 1, 3] : [5, 1, 5]);

	function cyclePlace() {
		place = PLACES[(PLACES.indexOf(place) + 1) % PLACES.length];
	}
	function clampWidth(value: number) {
		return Math.round(limitWidth(value));
	}

	let bar: HTMLElement;
	let dragging = $state(false);
	let open = $state(false); // the controls are up (the width guide follows this)
	// while a width handle is dragged, the bar hands its spot back to the song info
	$effect.pre(() => {
		visible = (open || forceVisible) && !dragging;
	});
	let inside = false; // a mouse or pen is somewhere over the page
	let hasFocus = false; // keyboard focus is on a control
	let hideTimer: ReturnType<typeof setTimeout> | undefined;
	let wasShown = false;
	let reveal = 0; // which button reveal is the latest
	let drag: { id: number; side: string; left: number; size: number; x: number } | null = null;
	let frame = 0;

	function show() {
		clearTimeout(hideTimer);
		open = true;
	}
	function hideSoon(delay = 350) {
		clearTimeout(hideTimer);
		if (inside || hasFocus || drag) return;
		hideTimer = setTimeout(() => (open = false), delay);
	}

	// The controls open from the lyric region (where the lyrics rest). Once open, the way
	// down to the buttons counts too, so the pointer can travel there without losing them.
	const REACH = 24; // px of slack around the region
	function overRegion(e: PointerEvent): boolean {
		if (e.target instanceof Element && e.target.closest('.ctl-item, .edge, .lyric-region')) return true;
		const region = [...document.querySelectorAll<HTMLElement>('.lyric-region')].at(-1);
		const box = region?.getBoundingClientRect();
		let area: { left: number; right: number; top: number; bottom: number };
		if (box && region?.childElementCount) {
			area = { left: box.left, right: box.right, top: box.top, bottom: box.bottom };
		} else {
			// no lyrics to hover: the width guide's area stands in, so the controls stay reachable
			const guide = document.querySelector('.width-guide');
			if (!guide) return false;
			area = guide.getBoundingClientRect();
		}
		let { left, right, bottom } = area;
		if (open) {
			const items = bar.querySelectorAll('.ctl-item');
			left = Math.min(left, items[0]?.getBoundingClientRect().left ?? left);
			right = Math.max(right, items[items.length - 1]?.getBoundingClientRect().right ?? right);
			bottom = window.innerHeight;
		}
		return e.clientX >= left - REACH && e.clientX <= right + REACH && e.clientY >= area.top - REACH && e.clientY <= bottom + REACH;
	}

	// (phones and tablets with no mouse attached can still report stray mouse events: ignore them)
	const hovers = (e: PointerEvent) => e.pointerType !== 'touch' && !matchMedia('(any-hover: none)').matches;
	function pointerSeen(e: PointerEvent) {
		if (!hovers(e) || drag) return;
		if (overRegion(e)) {
			inside = true;
			show();
		} else if (inside) left();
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
		if (e.pointerType !== 'touch' || !overRegion(e)) return;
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

	// Drag an edge of the lyric column sideways. Width is a share of the window's inner width.
	function startDrag(e: PointerEvent, side: string) {
		if (e.pointerType === 'mouse' && e.button !== 0) return;
		const frameEl = (e.currentTarget as HTMLElement).closest('.window') as HTMLElement;
		const pad = parseFloat(getComputedStyle(frameEl).paddingLeft);
		const r = frameEl.getBoundingClientRect();
		drag = { id: e.pointerId, side, left: r.left + pad, size: r.width - 2 * pad, x: e.clientX };
		dragging = true;
		e.preventDefault();
		show();
	}
	function moveDrag(e: PointerEvent) {
		if (!drag || e.pointerId !== drag.id) return;
		drag.x = e.clientX;
		frame ||= requestAnimationFrame(applyDrag);
	}
	function applyDrag() {
		frame = 0;
		if (!drag) return;
		const { x, left, size, side } = drag;
		const center = left + size / 2;
		const px = place === 'left' ? x - left : place === 'right' ? left + size - x : 2 * (side === 'start' ? center - x : x - center);
		width = limitWidth((px / size) * 100);
	}
	function endDrag(e: PointerEvent) {
		if (drag?.id !== e.pointerId) return;
		cancelAnimationFrame(frame);
		applyDrag();
		drag = null;
		dragging = false;
		if (e.pointerType === 'touch') hideSoon(IDLE_TOUCH);
		else {
			inside = overRegion(e); // the handle may have been let go anywhere
			hideSoon();
		}
	}
	function nudge(e: KeyboardEvent) {
		const step = e.shiftKey ? 4 : 1;
		if (e.key === 'ArrowUp' || e.key === 'ArrowRight') width = clampWidth(width + step);
		else if (e.key === 'ArrowDown' || e.key === 'ArrowLeft') width = clampWidth(width - step);
		else if (e.key === 'Home') width = MIN;
		else if (e.key === 'End') width = MAX;
		else return;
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
			<button class="ctl-item" type="button" onclick={cyclePlace} aria-label={`Lyrics position: ${place}`}>
				<svg viewBox="0 0 16 16" aria-hidden="true">
					<rect x="1.2" y="2.7" width="13.6" height="10.6" rx="2.4" fill="none" stroke="currentColor" stroke-width="1.3" />
					<rect x={place === 'left' ? 3.3 : place === 'right' ? 8.7 : 6} y="5" width="4" height="6" rx="1" fill="currentColor" />
				</svg>
				<span class="label">Position · {place}</span>
			</button>

			<button class="ctl-item" type="button" onclick={() => (lyricMode = lyricMode === 'scroll' ? 'single' : 'scroll')} aria-label={`Lyric mode: ${lyricMode}`}>
				<svg viewBox="0 0 16 16" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round">
					<path d={lyricMode === 'single' ? 'M3 8h10' : 'M4.5 4h7M3 8h10M4.5 12h7'} />
				</svg>
				<span class="label">Mode · {lyricMode}</span>
			</button>

			<button class="ctl-item" type="button" onclick={() => (lyricAnimation = lyricAnimation === 'bounce' ? 'none' : 'bounce')} aria-label={`Bounce: ${lyricAnimation === 'bounce' ? 'on' : 'off'}`} aria-pressed={lyricAnimation === 'bounce'}>
				<svg viewBox="0 0 16 16" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round">
					<path d="M2 12.8h12" opacity=".65" />
					<path d="M3.2 9.2c1.1-3.7 2.3-5.5 4.2-5.5s3.1 1.8 4.2 5.5" />
					<circle cx="7.4" cy="10.1" r="1.8" fill="currentColor" stroke="none" />
				</svg>
				<span class="label">Bounce · {lyricAnimation === 'bounce' ? 'on' : 'off'}</span>
			</button>

			<button class="ctl-item" class:on={karaoke && hasWords} type="button" disabled={!hasWords} onclick={() => (karaoke = !karaoke)} aria-pressed={karaoke && hasWords} aria-label="Word Sync">
				<svg viewBox="0 0 16 16" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round">
					<path d="M2 3.2h4.1M2 6.1h2.2M9.9 3.2H14M11.8 6.1H14M2 12.8h3.2M10.8 12.8H14" opacity=".7" />
					<rect x="5.5" y="5.1" width="5" height="5.8" rx="1.5" fill="currentColor" fill-opacity=".18" />
					<path d="M8 6.2v3.6M6.7 8h2.6" />
				</svg>
				<span class="label">Word Sync · {!hasWords ? 'unavailable' : karaoke ? 'on' : 'off'}</span>
			</button>

			<button
				class="ctl-item"
				class:on={hasSubs && romanizationMode !== 'off'}
				disabled={!hasSubs}
				type="button"
				onclick={() => (romanizationMode = nextInCycle(ROMANIZATION_MODES, romanizationMode))}
				aria-pressed={romanizationMode !== 'off'}
				aria-label="Translation mode"
			>
				<svg viewBox="0 0 16 16" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round">
					<path d="M1.8 3.1h7.4v6.1H5.1l-2.1 1.5V9.2H1.8z" />
					<path d="M4 5.1h3M5.5 4.6c0 1.4-.7 2.5-1.7 3.2M4.5 6.5c.5.7 1.1 1.1 1.8 1.4" />
					<path d="M8.7 7.4h5.5v5.1h-2.1l-1.7 1.4v-1.4H8.7z" />
					<path d="m10.2 11 1.2-2.2 1.2 2.2m-1.8-.8h1.2" />
				</svg>
				<span class="label">Translation · {hasSubs ? romanizationMode : 'unavailable'}</span>
			</button>

			<button
				class="ctl-item"
				type="button"
				onclick={() => (fontFamily = nextInCycle(LYRIC_FONTS, fontFamily))}
				aria-label={`Font: ${FONT_FAMILY_NAMES[fontFamily]}`}
			>
				<span class="glyph" aria-hidden="true">Aa</span>
				<span class="label">Font · {FONT_FAMILY_NAMES[fontFamily]}</span>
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
					{#if backgroundPreset !== 'none'}
						<rect x="1.5" y="1.5" width="13" height="13" rx="3.2" fill="currentColor" />
					{:else}
						<rect x="1.8" y="1.8" width="12.4" height="12.4" rx="3" fill="none" stroke="currentColor" stroke-width="1.2" stroke-dasharray="2.4 2" />
					{/if}
					<path d="M5 11.4 8 4.6l3 6.8M6.2 9h3.6" fill="none" stroke={backgroundPreset !== 'none' ? '#222' : 'currentColor'} stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" />
				</svg>
				<span class="label">Background · {backgroundPreset}</span>
			</button>

</div>

<!-- lies over the lyric column; its edges are the drag handles -->
<div class="width-guide" data-visible={open} style:width={`${width}%`} role="group" aria-label="Lyrics width">
	<div class={`scroll-hint ${place === 'right' ? 'at-start' : 'at-end'}`} aria-hidden="true">
		<svg viewBox="0 0 20 28" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
			<path class="scroll-arrow scroll-arrow-up" d="m5 9 5-5 5 5" />
			<path class="scroll-arrow scroll-arrow-down" d="m5 19 5 5 5-5" />
		</svg>
	</div>
	{#each place === 'left' ? ['end'] : place === 'right' ? ['start'] : ['start', 'end'] as side (side)}
		<button
			class={`edge ${side}`}
			type="button"
			aria-label={`Lyrics width, ${Math.round(width)}%`}
			onpointerdown={(e) => startDrag(e, side)}
			onkeydown={nudge}
			onfocus={(e) => {
				hasFocus = e.currentTarget.matches(':focus-visible');
				if (hasFocus) show();
			}}
			onblur={() => {
				hasFocus = false;
				hideSoon();
			}}
		></button>
	{/each}
</div>

<style>
	.lyric-control {
		z-index: 20;
		display: flex;
		justify-content: center;
		align-items: center;
		gap: 8px;
		pointer-events: none;
	}
	.lyric-control[data-pos='left'] { justify-content: flex-start; }
	.lyric-control[data-pos='right'] { justify-content: flex-end; }
	.lyric-control[data-visible='false'] { opacity: 0; }
	.lyric-control[data-visible='true'] .ctl-item { pointer-events: auto; }

	.ctl-item {
		position: relative;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		flex: 0 0 auto;
		/* a circle reads smaller than the square cover, so it gets 10% extra */
		width: calc(var(--dock-h) * 1.1);
		height: calc(var(--dock-h) * 1.1);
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
	.ctl-item:disabled > :not(.label) {
		opacity: 0.35;
	}
	.ctl-item:hover:not(:disabled) {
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
		border-style: dashed;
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

	/* width guide: a dashed line on each outer edge, dragged sideways */
	.width-guide {
		z-index: 10;
		pointer-events: none;
		transition: opacity 0.2s;
	}
	.width-guide[data-visible='false'] { opacity: 0; }
	.scroll-hint {
		position: absolute;
		top: 50%;
		translate: 0 -50%;
		width: 28px;
		height: 36px;
		display: grid;
		place-items: center;
		border: 1px solid rgba(255, 255, 255, 0.2);
		border-radius: 999px;
		background: rgba(12, 12, 12, 0.48);
		color: rgba(255, 255, 255, 0.82);
		 pointer-events: none;
		opacity: 0;
		transition: opacity 0.3s ease;
	}
	/* Center the indicator on the same vertical edge as the active width drag handle. */
	.scroll-hint.at-end { right: -14px; }
	.scroll-hint.at-start { left: -14px; }
	.width-guide[data-visible='true'] .scroll-hint { opacity: 1; }
	.scroll-hint svg { width: 14px; height: 22px; overflow: visible; }
	.scroll-arrow { animation: scroll-nudge 1.35s ease-in-out infinite; }
	.scroll-arrow-down { animation-delay: 0.18s; }
	@keyframes scroll-nudge {
		0%, 100% { opacity: 0.38; translate: 0 0; }
		50% { opacity: 1; translate: 0 2px; }
	}
	.edge {
		position: absolute;
		top: 0;
		bottom: 0;
		width: 20px;
		padding: 0;
		border: 0;
		background: none;
		cursor: ew-resize;
		touch-action: none;
		pointer-events: auto;
	}
	.width-guide[data-visible='false'] .edge { pointer-events: none; }
	.edge.start { left: -10px; }
	.edge.end { right: -10px; }
	.edge::before,
	.edge::after {
		content: '';
		position: absolute;
		left: 50%;
		translate: -50% 0;
		border-radius: 6px;
	}
	.edge::before {
		top: 0;
		bottom: 0;
		width: 1px;
		background: repeating-linear-gradient(to top, rgba(255, 255, 255, 0.5) 0 5px, transparent 5px 10px);
		mask-image: linear-gradient(to top, #000 15%, transparent);
	}
	.edge::after { top: calc(76% - 18px); width: 6px; height: 36px; background: rgba(235, 235, 235, 0.9); }
	.edge:focus-visible::after { outline: 2px solid #fff; outline-offset: 2px; }

	@media (max-width: 640px) {
		.lyric-control {
			gap: 4px;
		}
		.label {
			display: none;
		}
	}

	@media (prefers-reduced-motion: reduce) {
		.ctl-item,
		.label,
		.scroll-hint {
			transition: none;
		}
		.scroll-arrow { animation: none; }
	}
</style>
