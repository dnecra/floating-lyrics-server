// Splits a lyric line into boxes exactly like the legacy client: on whitespace
// only. `space`: a space follows this box.
export type Word = { text: string; space: boolean };

export function words(line: string): Word[] {
	const chunks = line.trim().split(/\s+/);
	return chunks.map((text, index) => ({ text, space: index < chunks.length - 1 }));
}
