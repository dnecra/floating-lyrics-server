<script lang="ts">
	import { ahead, COUNTDOWN_MS } from './timing';

	type Props = {
		/** Timestamp of the line the countdown runs toward (ms). */
		nextMs: number;
		/** Latest playback position (ms). */
		positionMs: number;
		playing: boolean;
		/** True for the blank line that is active right now. */
		active: boolean;
	};
	let { nextMs, positionMs, playing, active }: Props = $props();

	// Pure CSS compositor animation: compute how far into the 3-second countdown
	// we are, and hand off to CSS @keyframes dot-fill via negative animation-delay.
	// Zero requestAnimationFrame or per-frame JS style writes!
	const elapsedInCountdown = $derived.by(() => {
		if (!active) return -1;
		const left = nextMs - ahead(positionMs);
		if (left > COUNTDOWN_MS) return -1;
		return Math.max(0, Math.min(COUNTDOWN_MS, COUNTDOWN_MS - left));
	});

	const counting = $derived(elapsedInCountdown >= 0);
</script>

<span class="dots" class:running={counting} class:paused={!playing} aria-hidden="true">
	{#each [0, 1, 2] as n (n)}
		{@const delayMs = counting ? n * 1000 - elapsedInCountdown : 0}
		<i style:animation-delay={counting ? `${delayMs}ms` : undefined}></i>
	{/each}
</span>
