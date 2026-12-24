<script lang="ts">
	import { untrack, type ComponentProps } from 'svelte';
	import Lyrics from '#lyrics/Lyrics.svelte';

	type Props = ComponentProps<typeof Lyrics> & {
		/** False once this deck's song is no longer the one playing: it keeps what it last showed. */
		live: boolean;
		desktop: boolean;
	};
	let { live, desktop, lines, active, elapsed = 0, songInfoReady, positionReady, ...rest }: Props = $props();

	let held = $state.raw(untrack(() => lines));
	let heldActive = $state.raw(untrack(() => active));
	let heldElapsed = $state.raw(untrack(() => elapsed));
	// held too: both turn false for the *next* song, which would blank a deck that is fading out
	let heldInfoReady = $state.raw(untrack(() => songInfoReady));
	let heldPositionReady = $state.raw(untrack(() => positionReady));
	$effect.pre(() => {
		if (!live) return;
		heldInfoReady = songInfoReady;
		heldPositionReady = positionReady;
		held = lines;
		heldActive = active;
		heldElapsed = elapsed;
	});

	// Blank-line cutoff (desktop only): the latest real blank at or before the
	// active line. Derived, so it can never hide the active line or go stale.
	const cutoff = $derived(
		desktop ? held.findLastIndex((line, i) => i <= heldActive && line.blank && line.injected !== 'leading') : -1
	);
</script>

<Lyrics {...rest} songInfoReady={heldInfoReady} positionReady={heldPositionReady} lines={held} active={heldActive} elapsed={heldElapsed} {cutoff} />
