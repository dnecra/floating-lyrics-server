import { svelte } from '@sveltejs/vite-plugin-svelte';
import { defineConfig } from 'vite';

export default defineConfig({
	base: '/lyrics/',
	publicDir: 'static',
	plugins: [
		svelte({
			compilerOptions: {
				runes: true
			}
		})
	],
	build: {
		// Emit into build/lyrics so `build/` is itself a valid server public dir,
		// and keep `_app/immutable` as the fingerprinted asset folder so immutable
		// caching in static_files.rs and the release.yml smoke test stay intact.
		outDir: 'build/lyrics',
		assetsDir: '_app/immutable',
		emptyOutDir: true
	},
	server: {
		proxy: {
			'/api': 'http://localhost:1312',
			'/ws': { target: 'ws://localhost:1312', ws: true }
		}
	}
});
