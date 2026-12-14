/**
 * True when the page runs inside the Tauri wrapper's webview.
 *
 * Tauri injects `__TAURI_INTERNALS__` into every page it loads, whatever the
 * origin. WebView2 (the Windows engine Tauri uses) also exposes
 * `chrome.webview`; it is checked as a fallback in case the internals are
 * unavailable on a remote origin.
 */
export function isTauriWebview(): boolean {
	if (typeof window === 'undefined') return false;
	const w = window as unknown as Record<string, unknown>;
	const chrome = w.chrome as { webview?: unknown } | undefined;
	return Boolean(w.__TAURI_INTERNALS__ || chrome?.webview);
}
