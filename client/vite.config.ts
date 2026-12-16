import adapter from '@sveltejs/adapter-static';
import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vite';

export default defineConfig({
	plugins: [
		sveltekit({
			compilerOptions: {
				// Force runes mode for the project, except for libraries. Can be removed in svelte 6.
				runes: ({ filename }) =>
					filename.split(/[/\\]/).includes('node_modules') ? undefined : true
			},

			// The Rust server serves this app under /lyrics/ (localhost:1312/lyrics/),
			// so every asset URL needs that prefix.
			paths: { base: '/lyrics' },

			// Emit into build/lyrics so `build/` is itself a valid server public dir
			// (public_dir/lyrics/index.html is what the Rust server looks for).
			adapter: adapter({ pages: 'build/lyrics', assets: 'build/lyrics' })
		})
	],
	server: {
		// In development the page is served by vite, so forward the server's
		// API and WebSocket to the running Rust server. No ?server= needed.
		// The lyrics server always listens on 1312, dev or prod.
		proxy: {
			'/api': 'http://localhost:1312',
			'/ws': { target: 'ws://localhost:1312', ws: true }
		}
	}
});
