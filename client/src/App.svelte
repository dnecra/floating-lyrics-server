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

	let embedded = $state(false);
	let holdFromWrapper = $state(false);
	let holdFromKeys = $state(false);
	let windowHidden = $state(true);
	let tabHidden = $state(false);
	let devFancyOff = $state(false);
	let controlsOpen = $state(false);

	const holdControls = $derived(holdFromWrapper || holdFromKeys);
	const fancy = $derived(!devFancyOff && !prefersReducedMotion.current);

	const PAUSE_GRACE_MS = 1400;
	const TRACK_CHANGE_HOLD_MS = 900;
	const DECK_OUT_MS = 320;

	onMount(() => {
		embedded = isTauriWebview();
		document.documentElement.classList.toggle('embedded', embedded);
		tabHidden = document.hidden;

		const body = document.body;
		const setHidden = (hidden: boolean) => {
			windowHidden = hidden;
			body.classList.toggle('lyrics-window-hidden', hidden);
		};
		const hideLyrics = () => setHidden(true);
		const showLyrics = () => setHidden(false);
		const toggleLyrics = () => setHidden(!windowHidden);

		// Preserve 100% of Tauri `floating-lyrics-client` wrapper hooks.
		const w = window as Window & {
			hideLyrics?: () => void;
			showLyrics?: () => void;
			toggleLyrics?: () => void;
			nextLyricsCandidate?: () => Promise<void>;
			__floatingLyricsHold?: (held: boolean) => void;
			__floatingLyricsCandidatePending?: (pending: boolean) => void;
			toggleBlur?: (force?: boolean) => boolean;
			toggleFancy?: (force?: boolean) => boolean;
		};
		w.hideLyrics = hideLyrics;
		w.showLyrics = showLyrics;
		w.toggleLyrics = toggleLyrics;
		w.nextLyricsCandidate = () => server.nextCandidate();
		w.__floatingLyricsCandidatePending = (pending) => server.markCandidatePending(pending);
		w.__floatingLyricsHold = (held) => {
			holdFromWrapper = held;
			if (!held) holdFromKeys = false;
		};

		const root = document.documentElement;
		const toggleBlur = (force?: boolean) => {
			const disabled = force ?? !root.classList.contains('dev-no-blur');
			root.classList.toggle('dev-no-blur', disabled);
			return disabled;
		};
		const toggleFancy = (force?: boolean) => {
			const disabled = force ?? !devFancyOff;
			devFancyOff = disabled;
			root.classList.toggle('dev-no-fancy', disabled);
			return disabled;
		};
		w.toggleBlur = toggleBlur;
		w.toggleFancy = toggleFancy;

		// Alt+Shift+F hold opens controls.
		const pressed = new Set<string>();
		const holdCombo = () =>
			pressed.has('KeyF') &&
			(pressed.has('AltLeft') || pressed.has('AltRight')) &&
			(pressed.has('ShiftLeft') || pressed.has('ShiftRight')) &&
			!pressed.has('ControlLeft') &&
			!pressed.has('ControlRight') &&
			!pressed.has('MetaLeft') &&
			!pressed.has('MetaRight');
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
			tabHidden = document.hidden;
			if (document.hidden) clearHold();
		};
		document.addEventListener('keydown', onKeyDown, true);
		document.addEventListener('keyup', onKeyUp, true);
		document.addEventListener('visibilitychange', onVisibilityChange);
		window.addEventListener('blur', clearHold);

		const disconnectServer = server.connect();
		const unreachable = setTimeout(() => {
			if (server.status === 'connecting') showLyrics();
		}, 4000);
		const detachWheel = attachWheelResize({
			shouldIgnore: (e) => e.target instanceof Element && !!e.target.closest('[data-debug]'),
			onStep: (steps) => settings.stepFont(-steps)
		});

		return () => {
			document.documentElement.classList.remove('embedded');
			body.classList.remove('lyrics-window-hidden');
			delete w.hideLyrics;
			delete w.showLyrics;
			delete w.toggleLyrics;
			delete w.nextLyricsCandidate;
			delete w.__floatingLyricsCandidatePending;
			delete w.__floatingLyricsHold;
			delete w.toggleBlur;
			delete w.toggleFancy;
			root.classList.remove('dev-no-blur', 'dev-no-fancy');
			document.removeEventListener('keydown', onKeyDown, true);
			document.removeEventListener('keyup', onKeyUp, true);
			document.removeEventListener('visibilitychange', onVisibilityChange);
			window.removeEventListener('blur', clearHold);
			detachWheel();
			clearTimeout(unreachable);
			disconnectServer();
		};
	});

	const lines = $derived(server.lines);
	const active = $derived(Math.min(server.active, lines.length - 1));
	const playing = $derived(!server.paused);

	$effect(() => {
		const body = document.body;
		if (server.status === 'open' && server.playbackKnown) {
			if (!server.paused) {
				windowHidden = false;
				body.classList.remove('lyrics-window-hidden');
				return;
			}
			let timer: ReturnType<typeof setTimeout>;
			const hideSoon = (delay: number) => {
				timer = setTimeout(() => {
					const hold = TRACK_CHANGE_HOLD_MS - (performance.now() - server.lastSongChangeAt);
					if (server.lastSongChangeAt > 0 && hold > 0) return hideSoon(hold);
					server.log('window hidden: paused');
					windowHidden = true;
					body.classList.add('lyrics-window-hidden');
				}, delay);
			};
			hideSoon(PAUSE_GRACE_MS);
			return () => clearTimeout(timer);
		} else if (server.status === 'closed') {
			windowHidden = false;
			body.classList.remove('lyrics-window-hidden');
		}
	});

	const lyricsPaused = $derived(server.status === 'open' && server.playbackKnown && server.paused);
	const showRoma = $derived(
		settings.romanizationMode === 'both' || settings.romanizationMode === 'romanized'
	);
	const showTr = $derived(
		settings.romanizationMode === 'both' || settings.romanizationMode === 'translated'
	);
	const colors = $derived(themeColors(settings.colorTheme, server.coverSeed));
	const weight = $derived(FONT_WEIGHTS[settings.fontWeightPreset]);
	const fontCssFamily = $derived(
		settings.fontFamily === 'geist-mono'
			? "'Geist Mono Variable', monospace"
			: "'Inter Tight Variable', sans-serif"
	);

	const desktop = new MediaQuery('min-width: 768px');
	const hasSubs = $derived(lines.some((line) => line.roma || line.tr));
	const hasWords = $derived(lines.some((line) => line.words?.length));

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

{#if !embedded}
	<AmbientBg color={colors.bg} accent={colors.ink} paused={windowHidden || tabHidden || lyricsPaused} />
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

	{#each [server.songId] as id (id)}
		<div
			class="deck"
			class:paused={lyricsPaused}
			out:fade={{ duration: prefersReducedMotion.current ? 0 : DECK_OUT_MS }}
		>
			<LyricDeck
				live={id === server.songId}
				desktop={desktop.current}
				{lines}
				{active}
				{playing}
				{showRoma}
				{showTr}
				hidden={windowHidden || tabHidden}
				{fancy}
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
