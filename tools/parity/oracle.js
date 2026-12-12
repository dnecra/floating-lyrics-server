#!/usr/bin/env node
/**
 * Differential parity oracle (plan.md §7 T3).
 *
 * Loads the *original* Node implementation with stubbed dependencies, feeds
 * deterministic random inputs to both Node and the Rust port, and compares
 * the results. Run from anywhere:
 *
 *     node lyrics-server-rust/tools/parity/oracle.js
 */
'use strict';

const fs = require('fs');
const path = require('path');
const Module = require('module');
const { spawnSync } = require('child_process');

const parityDir = __dirname;
const rustRoot = path.resolve(parityDir, '..', '..');
const repoRoot = path.resolve(rustRoot, '..');

// ---------------------------------------------------------------------------
// 1. Load the Node implementation with its heavy dependencies stubbed.
// ---------------------------------------------------------------------------
const lyricsSource = fs.readFileSync(path.join(repoRoot, 'lib', 'lyrics.js'), 'utf8');
const exposed = [
    'parseSyncedLyricsForRomanization',
    'normalizeLyricsDataForCache',
    'sanitizeLyricsCacheData',
    'normalizeTitleForComparison',
    'computeTitleMatchScore',
    'filterLyricsResults',
    'selectBestMatch',
    'normalizeTitleForLyricsFallback',
    'buildLyricsCandidateKey',
    'isLyricsCandidateUsable',
    'getLyricsProvider',
];
const tmpFile = path.join(parityDir, `.oracle-lyrics.${process.pid}.tmp.js`);
fs.writeFileSync(tmpFile, `${lyricsSource}\nmodule.exports.__oracle = { ${exposed.join(', ')} };\n`);

const originalLoad = Module._load;
Module._load = function (request, parent, isMain) {
    if (request === 'axios') return { get: async () => ({}) };
    if (request === './logger') return require(path.join(repoRoot, 'lib', 'logger.js'));
    if (request === './text-utils') return require(path.join(repoRoot, 'lib', 'text-utils.js'));
    if (request === './musixmatch') return { fetchMusixmatchLyrics: async () => null };
    return originalLoad.call(this, request, parent, isMain);
};

let lyrics;
try {
    lyrics = require(tmpFile);
} finally {
    Module._load = originalLoad;
    fs.unlinkSync(tmpFile);
}
const inner = lyrics.__oracle;
const { jaroWinkler, normalizeExcludedLanguageCodes } = require(path.join(repoRoot, 'lib', 'text-utils.js'));

// ---------------------------------------------------------------------------
// 2. Deterministic case generation.
// ---------------------------------------------------------------------------
function mulberry32(seed) {
    return function () {
        seed |= 0;
        seed = (seed + 0x6D2B79F5) | 0;
        let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
        t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
        return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
}
const random = mulberry32(0xC0FFEE);
const pick = (items) => items[Math.floor(random() * items.length)];
const int = (max) => Math.floor(random() * max);

const ALPHABET = [
    'a', 'b', 'Z', '0', '9', ' ', '-', '_', '.', ',', ':', ';', '(', ')', '[', ']',
    'é', 'ñ', 'ü', '東', '京', 'こ', 'ん', '한', '글', '😀', 'İ', 'ß', '\n', '\r', '/',
];
function randomString(maxLength = 20) {
    const length = int(maxLength + 1);
    let out = '';
    for (let i = 0; i < length; i += 1) out += pick(ALPHABET);
    return out;
}
function randomNumeric() {
    return pick([
        '', ' ', '12', '12.5', '12abc', 'abc', '.5', '-3.5e2x', '1e', 'Infinity', 'NaN',
        ' 42 ', '0x10', '007', '-0', '1.2.3',
    ]);
}
function randomLine() {
    return {
        time: pick([0, 1.5, 12.34, -2, NaN, '3.2', null, 61.999]),
        text: randomString(12),
        isEmpty: pick([true, false, undefined]),
        sourceIndex: pick([0, 1, 5, undefined]),
    };
}
function randomLrc() {
    if (random() < 0.2) {
        const lines = [];
        for (let i = 0; i < int(4); i += 1) lines.push(randomLine());
        return lines;
    }
    const parts = [];
    for (let i = 0; i < int(6); i += 1) {
        const kind = int(4);
        if (kind === 0) parts.push(`[00:0${int(10)}.${int(1000)}] ${randomString(10)}`);
        else if (kind === 1) parts.push(`[01:02.5] ${randomString(6)}`);
        else if (kind === 2) parts.push(randomString(8));
        else parts.push(`[00:01.00][00:02.00] ${randomString(6)}`);
    }
    return parts.join(pick(['\n', '\r\n', '\n\n']));
}
function randomDataObject() {
    const data = {};
    const keys = ['syncedLyrics', 'syncLyrics', 'synced', 'wordSyncedLyrics', 'plainLyrics', 'plain', 'lyrics', 'provider', 'unknown'];
    for (const key of keys) {
        if (random() < 0.4) {
            data[key] = pick([
                randomString(),
                [randomLine()],
                [randomLine(), randomLine()],
                null,
                0,
                '  ',
                'LRCLIB',
            ]);
        }
    }
    return data;
}
function randomResults() {
    const results = [];
    for (let i = 0; i < int(8); i += 1) {
        const item = { artistName: randomString(10), trackName: randomString(10) };
        if (random() < 0.7) item.duration = pick([0, 100, 200.5, 201, 215, 300]);
        if (random() < 0.5) item.syncedLyrics = pick(['', '[00:01.00] x']);
        if (random() < 0.3) item.syncLyrics = '[00:01.00] y';
        if (random() < 0.4) item.plainLyrics = 'plain';
        if (random() < 0.2) item.instrumental = true;
        if (random() < 0.3) item.provider = pick(['lrclib', 'musixmatch']);
        results.push(item);
    }
    return results;
}

const cases = [];
function add(fn, args) {
    cases.push({ fn, args });
}
for (let i = 0; i < 200; i += 1) {
    const a = randomString();
    const b = randomString();
    add('jw', [a, b]);
    add('parsefloat', [randomNumeric()]);
    add('parseint', [randomNumeric(), pick([10, 10, 16, 2])]);
    add('exclusions', [pick([[a, b], `${a},${b}`, null, 0, true])]);
    add('titlenorm', [a]);
    add('titlescore', [a, b]);
    add('fallbacktitle', [a]);
    add('lrc', [randomLrc()]);
    add('norm', [randomDataObject()]);
    add('sanitize', [randomDataObject()]);
    const results = randomResults();
    const artist = randomString(10);
    const title = randomString(10);
    const duration = pick([0, 100, 200, 250.5]);
    add('filter', [results, artist, title, duration]);
    add('select', [results, duration]);
    add('candkey', [results[0] || {}]);
    add('usable', [results[0] || {}, duration]);
    add('provider', [[{ provider: a }, b, null]]);
}

// ---------------------------------------------------------------------------
// 3. Node oracle.
// ---------------------------------------------------------------------------
function oracle(c) {
    switch (c.fn) {
        case 'jw': return jaroWinkler(c.args[0], c.args[1]);
        case 'parsefloat': return parseFloat(c.args[0]);
        case 'parseint': return parseInt(c.args[0], c.args[1]);
        case 'exclusions': return normalizeExcludedLanguageCodes(c.args[0]);
        case 'titlenorm': return inner.normalizeTitleForComparison(c.args[0]);
        case 'titlescore': return inner.computeTitleMatchScore(c.args[0], c.args[1]);
        case 'fallbacktitle': return inner.normalizeTitleForLyricsFallback(c.args[0]);
        case 'lrc': return inner.parseSyncedLyricsForRomanization(c.args[0]);
        case 'norm': return inner.normalizeLyricsDataForCache(c.args[0]);
        case 'sanitize': return inner.sanitizeLyricsCacheData(c.args[0]);
        case 'filter': return inner.filterLyricsResults(c.args[0], c.args[1], c.args[2], c.args[3]);
        case 'select': return inner.selectBestMatch(c.args[0], c.args[1]);
        case 'candkey': return inner.buildLyricsCandidateKey(c.args[0]);
        case 'usable': return inner.isLyricsCandidateUsable(c.args[0], c.args[1]);
        case 'provider': return inner.getLyricsProvider(...c.args[0]);
        default: throw new Error(`unknown oracle fn ${c.fn}`);
    }
}

// ---------------------------------------------------------------------------
// 4. Run the Rust oracle and compare.
// ---------------------------------------------------------------------------
const input = `${cases.map((c) => JSON.stringify(c)).join('\n')}\n`;
const rust = spawnSync('cargo', ['run', '-q', '-p', 'lyrics-core', '--example', 'oracle'], {
    cwd: rustRoot,
    input,
    encoding: 'utf8',
    maxBuffer: 128 * 1024 * 1024,
});
if (rust.status !== 0) {
    console.error(rust.stderr || 'cargo run failed');
    process.exit(1);
}
const outputs = rust.stdout.replace(/\r\n/g, '\n').trim().split('\n');
if (outputs.length !== cases.length) {
    console.error(`expected ${cases.length} outputs, got ${outputs.length}`);
    process.exit(1);
}

const failures = [];
function compare(expected, actual, pathStr) {
    if (failures.length > 10) return;
    if (typeof expected === 'number' && typeof actual === 'number') {
        if (Number.isNaN(expected) && Number.isNaN(actual)) return;
        if (Math.abs(expected - actual) > 1e-12) {
            failures.push(`${pathStr}: expected ${expected}, got ${actual}`);
        }
        return;
    }
    if (Array.isArray(expected) || Array.isArray(actual)) {
        if (!Array.isArray(expected) || !Array.isArray(actual)) {
            failures.push(`${pathStr}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
            return;
        }
        if (expected.length !== actual.length) {
            failures.push(`${pathStr}: length ${expected.length} vs ${actual.length}`);
            return;
        }
        expected.forEach((value, index) => compare(value, actual[index], `${pathStr}[${index}]`));
        return;
    }
    if (expected && actual && typeof expected === 'object' && typeof actual === 'object') {
        const expectedKeys = Object.keys(expected);
        const actualKeys = Object.keys(actual);
        if (expectedKeys.length !== actualKeys.length || expectedKeys.some((key, i) => key !== actualKeys[i])) {
            // Key order matters for JSON-shaped output but not for equality;
            // compare sets and then values.
            const missing = expectedKeys.filter((key) => !(key in actual));
            const extra = actualKeys.filter((key) => !(key in expected));
            if (missing.length || extra.length) {
                failures.push(`${pathStr}: key mismatch missing=${missing} extra=${extra}`);
                return;
            }
        }
        expectedKeys.forEach((key) => compare(expected[key], actual[key], `${pathStr}.${key}`));
        return;
    }
    if (expected !== actual) {
        failures.push(`${pathStr}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
    }
}

cases.forEach((c, index) => {
    // Mirror the JSON roundtrip the Rust side sees (NaN/Infinity -> null,
    // undefined object properties dropped).
    const expected = JSON.parse(JSON.stringify(oracle(c)));
    let actual;
    try {
        actual = JSON.parse(outputs[index]);
    } catch {
        failures.push(`case ${index} (${c.fn}): invalid Rust output ${outputs[index]}`);
        return;
    }
    compare(expected, actual, `${index}:${c.fn}`);
});

if (failures.length > 0) {
    console.error(`PARITY FAILED: ${failures.length} mismatch(es)`);
    failures.forEach((failure) => console.error(`  ${failure}`));
    process.exit(1);
}
console.log(`parity OK: ${cases.length} cases matched`);
