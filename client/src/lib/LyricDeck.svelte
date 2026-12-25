<script lang="ts">
	import { untrack, type ComponentProps } from 'svelte';
	import Lyrics from '#lyrics/Lyrics.svelte';

	type Props = ComponentProps<typeof Lyrics> & {
		/** False once this deck's song is no longer playing: freezes what it last showed while fading out. */
		live: boolean;
		desktop: boolean;
	};
	let { live, desktop, lines, active, elapsed = 0, ...rest }: Props = $props();

	let held = $state.raw(untrack(() => lines));
	let heldActive = $state.raw(untrack(() => active));
	let heldElapsed = $state.raw(untrack(() => elapsed));
	$effect.pre(() => {
		if (!live) return;
		held = lines;
		heldActive = active;
		heldElapsed = elapsed;
	});

	const cutoff = $derived(
		desktop
			? held.findLastIndex((line, i) => i <= heldActive && line.blank && line.injected !== 'leading')
			: -1
	);
</script>

<Lyrics {...rest} lines={held} active={heldActive} elapsed={heldElapsed} {cutoff} />
