import { BLANK_TARGET_GAP_MS, GAP_FILL_THRESHOLD_MS, PLAIN_LINE_MS } from './timing';
import type { DisplayWord, Line, TimedGroup, TimedWord } from './types';
import { isNote, words } from './words';

const LOOSE = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Thai}]/u;
const ROW_DELAY = 240;

const wordDelay = (i: number, count: number, start: number) =>
	Math.round(start + i * Math.min(55, 600 / Math.max(1, count)));

function tokenizePlain(text: string, startMs: number): DisplayWord[] {
	const list = words(text);
	return list.map((w, i) => ({
		text: w.text,
		space: w.space,
		loose: LOOSE.test(w.text),
		note: isNote(w.text),
		delayMs: wordDelay(i, list.length, startMs)
	}));
}

function tokenizeTimed(chunks: TimedWord[], startMs: number): TimedGroup[] {
	const tokens: { text: string; word: boolean; t: number }[] = [];
	for (const chunk of chunks) {
		for (const part of chunk.text.match(/\s+|[^\s]+/g) ?? []) {
			tokens.push({ text: part, word: !/^\s+$/.test(part), t: chunk.t });
		}
	}
	const count = tokens.length;
	const out: TimedGroup[] = [];
	tokens.forEach(({ text, word, t }, k) => {
		const last = out.at(-1);
		if (!word) {
			out.push(text);
		} else {
			const part = {
				text,
				t,
				k,
				loose: LOOSE.test(text),
				note: isNote(text),
				delayMs: wordDelay(k, count, startMs)
			};
			if (Array.isArray(last) && !part.loose) last.push(part);
			else out.push([part]);
		}
	});
	return out;
}

/** Pre-computes all word tokens for a line array once on load/update. */
function hydrateTokens(lines: Line[]): Line[] {
	return lines.map((line) => {
		if (line.blank) return line;
		const text = line.text?.trim() ? line.text : (line.words?.map((w) => w.text).join('') ?? '');
		const hasRoma = !!line.roma;
		const textStart = hasRoma ? 80 + ROW_DELAY : 80;
		const out: Line = { ...line, text };
		if (hasRoma) out.romaWords = tokenizePlain(line.roma!, 80);
		if (line.words?.length) out.timedGroups = tokenizeTimed(line.words, textStart);
		else if (text) out.displayWords = tokenizePlain(text, textStart);
		if (line.tr) out.trWords = tokenizePlain(line.tr, 80 + ROW_DELAY * (hasRoma ? 2 : 1));
		return out;
	});
}

// --- Legacy fallback parser (used only if an older server omits `payload.lines`) ---

type TimedLine = { t: number; text: string; sourceIndex: number; words?: TimedWord[] };
const LRC_LINE = /^\[(\d+):(\d+)(?:[.:](\d+))?\](.*)$/;
const WORD_TAG = /<(\d+):(\d+)(?:[.:](\d+))?>/g;

function tagMs(minutes: string, seconds: string, fraction: string | undefined): number {
	const ms = fraction ? Number(fraction.padEnd(3, '0').slice(0, 3)) : 0;
	return (Number(minutes) * 60 + Number(seconds)) * 1000 + ms;
}

function splitWordTags(source: string, lineMs: number): { text: string; words: TimedWord[] } {
	if (!source.includes('<')) return { text: source, words: [] };
	const list: TimedWord[] = [];
	let text = '';
	let cursor = 0;
	let time = lineMs;
	const push = (chunk: string, at: number) => {
		if (!chunk) return;
		let value = chunk;
		if (!text || /\s$/.test(text)) value = value.replace(/^\s+/, '');
		if (!value) return;
		text += value;
		list.push({ t: at, text: value });
	};
	WORD_TAG.lastIndex = 0;
	let match: RegExpExecArray | null;
	while ((match = WORD_TAG.exec(source))) {
		push(source.slice(cursor, match.index), time);
		time = tagMs(match[1], match[2], match[3]);
		cursor = match.index + match[0].length;
	}
	push(source.slice(cursor), time);
	return { text, words: list };
}

export function parseLrc(source: string): TimedLine[] {
	const lines: TimedLine[] = [];
	source.split(/\r?\n/).forEach((raw, sourceIndex) => {
		const match = LRC_LINE.exec(raw);
		if (!match) return;
		const t = tagMs(match[1], match[2], match[3]);
		const { text, words: timed } = splitWordTags(match[4], t);
		lines.push({ t, text: text.trim(), sourceIndex, ...(timed.length ? { words: timed } : {}) });
	});
	return lines;
}

function parseAssist(value: unknown): TimedLine[] | null {
	if (typeof value === 'string') return parseLrc(value);
	if (!Array.isArray(value)) return null;
	const out: TimedLine[] = [];
	for (const entry of value as { time?: unknown; t?: unknown; text?: unknown; sourceIndex?: unknown }[]) {
		if (!entry || typeof entry.text !== 'string') continue;
		const time = Number(entry.time ?? entry.t);
		if (!Number.isFinite(time)) continue;
		out.push({
			t: Math.round(time * 1000),
			text: entry.text.trim(),
			sourceIndex: Number.isInteger(entry.sourceIndex) ? Number(entry.sourceIndex) : -1
		});
	}
	return out;
}

function firstString(...values: unknown[]): string {
	for (const value of values) {
		if (typeof value === 'string' && value.trim()) return value;
	}
	return '';
}

function mergeAndInjectBlanks(lines: Line[], durationSeconds: number): Line[] {
	const collapsed = lines.filter((line, i) => !(line.blank && lines[i - 1]?.blank));
	if (collapsed[0]?.blank && collapsed[0].t > 0) collapsed[0] = { ...collapsed[0], t: 0 };
	if (!collapsed.length) return collapsed;

	const isBlank = (line: Line | undefined) => !line || !!line.blank || isNote(line.text ?? '');
	const out: Line[] = [];
	if (!isBlank(collapsed[0]) && collapsed[0].t > 0) {
		out.push({ t: 0, text: '', blank: true, injected: 'leading' });
	}
	for (let i = 0; i < collapsed.length; i++) {
		const line = collapsed[i];
		out.push(line);
		const next = collapsed[i + 1];
		if (!next || isBlank(line) || isBlank(next)) continue;
		if (next.t - line.t <= GAP_FILL_THRESHOLD_MS) continue;
		const blankTime = line.t + BLANK_TARGET_GAP_MS;
		if (blankTime < next.t) out.push({ t: blankTime, text: '', blank: true, injected: 'mid' });
	}
	const last = collapsed[collapsed.length - 1];
	if (!isBlank(last)) {
		const limit = durationSeconds > 0 ? durationSeconds * 1000 : 0;
		let trailing = last.t + BLANK_TARGET_GAP_MS;
		if (limit > 0 && trailing > limit) trailing = Math.max(0, limit - 50);
		out.push({ t: trailing, text: '', blank: true, injected: 'trailing' });
	}
	return out;
}

/**
 * Normalizes a lyrics payload into pre-tokenized `Line[]`.
 * Fast path: uses the backend's canonical `data.lines` directly without re-parsing LRC.
 */
export function lyricsToLines(data: unknown, durationSeconds = 0): Line[] {
	if (!data || typeof data !== 'object') return [];
	const raw = data as Record<string, unknown>;

	// Canonical backend-parsed lines fast path (zero LRC regex parsing on the client).
	if (Array.isArray(raw.lines) && raw.lines.length > 0) {
		return hydrateTokens(raw.lines as Line[]);
	}

	const wordSynced = firstString(raw.wordSyncedLyrics, raw.wordSyncLyrics, raw.wordSynced);
	const synced = firstString(raw.syncedLyrics, raw.syncLyrics, raw.synced);
	let main = wordSynced ? parseLrc(wordSynced) : [];
	if (!main.length && synced) main = parseLrc(synced);
	const roma = parseAssist(raw.romanizedSyncedLyrics ?? raw.romanizedLyrics);
	let translation = parseAssist(raw.translatedSyncedLyrics ?? raw.translatedLines);

	if (!main.length && translation?.length) {
		main = translation;
		translation = null;
	}
	if (!main.length) {
		const plain = firstString(raw.plainLyrics, raw.plain, raw.lyrics);
		if (plain) {
			main = plain
				.split(/\r?\n/)
				.map((text, sourceIndex) => ({ t: sourceIndex * PLAIN_LINE_MS, text: text.trim(), sourceIndex }))
				.filter((line) => line.text);
		}
	}
	if (!main.length) return [];

	const mapAssist = (entries: TimedLine[] | null) => {
		const bySource = new Map<number, string>();
		const byTime = new Map<number, string>();
		for (const e of entries ?? []) {
			if (!e.text) continue;
			if (e.sourceIndex >= 0) bySource.set(e.sourceIndex, e.text);
			byTime.set(e.t, e.text);
		}
		return (line: TimedLine) => bySource.get(line.sourceIndex) ?? byTime.get(line.t) ?? '';
	};
	const resolveRoma = mapAssist(roma);
	const resolveTr = mapAssist(translation);

	const mapped = main
		.slice()
		.sort((a, b) => a.t - b.t)
		.map((line) => {
			const romaText = resolveRoma(line);
			const trText = resolveTr(line);
			const out: Line = { t: line.t, text: line.text, blank: isNote(line.text) };
			if (line.words?.length) out.words = line.words;
			if (romaText && romaText !== line.text) out.roma = romaText;
			if (trText && trText !== line.text && trText !== romaText) out.tr = trText;
			return out;
		});
	return hydrateTokens(mergeAndInjectBlanks(mapped, durationSeconds));
}
