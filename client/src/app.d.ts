declare global {
	namespace App {}

	interface Window {
		/** Debug pill toggle, installed by DebugPanel.svelte while it is mounted. */
		setDebugPillVisible?: (visible?: boolean) => boolean;
	}
}

export {};
