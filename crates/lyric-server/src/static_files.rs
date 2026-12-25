//! Embedded SPA serving (with one-time cached Brotli/Gzip compression) and
//! safe disk fallback for static files.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use parking_lot::Mutex;

const STATIC_COMPRESSION_MIN_BYTES: usize = 1024;

pub fn mime_for_extension(ext: &str) -> &'static str {
    match ext {
        ".html" => "text/html; charset=UTF-8",
        ".css" => "text/css; charset=UTF-8",
        ".js" => "application/javascript; charset=UTF-8",
        ".webmanifest" => "application/manifest+json",
        ".json" => "application/json",
        ".png" => "image/png",
        ".jpg" | ".jpeg" => "image/jpeg",
        ".gif" => "image/gif",
        ".svg" => "image/svg+xml",
        ".ico" => "image/x-icon",
        ".webp" => "image/webp",
        ".webm" => "audio/webm",
        ".woff2" => "font/woff2",
        ".woff" => "font/woff",
        _ => "application/octet-stream",
    }
}

fn is_compressible_extension(ext: &str) -> bool {
    matches!(ext, ".html" | ".css" | ".js" | ".json" | ".webmanifest" | ".svg")
}

fn text_response(message: &'static str, status: StatusCode) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")],
        message,
    )
        .into_response()
}

pub fn not_found() -> Response {
    text_response("404 Not Found", StatusCode::NOT_FOUND)
}

fn forbidden() -> Response {
    text_response("Forbidden", StatusCode::FORBIDDEN)
}

pub fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

fn is_within(root: &Path, candidate: &Path) -> bool {
    let root = lexical_normalize(root);
    let candidate = lexical_normalize(candidate);
    let root_parts: Vec<String> = root
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect();
    let cand_parts: Vec<String> = candidate
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect();
    cand_parts.len() >= root_parts.len() && cand_parts[..root_parts.len()] == root_parts[..]
}

fn pick_content_encoding(accept_encoding: Option<&str>) -> Option<&'static str> {
    let value = accept_encoding.unwrap_or("").to_ascii_lowercase();
    let has = |token: &str| {
        value
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
            .any(|part| part == token)
    };
    if has("br") {
        return Some("br");
    }
    if has("gzip") {
        return Some("gzip");
    }
    None
}

fn header_str(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn compress(data: &[u8], encoding: &str) -> std::io::Result<Bytes> {
    match encoding {
        "br" => {
            let mut out = Vec::new();
            {
                let mut writer = brotli::CompressorWriter::new(&mut out, 4096, 5, 22);
                writer.write_all(data)?;
            }
            Ok(Bytes::from(out))
        }
        "gzip" => {
            let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(6));
            encoder.write_all(data)?;
            Ok(Bytes::from(encoder.finish()?))
        }
        _ => Ok(Bytes::copy_from_slice(data)),
    }
}

/// Embedded Vite + Svelte 5 SPA built into `$OUT_DIR/lyric-client/lyrics/...`.
#[derive(rust_embed::RustEmbed)]
#[folder = "$OUT_DIR/lyric-client"]
struct ClientAssets;

/// Memoizes compressed `Bytes` for immutable embedded assets so each asset is
/// compressed at most once per encoding over the process lifetime.
fn cached_compressed(key: &str, encoding: &'static str, raw: &[u8]) -> Option<Bytes> {
    static CACHE: OnceLock<Mutex<HashMap<(String, &'static str), Bytes>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let cache_key = (key.to_string(), encoding);
    if let Some(hit) = cache.lock().get(&cache_key) {
        return Some(hit.clone());
    }
    let compressed = compress(raw, encoding).ok()?;
    cache.lock().insert(cache_key, compressed.clone());
    Some(compressed)
}

pub fn embedded_client_available() -> bool {
    ClientAssets::get("lyrics/index.html").is_some()
}

pub fn serve_embedded(method: &Method, uri: &Uri, headers: &HeaderMap) -> Response {
    let Some(decoded) = percent_decode(uri.path()) else {
        return not_found();
    };
    let mut key = decoded.trim_start_matches('/').to_string();
    if key.split('/').any(|segment| segment == "..") {
        return forbidden();
    }
    if key.ends_with('/') {
        key.push_str("index.html");
    }
    let Some(file) = ClientAssets::get(&key) else {
        return not_found();
    };

    let ext = Path::new(&key)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))
        .unwrap_or_default();
    let is_compressible = is_compressible_extension(&ext) && file.data.len() >= STATIC_COMPRESSION_MIN_BYTES;
    let encoding = is_compressible
        .then(|| pick_content_encoding(header_str(headers, header::ACCEPT_ENCODING)))
        .flatten();

    let hash: String = file
        .metadata
        .sha256_hash()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let etag = format!("W/\"{hash}\"");
    let cache_control = if key.contains("/_app/immutable/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };

    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::ETAG, etag.as_str())
        .header(header::CACHE_CONTROL, cache_control)
        .header("X-Content-Type-Options", "nosniff")
        .header(header::CONTENT_TYPE, mime_for_extension(&ext));
    if is_compressible {
        builder = builder.header(header::VARY, "Accept-Encoding");
    }
    if let Some(enc) = encoding {
        builder = builder.header(header::CONTENT_ENCODING, enc);
    }

    if let Some(inm) = header_str(headers, header::IF_NONE_MATCH) {
        if inm.split(',').any(|value| value.trim() == etag) {
            return builder
                .status(StatusCode::NOT_MODIFIED)
                .body(Body::empty())
                .unwrap_or_else(|_| not_found());
        }
    }
    if method == Method::HEAD {
        return builder.body(Body::empty()).unwrap_or_else(|_| not_found());
    }

    let body: Bytes = match encoding {
        Some(enc) => match cached_compressed(&key, enc, &file.data) {
            Some(bytes) => bytes,
            None => return not_found(),
        },
        None => Bytes::copy_from_slice(&file.data),
    };
    builder
        .header(header::CONTENT_LENGTH, body.len().to_string())
        .body(Body::from(body))
        .unwrap_or_else(|_| not_found())
}

/// Disk static file fallback (for custom `PUBLIC_DIR` assets outside embedded `/lyrics/`).
pub async fn serve_static(
    public_dir: &Path,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
) -> Response {
    let Some(decoded) = percent_decode(uri.path()) else {
        return not_found();
    };
    let relative = decoded.trim_start_matches('/');
    let mut requested = lexical_normalize(&public_dir.join(relative));
    if !is_within(public_dir, &requested) {
        return forbidden();
    }

    let Ok(mut metadata) = tokio::fs::metadata(&requested).await else {
        return not_found();
    };
    if metadata.is_dir() {
        requested = requested.join("index.html");
        let Ok(index_meta) = tokio::fs::metadata(&requested).await else {
            return not_found();
        };
        metadata = index_meta;
    }
    if !metadata.is_file() {
        return not_found();
    }

    let ext = requested
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))
        .unwrap_or_default();
    let size = metadata.len();
    let mtime_ms = metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let etag = format!("W/\"{size:x}-{mtime_ms:x}\"");

    let builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::ETAG, etag.as_str())
        .header(
            header::LAST_MODIFIED,
            metadata
                .modified()
                .map(httpdate::fmt_http_date)
                .unwrap_or_else(|_| "Thu, 01 Jan 1970 00:00:00 GMT".to_string()),
        )
        .header(header::CACHE_CONTROL, "no-cache")
        .header("X-Content-Type-Options", "nosniff")
        .header(header::CONTENT_TYPE, mime_for_extension(&ext));

    if let Some(inm) = header_str(headers, header::IF_NONE_MATCH) {
        if inm.split(',').any(|value| value.trim() == etag) {
            return builder
                .status(StatusCode::NOT_MODIFIED)
                .body(Body::empty())
                .unwrap_or_else(|_| not_found());
        }
    }
    if method == Method::HEAD {
        return builder
            .header(header::CONTENT_LENGTH, size.to_string())
            .body(Body::empty())
            .unwrap_or_else(|_| not_found());
    }

    let Ok(data) = tokio::fs::read(&requested).await else {
        return not_found();
    };
    builder
        .header(header::CONTENT_LENGTH, data.len().to_string())
        .body(Body::from(data))
        .unwrap_or_else(|_| not_found())
}

pub struct LyricsPage {
    path: PathBuf,
    cached: parking_lot::Mutex<Option<String>>,
}

impl LyricsPage {
    pub fn new(public_dir: &Path) -> Self {
        Self {
            path: public_dir.join("lyrics.html"),
            cached: parking_lot::Mutex::new(None),
        }
    }

    pub async fn get(&self) -> Result<String, std::io::Error> {
        if let Some(cached) = self.cached.lock().clone() {
            return Ok(cached);
        }
        let html = tokio::fs::read_to_string(&self.path).await?;
        *self.cached.lock() = Some(html.clone());
        Ok(html)
    }
}

pub fn absolute_dir(dir: &Path) -> PathBuf {
    if dir.is_absolute() {
        lexical_normalize(dir)
    } else {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        lexical_normalize(&cwd.join(dir))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn containment_blocks_traversal() {
        let root = PathBuf::from("/public");
        assert!(is_within(&root, &PathBuf::from("/public/a/b")));
        assert!(!is_within(&root, &PathBuf::from("/other")));
        assert!(!is_within(&root, &PathBuf::from("/public/../other")));
    }

    #[test]
    fn encoding_selection_prefers_brotli() {
        assert_eq!(pick_content_encoding(Some("gzip, br")), Some("br"));
        assert_eq!(pick_content_encoding(Some("gzip")), Some("gzip"));
        assert_eq!(pick_content_encoding(Some("identity")), None);
    }
}
