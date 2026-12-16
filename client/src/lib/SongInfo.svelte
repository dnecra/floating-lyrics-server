<script lang="ts">
	import { untrack } from 'svelte';
	import { server } from './connection.svelte.ts';
	import type { Place } from '#lyrics/types';

	/** `away`: the lyric controls are taking this spot, so step aside. */
	let { place, away = false, songId, ready = $bindable(false) }: { place: Place; away?: boolean; songId: number; ready?: boolean } = $props();

	let failed = $state('');
	// deriveds, so the frequent playback updates don't restart anything
	const title = $derived(server.song?.title ?? '');
	const artist = $derived(server.song?.artist ?? '');
	const cover = $derived(server.coverSrc);

	// A song change uses a one-second fade: 500ms out, swap metadata,
	// then 500ms back in. The old metadata stays mounted during the fade-out.
	let shown = $state.raw({ title: '', artist: '', cover: '' });
	let transition = $state<'idle' | 'out' | 'in'>('idle');
	let initialized = false;
	const latest = () => ({ title, artist, cover });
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

<div class="song-info" data-pos={place} data-away={away} data-song-transition={transition} aria-hidden={away}>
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
				{#if shown.artist}
					<p class="artist" use:marquee><span class="run"><span class="word">{shown.artist}</span></span></p>
				{/if}
			</div>
		</div>
	{/if}
</div>

<style>
	/* the old and new song share one grid cell while they cross-fade */
	.song-info {
		font-family: var(--lyric-font, 'Inter Tight Variable'), sans-serif;
		flex: none;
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
		font-weight: 800;
		line-height: 1.3;
	}
	.artist {
		font-size: clamp(10px, 0.521vw, 12px);
		font-weight: 500;
		margin-top: 1px;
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
</style>
