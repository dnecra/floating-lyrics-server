//! Prints SMTC bridge payloads as NDJSON, matching the C# helper's stdout.
//!
//! Used for the side-by-side shadow run described in plan.md §7 (T7):
//! `SMTC_SOURCE=replay:session.ndjson cargo run -p lyrics-smtc --bin smtc-dump`.

fn main() {
    let spec = std::env::var("SMTC_SOURCE").ok();
    let mut source = lyrics_smtc::create_source(spec.as_deref());
    while let Some(payload) = source.next_payload() {
        match serde_json::to_string(&payload) {
            Ok(line) => println!("{line}"),
            Err(error) => eprintln!("[SMTC-DUMP] serialize error: {error}"),
        }
    }
}
