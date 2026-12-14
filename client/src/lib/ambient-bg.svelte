<script lang="ts">
	import { onMount } from 'svelte';

	let { color, accent }: { color: string; accent: string } = $props();

	// one small tile of random grey, drawn once; after that the grain only moves it around
	let grain = $state('');
	onMount(() => {
		const canvas = document.createElement('canvas');
		canvas.width = canvas.height = 160;
		const context = canvas.getContext('2d');
		if (!context) return;
		const image = context.createImageData(160, 160);
		for (let i = 0; i < image.data.length; i += 4) {
			image.data[i] = image.data[i + 1] = image.data[i + 2] = Math.random() * 255;
			image.data[i + 3] = 255;
		}
		context.putImageData(image, 0, 0);
		grain = `url(${canvas.toDataURL()})`;
	});
</script>

<div class="ambient-bg" style:--amb={color} style:--amb-accent={accent} aria-hidden="true">
	<i></i><i></i><i></i>
	<div class="grain" style:background-image={grain}></div>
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
	/* film grain: a transform-only animation in hard steps, so nothing is repainted */
	.grain {
		position: absolute; inset: -160px;
		opacity: 0.045; /* strength of the noise */
		animation: grain 0.8s steps(1) infinite;
		will-change: transform;
	}
	@keyframes grain {
		0% { transform: translate(0, 0); }
		12.5% { transform: translate(-53px, 31px); }
		25% { transform: translate(47px, -71px); }
		37.5% { transform: translate(-97px, -23px); }
		50% { transform: translate(83px, 67px); }
		62.5% { transform: translate(-29px, -109px); }
		75% { transform: translate(113px, -11px); }
		87.5% { transform: translate(-73px, 89px); }
	}
	@media (prefers-reduced-motion: reduce) { i, .grain { animation: none; } }
</style>
