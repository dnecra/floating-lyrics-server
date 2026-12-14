<script lang="ts">
	import { onMount } from 'svelte';
	import { server } from './connection.svelte.ts';
	import { settings } from './settings.svelte.ts';
	import { readStoredJson, writeStoredJson } from './storage';

	const KEY = 'lyricScrollerDebug';
	let open = $state(readStoredJson(KEY) === true);
	let now = $state(Date.now());
	let copied = $state('Copy report');

	function toggle() {
		open = !open;
		writeStoredJson(KEY, open);
	}
	function keydown(e: KeyboardEvent) {
		if (e.key.toLowerCase() === 'd' && !e.ctrlKey && !e.metaKey && !e.altKey && !e.repeat) toggle();
	}
	onMount(() => {
		const timer = setInterval(() => (now = Date.now()), 500);
		return () => clearInterval(timer);
	});

	const ms = (value: number | null | undefined) => (value == null ? '-' : `${Math.round(value)} ms`);
	const clock = (s: number) =>
		`${Math.floor(s / 60)}:${(s % 60).toFixed(2).padStart(5, '0')}`;
	const line = $derived(`${server.active + 1}/${server.lines.length}`);

	const groups = $derived.by(() => {
		if (!open) return [];
		const d = server.debug;
		const song = server.song;
		const current = server.lines[server.active];
		const next = server.lines[server.active + 1];
		const cover = server.coverSrc;
		return [
			['Connection', [
				['status', server.status],
				['url', d.url],
				['retries', d.retries],
				['messages', d.messages],
				['last message', d.lastAt ? `${d.lastType}, ${ms(Math.max(0, now - d.lastAt))} ago` : '-']
			]],
			['Song', [
				['title', song?.title || '-'],
				['artist', song?.artist || '-'],
				['album', song?.album || '-'],
				['videoId', song?.videoId || '-'],
				['music eligible', String(song?.isMusicEligible ?? '-')],
				['cover', !cover ? 'none' : cover.startsWith('data:') ? 'data URL' : 'proxied']
			]],
			['Playback', [
				['state', server.paused ? 'paused' : 'playing'],
				['time', `${clock(server.elapsed)} / ${clock(server.duration)}`],
				['drift', ms(d.driftMs)],
				['sample age', ms(d.sampleAgeMs)]
			]],
			['Lyrics', [
				['state', server.lyricsState],
				['request', d.fetch],
				['line', line],
				['line start', current ? clock(current.t / 1000) : '-'],
				['next line in', next ? ms(next.t - server.elapsed * 1000) : '-']
			]],
			['Display', [
				['layout', `${settings.position}, ${Math.round(settings.width)}rem, ${settings.zoom}x`],
				['theme', `${settings.colorTheme}, cover seed ${server.coverSeed?.toString(16) ?? '-'}`],
				['style', `${settings.fontWeightPreset}, bg ${settings.backgroundPreset}, romaji ${settings.romanizationMode}`]
			]]
		] as [string, [string, string | number][]][];
	});

	async function copy() {
		try {
			await navigator.clipboard.writeText(JSON.stringify({ groups, log: server.debug.log }, null, 2));
			copied = 'Copied';
		} catch {
			copied = 'Copy blocked, select the text';
		}
		setTimeout(() => (copied = 'Copy report'), 2000);
	}
</script>

<svelte:window onkeydown={keydown} />

<div class="debug" data-debug data-status={server.status}>
	<button class="pill" type="button" onclick={toggle} aria-expanded={open} title="Debug info (D)">
		<span class="dot" aria-hidden="true"></span>
		{server.status} · lyrics {server.lyricsState} · line {line}
	</button>
	{#if open}
		<div class="panel">
			{#each groups as [name, rows] (name)}
				<h2>{name}</h2>
				<dl>
					{#each rows as [label, value] (label)}
						<dt>{label}</dt>
						<dd>{value}</dd>
					{/each}
				</dl>
			{/each}
			<h2>Events</h2>
			{#each server.debug.log as entry, i (i)}
				<p>{entry}</p>
			{/each}
			<button class="pill" type="button" onclick={copy}>{copied}</button>
		</div>
	{/if}
</div>

<style>
	.debug {
		position: absolute;
		top: 14px;
		left: 16px;
		z-index: 30;
		max-width: calc(100% - 32px);
		color: rgba(255, 255, 255, 0.78);
		font-size: 11px;
		font-weight: 500;
		font-variant-numeric: tabular-nums;
	}
	.pill {
		display: flex;
		align-items: center;
		gap: 8px;
		padding: 4px 10px;
		border: 1px solid rgba(255, 255, 255, 0.1);
		border-radius: 999px;
		background: rgba(18, 18, 18, 0.9);
		color: inherit;
		font: inherit;
		cursor: pointer;
	}
	.dot {
		width: 7px;
		height: 7px;
		border-radius: 50%;
		background: #e06a6a;
	}
	[data-status='open'] .dot {
		background: #6fd38b;
	}
	[data-status='connecting'] .dot {
		background: #e0b45c;
	}
	.panel {
		width: 340px;
		max-width: 100%;
		max-height: calc(100dvh - 60px);
		margin-top: 6px;
		padding: 10px 12px;
		overflow: auto;
		overflow-wrap: anywhere;
		border: 1px solid rgba(255, 255, 255, 0.12);
		border-radius: 10px;
		background: rgba(12, 12, 12, 0.96);
		user-select: text;
		-webkit-user-select: text;
	}
	h2 {
		margin: 8px 0 3px;
		color: #fff;
		font-size: 11px;
		font-weight: 700;
	}
	dl {
		display: grid;
		grid-template-columns: 88px minmax(0, 1fr);
		gap: 2px 8px;
	}
	dt {
		color: rgba(255, 255, 255, 0.5);
	}
	.panel .pill {
		margin-top: 10px;
	}
</style>
