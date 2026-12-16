# Third-party notices

This workspace is a port of code and behaviour from several projects. Ship the
licence texts of the dependencies with any binary release; the entries below
are the ones that need special attention.

| Component | Used for | Licence |
|---|---|---|
| IPADIC (via lindera `ja` feature) | Japanese morphological dictionary | See IPADIC licence (NAIST) |
| CC-CEDICT (via lindera `zh` feature) | Chinese segmentation | CC BY-SA 4.0 |
| lingua | Language detection (`detect` feature) | Apache-2.0 |
| es-hangul | Korean romanization rules ported to `lyrics_romanization::ko` | MIT |
| kuroshiro / kuromoji | Behavioural reference for Japanese romanization | MIT / Apache-2.0 |
| pinyin-pro | Behavioural reference for Chinese romanization | MIT |
| tinyld | Behavioural reference for detection heuristics | MIT |

The Rust dependencies (axum, tokio, reqwest, serde, lindera, pinyin, lingua,
brotli, flate2, ...) carry their own licences; run
`cargo metadata` / `cargo deny` if you need the complete list.
