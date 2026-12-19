<script lang="ts">
	import { onDestroy, tick, untrack } from 'svelte';
	import { asset } from '$app/paths';
	import { server } from './connection.svelte.ts';
	import type { Place } from '#lyrics/types';

	/**
	 * `away`: the lyric controls are taking this spot, so step aside.
	 * `readyFor`: the id of the song whose text is laid out on screen. The page compares it with
	 * the current song id, so "ready" can never be stale for a song that just started.
	 */
	let {
		place,
		away = false,
		songId,
		readyFor = $bindable(-1)
	}: { place: Place; away?: boolean; songId: number; readyFor?: number } = $props();

	// ---------------------------------------------------------------------
	// One card, one source of truth.
	//
	// `snapshot()` is what the server says is playing right now; `shown` is what the card
	// displays. They only ever meet inside `run()`, which is the single place that changes the
	// card: slide down, swap everything at once while it is invisible, slide up. Text and cover
	// travel together as one unit, so a half-updated card (new title, old artist or old cover)
	// can never be on screen, and nothing ever changes while the card is visible.
	// ---------------------------------------------------------------------
	type Card = { songId: number; title: string; artist: string; album: string; cover: string };
	const snapshot = (): Card => ({
		songId,
		title: server.song?.title ?? '',
		artist: server.song?.artist ?? '',
		album: server.song?.album ?? '',
		cover: server.coverSrc
	});
	const keyOf = (card: Card) => JSON.stringify([card.songId, card.title, card.artist, card.album, card.cover]);
	// a derived string: it only changes when the card's content really does, not on playback ticks
	const targetKey = $derived(keyOf(snapshot()));

	let shown = $state.raw<Card>({ songId: -1, title: '', artist: '', album: '', cover: '' });
	let shownKey = '';
	let phase = $state<'idle' | 'out' | 'in'>('idle');
	let cardEl = $state<HTMLElement>();
	let running = false;
	let destroyed = false;

	const COVER_WAIT_MS = 1200; // the card waits this long for a slow cover, then shows the app icon
	const SAFETY_MS = 600; // never let a stuck animation freeze the card

	const wait = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));
	// requestAnimationFrame never fires in a hidden tab, so it must not be able to stall the card
	const nextFrame = () =>
		Promise.race([new Promise<void>((resolve) => requestAnimationFrame(() => resolve())), wait(50)]);

	/** Resolves when the card's CSS transition has really finished: the CSS stays the only place that knows the timings. */
	async function transitionDone() {
		await tick(); // the new data attribute is in the DOM
		const animations = cardEl?.getAnimations() ?? []; // also flushes pending style, so the transition is listed
		await Promise.race([Promise.all(animations.map((a) => a.finished.catch(() => {}))), wait(SAFETY_MS)]);
	}

	// Cover pictures are decoded before the card swaps, so the slide-up never reveals an empty box.
	// Remembered per URL: a repeated request for the same picture shares one load.
	const covers = new Map<string, Promise<boolean>>();
	function loadCover(src: string): Promise<boolean> {
		if (!src) return Promise.resolve(false);
		let loading = covers.get(src);
		if (!loading) {
			const image = new Image();
			image.src = src;
			loading = image.decode().then(
				() => true,
				() => false
			);
			covers.set(src, loading);
			if (covers.size > 8) covers.delete(covers.keys().next().value!);
		}
		return loading;
	}

	async function run() {
		if (running) return; // the loop below picks up whatever changed in the meantime
		running = true;
		try {
			while (!destroyed && targetKey !== shownKey) {
				// 1. slide out (nothing to wait for if the card is empty); the cover loads meanwhile
				loadCover(snapshot().cover);
				phase = 'out';
				await transitionDone();

				// 2. swap, hidden. Read at swap time, so the freshest data wins.
				const next = snapshot();
				const coverOk = await Promise.race([loadCover(next.cover), wait(COVER_WAIT_MS).then(() => false)]);
				shown = { ...next, cover: coverOk ? next.cover : '' };
				shownKey = keyOf(next);
				if (!coverOk && next.cover) {
					// a late cover still replaces the icon, in place
					void loadCover(next.cover).then((late) => {
						if (late && shownKey === keyOf(next)) shown = { ...shown, cover: next.cover };
					});
				}
				await tick();
				await nextFrame(); // lay out (and measure the marquee) while still invisible

				// 3. slide up
				phase = 'in';
				readyFor = next.songId;
				await transitionDone();
				phase = 'idle';
			}
		} finally {
			running = false;
		}
	}

	$effect(() => {
		targetKey; // the only trigger: any change to what the server says is playing
		untrack(() => void run());
	});

	onDestroy(() => {
		destroyed = true;
	});

	// Lyric-change indicator: the circle and a short label while another lyric
	// version is fetched. Plain loading (a new song, the lyrics cache) stays
	// silent: the lyrics simply appear when they arrive.
	const MIN_SHOWN = 450; // ms the indicator stays once it has appeared
	let changeTitle = $state('Changing lyrics');
	let changeSub = $state('');
	let changeOn = $state(false);
	let changeShownAt = 0;
	let hideTimer: ReturnType<typeof setTimeout> | undefined;
	onDestroy(() => clearTimeout(hideTimer));
	$effect(() => {
		const info = server.fetchInfo;
		if (info.candidatePending) {
			clearTimeout(hideTimer);
			changeTitle = 'Changing lyrics';
			changeSub =
				info.totalCandidates != null && info.totalCandidates > 1
					? `${(((info.candidateOffset ?? -1) + 1) % info.totalCandidates) + 1}/${info.totalCandidates}`
					: '';
			if (!changeOn) changeShownAt = performance.now();
			changeOn = true;
			return;
		}
		if (!changeOn) return;
		// The request finished. With a single version there was nothing to
		// switch to: say so, briefly, instead of flashing an empty circle.
		const noOther =
			info.state !== 'failed' && info.totalCandidates != null && info.totalCandidates <= 1;
		if (noOther) changeSub = 'No other lyrics found';
		clearTimeout(hideTimer);
		hideTimer = setTimeout(
			() => (changeOn = false),
			noOther ? 1400 : Math.max(0, MIN_SHOWN - (performance.now() - changeShownAt))
		);
	});
	// scrolls the text back and forth, only when it doesn't fit on its one line
	function marquee(node: HTMLElement) {
		const run = node.firstElementChild as HTMLElement;
		let move: Animation | undefined;
		const observer = new ResizeObserver(() => {
			move?.cancel();
			const extra = run.offsetWidth - node.clientWidth;
			if (extra <= 1 || matchMedia('(prefers-reduced-motion: reduce)').matches) return;
			const end = `translateX(${-extra}px)`;
			move = run.animate(
				[{ transform: 'none' }, { transform: 'none', offset: 0.15 }, { transform: end, offset: 0.85 }, { transform: end }],
				{ duration: Math.max(5000, extra * 45), iterations: Infinity, direction: 'alternate' }
			);
		});
		observer.observe(node);
		observer.observe(run);
		return {
			destroy() {
				observer.disconnect();
				move?.cancel();
			}
		};
	}
</script>

<div class="song-info" data-pos={place} data-away={away} data-song-transition={phase} data-changing={changeOn} aria-hidden={away && !changeOn}>
	<div class="card" bind:this={cardEl} data-empty={!shown.title}>
		<div class="album-cover">
			{#if shown.cover}
				<img
					src={shown.cover}
					alt=""
					onerror={() => {
						shown = { ...shown, cover: '' };
						server.log('cover failed to load');
					}}
				/>
			{:else}
				<span
					class="cover-placeholder"
					style:background-image={`url(${asset('icon.png')})`}
					aria-hidden="true"
				></span>
			{/if}
		</div>
		<div class="song-text">
			<p class="title" use:marquee><span class="run"><span class="word">{shown.title}</span></span></p>
			{#if shown.artist || shown.album}
				<p class="artist" use:marquee><span class="run"><span class="word">{shown.artist}{#if shown.artist && shown.album}<span class="sep">—</span>{/if}{shown.album}</span></span></p>
			{/if}
		</div>
	</div>
	<!-- Lyric-change indicator only: no loader for plain fetching or cache reads. -->
	<div class="lyrics-loader" data-visible={changeOn} aria-hidden={!changeOn}>
		<div class="loader-card">
			<div class="loader-cover" aria-hidden="true"></div>
			<div class="song-text">
				<p class="title">{changeTitle}</p>
				{#if changeSub}
					<p class="artist">{changeSub}</p>
				{/if}
			</div>
		</div>
	</div>
</div>

<style>
	/* the old and new song share one grid cell while they cross-fade */
	.song-info {
		font-family: var(--lyric-font, 'Inter Tight Variable'), sans-serif;
		flex: none;
		position: relative;
		display: grid;
		grid-template: 100% / minmax(0, 1fr);
		width: 100%;
		font-weight: 700;
		line-height: 1.3;
		/* Song changes fade the card, not the whole dock, so the lyrics loader can show through. */
		opacity: 1;
		transition: opacity 0.5s ease, transform 0.16s ease, visibility 0s;
	}
	.card {
		grid-area: 1 / 1;
		display: flex;
		justify-content: center;
		align-items: center;
		gap: clamp(16px, 0.833vw, 21px);
		min-width: 0;
		transition: opacity 0.22s ease-out, transform 0.22s ease-out;
	}
	/* Song change: the old card slides down out of sight, the new one slides
	   up into place. The metadata is swapped at the bottom, so the two titles
	   are never on screen together. */
	.song-info[data-song-transition='out'] .card {
		opacity: 0;
		transform: translateY(10px);
		transition-duration: 0.2s;
	}
	.song-info[data-song-transition='in'] .card {
		opacity: 1;
		transform: translateY(0);
		transition-duration: 0.26s;
	}
	/* Nothing to show yet: parked at the slide-out position, so the first card slides up too. */
	.song-info .card[data-empty='true'] {
		opacity: 0;
		transform: translateY(10px);
	}
	/* The lyric-change circle takes the card's spot, so the card steps aside
	   while it shows. */
	.song-info[data-changing='true'] .card {
		opacity: 0;
		transform: translateY(-8px);
	}
	/* The control bar takes this spot: only the card steps aside. The loader is
	   transient status and must stay visible while a lyric change is running. */
	.song-info[data-away='true'] .card {
		opacity: 0;
		transform: translateY(-8px);
		visibility: hidden;
		pointer-events: none;
		transition: opacity 0.16s ease, transform 0.16s ease, visibility 0s 0.16s;
	}
	@media (prefers-reduced-motion: reduce) {
		.song-info,
		.song-info[data-away='true'] .card,
		.song-info[data-song-transition='out'] .card,
		.song-info[data-song-transition='in'] .card {
			transition: none;
		}
	}
	.song-info[data-pos='left'] {
		margin-left: 0;
	}
	.song-info[data-pos='left'] .card {
		justify-content: flex-start;
	}
	.song-info[data-pos='right'] {
		margin-right: 0;
		text-align: right;
	}
	.song-info[data-pos='right'] .card {
		flex-direction: row-reverse;
		justify-content: flex-start;
	}
	.album-cover {
		position: relative;
		flex: none;
		display: grid;
		place-items: center;
		width: var(--dock-h);
		height: var(--dock-h);
		font-size: clamp(8px, 0.5vw, 12px);
		overflow: hidden;
		border-radius: clamp(3px, 0.156vw, 4px);
		background: var(--text-bg);
	}
	img {
		position: absolute;
		inset: 0;
		width: 100%;
		height: 100%;
		object-fit: cover;
	}
	/* the app icon stands in for a cover that is missing or took too long; a
	   background image never paints a broken-image glyph if the asset is gone */
	.cover-placeholder {
		width: 68%;
		height: 68%;
		background-position: center;
		background-repeat: no-repeat;
		background-size: contain;
	}
	.song-text {
		min-width: 0;
	}
	.title {
		font-size: clamp(12px, 0.625vw, 15px);
		font-weight: 900;
		line-height: 1.3;
	}
	.artist {
		font-size: clamp(10px, 0.521vw, 12px);
		font-weight: 600;
		margin-top: 1px;
	}
	.sep {
		display: inline-block;
		margin: 0 0.6em;
	}
	/* Centre layout: title and artist sit side by side, much larger. */
	.song-info[data-pos='middle'] .song-text {
		display: flex;
		flex-direction: row;
		align-items: center;
		gap: clamp(6px, 0.417vw, 12px);
	}
	.song-info[data-pos='middle'] .title,
	.song-info[data-pos='middle'] .artist {
		font-size: clamp(13.75px, 0.911vw, 30px);
		white-space: nowrap;
		margin-top: 0;
	}
	.title,
	.artist {
		min-width: 0;
		overflow: hidden;
		white-space: nowrap;
	}
	.run {
		display: inline-block;
	}
	/* Loader: the same cell, size and place as the song info, fading like the lyric controls. */
	.lyrics-loader {
		grid-area: 1 / 1;
		align-self: center;
		display: flex;
		align-items: center;
		justify-content: center;
		width: 100%;
		height: 100%;
		font-size: clamp(10px, 0.521vw, 12px);
		font-weight: 600;
		line-height: 1.3;
		white-space: nowrap;
		pointer-events: none;
		opacity: 0;
		transform: translateY(10px);
		visibility: hidden;
		transition: opacity 0.22s ease-out, transform 0.22s ease-out, visibility 0s 0.22s;
	}
	.lyrics-loader[data-visible='true'] {
		opacity: 1;
		transform: translateY(0);
		visibility: visible;
		transition: opacity 0.22s ease-out, transform 0.22s ease-out, visibility 0s;
	}
	.song-info[data-pos='left'] .lyrics-loader {
		justify-content: flex-start;
	}
	.song-info[data-pos='right'] .lyrics-loader {
		justify-content: flex-end;
	}
	.loader-card {
		display: flex;
		align-items: center;
		justify-content: center;
		gap: clamp(16px, 0.833vw, 21px);
		min-width: 0;
	}
	.song-info[data-pos='left'] .loader-card {
		justify-content: flex-start;
	}
	.song-info[data-pos='right'] .loader-card {
		flex-direction: row-reverse;
		justify-content: flex-start;
	}
	/* the lyric-change indicator: a minimal circular spinner */
	.loader-cover {
		flex: none;
		width: var(--dock-h);
		height: var(--dock-h);
		border-radius: 50%;
		border: 1.5px solid color-mix(in srgb, var(--ink) 22%, transparent);
		border-top-color: var(--ink);
		animation: spin 0.9s linear infinite;
	}
	@keyframes spin {
		to {
			transform: rotate(360deg);
		}
	}
	@media (prefers-reduced-motion: reduce) {
		.card,
		.lyrics-loader,
		.lyrics-loader[data-visible='true'] {
			transition: none;
		}
		.loader-cover {
			animation: none;
		}
	}
</style>
