<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { fade } from 'svelte/transition';
	import { MediaQuery } from 'svelte/reactivity';
	import AmbientBg from '#lib/ambient-bg.svelte';
	import DebugPanel from '#lib/DebugPanel.svelte';
	import SongInfo from '#lib/SongInfo.svelte';
	import LyricControl from '#lyrics/LyricControl.svelte';
	import LyricDeck from '#lib/LyricDeck.svelte';
	import { server } from '#lib/connection.svelte.ts';
	import { isTauriWebview } from '#lib/platform.ts';
	import { FONT_WEIGHTS, settings } from '#lyrics/settings.svelte.ts';
	import { themeColors } from '#lyrics/theme.svelte.ts';
	import { attachWheelResize } from '#lyrics/wheel.ts';

	// The overlay inside the Tauri wrapper is transparent over the desktop: the
	// ambient background is browser-only decoration there. Set after mount so
	// hydration matches the prerendered page.
	let embedded = $state(false);
	// The wrapper holds Alt+Shift+F to hand the mouse back; while held it also
	// asks the page to force the lyric controls open.
	let holdControls = $state(false);

	onMount(() => {
		embedded = isTauriWebview();
		document.documentElement.classList.toggle('embedded', embedded);

		// Console controls hide the complete page body without unmounting Svelte.
		const body = document.body;
		const hideLyrics = () => body.classList.add('lyrics-window-hidden');
		const showLyrics = () => body.classList.remove('lyrics-window-hidden');
		const toggleLyrics = () => body.classList.toggle('lyrics-window-hidden');
		const consoleWindow = window as Window & {
			hideLyrics?: () => void;
			showLyrics?: () => void;
			toggleLyrics?: () => void;
			nextLyricsCandidate?: () => Promise<void>;
			__floatingLyricsHold?: (held: boolean) => void;
		};
		consoleWindow.hideLyrics = hideLyrics;
		consoleWindow.showLyrics = showLyrics;
		consoleWindow.toggleLyrics = toggleLyrics;
		// Switches to the next alternative lyrics version (same as the control bar button).
		consoleWindow.nextLyricsCandidate = () => server.nextCandidate();
		consoleWindow.__floatingLyricsHold = (held) => (holdControls = held);

		// DevTools visual controls. These are runtime-only and do not touch saved settings.
		const root = document.documentElement;
		const toggleBlur = (force?: boolean) => {
			const disabled = force ?? !root.classList.contains('dev-no-blur');
			root.classList.toggle('dev-no-blur', disabled);
			console.log(`Blur: ${disabled ? 'OFF' : 'ON'}`);
			return disabled;
		};
		const toggleFancy = (force?: boolean) => {
			const disabled = force ?? !root.classList.contains('dev-no-fancy');
			root.classList.toggle('dev-no-fancy', disabled);
			console.log(`Fancy animations: ${disabled ? 'OFF (fade preserved)' : 'ON'}`);
			return disabled;
		};
		const consoleVisuals = window as Window & {
			toggleBlur?: typeof toggleBlur;
			toggleFancy?: typeof toggleFancy;
		};
		consoleVisuals.toggleBlur = toggleBlur;
		consoleVisuals.toggleFancy = toggleFancy;

		// Alt+Shift+F is the wrapper's "hand the mouse back" hold: keep the
		// controls open while it is held. The wrapper polls the same combo (it
		// also breaks click-through) and mirrors it through the hook above.
		const pressed = new Set<string>();
		const holdCombo = () =>
			pressed.has('KeyF') &&
			(pressed.has('AltLeft') || pressed.has('AltRight')) &&
			(pressed.has('ShiftLeft') || pressed.has('ShiftRight')) &&
			!pressed.has('ControlLeft') &&
			!pressed.has('ControlRight') &&
			!pressed.has('MetaLeft') &&
			!pressed.has('MetaRight');
		const onKeyDown = (event: KeyboardEvent) => {
			pressed.add(event.code);
			const editable =
				event.target instanceof Element &&
				!!event.target.closest('input, textarea, select, [contenteditable="true"]');
			if (editable || !holdCombo()) return;
			event.preventDefault();
			holdControls = true;
		};
		const onKeyUp = (event: KeyboardEvent) => {
			pressed.delete(event.code);
			if (!holdCombo()) holdControls = false;
		};
		const onWindowBlur = () => {
			pressed.clear();
			holdControls = false;
		};
		document.addEventListener('keydown', onKeyDown, true);
		document.addEventListener('keyup', onKeyUp, true);
		window.addEventListener('blur', onWindowBlur);

		const disconnectServer = server.connect();
		// A server that neither answers nor refuses must not leave the page hidden for good.
		const unreachable = setTimeout(() => {
			if (server.status === 'connecting') showLyrics();
		}, 4000);
		// Wheel resizes the text instead of scrolling: 4px steps, kept inside the
		// limits the current lyric width allows (see lyric-limits.ts). Wheel down = smaller.
		const detachWheel = attachWheelResize({
			// let the debug panel scroll
			shouldIgnore: (e) => e.target instanceof Element && !!e.target.closest('[data-debug]'),
			onStep: (steps) => settings.stepFont(-steps)
		});
		return () => {
			document.documentElement.classList.remove('embedded');
			body.classList.remove('lyrics-window-hidden');
			if (consoleWindow.hideLyrics === hideLyrics) delete consoleWindow.hideLyrics;
			if (consoleWindow.showLyrics === showLyrics) delete consoleWindow.showLyrics;
			if (consoleWindow.toggleLyrics === toggleLyrics) delete consoleWindow.toggleLyrics;
			delete consoleWindow.nextLyricsCandidate;
			delete consoleWindow.__floatingLyricsHold;
			holdControls = false;
			document.removeEventListener('keydown', onKeyDown, true);
			document.removeEventListener('keyup', onKeyUp, true);
			window.removeEventListener('blur', onWindowBlur);
			if (consoleVisuals.toggleBlur === toggleBlur) delete consoleVisuals.toggleBlur;
			if (consoleVisuals.toggleFancy === toggleFancy) delete consoleVisuals.toggleFancy;
			root.classList.remove('dev-no-blur', 'dev-no-fancy');
			detachWheel();
			clearTimeout(unreachable);
			disconnectServer();
		};
	});

	const lines = $derived(server.lines);
	const active = $derived(Math.min(server.active, lines.length - 1));
	const playing = $derived(!server.paused);

	// Playback-driven visibility: the server reports paused, stopped and lost
	// media sessions alike as isPaused, so the whole body fades out with
	// playback and comes back when it resumes. Hiding waits a beat: a track
	// change can report a pause in between two songs, and fading the window
	// out and back in for that reads as a blink. Gated on the socket being
	// open, so an unreachable server leaves the page visible instead of hiding it.
	// The console/tray toggle still works in between; this only runs when the
	// playback state itself changes.
	//
	// The body starts hidden (app.html), so a page that loads while nothing plays never flashes.
	// It is only shown or hidden once the server has actually reported the state; until then, and
	// while a dropped socket reconnects, it stays as it is. An unreachable server shows the page
	// (see the timeout in onMount).
	$effect(() => {
		const body = document.body;
		if (server.status === 'open' && server.playbackKnown) {
			if (!server.paused) {
				body.classList.remove('lyrics-window-hidden');
				return;
			}
			// A track change can report a pause for a moment: only hide the window
			// once the pause has stuck, so the hand-over does not fade it out and in.
			const timer = setTimeout(() => body.classList.add('lyrics-window-hidden'), 700);
			return () => clearTimeout(timer);
		} else if (server.status === 'closed') {
			body.classList.remove('lyrics-window-hidden');
		}
	});
	const showRoma = $derived(
		settings.romanizationMode === 'both' || settings.romanizationMode === 'romanized'
	);
	const showTr = $derived(
		settings.romanizationMode === 'both' || settings.romanizationMode === 'translated'
	);
	const colors = $derived(themeColors(settings.colorTheme, server.coverSeed));
	const weight = $derived(FONT_WEIGHTS[settings.fontWeightPreset]);
	const fontCssFamily = $derived(settings.fontFamily === 'geist-mono' ? '\'Geist Mono\', monospace' : '\'Inter Tight Variable\', sans-serif');
	// The controls and the song info share one slot at the bottom: while the
	// controls are up, the song info steps aside.
	let controlsOpen = $state(false);
	let songInfoReady = $state(false);

	const desktop = new MediaQuery('min-width: 768px');

	const hasSubs = $derived(lines.some((line) => line.roma || line.tr));

	const hasWords = $derived(lines.some((line) => line.words?.length));

	// Persist settings, debounced: zoom and width change rapidly.
	$effect(() => {
		settings.romanizationMode;
		settings.fontWeightPreset;
		settings.fontFamily;
		settings.backgroundPreset;
		settings.position;
		settings.colorTheme;
		settings.width;
		settings.fontSize;
		settings.karaoke;
		settings.lyricMode;
		settings.lyricAnimation;
		untrack(() => settings.scheduleSave());
	});
</script>

<svelte:head><title>Floating Lyrics</title></svelte:head>

{#if !embedded}
	<AmbientBg color={colors.bg} accent={colors.ink} />
{/if}

<div
	class="window"
	data-pos={settings.position}
	data-bg={settings.backgroundPreset}
	style:--z={settings.zoom}
	style:--lyric-font={fontCssFamily}
	style:--line-weight={weight.main}
	style:--line-translation-weight={weight.translation}
	style:--ink={colors.ink}
	style:--text-bg={colors.bg}
>
	<DebugPanel />

	<!-- keyed by song, so the old lyrics fade out the moment the song changes, together with the song info.
	     An each, not a key block: a deck on its way out keeps its own id -->
	{#each [server.songId] as id (id)}
		<div class="deck" out:fade={{ duration: 500, easing: (t) => t * (2 - t) }}> 
			<LyricDeck
				live={id === server.songId}
				songInfoReady={songInfoReady}
				positionReady={server.positionSettled}
				desktop={desktop.current}
				{lines}
				{active}
				{playing}
				{showRoma}
				{showTr}
				karaoke={settings.karaoke}
				lyricAnimation={settings.lyricAnimation}
				lyricMode={settings.lyricMode}
				elapsed={server.elapsed}
				zoom={settings.zoom}
				place={settings.position}
				width={settings.width}
			/>
		</div>
	{/each}

		<SongInfo bind:ready={songInfoReady} place={settings.position} away={controlsOpen} songId={server.songId} />

		<LyricControl
			bind:visible={controlsOpen}
			forceVisible={holdControls}
			{hasSubs}
			{hasWords}
			onFontStep={(steps) => settings.stepFont(steps)}
			bind:karaoke={settings.karaoke}
			bind:lyricAnimation={settings.lyricAnimation}
			bind:lyricMode={settings.lyricMode}
			bind:romanizationMode={settings.romanizationMode}
			bind:fontWeightPreset={settings.fontWeightPreset}
			bind:fontFamily={settings.fontFamily}
			bind:backgroundPreset={settings.backgroundPreset}
			bind:place={settings.position}
			bind:colorTheme={settings.colorTheme}
			bind:width={settings.width}
		/>
</div>
