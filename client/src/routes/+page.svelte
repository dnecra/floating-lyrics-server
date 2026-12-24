<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import { fade } from 'svelte/transition';
	import { prefersReducedMotion } from 'svelte/motion';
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
	// asks the page to force the lyric controls open (see the hook in onMount).
	// Two independent sources, so neither a missed keyup nor a stale wrapper
	// event can leave the controls stuck open or shut.
	let holdFromWrapper = $state(false);
	let holdFromKeys = $state(false);
	const holdControls = $derived(holdFromWrapper || holdFromKeys);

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
			__floatingLyricsCandidatePending?: (pending: boolean) => void;
		};
		consoleWindow.hideLyrics = hideLyrics;
		consoleWindow.showLyrics = showLyrics;
		consoleWindow.toggleLyrics = toggleLyrics;
		// Switches to the next alternative lyrics version (same as the control bar button).
		consoleWindow.nextLyricsCandidate = () => server.nextCandidate();
		// The wrapper's tray action changes the candidate itself: it marks the
		// switch here so the song-info loader shows, like for a page-side one.
		consoleWindow.__floatingLyricsCandidatePending = (pending) =>
			server.markCandidatePending(pending);
		consoleWindow.__floatingLyricsHold = (held) => {
			holdFromWrapper = held;
			// The wrapper polls the real key state, so its release is
			// authoritative: drop the page's own hold with it.
			if (!held) holdFromKeys = false;
		};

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
		// also breaks click-through) and mirrors it through the hook above;
		// these listeners cover the page running on its own.
		const pressed = new Set<string>();
		const holdCombo = () =>
			pressed.has('KeyF') &&
			(pressed.has('AltLeft') || pressed.has('AltRight')) &&
			(pressed.has('ShiftLeft') || pressed.has('ShiftRight')) &&
			!pressed.has('ControlLeft') &&
			!pressed.has('ControlRight') &&
			!pressed.has('MetaLeft') &&
			!pressed.has('MetaRight');
		// The event's own modifier state is authoritative: Alt combos can
		// swallow a keyup, and a stale entry would keep the hold on forever.
		const track = (event: KeyboardEvent, down: boolean) => {
			if (down) pressed.add(event.code);
			else pressed.delete(event.code);
			if (!event.altKey) { pressed.delete('AltLeft'); pressed.delete('AltRight'); }
			if (!event.shiftKey) { pressed.delete('ShiftLeft'); pressed.delete('ShiftRight'); }
			if (!event.ctrlKey) { pressed.delete('ControlLeft'); pressed.delete('ControlRight'); }
			if (!event.metaKey) { pressed.delete('MetaLeft'); pressed.delete('MetaRight'); }
		};
		const onKeyDown = (event: KeyboardEvent) => {
			track(event, true);
			const editable =
				event.target instanceof Element &&
				!!event.target.closest('input, textarea, select, [contenteditable="true"]');
			if (editable || !holdCombo()) return;
			event.preventDefault();
			holdFromKeys = true;
		};
		const onKeyUp = (event: KeyboardEvent) => {
			track(event, false);
			if (!holdCombo()) holdFromKeys = false;
		};
		const clearHold = () => {
			pressed.clear();
			holdFromKeys = false;
		};
		const onVisibilityChange = () => {
			if (document.hidden) clearHold();
		};
		document.addEventListener('keydown', onKeyDown, true);
		document.addEventListener('keyup', onKeyUp, true);
		document.addEventListener('visibilitychange', onVisibilityChange);
		window.addEventListener('blur', clearHold);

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
			delete consoleWindow.__floatingLyricsCandidatePending;
			delete consoleWindow.__floatingLyricsHold;
			holdFromWrapper = false;
			holdFromKeys = false;
			document.removeEventListener('keydown', onKeyDown, true);
			document.removeEventListener('keyup', onKeyUp, true);
			document.removeEventListener('visibilitychange', onVisibilityChange);
			window.removeEventListener('blur', clearHold);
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
			// A track change reports a pause for a moment, before or after the new song's own
			// message (and again while it buffers). Fading the whole window out and slowly back in
			// for that reads as a blink, so a pause only hides the window once it has lasted a beat
			// and no song change happened in the last moments. A resume cancels it.
			let timer: ReturnType<typeof setTimeout>;
			const hideSoon = (delay: number) => {
				timer = setTimeout(() => {
					const hold = TRACK_CHANGE_HOLD_MS - (performance.now() - server.lastSongChangeAt);
					if (server.lastSongChangeAt > 0 && hold > 0) return hideSoon(hold);
					server.log('window hidden: paused');
					body.classList.add('lyrics-window-hidden');
				}, delay);
			};
			hideSoon(PAUSE_GRACE_MS);
			return () => clearTimeout(timer);
		} else if (server.status === 'closed') {
			body.classList.remove('lyrics-window-hidden');
		}
	});
	// The lyrics alone hide the moment playback pauses; the rest of the window still waits for the
	// grace period above. A track change can report a short pause, but there the old lyrics are
	// leaving anyway, so only the lyrics dipping early cannot make the whole window blink.
	const lyricsPaused = $derived(server.status === 'open' && server.playbackKnown && server.paused);
	const DECK_OUT_MS = 380; // a replaced song's lyrics fade out over this long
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
	// Skipping a song reports a short pause before the new song is confirmed (the server holds it
	// for 600 ms or more), so this has to be longer than that gap or the window blinks.
	const PAUSE_GRACE_MS = 1500;
	const TRACK_CHANGE_HOLD_MS = 1000; // ...and a song change this recent counts as the changeover, not a pause
	// true once the card holds the current song: the lyrics wait for that
	const songInfoReady = $derived(server.presented.songId === server.songId);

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
	style:--ink-bright={colors.bright}
	style:--text-bg={colors.bg}
>
	<DebugPanel />

	<!-- keyed by song: the previous song's deck fades out while the new one waits, still unpainted,
	     for its song info and position. LyricDeck freezes what the leaving deck shows.
	     An each, not a key block: it keeps one deck per song id -->
	{#each [server.songId] as id (id)}
		<div
			class="deck"
			class:paused={lyricsPaused}
			out:fade={{ duration: prefersReducedMotion.current ? 0 : DECK_OUT_MS }}
		>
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

		<SongInfo place={settings.position} away={controlsOpen} />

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
