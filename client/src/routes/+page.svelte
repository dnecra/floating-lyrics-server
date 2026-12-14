<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import AmbientBg from '#lib/ambient-bg.svelte';
	import DebugPanel from '#lib/DebugPanel.svelte';
	import SongInfo from '#lib/SongInfo.svelte';
	import LyricControl from '#lib/LyricControl.svelte';
	import Lyrics from '#lib/Lyrics.svelte';
	import { server } from '#lib/connection.svelte.ts';
	import { clampZoom, FONT_ZOOM_STEP } from '#lib/font-size.ts';
	import { FONT_WEIGHTS, settings } from '#lib/settings.svelte.ts';
	import { themeColors } from '#lib/theme.svelte.ts';
	import { attachWheelResize } from '#lib/wheel.ts';

	onMount(() => {
		const disconnectServer = server.connect();
		// Wheel resizes the text instead of scrolling; the step values are the
		// legacy ones (4px steps between 16px and 128px).
		const detachWheel = attachWheelResize({
			// let the debug panel scroll
			shouldIgnore: (e) => e.target instanceof Element && !!e.target.closest('[data-debug]'),
			onStep: (steps) => {
				settings.zoom = clampZoom(settings.zoom - steps * FONT_ZOOM_STEP);
			}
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

	// Blank-line cutoff (desktop only): the latest real blank at or before the
	// active line. Derived, so it can never hide the active line or go stale.
	const desktop = new MediaQuery('min-width: 768px');
	const cutoff = $derived(
		desktop.current
			? lines.findLastIndex((line, i) => i <= active && line.blank && line.injected !== 'leading')
			: -1
	);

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
		settings.zoom;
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

	{#key server.songId}
		<Lyrics
			{lines}
			{active}
			{playing}
			{showRoma}
			{showTr}
			{cutoff}
			karaoke={settings.karaoke}
			lyricAnimation={settings.lyricAnimation}
			elapsed={server.elapsed}
			zoom={settings.zoom}
			place={settings.position}
			lyricMode={settings.lyricMode}
			width={settings.width}
		/>
	{/key}

		<SongInfo place={settings.position} width={settings.width} away={controlsOpen} />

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
