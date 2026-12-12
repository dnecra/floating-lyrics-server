//! Stable video ids and cache-path safety.

use sha1::{Digest, Sha1};

/// `StableVideoId(title, artist, album, sourceApp)` from the C# bridge.
/// The hash is lowercase hex of SHA-1 over UTF-8 bytes.
pub fn stable_video_id(title: &str, artist: &str, album: &str, source_app: &str) -> String {
    let raw = format!("{source_app}\n{title}\n{artist}\n{album}");
    let mut hasher = Sha1::new();
    hasher.update(raw.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(40);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Q4 fix: reject ids that could escape `LYRICS_DIR` when used as a file name.
pub fn is_safe_video_id(video_id: &str) -> bool {
    !video_id.is_empty()
        && !video_id.contains("..")
        && !video_id.contains('/')
        && !video_id.contains('\\')
        && !video_id.contains('\0')
        && !video_id.contains(':')
        && video_id != "."
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_matches_reference_vectors() {
        // Reference values produced by Node:
        // crypto.createHash('sha1').update(`${app}\n${title}\n${artist}\n${album}`).digest('hex')
        assert_eq!(
            stable_video_id("Title", "Artist", "Album", "Spotify.exe"),
            "63d81249aacf47ee142943c7684c3703188626cd"
        );
        assert_eq!(
            stable_video_id("夜に駆ける", "YOASOBI", "THE BOOK", "Chrome"),
            "f2ce68b9a97b2417248a3651d4b7d95665c6832a"
        );
        assert_eq!(
            stable_video_id("", "", "", ""),
            "7c338ed2840d2bf55f9f5e4eed04f66c80840eb3"
        );
    }

    #[test]
    fn safe_ids() {
        assert!(is_safe_video_id("abc123"));
        assert!(!is_safe_video_id("../x"));
        assert!(!is_safe_video_id("a/b"));
        assert!(!is_safe_video_id("a\\b"));
        assert!(!is_safe_video_id("a\0b"));
    }
}
