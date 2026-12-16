/** Safe localStorage JSON helpers (no-ops during prerender or when blocked). */
export function readStoredJson(key: string): unknown {
	try {
		if (typeof localStorage === 'undefined') return null;
		const raw = localStorage.getItem(key);
		return raw ? JSON.parse(raw) : null;
	} catch {
		return null;
	}
}

export function writeStoredJson(key: string, value: unknown): void {
	try {
		if (typeof localStorage === 'undefined') return;
		localStorage.setItem(key, JSON.stringify(value));
	} catch {
		// storage full or blocked: settings just don't persist
	}
}
