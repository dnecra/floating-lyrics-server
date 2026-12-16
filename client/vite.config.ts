import adapter from '@sveltejs/adapter-static';
import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vite';

// vite.config runs in Node, but the client tsconfig doesn't include Node types.
declare const process: { env: Record<string, string | undefined> };

export default defineConfig({
	// Dev port contract: the Rust server runs on 1313 here (see LYRICS_SERVER_PORT below)
	// because 1312 is usually taken by an installed Floating Lyrics server.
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
		// Port 1312 is the default, but a machine may already run another
		// lyrics server there (for example the installed app), so the dev
		// server is started on 1313 unless LYRICS_SERVER_PORT says otherwise.
		proxy: (() => {
			const port = process.env.LYRICS_SERVER_PORT ?? '1313';
			return {
				'/api': `http://localhost:${port}`,
				'/ws': { target: `ws://localhost:${port}`, ws: true }
			};
		})()
	}
});
