<script lang="ts">
	import { animate, motionValue, type AnimationPlaybackControls } from 'motion';
	import { onMount, untrack } from 'svelte';
	import type { LyricAnimation, Line, Place, TimedWord } from './types';
	import { words } from './words';
	import { SCROLL_LEAD_MS } from './timing';
	import { waveReach, waveScale } from './wave-plan';

	type Props = {
		lines: Line[];
		active: number;
		playing?: boolean;
		showRoma: boolean;
		showTr: boolean;
		zoom: number;
		place: Place;
		width: number; // percent of the stage
		/** Playback position in seconds, for word-synced highlighting. */
		elapsed?: number;
		/** Lines before this index are faded out (blank-line cutoff). */
		cutoff?: number;
		karaoke?: boolean;
		lyricAnimation?: LyricAnimation;
	};
	let { lines, active, playing = false, showRoma, showTr, zoom, place, width, elapsed = 0, cutoff = -1, karaoke = true, lyricAnimation = 'bounce' }: Props = $props();

	const elapsedMs = $derived(elapsed * 1000);

	// ── How the motion works ────────────────────────────────────────────────
	// The browser lays the lines out in normal flow, so they can never overlap.
	// Every line sits at the same scroll offset `S`, written as a `translateY`.
	// Three kinds of movement get there:
	//
	// • stepping to the next line → each line springs to the new `S`, lines below
	//   start a beat later (the ripple). Only used for a step of one or two lines.
	// • everything else (seeking, browsing, letting go after browsing) → all lines
	//   snap to the new `S` at once and the whole `.lyric-region` is displaced back by the
	//   same amount, then one spring brings that displacement to 0. Since the lines
	//   never move relative to each other there is nothing to tear apart, however
	//   far or however often the target jumps. A new jump continues from where the
	//   block visibly is, and keeps its velocity.
	// • anything that changes the layout (zoom, romaji, window size, font load)
	//   → lines snap to the new offset in the same frame, so nothing ever chases
	//   a moving layout. Zoom is smoothed by scaling the whole block instead.
	// All springs use bounce 0 (critically damped): they cannot overshoot.
	//
	// The block rests on the bottom edge of the stage. Three lines show, the active one in the
	// middle, inside a feathered mask (--feather-* below); the rest are faded out. Browsing slides
	// lines through the mask.

	const SPRING = {
		follow: { type: 'spring', visualDuration: 0.55, bounce: 0 },
		browse: { type: 'spring', visualDuration: 0.3, bounce: 0 },
		seek: { type: 'spring', visualDuration: 0.65, bounce: 0 }
	} as const;
	const RIPPLE = 0.045; // seconds between neighbouring lines
	const RIPPLE_ROWS = 8; // the ripple stops growing after this many lines
	const ENTER = 56; // px the lines rise from on first show
	const ENTER_DELAY = 1.0; // wait for the song-info fade-out/swap/fade-in to finish
	const ENTER_EASE = [0.22, 1, 0.36, 1] as const; // smooth, gentle landing
	const ENTER_TIME = 1.8; // seconds
	const ENTER_STAGGER = 0.09; // seconds between lines
	const STEP_MAX = 2; // forward steps up to this many lines still get the ripple
	const REACH = 1.5; // a jump visibly travels at most this many window heights; further ones cross-fade

	const AROUND = 1; // lines kept visible before and after the active one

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
	// Scripts written without spaces have no word to keep whole: they may wrap.
	const LOOSE = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Thai}]/u;
	type Part = { text: string; t: number; k: number };
	// Timed chunks with no space between them (syllables) are one word.
	function joinWords(tokens: { text: string; word: boolean; t: number }[]): (Part[] | string)[] {
		const out: (Part[] | string)[] = [];
		tokens.forEach(({ text, word, t }, k) => {
			const last = out.at(-1);
			if (!word) out.push(text);
			else if (Array.isArray(last) && !LOOSE.test(text)) last.push({ text, t, k });
			else out.push([{ text, t, k }]);
		});
		return out;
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
	let region: HTMLElement; // .lyric-region: the lines themselves
	let ready = $state(false); // wait for the font, so the first layout is the real one
	let layoutTick = $state(0); // bumped whenever the stage or a line changes size
	let settled = $state(false);
	let manual = $state<number | null>(null);
	let timer: ReturnType<typeof setTimeout> | undefined;
	const current = $derived(active); // only changes when the line number does

	// Karaoke lights only what has been sung. Lines scroll in early (SCROLL_LEAD_MS), so the
	// line being sung can still be the one before the active line.
	const synced = $derived(karaoke && lines.some((line) => line.words?.length));
	const voice = $derived(elapsedMs < (lines[current]?.t ?? 0) ? current - 1 : current);

	// the line that was active just before, so its glow can finish instead of being cut
	let before = $state(-1);
	let trail = untrack(() => active);
	$effect.pre(() => {
		if (active === trail) return;
		before = trail;
		trail = active;
	});

	const rows = () => [...region.querySelectorAll<HTMLElement>('.line')];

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
	let lastPlace = untrack(() => place);
	let drawnAt = 0;

	// How far the whole block is still displaced from its resting place (px), and how
	// visible it is. Both are written straight to the region, never through the lines.
	const drift = motionValue(0);
	const fade = motionValue(1);
	let driftRun: AnimationPlaybackControls | undefined;
	let fadeRun: AnimationPlaybackControls | undefined;

	// When playback reaches an empty/end state, fade the lyric group away instead
	// of letting the final frame disappear abruptly. A new lyric payload restores it.
	$effect(() => {
		const hasLyrics = lines.length > 0;
		if (calm()) {
			fadeRun?.stop();
			fade.set(hasLyrics ? 1 : 0);
			return;
		}
		fadeRun?.stop();
		fadeRun = animate(fade, hasLyrics ? 1 : 0, {
			duration: 0.48,
			ease: 'easeInOut'
		});
	});

	onMount(() => {
		const stopDrift = drift.on('change', (v) => (region.style.translate = v ? `0 ${v}px` : ''));
		const stopFade = fade.on('change', (v) => (region.style.opacity = v >= 1 ? '' : String(v)));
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
	// Left and right rest on the bottom edge: the line after the active one sits at the bottom
	// of the page. The middle position centres the active line on the screen instead. The bottom
	// slot is reserved even after the last line, so the active line stays in the middle.
	// Browsing can bring any line into that middle slot.
	function layout(els: HTMLElement[], index: number, view: number, browsing: number | null) {
		const at = (i: number) => els[Math.min(Math.max(i, 0), els.length - 1)];
		const bottom = (i: number) => at(i).offsetTop + at(i).offsetHeight;
		const middle = (i: number) => at(i).offsetTop + at(i).offsetHeight / 2;
		// the bottom of the group when line `i` is in the middle of the three
		const slot = (i: number) => {
			const next = i + 1 < els.length ? at(i + 1) : null;
			if (next) return next.offsetTop + next.offsetHeight;
			return bottom(i) + (parseFloat(getComputedStyle(at(i)).marginBottom) || 0);
		};
		// room under the group, so descenders and the feather never reach the edge of the box
		const tail = (parseFloat(getComputedStyle(els[0]).fontSize) || 32) * 0.6;
		// before the first line, the first line waits at the focus
		const focus = Math.max(index, 0);
		const anchor = slot(focus) + tail;
		let follow = view - anchor;
		let ceil = view - tail - slot(0);
		let floor = view - tail - slot(els.length - 1);
		if (place === 'middle') {
			// centred on the screen
			const centre = window.innerHeight / 2 - stage.offsetTop;
			follow = centre - middle(focus);
			ceil = centre - middle(0);
			floor = centre - middle(els.length - 1);
		}
		const S = browsing === null ? follow : Math.min(ceil, Math.max(floor, browsing));
		return { S, anchor, follow, floor, ceil, tail };
	}

	// The mask: solid over the active line, softening across the previous and next
	// lines, and clear only beyond them. Measured from the resting layout, so browsing does not move it.
	function feather(tops: number[], heights: number[], index: number, follow: number, anchor: number, tail: number) {
		const i = Math.min(Math.max(index, 0), tops.length - 1);
		const top = tops[i] + follow;
		const end = top + heights[i];
		const above = i > 0 ? tops[i] - tops[i - 1] : heights[i];
		const last = Math.max(anchor - tail + follow, end);
		stage.style.setProperty('--feather-tail', `${tail}px`);
		stage.style.setProperty('--feather-a', `${top - above - tail}px`);
		stage.style.setProperty('--feather-b', `${top}px`);
		stage.style.setProperty('--feather-c', `${end}px`);
		stage.style.setProperty('--feather-d', `${last + tail}px`);
	}

	// Words never break. If one is wider than the column, its row is set smaller until it fits.
	function fit(els: HTMLElement[]) {
		const found: [HTMLElement, number][] = [];
		for (const row of els.flatMap((el) => [...el.querySelectorAll<HTMLElement>(':scope > p')])) {
			const now = Number(row.style.getPropertyValue('--fit') || 1);
			let widest = 0;
			for (const word of row.querySelectorAll<HTMLElement>(':scope > .joined, :scope > .word:not(.loose)')) {
				widest = Math.max(widest, word.offsetWidth);
			}
			const next = widest ? Math.min(1, (now * (row.clientWidth - 1)) / widest) : 1;
			if (Math.abs(next - now) > 0.01) found.push([row, next]);
		}
		// written after everything is read, so the page is laid out once
		for (const [row, next] of found) row.style.setProperty('--fit', String(next));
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

	function run(index: number, browsing: number | null) {
		const els = rows();
		const view = stage.clientHeight;
		if (!els.length || !view) return;

		fit(els);
		const { S, anchor, follow, tail } = layout(els, index, view, browsing);
		const focus = Math.max(index, 0);
		const shown = (i: number) => i >= focus - AROUND && i <= focus + AROUND;
		// read everything first, then write, so the browser lays out once
		const tops = els.map((el) => el.offsetTop);
		const heights = els.map((el) => el.offsetHeight);

		// for zoom to scale around: the screen's centre, or the bottom of the kept lines
		drawnAt = place === 'middle' ? window.innerHeight / 2 - stage.offsetTop : anchor - tail + follow;
		feather(tops, heights, index, follow, anchor, tail);
		const relaid = !same(tops, lastTops) || view !== lastView || place !== lastPlace;
		let regionTop = Infinity;
		let regionBottom = -Infinity;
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

		// on first show the lines arrive one after another, from the previous line down
		const entering = (i: number) => ENTER_DELAY + ENTER_STAGGER * Math.min(Math.max(i - focus + 1, 0), 3);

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
				glide(el, row, S + ENTER, S, { duration: ENTER_TIME, ease: ENTER_EASE }, entering(i));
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
			// a line that would hang over the edge of the box fades out whole, so none is ever cut
			const whole = tops[i] + S >= -4 && tops[i] + h + S <= view + 4;
			if (shown(i)) {
				const rest = tops[i] + follow;
				regionTop = Math.min(regionTop, rest);
				regionBottom = Math.max(regionBottom, rest + h);
			}
			const key = browsing !== null ? (near ? 'browsing' : 'hidden') : i === index ? 'active' : !shown(i) || !whole ? 'hidden' : near ? 'inactive' : 'far';
			if (row.look !== key) {
				const look = key === 'far' ? LOOK.inactive : LOOK[key];
				const blur = key === 'inactive' ? look.blur : 0;
				const instant = still || (!near && mode === 'enter');
				animate(
					el,
					{ opacity: look.opacity, filter: `blur(${blur}px) brightness(${look.brightness})` },
					instant ? { duration: 0 } : mode === 'enter' ? { duration: ENTER_TIME, delay: entering(i), ease: 'easeOut' } : { opacity: { duration: key === 'hidden' ? 0.35 : 0.6 }, filter: { duration: key === 'active' ? 0.25 : 0.6 } }
				);
				row.look = key;
			}
		}

		// where the lyrics rest, in the stage's coordinates: LyricControl uses it as the hover area
		region.dataset.top = String(Math.max(0, regionTop));
		region.dataset.bottom = String(Math.min(view, regionBottom));

		if (jump) {
			carry(from, mode === 'browse' ? SPRING.browse : mode === 'release' ? SPRING.follow : SPRING.seek);
			if (apart > view * REACH) dip();
		}

		entered = true;
		// the first mask is placed without a transition; later ones glide with the lines
		if (!settled) requestAnimationFrame(() => (settled = true));
		lastIndex = index;
		lastS = S;
		lastView = view;
		lastTops = tops;
		lastBrowsing = browsing !== null;
		lastPlace = place;
	}

	$effect(() => {
		// everything that can change where lines should be
		void layoutTick;
		void zoom;
		void showRoma;
		void showTr;
		void place;
		const index = active;
		const browsing = manual;
		if (!ready) return;
		untrack(() => run(index, browsing));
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
			region.style.scale = '';
			return;
		}
		// set directly: a CSS variable here would re-style every line on every step
		region.style.scale = String(1 + zoomX);
		zoomFrame = requestAnimationFrame(zoomStep);
	}
	onMount(() => () => cancelAnimationFrame(zoomFrame));

	let lastZoom = untrack(() => zoom);
	$effect(() => {
		const next = zoom;
		const ratio = lastZoom / next;
		lastZoom = next;
		if (ratio === 1 || !ready || calm()) return;
		region.style.transformOrigin = `${place === 'left' ? 'left' : place === 'right' ? 'right' : 'center'} ${drawnAt}px`;
		// the layout is already at its new size: scale the block back so it looks the same as a moment ago
		const scale = (1 + zoomX) * ratio;
		zoomX = scale - 1;
		zoomV *= ratio;
		region.style.scale = String(scale);
		if (!zoomFrame) {
			zoomAt = performance.now();
			zoomFrame = requestAnimationFrame(zoomStep);
		}
	});

	// ── words ───────────────────────────────────────────────────────────────
	// Word bounce and glow, started each time a line becomes active. A wave is fitted to the time
	// its line has before the next one takes over (wave-plan.ts): squeezed when that is short,
	// skipped when there is no room for it to read, so it never has to be cut off half way.
	// Whatever is still moving when the next line takes over (a seek, say) is eased back to rest
	// rather than sped up or snapped, which would show as a jiggle.
	type Wave = { go: AnimationPlaybackControls; at: number; el: HTMLElement; glow: boolean }; // `at`: when it starts, in ms
	const waves = new Map<HTMLElement, Wave[]>();
	const SETTLE = 0.18; // seconds a leftover wave takes to come to rest

	function settle(row: HTMLElement) {
		const list = waves.get(row);
		if (!list) return;
		waves.delete(row);
		const now = performance.now();
		// read every pose first, then write, so the page is styled once
		const poses = list.map(({ el, glow, at }) => (now < at ? null : getComputedStyle(el)[glow ? 'opacity' : 'transform']));
		list.forEach(({ go, el, glow }, n) => {
			go.cancel();
			const from = poses[n];
			if (from === null) return; // not started yet: still at rest, nothing to undo
			const to = glow ? { opacity: '0' } : { transform: 'translateY(0px)' };
			if (glow ? Number(from) < 0.01 : from === 'none') return;
			// plain WAAPI: it blends a mid-wave matrix into rest, and leaves no inline style behind
			el.animate([glow ? { opacity: from } : { transform: from }, to], { duration: SETTLE * 1000, easing: 'ease-out' });
		});
	}

	// every style starts and ends at rest. `k` (0..1) shrinks how far a squeezed wave reaches.
	const rise = (em: number) => (k: number) => ['translateY(0em)', `translateY(${-em * k}em)`, 'translateY(0em)'];
	const SOFT = { duration: 2, times: [0, 0.5, 1], ease: 'easeInOut' as const };
	const WAVES = {
		bounce: { frames: rise(0.4), duration: 1.2, times: [0, 0.35, 1], ease: [[0.3, 0.5, 0.3, 1], [0.4, 0, 0.15, 1]] as [number, number, number, number][] },
		float: { ...SOFT, frames: rise(0.12) },
		swell: { ...SOFT, frames: (k: number) => ['scale(1)', `scale(${1 + 0.06 * k})`, 'scale(1)'] },
		glow: { ...SOFT, frames: (_k: number) => ['translateY(0em)', 'translateY(0em)', 'translateY(0em)'] }
	};
	// When the clock is corrected the active line can step back a line and forward again. That is
	// the same line coming back, not a new one: it must not bounce a second time.
	const played = new WeakMap<HTMLElement, { at: number; kind: LyricAnimation }>();
	const REPLAY_MS = 2500;
	$effect(() => {
		const { frames, duration, times, ease } = WAVES[lyricAnimation];
		const row = rows()[current];
		if (!row || calm()) return;
		[...waves.keys()].forEach(settle); // the previous line's, and this one's if it is activated again within its own wave
		const again = played.get(row);
		if (again && again.kind === lyricAnimation && performance.now() - again.at < REPLAY_MS) return;

		const els = [...row.querySelectorAll<HTMLElement>('.word:not(.note)')];
		if (!els.length) return;
		// how long the wave needs at normal speed, against what the line has left before the next takes over
		const last = Math.max(...els.map((word) => Number(word.dataset.delay)));
		const glows = els.some((word) => word.querySelector('.glow'));
		const full = last + (duration + (glows ? 0.2 : 0)) * 1000;
		const room = untrack(() => {
			const next = lines[current + 1];
			// paused or on the last line, the line stays up as long as it takes
			return playing && next ? next.t - (elapsedMs + SCROLL_LEAD_MS) : Infinity;
		});
		const scale = waveScale(full, room);
		if (!scale) return;
		const pose = frames(waveReach(scale));

		const start = performance.now();
		played.set(row, { at: start, kind: lyricAnimation });
		const running = els.flatMap((word) => {
			const delay = (Number(word.dataset.delay) / 1000) * scale;
			const glow = word.querySelector<HTMLElement>('.glow');
			const at = start + delay * 1000;
			// a transform string (not `y`) keeps this independent of anything else moving the word
			const bounce = animate(word, { transform: pose }, { duration: duration * scale, delay, times, ease });
			if (!glow) return [{ go: bounce, at, el: word, glow: false }];
			return [
				{ go: bounce, at, el: word, glow: false },
				{ go: animate(glow, { opacity: [0, 1, 0] }, { duration: (duration + 0.2) * scale, delay, times, ease: 'easeInOut' }), at, el: glow, glow: true }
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
		const { follow, floor, ceil } = layout(els, active, stage.clientHeight, null);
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
		if (!e.isPrimary || e.button !== 0) return;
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
	{#each list as word, w (w)}<span class="word" class:note={isNote(word.text)} class:loose={LOOSE.test(word.text)} data-delay={delay(w, list.length, start)}>{word.text}{#if on}<span class="glow" aria-hidden="true">{word.text}</span>{/if}</span>{word.space ? ' ' : ''}{/each}
{/snippet}

{#snippet chunk(part: Part, i: number, lit: boolean, count: number, romanized: boolean)}<span class="word" class:unsung={i === voice && elapsedMs < part.t} class:note={isNote(part.text)} class:loose={LOOSE.test(part.text)} data-delay={delay(part.k, count, romanized ? 80 + ROW : 80)}>{part.text}{#if lit}<span class="glow" aria-hidden="true">{part.text}</span>{/if}</span>{/snippet}

<svelte:window onpointermove={pointermove} onpointerup={pointerend} onpointercancel={pointerend} />

<main
	class="lyric-container"
	bind:this={stage}
	class:settled
	style:width={`${width}%`}
	onpointerdown={pointerdown}
>
	<div class="lyric-region" bind:this={region}>
				{#each lines as line, i (i)}
					{@const lit = i === current || i === before}
					{@const text = line.text?.trim() ? line.text : (line.words?.map((w) => w.text).join('') ?? '')}
					{@const rest = isNote(text)}
					{@const romanized = !rest && showRoma && !!line.roma}
					<div class="line" class:unlit={synced && i !== voice} class:romanized class:past-blank={manual === null && i < cutoff}>
							{#if romanized}
								<p class="sub roma" in:reveal={{ open: true }} out:reveal={{ open: false }}>{@render boxes(line.roma ?? '', 80, lit)}</p>
							{/if}
							<p class="text">
								{#if rest}
									<span class="word note" data-delay={delay(0, 1)} role="img" aria-label="Instrumental">♪</span>
								{:else if karaoke && line.words?.length}
									{@const timed = timedTokens(line.words)}
									{#each joinWords(timed) as group, g (g)}{#if typeof group === 'string'}{group}{:else if group.length > 1}<span class="joined">{#each group as part (part.k)}{@render chunk(part, i, lit, timed.length, romanized)}{/each}</span>{:else}{@render chunk(group[0], i, lit, timed.length, romanized)}{/if}{/each}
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
