<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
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

	// A song change uses a one-second fade: 500ms out, swap metadata,
	// then 500ms back in. The old metadata stays mounted during the fade-out.
	let shown = $state.raw({ title: '', artist: '', album: '', cover: '' });
	let transition = $state<'idle' | 'out' | 'in'>('idle');
	let initialized = false;
	const latest = () => ({ title, artist, album, cover });

	// Transient notice: only for finding another lyric candidate, never for plain loading.
	let loaderSub = $state('');
	let loaderOn = $state(false);
	let loaderTimer: ReturnType<typeof setTimeout> | undefined;
	let pendingSince = 0;
	function showNotice(subtitle: string) {
		loaderSub = subtitle;
		loaderOn = true;
		clearTimeout(loaderTimer);
	}
	function hideNoticeSoon(delay = 700) {
		clearTimeout(loaderTimer);
		loaderTimer = setTimeout(() => (loaderOn = false), delay);
	}
	onDestroy(() => clearTimeout(loaderTimer));
	$effect(() => {
		const info = server.fetchInfo;
		if (info.candidatePending) {
			if (pendingSince) return;
			pendingSince = performance.now();
			const target =
				info.totalCandidates != null
					? (((info.candidateOffset ?? -1) + 1) % info.totalCandidates) + 1
					: null;
			showNotice(target != null ? `${target}/${info.totalCandidates}` : '');
			hideNoticeSoon(3000); // never linger if the request hangs
		} else if (pendingSince) {
			// keep it up for a moment even when the answer was instant
			const left = Math.max(0, 700 - (performance.now() - pendingSince));
			pendingSince = 0;
			hideNoticeSoon(left);
		}
	});
	$effect(() => {
		songId; // Re-run only when the server identifies a different song.
		ready = false;
		if (!initialized) {
			initialized = true;
			shown = untrack(latest);
			const frame = requestAnimationFrame(() => { ready = true; });
			return () => cancelAnimationFrame(frame);
		}

		failed = '';
		transition = 'out';
		let finishTimer: ReturnType<typeof setTimeout>;
		const swapTimer = setTimeout(() => {
			shown = latest(); // read at swap time, not when the song changed
			transition = 'in';
			finishTimer = setTimeout(() => { transition = 'idle'; ready = true; }, 500);
		}, 500);

		return () => {
			clearTimeout(swapTimer);
			clearTimeout(finishTimer);
		};
	});

	// The cover (or title) can arrive or be corrected after the song ID changed.
	$effect(() => {
		const next = latest();
		untrack(() => {
			if (transition !== 'out') shown = next;
		});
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

<div class="song-info" data-pos={place} data-away={away} data-song-transition={transition} data-loading={loaderOn} aria-hidden={away}>
	{#if shown.title}
		<div class="card">
			<div class="album-cover">
				{#if shown.cover && shown.cover !== failed}
					<!-- a new element per cover, so the old picture never lingers while the next loads -->
					{#key shown.cover}
					<img
						src={shown.cover}
						alt=""
						onerror={() => {
							failed = shown.cover;
							server.log('cover failed to load');
						}}
					/>
					{/key}
				{:else}
					<span aria-hidden="true">♪</span>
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
			<div class="loader-cover" aria-hidden="true">
				{#if shown.cover && shown.cover !== failed}
					<img src={shown.cover} alt="" />
				{/if}
			</div>
			<div class="song-text">
				<p class="title">Changing lyrics</p>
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
		/* Song changes fade out, swap metadata, then fade back in. */
		opacity: 1;
		transition: opacity 0.5s ease, transform 0.16s ease, visibility 0s;
	}
	.song-info[data-song-transition='out'] {
		opacity: 0;
	}
	.song-info[data-song-transition='in'] {
		opacity: 1;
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
	/* The loader takes the card's spot, so the card steps aside while it shows. */
	.song-info[data-loading='true'] .card {
		opacity: 0;
		transform: translateY(-8px);
	}
	.song-info[data-away='true'] {
		opacity: 0;
		transform: translateY(-8px);
		visibility: hidden;
		pointer-events: none;
		transition: opacity 0.16s ease, transform 0.16s ease, visibility 0s 0.16s;
	}
	@media (prefers-reduced-motion: reduce) {
		.song-info,
		.song-info[data-away='true'],
		.song-info[data-song-transition='out'],
		.song-info[data-song-transition='in'] {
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
		width: 100%;
		height: 100%;
		object-fit: cover;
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
	/* the album-cover slot becomes a minimal circular loading ring */
	.loader-cover {
		position: relative;
		flex: none;
		width: var(--dock-h);
		height: var(--dock-h);
		border-radius: 50%;
		overflow: hidden;
	}
	.loader-cover img {
		width: 100%;
		height: 100%;
		object-fit: cover;
		border-radius: 50%;
		opacity: 0.45;
	}
	.loader-cover::after {
		content: '';
		position: absolute;
		inset: 0;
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
