//! Shared HTTP surface for lyrics: fetch, candidates, translation exclusions
//! and the image proxy.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use parking_lot::RwLock;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::broadcast;

use lyrics_core::pipeline::{Broadcast, FetchOptions, Pipeline};
use lyrics_core::text::normalize_excluded_language_codes;

pub mod image_proxy;

pub use image_proxy::{
    is_private_host, ImageError, ImageProxy, ImageProxyConfig, ImageResult,
};

/// What the shared handlers need from an app's state.
pub trait LyricsHost: Send + Sync + 'static {
    fn pipeline(&self) -> Arc<Pipeline>;
    fn lyrics_broadcast(&self) -> Broadcast;
    fn translation_excluded(&self) -> Arc<RwLock<Vec<String>>>;
    fn image_proxy(&self) -> Arc<ImageProxy>;
    fn music_eligible(&self, _video_id: &str) -> Option<bool> {
        None
    }
}

impl<T: LyricsHost> LyricsHost for Arc<T> {
    fn pipeline(&self) -> Arc<Pipeline> {
        (**self).pipeline()
    }
    fn lyrics_broadcast(&self) -> Broadcast {
        (**self).lyrics_broadcast()
    }
    fn translation_excluded(&self) -> Arc<RwLock<Vec<String>>> {
        (**self).translation_excluded()
    }
    fn image_proxy(&self) -> Arc<ImageProxy> {
        (**self).image_proxy()
    }
    fn music_eligible(&self, video_id: &str) -> Option<bool> {
        (**self).music_eligible(video_id)
    }
}

/// `Broadcast` callback backed by an app's broadcast channel, skipping
/// serialization when nobody is connected.
pub fn broadcast_from(tx: &broadcast::Sender<String>) -> Broadcast {
    let tx = tx.clone();
    Arc::new(move |message: Value| {
        if tx.receiver_count() == 0 {
            return;
        }
        if let Ok(text) = serde_json::to_string(&message) {
            let _ = tx.send(text);
        }
    })
}

pub fn routes<S: LyricsHost + Clone>() -> Router<S> {
    Router::new()
        .route("/api/v1/lyrics", get(api_lyrics::<S>))
        .route("/api/v1/lyrics/candidate", get(api_lyrics_candidate::<S>))
        .route(
            "/api/v1/preferences/translation-exclusions",
            get(get_translation_exclusions::<S>).post(post_translation_exclusions::<S>),
        )
        .route("/api/v1/image-proxy", get(api_image_proxy::<S>))
}

// ----- typed query extractors -----------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct LyricsQuery {
    video_id: String,
    artist: String,
    title: String,
    album: String,
    duration: Option<String>,
    translation_exclude: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct CandidateQuery {
    video_id: String,
    artist: String,
    title: String,
    album: String,
    duration: Option<String>,
    offset: Option<String>,
    translation_exclude: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ImageProxyQuery {
    url: String,
}

fn parse_duration(raw: Option<&str>) -> f64 {
    raw.and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(0.0)
}

fn json_response(status: StatusCode, value: Value) -> Response {
    (status, Json(value)).into_response()
}

fn requested_excluded_languages<S: LyricsHost>(raw: Option<&str>, state: &S) -> Vec<String> {
    let requested =
        normalize_excluded_language_codes(raw.map(|value| Value::String(value.to_string())).as_ref());
    if requested.is_empty() {
        state.translation_excluded().read().clone()
    } else {
        requested
    }
}

// ----- handlers -------------------------------------------------------------

async fn api_lyrics<S: LyricsHost + Clone>(
    State(state): State<S>,
    Query(q): Query<LyricsQuery>,
) -> Response {
    if q.video_id.is_empty() || q.artist.is_empty() || q.title.is_empty() {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "Missing required parameters: videoId, artist, title"}),
        );
    }
    if state.music_eligible(&q.video_id) == Some(false) {
        return json_response(
            StatusCode::NOT_FOUND,
            json!({"success": false, "error": "Lyrics disabled for non-music session"}),
        );
    }

    let duration = parse_duration(q.duration.as_deref());
    let excluded = requested_excluded_languages(q.translation_exclude.as_deref(), &state);
    let pipeline = state.pipeline();
    let broadcast = state.lyrics_broadcast();
    let options = FetchOptions {
        excluded_languages: excluded,
    };
    let handle = tokio::spawn(async move {
        pipeline
            .fetch_lyrics(
                &q.video_id,
                &q.artist,
                &q.title,
                &q.album,
                duration,
                Some(&broadcast),
                &options,
            )
            .await
    });
    match handle.await {
        Ok(result) => {
            let status = if result.success {
                StatusCode::OK
            } else {
                StatusCode::NOT_FOUND
            };
            json_response(status, result.to_json())
        }
        Err(error) => json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": error.to_string()}),
        ),
    }
}

async fn api_lyrics_candidate<S: LyricsHost + Clone>(
    State(state): State<S>,
    Query(q): Query<CandidateQuery>,
) -> Response {
    if q.video_id.is_empty() || q.artist.is_empty() || q.title.is_empty() {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "Missing required parameters: videoId, artist, title"}),
        );
    }
    let safe_offset = q
        .offset
        .as_deref()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);
    if state.music_eligible(&q.video_id) == Some(false) {
        return json_response(
            StatusCode::NOT_FOUND,
            json!({
                "success": false,
                "error": "Lyrics disabled for non-music session",
                "candidateOffset": safe_offset,
                "totalCandidates": 0
            }),
        );
    }

    let duration = parse_duration(q.duration.as_deref());
    let excluded = requested_excluded_languages(q.translation_exclude.as_deref(), &state);
    let pipeline = state.pipeline();
    let broadcast = state.lyrics_broadcast();
    let options = FetchOptions {
        excluded_languages: excluded,
    };
    let handle = tokio::spawn(async move {
        pipeline
            .fetch_lyrics_candidate(
                &q.video_id,
                &q.artist,
                &q.title,
                &q.album,
                duration,
                safe_offset,
                Some(&broadcast),
                &options,
            )
            .await
    });
    match handle.await {
        Ok(result) => {
            let status = if result.success {
                StatusCode::OK
            } else {
                StatusCode::NOT_FOUND
            };
            json_response(status, result.to_json())
        }
        Err(error) => json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": error.to_string()}),
        ),
    }
}

async fn get_translation_exclusions<S: LyricsHost + Clone>(State(state): State<S>) -> Response {
    let languages = state.translation_excluded().read().clone();
    json_response(
        StatusCode::OK,
        json!({"success": true, "languages": languages}),
    )
}

async fn post_translation_exclusions<S: LyricsHost + Clone>(
    State(state): State<S>,
    body: Bytes,
) -> Response {
    let payload: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    let selected = payload
        .get("languages")
        .filter(|value| !value.is_null())
        .or_else(|| payload.get("translationExclude").filter(|value| !value.is_null()))
        .cloned()
        .unwrap_or_else(|| json!([]));
    let normalized = normalize_excluded_language_codes(Some(&selected));
    *state.translation_excluded().write() = normalized.clone();
    state.lyrics_broadcast()(json!({
        "type": "translation_exclusions_updated",
        "data": {"languages": normalized}
    }));
    json_response(
        StatusCode::OK,
        json!({"success": true, "languages": normalized}),
    )
}

async fn api_image_proxy<S: LyricsHost + Clone>(
    State(state): State<S>,
    Query(q): Query<ImageProxyQuery>,
) -> Response {
    if q.url.is_empty() {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "URL parameter is required"}),
        );
    }

    let proxy = state.image_proxy();
    if proxy.config().block_private_ranges {
        if let Ok(parsed) = url::Url::parse(&q.url) {
            if let Some(host) = parsed.host_str() {
                if is_private_host(host) {
                    return json_response(
                        StatusCode::FORBIDDEN,
                        json!({"error": "Failed to fetch image", "message": "Private address blocked"}),
                    );
                }
            }
        }
    }

    let url = q.url;
    let handle = tokio::spawn(async move { proxy.fetch_image(&url).await });
    match handle.await {
        Ok(Ok(result)) => Response::builder()
            .status(StatusCode::OK)
            .header(axum::http::header::CONTENT_TYPE, result.content_type)
            .header(axum::http::header::CACHE_CONTROL, "public, max-age=3600")
            .header(
                axum::http::header::CONTENT_LENGTH,
                result.data.len().to_string(),
            )
            .body(axum::body::Body::from(result.data))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        Ok(Err(error)) => json_response(
            StatusCode::from_u16(error.status.unwrap_or(500))
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            json!({"error": "Failed to fetch image", "message": error.message}),
        ),
        Err(error) => json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Failed to fetch image", "message": error.to_string()}),
        ),
    }
}