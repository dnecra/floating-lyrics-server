<script lang="ts">
	let { color, accent }: { color: string; accent: string } = $props();
</script>

<div class="ambient-bg" style:--amb={color} style:--amb-accent={accent} aria-hidden="true">
	<i></i><i></i><i></i>
</div>

<style>
	/* registered, so a new song's color fades in instead of snapping */
	@property --amb { syntax: '<color>'; inherits: true; initial-value: #121212; }
	@property --amb-accent { syntax: '<color>'; inherits: true; initial-value: #ffffff; }

	.ambient-bg {
		position: fixed; inset: 0; z-index: -1; overflow: hidden;
		pointer-events: none; background: #050505;
		transition: --amb 2s ease, --amb-accent 2s ease;
	}
	/* soft edges come from the gradient: no filter: blur(), which is costly */
	i {
		position: absolute; width: 90vmax; aspect-ratio: 1; border-radius: 50%;
		background: radial-gradient(closest-side, var(--blob) 15%, transparent);
		opacity: 0.7; /* overall brightness: lower is darker */
		animation: drift var(--time) ease-in-out infinite alternate;
		will-change: transform;
	}
	i:nth-child(1) {
		--blob: color-mix(in srgb, var(--amb) 85%, black); --time: 26s;
		left: -30vmax; top: -35vmax; --x: 25vw; --y: 30vh;
	}
	i:nth-child(2) {
		--blob: color-mix(in srgb, var(--amb) 80%, var(--amb-accent)); --time: 34s;
		right: -35vmax; bottom: -40vmax; --x: -30vw; --y: -35vh;
		animation-delay: -12s;
	}
	i:nth-child(3) {
		--blob: color-mix(in srgb, var(--amb) 70%, black); --time: 42s;
		left: 10vw; bottom: -50vmax; --x: 15vw; --y: -55vh;
		animation-delay: -25s;
	}
	/* uneven scale plus rotation stretches each blob, like slow wax */
	@keyframes drift {
		0% { transform: translate(0, 0) rotate(0deg) scale(1, 0.8); }
		50% { transform: translate(calc(var(--x) * 0.7), calc(var(--y) * 0.35)) rotate(50deg) scale(0.8, 1.1); }
		100% { transform: translate(var(--x), var(--y)) rotate(100deg) scale(1.1, 0.85); }
	}
	@media (prefers-reduced-motion: reduce) { i { animation: none; } }
</style>
