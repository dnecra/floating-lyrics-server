# floating-lyrics-server

Rust port of the Node `lyric-server` + C# SMTC helper + JS romanization stack.

## Workspace

```
Cargo.toml                 workspace
crates/
  lyric-server/            bin: axum HTTP + WebSocket, song state, static files,
                           config, logger wiring
  lyrics-api/              lib: axum lyrics routes + image proxy
  lyrics-core/             lib: LRC/text/matching/providers/caches/pipeline
  lyrics-romanization/         lib: detection + ja/zh/ko romanization
  lyrics-smtc/             lib: media source (Windows / replay / mock / stub)
client/                    SvelteKit lyric UI (served under /lyrics/)
.github/workflows/release.yml  release build, smoke test and GitHub release
```

The lyric UI (Svelte components, settings/theme helpers and the lyrics-sync
store) lives in `client/src/lib/lyrics-frontend/`.

## Build and test

```powershell
cargo build --workspace
cargo test --workspace
```

The server enables Japanese, Chinese and Korean romanization and language
detection by default: `lyrics-romanization` ships with the `ja`, `zh` and `detect`
features as its defaults in `crates/lyrics-romanization/Cargo.toml`.
Detection decides which lyric lines actually contain non-English text, so only
those are translated. The features stay optional at the crate level so a
standalone `lyrics-romanization` build can skip the heavy lindera/pinyin/lingua
dependencies:

```powershell
cargo test -p lyrics-romanization --no-default-features --features detect   # lingua language detection
cargo test -p lyrics-romanization --no-default-features --features ja,zh    # Japanese/Chinese romanization tests
```

Korean romanization is in-tree and always available.

## Run

```powershell
cargo run -p lyric-server
```

The `lyric-server` build script compiles the Svelte client with npm on every
build (the client is always rebuilt, never skipped) and embeds it in the binary,
so Node.js is required to build the server.

Environment variables keep the Node names and defaults: `PORT`, `HOST`,
`PUBLIC_DIR`, `LYRICS_DIR`, `IMAGE_*`,
`TRANSLATION_INMEMORY_MAX_ENTRIES`, `ROMANIZATION_INMEMORY_MAX_ENTRIES`,
`LYRICS_INMEMORY_MAX_ENTRIES`.
Test-only overrides: `LRC_RED_BASE_URL`, `LRCLIB_BASE_URL`, `TRANSLATE_BASE_URL`,
`SMTC_SOURCE` (`replay:<file.ndjson>`, `mock`, `stub`).

`SMTC_HELPER_PATH`, the romanization unload/GC variables, `SMTC_MIN_ARTWORK_PX`,
`LYRICS_CACHE_HIT_TTL` and `MAX_RECENT_LYRICS_CACHE_HITS` are accepted and
ignored (the helper process and JS module unloading no longer exist).

## Lyrics providers

- `lrc.red` (https://lrc.red) is the primary provider: catalog search, then
  `/s/{isrc}.lrc`. Enhanced LRC is split into `wordSyncedLyrics` plus a
  line-level `syncedLyrics` fallback.
- LRCLIB is the fallback. It is also consulted when lrc.red only has
  line-synced lyrics and LRCLIB may have word-synced ones.
- Word-synced lyrics are always preferred over line-synced ones; plain
  (untimed) lyrics are never served or cached.
- A cached song is served from the cache without asking the providers again.
  Only a lyrics-candidate request re-fetches, and the picked candidate
  overwrites the cache (a fetch that started earlier never overwrites it).
  Candidate swaps are logged with the shown index and the total count.
- lrc.red's sync model (`word` / `line` / `none`) is represented internally by
  `LyricSync`; the client-facing JSON keys are unchanged.

## Behaviour notes

- API routes, JSON shapes, WebSocket messages, cache file formats and the
  static-file semantics follow the Node implementation.
- The C# helper's SMTC polling is in-process (`lyrics-smtc` crate); the NDJSON pipe,
  `%TEMP%` extraction and reconnect supervisor are gone.
- `videoId` hashing (SHA-1 over `sourceApp\ntitle\nartist\nalbum`), Jaro-Winkler
  over UTF-16 units and the non-transitive V8 sort are reproduced explicitly.
- Quirk fixes enabled: path traversal via `videoId` is rejected, in-flight
  waiter failures return the same 404, and romanization/translation cache
  entries record a source hash.
- The image proxy stays open by default; set `IMAGE_PROXY_BLOCK_PRIVATE=1` to
  block private address literals.

## Status / remaining work

Implemented and unit-tested: song-state machine, HTTP/WS server, static file
serving (ETag/304/compression), image proxy cache, LRC/text/matching helpers,
the lrc.red and LRCLIB clients (with end-to-end mock tests), translation batching,
disk caches, and the lyrics pipeline.

Implemented with exhaustive verification: Korean romanization (61k cases, 0
mismatches against es-hangul).

Implemented and smoke-tested live on this machine: the in-process Windows SMTC
source (`cargo test -p lyrics-smtc -- --ignored`).

Still open (all require a real machine / network):
- Windows SMTC shadow run against the C# helper, Spotify/Chrome/Edge/
  foobar2000/dual-player scenarios.
- Romanization parity reports: Japanese/Chinese diff review.
- Full conformance and soak suites, and recording real upstream responses.
