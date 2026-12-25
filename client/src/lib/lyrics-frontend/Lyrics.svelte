<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import type { DisplayWord, Line, LyricAnimation, LyricMode, Place, TimedPart } from './types';
	import { BROWSE_REST_MS, COUNTDOWN_MIN_BLANK_MS, countdownDots } from './timing';
	import CountdownDots from './CountdownDots.svelte';

	type Props = {
		lines: Line[];
		active: number;
		playing?: boolean;
		showRoma: boolean;
		showTr: boolean;
		zoom: number;
		place: Place;
		width: number;
		elapsed?: number;
		cutoff?: number;
		karaoke?: boolean;
		lyricAnimation?: LyricAnimation;
		lyricMode?: LyricMode;
		/** Reactive hidden flag (paused / window hidden / background tab). */
		hidden?: boolean;
		/** Reactive decorative motion flag (controlled by toggleFancy / prefers-reduced-motion). */
		fancy?: boolean;
	};

	let {
		lines,
		active,
		playing = false,
		showRoma,
		showTr,
		zoom,
		place,
		width,
		elapsed = 0,
		cutoff = -1,
		karaoke = true,
		lyricAnimation = 'bounce',
		lyricMode = 'scroll',
		hidden = false,
		fancy = true
	}: Props = $props();

	const WINDOW_BEFORE = 3;
	const WINDOW_AFTER = 5;

	let stage: HTMLElement;
	let region: HTMLElement;

	let ready = $state(false);
	let positioned = $state(false);
	let snap = $state(true);
	let browsing = $state(false);
	let manualOffset = $state<number | null>(null);
	let offset = $state(0);
	let resizeTick = $state(0);
	let modeChanging = $state(false);

	let browseTimer: ReturnType<typeof setTimeout> | undefined;
	let modeTimer: ReturnType<typeof setTimeout> | undefined;
	let scrollFrame = 0;
	let pendingScroll = 0;

	const elapsedMs = $derived(elapsed * 1000);
	const current = $derived(active);
	const focus = $derived(Math.max(0, current));
	const synced = $derived(karaoke && lines.some((l) => l.words?.length));
	const voice = $derived(elapsedMs < (lines[current]?.t ?? 0) ? current - 1 : current);

	const holding = $derived(
		lyricMode === 'scroll' &&
			!!lines[current]?.blank &&
			!!lines[current + 1] &&
			countdownDots(lines[current + 1].t, elapsedMs) === 0
	);

	// Track previous active line so its word glow can finish smoothly.
	let before = $state(-1);
	let lastActive = untrack(() => active);
	$effect.pre(() => {
		if (active === lastActive) return;
		before = lastActive;
		lastActive = active;
	});

	// Windowed DOM rendering: only mount ~9 lines around the active line during
	// normal playback (expands to the full song only while manually browsing).
	// Keeps DOM tiny and ensures blur filter only ever runs on ~2 visible neighbors.
	const windowStart = $derived(browsing ? 0 : Math.max(0, focus - WINDOW_BEFORE));
	const windowEnd = $derived(
		browsing ? lines.length : Math.min(lines.length, focus + WINDOW_AFTER + 1)
	);
	const visibleLines = $derived.by(() => {
		const out: { line: Line; index: number }[] = [];
		for (let i = windowStart; i < windowEnd; i++) {
			out.push({ line: lines[i], index: i });
		}
		return out;
	});

	// Wait for fonts once so the very first layout measurement is accurate.
	onMount(() => {
		let alive = true;
		const timer = setTimeout(() => alive && (ready = true), 900);
		document.fonts.ready.then(() => {
			clearTimeout(timer);
			requestAnimationFrame(() => alive && (ready = true));
		});
		const observer = new ResizeObserver(() => {
			snap = true;
			resizeTick++;
		});
		observer.observe(stage);
		return () => {
			alive = false;
			clearTimeout(timer);
			observer.disconnect();
		};
	});

	// Smoothly fade on mode/position changes and exit manual browsing.
	let prevMode = untrack(() => lyricMode);
	let prevPlace = untrack(() => place);
	$effect(() => {
		const modeChanged = lyricMode !== prevMode;
		const placeChanged = place !== prevPlace;
		if (!modeChanged && !placeChanged) return;
		prevMode = lyricMode;
		prevPlace = place;
		releaseBrowse();
		snap = true;
		modeChanging = true;
		clearTimeout(modeTimer);
		modeTimer = setTimeout(() => (modeChanging = false), 260);
	});

	// Snap without chasing layout when zoom, subtitles, width, or visibility resume.
	$effect(() => {
		void zoom;
		void showRoma;
		void showTr;
		void width;
		if (hidden) snap = true;
		else {
			snap = true;
			resizeTick++;
		}
	});

	// Compute the single container translateY offset from the mounted window.
	let prevMeasuredStart = -1;
	let prevMeasuredIndex = -1;
	$effect(() => {
		void resizeTick;
		void zoom;
		void showRoma;
		void showTr;
		void place;
		void lyricMode;
		void holding;
		void lines;
		const idx = focus;
		const winStart = windowStart;
		const manual = manualOffset;
		if (!ready || hidden || !stage || !region) return;

		untrack(() => {
			const view = stage.clientHeight;
			const els = region.querySelectorAll<HTMLElement>('.line');
			if (!view || !els.length) {
				positioned = true;
				return;
			}

			const localFocus = Math.min(Math.max(idx - winStart, 0), els.length - 1);
			const activeEl = els[localFocus];
			const nextEl = els[localFocus + 1] ?? null;
			const lastEl = els[els.length - 1];
			const fontSize = parseFloat(getComputedStyle(activeEl).fontSize) || 32;
			const single = lyricMode === 'single';
			const tail = fontSize * (single ? 0.25 : 0.6);

			const bottomOf = (el: HTMLElement) => el.offsetTop + el.offsetHeight;
			const middleOf = (el: HTMLElement) => el.offsetTop + el.offsetHeight / 2;

			let target: number;
			if (place === 'middle' && !single) {
				const centre = window.innerHeight / 2 - stage.offsetTop;
				target = centre - middleOf(activeEl);
			} else {
				const anchor =
					single || (holding && manual === null)
						? bottomOf(activeEl)
						: nextEl
							? bottomOf(nextEl)
							: bottomOf(activeEl) + (parseFloat(getComputedStyle(lastEl).marginBottom) || 0);
				target = view - (anchor + tail);
			}

			if (manual !== null) {
				const firstEl = els[0];
				let ceil: number;
				let floor: number;
				if (place === 'middle' && !single) {
					const centre = window.innerHeight / 2 - stage.offsetTop;
					ceil = centre - middleOf(firstEl);
					floor = centre - middleOf(lastEl);
				} else {
					const firstAnchor = (els[1] ? bottomOf(els[1]) : bottomOf(firstEl)) + tail;
					const lastAnchor = bottomOf(lastEl) + tail;
					ceil = view - firstAnchor;
					floor = view - lastAnchor;
				}
				target = Math.min(ceil, Math.max(floor, manual));
			}

			// When the window slices forward by 1 line, DOM element offsets shift up
			// by the removed top line's height. Compensate cleanly without visual jump.
			const windowShifted = prevMeasuredStart !== -1 && prevMeasuredStart !== winStart;
			const bigJump = prevMeasuredIndex !== -1 && Math.abs(idx - prevMeasuredIndex) > 3;

			if (!positioned || !fancy || bigJump) {
				snap = true;
				offset = target;
			} else if (windowShifted) {
				// Shift coordinate frame in-place (no transition), then transition smoothly on next frame.
				const oldAnchorEl = els[Math.min(Math.max(prevMeasuredIndex - winStart, 0), els.length - 1)];
				const prevTarget =
					place === 'middle' && !single
						? window.innerHeight / 2 - stage.offsetTop - middleOf(oldAnchorEl)
						: view -
							((els[prevMeasuredIndex - winStart + 1]
								? bottomOf(els[prevMeasuredIndex - winStart + 1])
								: bottomOf(oldAnchorEl)) +
								tail);
				snap = true;
				offset = prevTarget;
				void region.offsetHeight;
				requestAnimationFrame(() => {
					snap = false;
					offset = target;
				});
			} else {
				snap = false;
				offset = target;
			}

			// Publish resting vertical bounds for LyricControl hover region.
			const around = single ? 0 : 1;
			let rTop = Infinity;
			let rBottom = -Infinity;
			for (let j = Math.max(0, localFocus - around); j <= Math.min(els.length - 1, localFocus + around); j++) {
				const el = els[j];
				const y = el.offsetTop + target;
				rTop = Math.min(rTop, y);
				rBottom = Math.max(rBottom, y + el.offsetHeight);
			}
			region.dataset.top = String(Math.max(0, Number.isFinite(rTop) ? rTop : 0));
			region.dataset.bottom = String(Math.min(view, Number.isFinite(rBottom) ? rBottom : view));

			prevMeasuredStart = winStart;
			prevMeasuredIndex = idx;
			positioned = true;
		});
	});

	// --- Manual browsing (pointer drag) ---
	let drag: { id: number; start: number; y: number; moved: boolean } | null = null;

	function releaseBrowse() {
		cancelAnimationFrame(scrollFrame);
		scrollFrame = 0;
		pendingScroll = 0;
		clearTimeout(browseTimer);
		manualOffset = null;
		browsing = false;
	}

	function scheduleBrowseRest() {
		clearTimeout(browseTimer);
		browseTimer = setTimeout(() => {
			if (drag) scheduleBrowseRest();
			else {
				manualOffset = null;
				browsing = false;
			}
		}, BROWSE_REST_MS);
	}

	function scrollLines(delta: number) {
		if (!Number.isFinite(delta) || lyricMode === 'single') return;
		browsing = true;
		pendingScroll += delta;
		if (scrollFrame) return;
		scrollFrame = requestAnimationFrame(() => {
			scrollFrame = 0;
			const d = pendingScroll;
			pendingScroll = 0;
			manualOffset = (manualOffset ?? offset) - d;
			scheduleBrowseRest();
		});
	}

	function pointerdown(e: PointerEvent) {
		if (!e.isPrimary || e.button !== 0 || lyricMode === 'single') return;
		drag = { id: e.pointerId, start: e.clientY, y: e.clientY, moved: false };
	}
	function pointermove(e: PointerEvent) {
		if (!drag || e.pointerId !== drag.id) return;
		if (!drag.moved && Math.abs(e.clientY - drag.start) < 3) return;
		drag.moved = true;
		scrollLines(drag.y - e.clientY);
		drag.y = e.clientY;
	}
	function pointerend(e: PointerEvent) {
		if (e.pointerId === drag?.id) drag = null;
	}

	function lineLook(i: number): 'active' | 'near' | 'browsing' | 'far' {
		if (browsing) return 'browsing';
		if (i === current) return 'active';
		const around = lyricMode === 'single' ? 0 : 1;
		const held = holding && i === current + 1;
		return Math.abs(i - focus) <= around && !held ? 'near' : 'far';
	}

	$effect(() => () => {
		cancelAnimationFrame(scrollFrame);
		clearTimeout(browseTimer);
		clearTimeout(modeTimer);
	});
</script>

{#snippet wordList(list: DisplayWord[] | undefined, lit: boolean, bounce: boolean)}
	{#if list}
		{#each list as w, idx (idx)}<span
				class="word"
				class:note={w.note}
				class:loose={w.loose}
				class:hop={bounce && !w.note}
				style:--word-delay={bounce ? `${w.delayMs}ms` : undefined}
			>{w.text}{#if lit}<span class="glow" aria-hidden="true">{w.text}</span>{/if}</span>{w.space ? ' ' : ''}{/each}
	{/if}
{/snippet}

{#snippet timedChunk(part: TimedPart, i: number, lit: boolean, bounce: boolean)}
	<span
		class="word"
		class:unsung={i === voice && elapsedMs < part.t}
		class:note={part.note}
		class:loose={part.loose}
		class:hop={bounce && !part.note}
		style:--word-delay={bounce ? `${part.delayMs}ms` : undefined}
	>{part.text}{#if lit}<span class="glow" aria-hidden="true">{part.text}</span>{/if}</span>
{/snippet}

<svelte:window onpointermove={pointermove} onpointerup={pointerend} onpointercancel={pointerend} />

<main
	class="lyric-container"
	bind:this={stage}
	class:single={lyricMode === 'single'}
	class:waiting={!positioned || lines.length === 0}
	class:mode-changing={modeChanging}
	style:width={`${width}%`}
	onpointerdown={pointerdown}
>
	<div
		class="lyric-region"
		bind:this={region}
		class:snap
		class:travelling={browsing}
		style:transform={`translate3d(0, ${offset}px, 0)`}
	>
		{#each visibleLines as { line, index: i } (i)}
			{@const lit = i === current || i === before}
			{@const bounce = fancy && lyricAnimation === 'bounce' && i === current && !browsing}
			{@const rest = !!line.blank}
			{@const romanized = !rest && showRoma && !!line.roma}
			<div
				class="line"
				data-look={lineLook(i)}
				class:unlit={synced && i !== voice}
				class:romanized
				class:past-blank={!browsing && i < cutoff}
				class:spent={rest && lyricMode === 'scroll' && !browsing && i < current - 1}
			>
				{#if romanized}
					<p class="sub roma">{@render wordList(line.romaWords, lit, bounce)}</p>
				{/if}
				<p class="text">
					{#if rest}
						{@const counts = lyricMode === 'scroll' && !!lines[i + 1] && lines[i + 1].t - line.t > COUNTDOWN_MIN_BLANK_MS}
						{@const dots = counts && i === current ? countdownDots(lines[i + 1].t, elapsedMs) : 0}
						<span class="interlude" class:counting={dots > 0}>
							<span class="word note" role="img" aria-label="Instrumental">♪</span>
							{#if counts}
								<CountdownDots nextMs={lines[i + 1]?.t ?? 0} positionMs={elapsedMs} {playing} active={i === current} />
							{/if}
						</span>
					{:else if karaoke && line.timedGroups?.length}
						{#each line.timedGroups as group, g (g)}{#if typeof group === 'string'}{group}{:else if group.length > 1}<span class="joined">{#each group as part (part.k)}{@render timedChunk(part, i, lit, bounce)}{/each}</span>{:else}{@render timedChunk(group[0], i, lit, bounce)}{/if}{/each}
					{:else}
						{@render wordList(line.displayWords, lit, bounce)}
					{/if}
				</p>
				{#if !rest && showTr && line.tr}
					<p class="sub tr">{@render wordList(line.trWords, lit, bounce)}</p>
				{/if}
			</div>
		{/each}
	</div>
</main>
