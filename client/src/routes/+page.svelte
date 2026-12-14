<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { fade } from 'svelte/transition';
	import { MediaQuery } from 'svelte/reactivity';
	import AmbientBg from '#lib/ambient-bg.svelte';
	import DebugPanel from '#lib/DebugPanel.svelte';
	import SongInfo from '#lib/SongInfo.svelte';
	import LyricControl from '#lib/LyricControl.svelte';
	import LyricDeck from '#lib/LyricDeck.svelte';
	import { server } from '#lib/connection.svelte.ts';
	import { FONT_WEIGHTS, settings } from '#lib/settings.svelte.ts';
	import { themeColors } from '#lib/theme.svelte.ts';
	import { attachWheelResize } from '#lib/wheel.ts';

	onMount(() => {
		const disconnectServer = server.connect();
		// Wheel resizes the text instead of scrolling: 4px steps, kept inside the
		// limits the current lyric width allows (see lyric-limits.ts). Wheel down = smaller.
		const detachWheel = attachWheelResize({
			// let the debug panel scroll
			shouldIgnore: (e) => e.target instanceof Element && !!e.target.closest('[data-debug]'),
			onStep: (steps) => settings.stepFont(-steps)
		});
		return () => {
			detachWheel();
			disconnectServer();
		};
	});

	const lines = $derived(server.lines);
	const active = $derived(Math.min(server.active, lines.length - 1));
	const playing = $derived(!server.paused);
	const showRoma = $derived(
		settings.romanizationMode === 'both' || settings.romanizationMode === 'romanized'
	);
	const showTr = $derived(
		settings.romanizationMode === 'both' || settings.romanizationMode === 'translated'
	);
	const colors = $derived(themeColors(settings.colorTheme, server.coverSeed));
	const weight = $derived(FONT_WEIGHTS[settings.fontWeightPreset]);
	// The controls and the song info share one slot at the bottom: while the
	// controls are up, the song info steps aside.
	let controlsOpen = $state(false);

	const desktop = new MediaQuery('min-width: 768px');

	// Song change, like the ambient background: the old lyrics stay until the new ones are
	// ready, then the two cross-fade. A slow fetch only holds them for HOLD_MS.
	const HOLD_MS = 1200;
	let deck = $state(untrack(() => server.songId));
	$effect.pre(() => {
		const id = server.songId;
		if (id === untrack(() => deck)) return;
		if (server.lyricsState !== 'loading') {
			deck = id;
			return;
		}
		const timer = setTimeout(() => (deck = id), HOLD_MS);
		return () => clearTimeout(timer);
	});

	const hasSubs = $derived(lines.some((line) => line.roma || line.tr));

	const hasWords = $derived(lines.some((line) => line.words?.length));

	// Persist settings, debounced: zoom and width change rapidly.
	$effect(() => {
		settings.romanizationMode;
		settings.fontWeightPreset;
		settings.backgroundPreset;
		settings.position;
		settings.lyricMode;
		settings.colorTheme;
		settings.width;
		settings.fontSize;
		settings.karaoke;
		settings.lyricAnimation;
		untrack(() => settings.scheduleSave());
	});
</script>

<svelte:head><title>Lyric scroller</title></svelte:head>

<AmbientBg color={colors.bg} accent={colors.ink} />

<div
	class="window"
	data-mode={settings.lyricMode}
	data-pos={settings.position}
	data-bg={settings.backgroundPreset}
	style:--z={settings.zoom}
	style:--line-weight={weight.main}
	style:--line-translation-weight={weight.translation}
	style:--ink={colors.ink}
	style:--text-bg={colors.bg}
>
	<DebugPanel />

	<!-- an each, not a key block: a deck on its way out keeps its own id -->
	{#each [deck] as id (id)}
		<div class="deck" out:fade={{ duration: 480, easing: (t) => t * (2 - t) }}> 
			<LyricDeck
				live={id === server.songId}
				desktop={desktop.current}
				{lines}
				{active}
				{playing}
				{showRoma}
				{showTr}
				karaoke={settings.karaoke}
				lyricAnimation={settings.lyricAnimation}
				elapsed={server.elapsed}
				zoom={settings.zoom}
				place={settings.position}
				lyricMode={settings.lyricMode}
				width={settings.width}
			/>
		</div>
	{/each}

		<SongInfo place={settings.position} away={controlsOpen} songId={server.songId} />

		<LyricControl
			bind:visible={controlsOpen}
			{hasSubs}
			{hasWords}
			bind:karaoke={settings.karaoke}
			bind:lyricAnimation={settings.lyricAnimation}
			bind:romanizationMode={settings.romanizationMode}
			bind:fontWeightPreset={settings.fontWeightPreset}
			bind:backgroundPreset={settings.backgroundPreset}
			bind:place={settings.position}
			bind:lyricMode={settings.lyricMode}
			bind:colorTheme={settings.colorTheme}
			bind:width={settings.width}
		/>
</div>
