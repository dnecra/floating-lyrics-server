<script lang="ts">
	import { server } from './connection.svelte.ts';
	import type { Place } from './types';
	import { words } from './words';

	/** `away`: the lyric controls are taking this spot, so step aside. */
	let { place, width, away = false }: { place: Place; width: number; away?: boolean } = $props();

	let failed = $state('');
	const cover = $derived(server.coverSrc);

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

{#snippet boxes(text: string)}
	{@const list = words(text)}
	{#each list as word, w (w)}<span class="word">{word.text}</span>{word.space ? ' ' : ''}{/each}
{/snippet}

{#if server.song?.title}
	<div class="song-info" data-pos={place} data-away={away} aria-hidden={away} style:max-width={`${width}%`}>
		<div class="album-cover">
			{#if cover && cover !== failed}
				<img
					src={cover}
					alt=""
					onerror={() => {
						failed = cover;
						server.log('cover failed to load');
					}}
				/>
			{:else}
				<span aria-hidden="true">♪</span>
			{/if}
		</div>
		<div class="song-text">
			<p class="title" use:marquee><span class="run">{@render boxes(server.song.title)}</span></p>
			{#if server.song.artist}
				<p class="artist" use:marquee><span class="run">{@render boxes(server.song.artist)}</span></p>
			{/if}
		</div>
	</div>
{/if}

<style>
	.song-info {
		flex: none;
		display: flex;
		justify-content: center;
		align-items: center;
		gap: clamp(16px, 0.833vw, 21px);
		width: 100%;
		min-width: min(160px, 100%);
		margin: 0 auto;
		font-weight: 700;
		line-height: 1.3;
		/* fades up and out as the controls rise in from below (see LyricControl) */
		transition:
			opacity 0.22s ease,
			transform 0.22s ease,
			visibility 0s;
	}
	.song-info[data-away='true'] {
		opacity: 0;
		transform: translateY(-8px);
		visibility: hidden;
		pointer-events: none;
		transition:
			opacity 0.18s ease,
			transform 0.22s ease,
			visibility 0s 0.22s;
	}
	@media (prefers-reduced-motion: reduce) {
		.song-info,
		.song-info[data-away='true'] {
			transition: none;
		}
	}
	.song-info[data-pos='left'] {
		justify-content: flex-start;
		margin-left: 0;
	}
	.song-info[data-pos='right'] {
		flex-direction: row-reverse;
		justify-content: flex-start;
		margin-right: 0;
		text-align: right;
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
		font-weight: 700;
		line-height: 1.3;
	}
	.artist {
		font-size: clamp(10px, 0.521vw, 12px);
		font-weight: 700;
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
