<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import { fade } from 'svelte/transition';
	import { asset } from '$app/paths';
	import { server } from './connection.svelte.ts';
	import type { Place } from '#lyrics/types';

	/** `away`: the lyric controls are taking this spot, so step aside. */
	let { place, away = false, songId, ready = $bindable(false) }: { place: Place; away?: boolean; songId: number; ready?: boolean } = $props();

	let failed = $state('');
	// deriveds, so the frequent playback updates don't restart anything
	const title = $derived(server.song?.title ?? '');
	const artist = $derived(server.song?.artist ?? '');
	const album = $derived(server.song?.album ?? '');
	const cover = $derived(server.coverSrc);

	// A song change slides the card down, swaps the metadata, then slides the
	// new one up: the previous title is never visible next to the new song.
	type Metadata = { title: string; artist: string; album: string };
	let shown = $state.raw<Metadata>({ title: '', artist: '', album: '' });
	let transition = $state<'idle' | 'out' | 'in'>('idle');
	let initialized = false;
	let pending: Metadata | null = null;
	const OUT_MS = 200;
	const IN_MS = 260;
	const latest = (): Metadata => ({ title, artist, album });

	// A partial payload (a title that arrives a message late, say) must never blank the
	// card: a field only replaces what is on screen once it actually has a value.
	function commit(next: Metadata) {
		const merged = {
			title: next.title || shown.title,
			artist: next.artist || shown.artist,
			album: next.album || shown.album
		};
		if (merged.title !== shown.title || merged.artist !== shown.artist || merged.album !== shown.album) shown = merged;
	}

	// The album cover is swapped only once the picture has loaded, so the box never goes
	// empty between songs; the old and new pictures cross-fade instead. Until a cover has
	// loaded the slot shows a spinner, never the browser's broken-image glyph; if it takes
	// too long the app icon stands in.
	const COVER_TIMEOUT_MS = 5000;
	let displayCover = $state('');
	let coverLoading = $state(false);
	let coverTimeout: ReturnType<typeof setTimeout> | undefined;
	let wantedCover = '';
	$effect(() => {
		const next = cover;
		untrack(() => {
			if (next === wantedCover) return;
			wantedCover = next;
			clearTimeout(coverTimeout);
			if (!next) {
				displayCover = '';
				coverLoading = false;
				return;
			}
			coverLoading = true;
			const image = new Image();
			image.onload = () => {
				clearTimeout(coverTimeout);
				if (wantedCover !== next) return;
				displayCover = next;
				coverLoading = false;
			};
			image.onerror = () => {
				clearTimeout(coverTimeout);
				if (wantedCover !== next) return;
				failed = next;
				displayCover = '';
				coverLoading = false;
			};
			// Never wait forever: the placeholder shows after this (a late load
			// still swaps the real cover in).
			coverTimeout = setTimeout(() => {
				if (wantedCover === next) coverLoading = false;
			}, COVER_TIMEOUT_MS);
			image.src = next;
		});
	});

	// Transient notice: shown while the lyrics are on their way (a new song, or the next
	// candidate), then gone again on its own. A short delay keeps an instant answer from
	// flashing it, and a minimum on screen keeps a near-instant one from blinking.
	let loaderTitle = $state('Loading lyrics');
	let loaderSub = $state('');
	let loaderOn = $state(false);
	let showTimer: ReturnType<typeof setTimeout> | undefined;
	let hideTimer: ReturnType<typeof setTimeout> | undefined;
	let waitingSince = 0;
	let shownAt = 0;
	let lastKind: 'loading' | 'candidate' = 'loading';
	let noticeTitle = 'Loading lyrics';
	let noticeSub = '';
	const SHOW_AFTER = 180; // ms of waiting before the loader appears
	const MIN_SHOWN = 450; // ms it stays once it has appeared
	onDestroy(() => {
		clearTimeout(showTimer);
		clearTimeout(hideTimer);
		clearTimeout(coverTimeout);
	});
	$effect(() => {
		const info = server.fetchInfo;
		const candidate = info.candidatePending;
		const waiting = candidate || server.lyricsState === 'loading';
		noticeTitle = candidate ? 'Changing lyrics' : 'Loading lyrics';
		noticeSub =
			candidate && info.totalCandidates != null
				? info.totalCandidates <= 1
					? 'No other lyrics found'
					: `${(((info.candidateOffset ?? -1) + 1) % info.totalCandidates) + 1}/${info.totalCandidates}`
				: '';
		if (!waiting) {
			if (!waitingSince) return;
			waitingSince = 0;
			clearTimeout(showTimer);
			clearTimeout(hideTimer);
			// only one version: say so, even when the answer came too fast to show a loader
			if (lastKind === 'candidate' && info.state !== 'failed' && info.totalCandidates != null && info.totalCandidates <= 1) {
				loaderTitle = 'Changing lyrics';
				loaderSub = 'No other lyrics found';
				loaderOn = true;
				hideTimer = setTimeout(() => (loaderOn = false), 1400);
			} else if (loaderOn) {
				hideTimer = setTimeout(() => (loaderOn = false), Math.max(0, MIN_SHOWN - (performance.now() - shownAt)));
			}
			return;
		}
		if (waitingSince) return; // already waiting: the text is read when it shows
		waitingSince = performance.now();
		lastKind = candidate ? 'candidate' : 'loading';
		clearTimeout(hideTimer);
		clearTimeout(showTimer);
		showTimer = setTimeout(() => {
			if (!waitingSince) return;
			loaderTitle = noticeTitle;
			loaderSub = noticeSub;
			loaderOn = true;
			shownAt = performance.now();
		}, SHOW_AFTER);
	});
	// A new song slides the old card down, swaps the metadata while it is out
	// of sight, then slides the new one up. `ready` turns true once the new
	// text is laid out, so the lyrics draw against the real layout.
	$effect(() => {
		songId; // Re-run only when the server identifies a different song.
		ready = false;
		if (!initialized) {
			initialized = true;
			shown = untrack(latest);
			const frame = requestAnimationFrame(() => { ready = true; });
			return () => cancelAnimationFrame(frame);
		}

		transition = 'out';
		let frame: number | undefined;
		let finishTimer: ReturnType<typeof setTimeout> | undefined;
		const swapTimer = setTimeout(() => {
			commit(latest()); // read at swap time, not when the song changed
			pending = null; // anything queued before this swap is in it already
			transition = 'in';
			frame = requestAnimationFrame(() => { ready = true; });
			finishTimer = setTimeout(() => { transition = 'idle'; }, IN_MS);
		}, OUT_MS);

		return () => {
			clearTimeout(swapTimer);
			clearTimeout(finishTimer);
			if (frame !== undefined) cancelAnimationFrame(frame);
		};
	});

	// Metadata that lands mid-transition waits for it to finish instead of
	// popping in half way through. With nothing on screen yet there is nothing
	// to pop, so it shows right away.
	$effect(() => {
		const next = latest();
		untrack(() => {
			if (transition === 'idle' || !shown.title) commit(next);
			else pending = next;
		});
	});
	$effect(() => {
		if (transition !== 'idle' || !pending) return;
		const next = pending;
		pending = null;
		untrack(() => commit(next));
	});

	// pictures cross-fade instead of popping; less motion skips the fade (transitions run client-side only)
	function coverFade(node: Element) {
		if (matchMedia('(prefers-reduced-motion: reduce)').matches) return { duration: 0 };
		return fade(node, { duration: 260 });
	}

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

<div class="song-info" data-pos={place} data-away={away} data-song-transition={transition} data-loading={loaderOn} aria-hidden={away && !loaderOn}>
	{#if shown.title}
		<div class="card">
			<div class="album-cover">
				{#if displayCover && displayCover !== failed}
					<!-- the next picture is already loaded when it gets here, so the two can cross-fade -->
					{#key displayCover}
						{@const src = displayCover}
						<img
							src={src}
							alt=""
							in:coverFade
							out:coverFade
							onload={(event) => ((event.currentTarget as HTMLElement).style.visibility = 'visible')}
							onerror={() => {
								failed = src;
								server.log('cover failed to load');
							}}
						/>
					{/key}
				{:else if coverLoading}
					<span class="cover-spinner" aria-hidden="true"></span>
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
	{/if}
	<div class="lyrics-loader" data-visible={loaderOn} aria-hidden={!loaderOn}>
		<div class="loader-card">
			<div class="loader-cover" aria-hidden="true"></div>
			<div class="song-text">
				<p class="title">{loaderTitle}</p>
				{#if loaderSub}
					<p class="artist">{loaderSub}</p>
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
	/* The loader takes the card's spot, so the card steps aside while it shows. */
	.song-info[data-loading='true'] .card {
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
		/* a late or failed fetch must never paint a half-loaded image or the
		   browser's broken-image glyph: only show it once it really loaded */
		visibility: hidden;
	}
	.cover-spinner {
		width: calc(var(--dock-h) * 0.55);
		height: calc(var(--dock-h) * 0.55);
		border-radius: 50%;
		border: 1.5px solid color-mix(in srgb, var(--ink) 22%, transparent);
		border-top-color: var(--ink);
		animation: spin 0.9s linear infinite;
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
	/* the album-cover slot becomes a minimal circular spinner */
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
		.loader-cover,
		.cover-spinner {
			animation: none;
		}
	}
</style>
