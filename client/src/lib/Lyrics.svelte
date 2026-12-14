<script lang="ts">
	import { animate, motionValue, type AnimationPlaybackControls } from 'motion';
	import { onMount, untrack } from 'svelte';
	import { WORD_LEAD_MS } from './timing';
	import type { LyricAnimation, Line, LyricMode, Place, TimedWord } from './types';
	import { words } from './words';

	type Props = {
		lines: Line[];
		active: number;
		playing?: boolean;
		showRoma: boolean;
		showTr: boolean;
		zoom: number;
		place: Place;
		/** scroll: a window of lines · single / double / triple: only the active line and its neighbours */
		lyricMode: LyricMode;
		width: number; // percent of the stage
		/** Playback position in seconds, for word-synced highlighting. */
		elapsed?: number;
		/** Lines before this index are faded out (blank-line cutoff). */
		cutoff?: number;
		karaoke?: boolean;
		lyricAnimation?: LyricAnimation;
	};
	let { lines, active, playing = false, showRoma, showTr, zoom, place, lyricMode, width, elapsed = 0, cutoff = -1, karaoke = true, lyricAnimation = 'bounce' }: Props = $props();

	const elapsedMs = $derived(elapsed * 1000 + WORD_LEAD_MS);

	// ── How the motion works ────────────────────────────────────────────────
	// The browser lays the lines out in normal flow, so they can never overlap.
	// Every line sits at the same scroll offset `S`, written as a `translateY`.
	// Three kinds of movement get there:
	//
	// • stepping to the next line → each line springs to the new `S`, lines below
	//   start a beat later (the ripple). Only used for a step of one or two lines.
	// • everything else (seeking, browsing, letting go after browsing) → all lines
	//   snap to the new `S` at once and the whole `.track` is displaced back by the
	//   same amount, then one spring brings that displacement to 0. Since the lines
	//   never move relative to each other there is nothing to tear apart, however
	//   far or however often the target jumps. A new jump continues from where the
	//   block visibly is, and keeps its velocity.
	// • anything that changes the layout (zoom, romaji, window size, font load)
	//   → lines snap to the new offset in the same frame, so nothing ever chases
	//   a moving layout. Zoom is smoothed by scaling the whole block instead.
	// All springs use bounce 0 (critically damped): they cannot overshoot.
	//
	// The active line always sits in the middle of the window. The window is the whole stage,
	// or in scroll mode a band of about `--window-lines` lines (see app.css), centred in the stage.
	// The lyric modes (single / double / triple) move exactly like scroll mode does; the lines
	// they don't keep are simply faded out, so switching modes never moves the active line.

	const SPRING = {
		follow: { type: 'spring', visualDuration: 0.55, bounce: 0 },
		browse: { type: 'spring', visualDuration: 0.3, bounce: 0 },
		seek: { type: 'spring', visualDuration: 0.65, bounce: 0 }
	} as const;
	const RIPPLE = 0.045; // seconds between neighbouring lines
	const RIPPLE_ROWS = 8; // the ripple stops growing after this many lines
	const ENTER = 600; // px the block rises from on first show
	const STEP_MAX = 2; // forward steps up to this many lines still get the ripple
	const REACH = 1.5; // a jump visibly travels at most this many window heights; further ones cross-fade

	// How many lines each mode keeps before and after the active one (scroll keeps them all).
	const KEEP: Record<LyricMode, { before: number; after: number }> = {
		scroll: { before: Infinity, after: Infinity },
		single: { before: 0, after: 0 },
		double: { before: 1, after: 0 },
		triple: { before: 1, after: 1 }
	};

	// word stagger: 55ms apart, squeezed on long lines so the last word never lags
	const delay = (i: number, count: number, start = 80) => Math.round(start + i * Math.min(55, 600 / count));
	// Word-synced chunks → display tokens: words keep their chunk timestamp,
	// whitespace is rendered untouched so the text stays identical.
	function timedTokens(chunks: TimedWord[]): { text: string; word: boolean; t: number }[] {
		const tokens: { text: string; word: boolean; t: number }[] = [];
		for (const chunk of chunks) {
			for (const part of chunk.text.match(/\s+|[^\s]+/g) ?? []) {
				tokens.push({ text: part, word: !/^\s+$/.test(part), t: chunk.t });
			}
		}
		return tokens;
	}
	const NOTE = /^[\s♪♫♬♩🎵🎶\uFE0F]*$/u;
	const isNote = (s: string) => NOTE.test(s);
	// each row starts its own wave after the one above it
	const ROW = 240;
	const calm = () => matchMedia('(prefers-reduced-motion: reduce)').matches;

	// Visual states for a line. Keep in sync with the line tokens in app.css.
	const LOOK = {
		active: { opacity: 1, blur: 0, brightness: 1 },
		inactive: { opacity: 0.72, blur: 2, brightness: 0.8 },
		browsing: { opacity: 0.55, blur: 0, brightness: 0.9 },
		hidden: { opacity: 0, blur: 0, brightness: 0.8 } // a line the lyric mode doesn't keep
	};

	type Row = {
		near?: boolean; // currently on or close to the screen
		at: number; // the offset this line was last sent to
		look: string; // which look it last animated to
		go?: AnimationPlaybackControls; // its running move, if any
		start: number; // when that move begins (after its ripple delay)
	};

	let stage: HTMLElement;
	let track: HTMLElement;
	let ready = $state(false); // wait for the font, so the first layout is the real one
	let layoutTick = $state(0); // bumped whenever the stage or a line changes size
	let manual = $state<number | null>(null);
	let timer: ReturnType<typeof setTimeout> | undefined;
	const current = $derived(active); // only changes when the line number does

	// the line that was active just before, so its glow can finish instead of being cut
	let before = $state(-1);
	let trail = untrack(() => active);
	$effect.pre(() => {
		if (active === trail) return;
		before = trail;
		trail = active;
	});

	const rows = () => [...track.querySelectorAll<HTMLElement>('.line')];

	onMount(() => {
		let alive = true;
		void stage.offsetHeight; // lay out once so the font starts loading
		const wait = new Promise((done) => setTimeout(done, 1200));
		Promise.race([document.fonts.ready, wait]).then(() => requestAnimationFrame(() => alive && (ready = true)));
		return () => (alive = false);
	});

	// tell the mover whenever the stage or any line changes size
	$effect(() => {
		void lines;
		const observer = new ResizeObserver(() => layoutTick++);
		observer.observe(stage);
		rows().forEach((el) => observer.observe(el));
		return () => observer.disconnect();
	});

	// ── the mover ───────────────────────────────────────────────────────────
	// keyed by element, so a re-created line never inherits an old line's state
	const runs = new WeakMap<HTMLElement, Row>();
	let entered = false;
	let lastIndex = untrack(() => active);
	let lastS = 0;
	let lastView = 0;
	let lastTops: number[] = [];
	let lastBrowsing = false;
	let drawnAt = 0;

	// How far the whole block is still displaced from its resting place (px), and how
	// visible it is. Both are written straight to the track, never through the lines.
	const drift = motionValue(0);
	const fade = motionValue(1);
	let driftRun: AnimationPlaybackControls | undefined;
	let fadeRun: AnimationPlaybackControls | undefined;

	onMount(() => {
		const stopDrift = drift.on('change', (v) => (track.style.translate = v ? `0 ${v}px` : ''));
		const stopFade = fade.on('change', (v) => (track.style.opacity = v >= 1 ? '' : String(v)));
		return () => {
			stopDrift();
			stopFade();
			driftRun?.stop();
			fadeRun?.stop();
		};
	});

	const same = (a: number[], b: number[]) => a.length === b.length && a.every((v, i) => Math.abs(v - b[i]) < 0.5);
	const currentY = (el: HTMLElement) => new DOMMatrixReadOnly(getComputedStyle(el).transform).m42;

	// Where the lines belong for this moment. `S` is the offset every line is moved by.
	// The scroll band keeps the active line in the middle of the window. The fixed
	// modes rest on the bottom edge: the last kept line (the active one for
	// single/double, its next one for triple) sits at the bottom of the page.
	// Browsing may go anywhere from the first line at the focus to the last one.
	function layout(
		els: HTMLElement[],
		index: number,
		view: number,
		browsing: number | null,
		style: LyricMode
	) {
		const middle = (i: number) => {
			const el = els[Math.min(Math.max(i, 0), els.length - 1)]; // before the first line, the first line waits at the focus
			return el ? el.offsetTop + el.offsetHeight / 2 : 0;
		};
		const bottom = (i: number) => {
			const el = els[Math.min(Math.max(i, 0), els.length - 1)];
			return el ? el.offsetTop + el.offsetHeight : 0;
		};
		const scroll = style === 'scroll';
		// scroll mode keeps two upcoming lines under the active one
		const anchor = bottom(index + (scroll ? 2 : KEEP[style].after));
		const follow = view - anchor;
		const ceil = view - (scroll ? bottom(0) : middle(0));
		const floor = view - (scroll ? bottom(els.length - 1) : middle(els.length - 1));
		const S = browsing === null ? follow : Math.min(ceil, Math.max(floor, browsing));
		return { S, anchor, follow, floor, ceil };
	}

	// Put a line at `S` right now. The inline write lands in this very frame and is all an
	// idle line needs (cheap for the many lines far off screen; later glides start from
	// `row.at` explicitly). A line that is mid-glide is replaced through Motion instead.
	function snap(el: HTMLElement, row: Row, S: number) {
		if (row.go) {
			// stop the running glide right now: waiting for a zero-length one to take over leaves
			// this line a frame behind the others
			row.go.stop();
			row.go = undefined;
			el.style.transform = `translateY(${S}px)`;
			animate(el, { y: S }, { duration: 0 });
		} else if (row.at !== S) {
			el.style.transform = `translateY(${S}px)`;
		}
		row.at = S;
	}

	function glide(el: HTMLElement, row: Row, from: number | null, S: number, spring: object, wait = 0) {
		const go = animate(el, { y: from === null ? S : [from, S] }, { ...spring, delay: wait });
		row.go = go;
		row.start = performance.now() + wait * 1000;
		row.at = S;
		go.finished.then(
			() => row.go === go && (row.go = undefined),
			() => {}
		);
	}

	// Displace the whole block by `from` px and let one spring bring it home. The spring
	// carries on with the speed the block already had, so back-to-back jumps stay fluid.
	function carry(from: number, spring: object) {
		const speed = drift.getVelocity();
		driftRun?.stop();
		drift.set(from);
		driftRun = animate(drift, 0, { ...spring, velocity: speed });
	}

	// A jump too far to scroll through: the new lines slide in over a short dip instead.
	function dip() {
		fadeRun?.stop();
		fade.set(Math.min(fade.get(), 0.3));
		fadeRun = animate(fade, 1, { duration: 0.4, ease: 'easeOut' });
	}

	function run(index: number, style: LyricMode, browsing: number | null) {
		const els = rows();
		const view = stage.clientHeight;
		if (!els.length || !view) return;

		const { S, anchor } = layout(els, index, view, browsing, style);
		const keep = KEEP[style];
		const shown = (i: number) => i >= index - keep.before && i <= index + keep.after;
		// read everything first, then write, so the browser lays out once
		const tops = els.map((el) => el.offsetTop);
		const heights = els.map((el) => el.offsetHeight);

		drawnAt = anchor + S; // where the active line is drawn, for zoom to scale around
		const relaid = !same(tops, lastTops) || view !== lastView;
		const moved = S !== lastS;
		const forward = index - lastIndex;
		const mode = !entered
			? 'enter'
			: relaid
				? 'snap'
				: !moved
					? 'none'
					: browsing !== null
						? 'browse'
						: lastBrowsing
							? 'release' // back to following after browsing
							: forward >= 1 && forward <= STEP_MAX && Math.abs(S - lastS) < view * 0.9
								? 'step'
								: 'seek'
		const still = calm();
		const now = performance.now();
		const jump = !still && (mode === 'browse' || mode === 'release' || mode === 'seek');

		// ── a jump: place every line at the new offset, and let the block catch up ──
		let from = drift.get();
		let leadY = lastS;
		const flying = new Map<number, number>(); // lines still mid-glide: where they are right now
		let apart = 0;
		if (jump) {
			const lead = els[lastIndex];
			const leadRow = lead && runs.get(lead);
			// where the lines seem to be at this very moment, and where the lead line is
			if (leadRow?.go) leadY = currentY(lead);
			els.forEach((el, i) => {
				const row = runs.get(el);
				if (row?.go && i !== lastIndex) flying.set(i, currentY(el));
			});
			from = leadY + drift.get() - S;
			apart = Math.abs(from);
			const reach = view * REACH;
			if (apart > reach) from = Math.sign(from) * reach;
		}
		// lines the block can pass over while it travels count as near, so none is hidden mid-way
		const lo = Math.min(0, from, drift.get());
		const hi = Math.max(0, from, drift.get());

		for (let i = 0; i < els.length; i++) {
			const el = els[i];
			let row = runs.get(el);
			if (!row) runs.set(el, (row = { at: NaN, look: '', start: 0 }));
			const h = heights[i];
			const seen = (y: number) => y + hi + h > -view && y + lo < view * 2; // on screen, or close to it
			const near = seen(tops[i] + S) || (entered && !jump && seen(tops[i] + lastS));

			// Lines near the screen keep their own layer, so a step only moves it and never
			// re-draws it. It changes only as a line crosses the margin, far from view.
			if (row.near !== near) {
				row.near = near;
				el.classList.toggle('near', near);
			}

			// position
			if (mode === 'none') {
				// nothing moved
			} else if (still || mode === 'snap' || (mode === 'enter' && !near)) {
				snap(el, row, S);
			} else if (jump) {
				// every line goes to the new offset together; the block's own displacement does the travelling.
				// A line that was still mid-glide keeps the gap it had to the lead line, then settles.
				const y = flying.get(i);
				const gap = y === undefined ? 0 : y - leadY;
				if (near && Math.abs(gap) > 0.5) glide(el, row, S + gap, S, SPRING.browse);
				else snap(el, row, S);
			} else if (!near) {
				// far from the screen: leave it alone, it is placed when it comes near
			} else if (mode === 'enter') {
				glide(el, row, S + ENTER, S, SPRING.follow);
			} else if (row.at !== S || row.go) {
				const moving = !!row.go && now >= row.start;
				// the ripple: a line that is already moving just retargets, so a fast
				// song never makes a line stop and wait again
				const wait = mode === 'step' && !moving ? RIPPLE * Math.min(Math.max(i - index, 0), RIPPLE_ROWS) : 0;
				// a moving line carries its velocity; a resting one starts from where it sits,
				// and a line that was left behind off screen joins in from where the block was
				let start: number | null = null;
				if (!row.go) {
					start = row.at === lastS ? row.at : lastS;
					if (start !== row.at) el.style.transform = `translateY(${start}px)`;
				}
				glide(el, row, start, S, SPRING.follow, wait);
			}

			// look: only animate when it actually changes
			// scroll mode fills the lower half of the screen, like the width guide
			const ceiling = style === 'scroll' ? Math.max(0, view - window.innerHeight / 2) : 0;
			const whole = tops[i] + S >= ceiling - 4 && tops[i] + h + S <= view + 4;
			const key = browsing !== null ? (whole ? 'browsing' : 'hidden') : i === index ? 'active' : !shown(i) || !whole ? 'hidden' : near ? 'inactive' : 'far';
			if (row.look !== key) {
				const look = key === 'far' ? LOOK.inactive : LOOK[key];
				const blur = key === 'inactive' ? look.blur : 0;
				const instant = still || (!near && mode === 'enter');
				animate(
					el,
					{ opacity: look.opacity, filter: `blur(${blur}px) brightness(${look.brightness})` },
					instant ? { duration: 0 } : { opacity: { duration: key === 'hidden' ? 0.35 : 0.6 }, filter: { duration: key === 'active' ? 0.25 : 0.6 } }
				);
				row.look = key;
			}
		}

		if (jump) {
			carry(from, mode === 'browse' ? SPRING.browse : mode === 'release' ? SPRING.follow : SPRING.seek);
			if (apart > view * REACH) dip();
		}

		entered = true;
		lastIndex = index;
		lastS = S;
		lastView = view;
		lastTops = tops;
		lastBrowsing = browsing !== null;
	}

	$effect(() => {
		// everything that can change where lines should be
		void layoutTick;
		void zoom;
		void showRoma;
		void showTr;
		const index = active;
		const style = lyricMode;
		const browsing = manual;
		if (!ready) return;
		untrack(() => run(index, style, browsing));
	});

	// Zoom changes the layout at once; scale the whole block from its old size so
	// the change reads as one smooth motion instead of every line jumping. Each
	// new change continues from the current visual scale AND its current speed, so
	// neither a fast wheel run nor a width drag (which changes the size every frame)
	// restarts the motion from standstill: the text glides instead of stuttering.
	//
	// The scale chases 1 with a critically damped spring (no overshoot), integrated here
	// with its exact solution, so its speed is tracked by us and is only ever carried over.
	// (A Motion value's own velocity also counts the jump we make to keep the visible size, and feeds back.)
	const ZOOM_OMEGA = (2 * Math.PI) / 0.4; // settles in about 0.4 s, like the springs above
	let zoomX = 0; // scale - 1
	let zoomV = 0; // its speed, per second
	let zoomFrame = 0;
	let zoomAt = 0;
	function zoomStep(now: number) {
		const dt = Math.min(0.05, Math.max(0, (now - zoomAt) / 1000));
		zoomAt = now;
		const e = Math.exp(-ZOOM_OMEGA * dt);
		const c = zoomV + ZOOM_OMEGA * zoomX;
		zoomX = (zoomX + c * dt) * e;
		zoomV = (zoomV - ZOOM_OMEGA * c * dt) * e;
		if (Math.abs(zoomX) < 1e-4 && Math.abs(zoomV) < 1e-3) {
			zoomX = zoomV = zoomFrame = 0;
			track.style.scale = '';
			return;
		}
		// set directly: a CSS variable here would re-style every line on every step
		track.style.scale = String(1 + zoomX);
		zoomFrame = requestAnimationFrame(zoomStep);
	}
	onMount(() => () => cancelAnimationFrame(zoomFrame));

	let lastZoom = untrack(() => zoom);
	$effect(() => {
		const next = zoom;
		const ratio = lastZoom / next;
		lastZoom = next;
		if (ratio === 1 || !ready || calm()) return;
		track.style.transformOrigin = `${place === 'left' ? 'left' : place === 'right' ? 'right' : 'center'} ${drawnAt}px`;
		// the layout is already at its new size: scale the block back so it looks the same as a moment ago
		const scale = (1 + zoomX) * ratio;
		zoomX = scale - 1;
		zoomV *= ratio;
		track.style.scale = String(scale);
		if (!zoomFrame) {
			zoomAt = performance.now();
			zoomFrame = requestAnimationFrame(zoomStep);
		}
	});

	// ── words ───────────────────────────────────────────────────────────────
	// Word bounce and glow, started each time a line becomes active. They are never
	// cut off: when the next line takes over, what is left of a wave plays out quickly,
	// so fast songs don't pile several waves on top of each other.
	type Wave = { go: AnimationPlaybackControls; at: number }; // `at`: when it starts, in ms
	const waves = new Map<HTMLElement, Wave[]>();
	const hurry = (keep: HTMLElement) =>
		waves.forEach((list, row) => {
			if (row === keep) return;
			const now = performance.now();
			// not started yet: it starts and ends in the same pose, so skipping to the end is invisible
			list.forEach(({ go, at }) => (now < at ? go.complete() : (go.speed = 3)));
			waves.delete(row);
		});

	// every style starts and ends at rest, so a hurried wave never jumps
	const SOFT = { duration: 2, times: [0, 0.5, 1], ease: 'easeInOut' as const };
	const WAVES = {
		bounce: { frames: ['translateY(0em)', 'translateY(-0.4em)', 'translateY(0em)'], duration: 1.2, times: [0, 0.35, 1], ease: [[0.3, 0.5, 0.3, 1], [0.4, 0, 0.15, 1]] as [number, number, number, number][] },
		float: { ...SOFT, frames: ['translateY(0em)', 'translateY(-0.12em)', 'translateY(0em)'] },
		swell: { ...SOFT, frames: ['scale(1)', 'scale(1.06)', 'scale(1)'] },
		glow: { ...SOFT, frames: ['translateY(0em)', 'translateY(0em)', 'translateY(0em)'] }
	};
	$effect(() => {
		const { frames, duration, times, ease } = WAVES[lyricAnimation];
		const row = rows()[current];
		if (!row || calm()) return;
		hurry(row);
		waves.get(row)?.forEach(({ go }) => go.complete()); // only if the same line is activated again within its own wave
		const start = performance.now();
		const running = [...row.querySelectorAll<HTMLElement>('.word:not(.note)')].flatMap((word) => {
			const delay = Number(word.dataset.delay) / 1000;
			const glow = word.querySelector('.glow');
			const at = start + delay * 1000;
			// a transform string (not `y`) keeps this independent of anything else moving the word
			const bounce = animate(
				word,
				{ transform: frames },
				{ duration, delay, times, ease }
			);
			if (!glow) return [{ go: bounce, at }];
			return [
				{ go: bounce, at },
				{ go: animate(glow, { opacity: [0, 1, 0] }, { duration: duration + 0.2, delay, times, ease: 'easeInOut' }), at }
			];
		});
		waves.set(row, running);
	});
	$effect(() => () => waves.forEach((list) => list.forEach(({ go }) => go.cancel())));

	// romaji and translation rows grow and shrink in place instead of popping in
	// (`transition:` always reports "both", so this is wired up as separate in: and out:)
	function reveal(node: HTMLElement, { open }: { open: boolean }) {
		// rows far off screen just appear or vanish: nobody sees them move
		if (calm() || !node.closest('.line.near')) return { duration: 0 };
		const height = node.offsetHeight;
		const gap = parseFloat(getComputedStyle(node).marginTop) || 0;
		// write after every row has been measured, so the page is laid out once, not once per row
		queueMicrotask(() => {
			if (open) Object.assign(node.style, { height: '0px', marginTop: '0px', opacity: '0' });
			const go = animate(
				node,
				open
					? { height: [0, height], marginTop: [0, gap], opacity: [0, 1] }
					: { height: [height, 0], marginTop: [gap, 0], opacity: [1, 0] },
				{ duration: 0.32, ease: [0.22, 1, 0.36, 1] }
			);
			if (open) {
				go.finished.then(() => ['height', 'margin-top', 'opacity', 'overflow'].forEach((p) => node.style.removeProperty(p)));
			}
		});
		return { duration: 320 };
	}

	// ── browsing ────────────────────────────────────────────────────────────
	function release() {
		clearTimeout(timer);
		manual = null;
	}

	$effect(() => {
		void place;
		void lyricMode; // the other modes show fixed lines, so there is nothing to browse
		untrack(release);
	});
	$effect(() => {
		void place;
		if (calm()) return;
		stage.style.opacity = '0'; // before the next paint, so the re-placed lines are never seen
		animate(stage, { opacity: [0, 1] }, { duration: 0.5 });
	});

	function scrollLines(delta: number) {
		const els = rows();
		if (!els.length) return;
		const { follow, floor, ceil } = layout(els, active, stage.clientHeight, null, 'scroll');
		manual = Math.max(floor, Math.min(ceil, (manual ?? follow) - delta));
		rest();
	}
	// back to following 3s after browsing, but never while a finger is still down
	function rest() {
		clearTimeout(timer);
		timer = setTimeout(() => (drag ? rest() : (manual = null)), 3000);
	}

	let drag: { id: number; start: number; y: number; moved: boolean } | null = null;
	function pointerdown(e: PointerEvent) {
		if (!e.isPrimary || e.button !== 0 || lyricMode !== 'scroll') return;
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

	$effect(() => () => clearTimeout(timer));
</script>

{#snippet boxes(text: string, start: number, on: boolean)}
	{@const list = words(text)}
	{#each list as word, w (w)}<span class="word" class:note={isNote(word.text)} data-delay={delay(w, list.length, start)}>{word.text}{#if on}<span class="glow" aria-hidden="true">{word.text}</span>{/if}</span>{word.space ? ' ' : ''}{/each}
{/snippet}

<svelte:window onpointermove={pointermove} onpointerup={pointerend} onpointercancel={pointerend} />

<main
	class="lyric-container"
	bind:this={stage}
	data-mode={lyricMode}
	style:width={`${width}%`}
	onpointerdown={pointerdown}
>
	<div class="track" bind:this={track}>
				{#each lines as line, i (i)}
					{@const lit = i === current || i === before}
					{@const text = line.text?.trim() ? line.text : (line.words?.map((w) => w.text).join('') ?? '')}
					{@const rest = isNote(text)}
					{@const romanized = !rest && showRoma && !!line.roma}
					<div class="line" class:romanized class:past-blank={manual === null && i < cutoff}>
							{#if romanized}
								<p class="sub roma" in:reveal={{ open: true }} out:reveal={{ open: false }}>{@render boxes(line.roma ?? '', 80, lit)}</p>
							{/if}
							<p class="text">
								{#if rest}
									<span class="word note" data-delay={delay(0, 1)} role="img" aria-label="Instrumental">♪</span>
								{:else if karaoke && line.words?.length}
									{@const timed = timedTokens(line.words)}
									{#each timed as token, k (k)}
										{#if token.word}
											<span
												class="word"
												class:unsung={i === current && elapsedMs < token.t}
												class:note={isNote(token.text)}
												data-delay={delay(k, timed.length, romanized ? 80 + ROW : 80)}
											>{token.text}{#if lit}<span class="glow" aria-hidden="true">{token.text}</span>{/if}</span>
										{:else}{token.text}{/if}
									{/each}
								{:else}
									{@render boxes(text, romanized ? 80 + ROW : 80, lit)}
								{/if}
							</p>
							{#if !rest && showTr && line.tr}
								<p class="sub tr" in:reveal={{ open: true }} out:reveal={{ open: false }}>{@render boxes(line.tr, 80 + ROW * (romanized ? 2 : 1), lit)}</p>
							{/if}
					</div>
				{/each}
	</div>
</main>
