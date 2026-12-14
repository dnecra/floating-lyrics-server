//! HTTP routes and middleware.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::{Request, State, WebSocketUpgrade};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::image_proxy::is_private_host;
use crate::state::AppState;
use crate::static_files::{embedded_client_available, not_found, serve_embedded, serve_static};
use crate::ws::ws_handler;
use lyrics_core::js::{js_number_to_json, js_parse_float, js_parse_int};
use lyrics_core::pipeline::FetchOptions;
use lyrics_core::text::normalize_excluded_language_codes;

pub fn router(state: Arc<AppState>) -> Router {
    let inner = Router::new()
        .route("/api/v1/song", get(api_song))
        .route("/api/v1/lyrics", get(api_lyrics))
        .route("/api/v1/lyrics/candidate", get(api_lyrics_candidate))
        .route(
            "/api/v1/preferences/translation-exclusions",
            get(get_translation_exclusions).post(post_translation_exclusions),
        )
        .route("/api/v1/image-proxy", get(api_image_proxy))
        .route("/lyrics", get(lyrics_page))
        .route("/ws", get(ws_handler))
        .route("/ws/{*rest}", get(ws_handler))
        .fallback(fallback)
        .with_state(state);
    // Nest the whole router so CORS runs before routing (Hono's middleware
    // order) and preflights never reach the method router.
    Router::new()
        .fallback_service(inner)
        .layer(axum::middleware::from_fn(cors_middleware))
        .layer(axum::middleware::from_fn(request_log))
}

/// Debug-only request log (`LOG_LEVEL=debug`): method, path, status and time.
async fn request_log(request: Request, next: Next) -> Response {
    if !lyrics_core::log::debug_enabled("HTTP") {
        return next.run(request).await;
    }
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    let started = std::time::Instant::now();
    let response = next.run(request).await;
    lyrics_core::log::log_debug(
        "HTTP",
        &format!(
            "{method} {path} -> {} ({} ms)",
            response.status().as_u16(),
            started.elapsed().as_millis()
        ),
    );
    response
}

/// Hono-style CORS: wildcard origin on every response, 204 preflight with
/// the `QUERY` method quirk.
async fn cors_middleware(request: Request, next: Next) -> Response {
    if request.method() == Method::OPTIONS {
        let requested_headers = request
            .headers()
            .get(header::ACCESS_CONTROL_REQUEST_HEADERS)
            .cloned();
        let mut response = StatusCode::NO_CONTENT.into_response();
        let headers = response.headers_mut();
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET,HEAD,PUT,POST,DELETE,PATCH,QUERY"),
        );
        if let Some(value) = requested_headers {
            headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, value);
        }
        headers.insert(
            header::VARY,
            HeaderValue::from_static("Access-Control-Request-Headers"),
        );
        return response;
    }

    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    response
}

fn parse_query(raw: Option<&str>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Some(raw) = raw {
        for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
            map.entry(key.to_string()).or_insert_with(|| value.to_string());
        }
    }
    map
}

fn param<'a>(params: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    params.get(key).map(|s| s.as_str())
}

fn json_response(status: StatusCode, value: Value) -> Response {
    (status, Json(value)).into_response()
}

fn text_response(message: &'static str, status: StatusCode) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")],
        message,
    )
        .into_response()
}

// ----- handlers -------------------------------------------------------------

async fn api_song(State(state): State<Arc<AppState>>, _uri: Uri) -> Response {
    let now = state.clock.now_ms();
    let song = state.song_state.lock().materialize_latest(now);
    match song {
        Some(song) => json_response(StatusCode::OK, song),
        None => json_response(
            StatusCode::NOT_FOUND,
            json!({"error": "No active media session"}),
        ),
    }
}

async fn api_lyrics(State(state): State<Arc<AppState>>, uri: Uri) -> Response {
    let params = parse_query(uri.query());
    let video_id = param(&params, "videoId").unwrap_or("").to_string();
    let artist = param(&params, "artist").unwrap_or("").to_string();
    let title = param(&params, "title").unwrap_or("").to_string();
    let album = param(&params, "album").unwrap_or("").to_string();
    let duration = js_parse_float(param(&params, "duration").unwrap_or("0"));
    let requested = normalize_excluded_language_codes(
        param(&params, "translationExclude").map(|value| Value::String(value.to_string())).as_ref(),
    );
    let excluded = if !requested.is_empty() {
        requested
    } else {
        state.translation_excluded.read().clone()
    };

    if video_id.is_empty() || artist.is_empty() || title.is_empty() {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "Missing required parameters: videoId, artist, title"}),
        );
    }
    if state.song_state.lock().effective_music_eligibility(&video_id) == Some(false) {
        return json_response(
            StatusCode::NOT_FOUND,
            json!({"success": false, "error": "Lyrics disabled for non-music session"}),
        );
    }

    let pipeline = Arc::clone(&state.pipeline);
    let broadcast = state.broadcast_callback();
    let options = FetchOptions {
        excluded_languages: excluded,
    };
    // Detached from the connection: a client disconnect must not abort the
    // fetch, the cache write or the lyrics_updated broadcast (Node behaviour).
    let handle = tokio::spawn(async move {
        pipeline
            .fetch_lyrics(
                &video_id,
                &artist,
                &title,
                &album,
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

async fn api_lyrics_candidate(State(state): State<Arc<AppState>>, uri: Uri) -> Response {
    let params = parse_query(uri.query());
    let video_id = param(&params, "videoId").unwrap_or("").to_string();
    let artist = param(&params, "artist").unwrap_or("").to_string();
    let title = param(&params, "title").unwrap_or("").to_string();
    let album = param(&params, "album").unwrap_or("").to_string();
    let duration = js_parse_float(param(&params, "duration").unwrap_or("0"));
    let offset_number = match param(&params, "offset") {
        Some(raw) => js_parse_int(raw, 10)
            .map(|value| value as f64)
            .unwrap_or(f64::NAN),
        None => 0.0,
    };
    let safe_offset = if offset_number.is_finite() {
        offset_number.max(0.0) as i64
    } else {
        0
    };
    let requested = normalize_excluded_language_codes(
        param(&params, "translationExclude").map(|value| Value::String(value.to_string())).as_ref(),
    );
    let excluded = if !requested.is_empty() {
        requested
    } else {
        state.translation_excluded.read().clone()
    };

    if video_id.is_empty() || artist.is_empty() || title.is_empty() {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "Missing required parameters: videoId, artist, title"}),
        );
    }
    if state.song_state.lock().effective_music_eligibility(&video_id) == Some(false) {
        return json_response(
            StatusCode::NOT_FOUND,
            json!({
                "success": false,
                "error": "Lyrics disabled for non-music session",
                "candidateOffset": js_number_to_json(offset_number),
                "totalCandidates": 0
            }),
        );
    }

    let pipeline = Arc::clone(&state.pipeline);
    let broadcast = state.broadcast_callback();
    let options = FetchOptions {
        excluded_languages: excluded,
    };
    let handle = tokio::spawn(async move {
        pipeline
            .fetch_lyrics_candidate(
                &video_id,
                &artist,
                &title,
                &album,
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

async fn get_translation_exclusions(State(state): State<Arc<AppState>>) -> Response {
    let languages = state.translation_excluded.read().clone();
    json_response(StatusCode::OK, json!({"success": true, "languages": languages}))
}

async fn post_translation_exclusions(
    State(state): State<Arc<AppState>>,
    body: Bytes,
) -> Response {
    // Invalid JSON is swallowed and clears the list, matching the Node quirk.
    let payload: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    let selected = payload
        .get("languages")
        .filter(|value| !value.is_null())
        .or_else(|| payload.get("translationExclude").filter(|value| !value.is_null()))
        .cloned()
        .unwrap_or_else(|| json!([]));
    let normalized = normalize_excluded_language_codes(Some(&selected));
    *state.translation_excluded.write() = normalized.clone();
    state.broadcast(&json!({
        "type": "translation_exclusions_updated",
        "data": {"languages": normalized}
    }));
    json_response(StatusCode::OK, json!({"success": true, "languages": normalized}))
}

async fn api_image_proxy(State(state): State<Arc<AppState>>, uri: Uri) -> Response {
    let params = parse_query(uri.query());
    let url = param(&params, "url").unwrap_or("").to_string();
    if url.is_empty() {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "URL parameter is required"}),
        );
    }
    if state.image_proxy.config().block_private_ranges {
        if let Ok(parsed) = url::Url::parse(&url) {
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

    let proxy = Arc::clone(&state.image_proxy);
    let handle = tokio::spawn(async move { proxy.fetch_image(&url).await });
    match handle.await {
        Ok(Ok(result)) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, result.content_type)
            .header(header::CACHE_CONTROL, "public, max-age=3600")
            .header(header::CONTENT_LENGTH, result.data.len().to_string())
            .body(Body::from(result.data))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        Ok(Err(error)) => json_response(
            StatusCode::from_u16(error.status.unwrap_or(500)).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            json!({"error": "Failed to fetch image", "message": error.message}),
        ),
        Err(error) => json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Failed to fetch image", "message": error.to_string()}),
        ),
    }
}

async fn lyrics_page(
    State(state): State<Arc<AppState>>,
    _method: Method,
    uri: Uri,
    _headers: HeaderMap,
) -> Response {
    // The Svelte client can be deployed under /lyrics/: prefer it over the
    // legacy lyrics.html page when present.
    let client_index = state.config.public_dir.join("lyrics").join("index.html");
    let on_disk = tokio::fs::metadata(&client_index)
        .await
        .map(|metadata| metadata.is_file())
        .unwrap_or(false);
    if on_disk || embedded_client_available() {
        // The built client uses relative asset URLs, so it must be loaded from
        // /lyrics/ (trailing slash) or ./_app/... would resolve against /.
        let location = match uri.query() {
            Some(query) => format!("/lyrics/?{query}"),
            None => "/lyrics/".to_string(),
        };
        return (
            StatusCode::PERMANENT_REDIRECT,
            [(header::LOCATION, location)],
        )
            .into_response();
    }
    match state.lyrics_page.get().await {
        Ok(html) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/html; charset=UTF-8")],
            html,
        )
            .into_response(),
        Err(error) => {
            eprintln!("Error serving lyrics.html: {error}");
            text_response("Error loading lyrics page", StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

async fn fallback(
    State(state): State<Arc<AppState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    if let Ok(ws) = ws {
        return ws_handler(ws, State(state), uri).await;
    }
    if method != Method::GET && method != Method::HEAD {
        return not_found();
    }
    if uri.path().starts_with("/api") {
        return not_found();
    }
    // A client folder on disk (PUBLIC_DIR) wins; otherwise use the copy
    // embedded in the executable.
    let response = serve_static(&state.config.public_dir, &method, &uri, &headers).await;
    if response.status() == StatusCode::NOT_FOUND && uri.path().starts_with("/lyrics/") {
        return serve_embedded(&method, &uri, &headers);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_parsing_keeps_first_value_and_decodes_plus() {
        let params = parse_query(Some("a=1&a=2&b=hello+world&c=%E4%B8%96"));
        assert_eq!(params.get("a").map(String::as_str), Some("1"));
        assert_eq!(params.get("b").map(String::as_str), Some("hello world"));
        assert_eq!(params.get("c").map(String::as_str), Some("世"));
    }
}
