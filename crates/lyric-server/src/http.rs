//! HTTP routes and middleware.

use std::sync::Arc;

use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::{Request, State, WebSocketUpgrade};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::state::AppState;
use crate::static_files::{embedded_client_available, not_found, serve_embedded, serve_static};
use crate::ws::ws_handler;

pub fn router(state: Arc<AppState>) -> Router {
    let inner = Router::<Arc<AppState>>::new()
        .route("/api/v1/song", get(api_song))
        .route("/api/v1/health", get(api_health))
        // Fetch, candidates, translation exclusions and the image proxy are
        // shared with yt-share-server (crates/lyrics-api).
        .merge(lyrics_api::routes::<Arc<AppState>>())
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

/// Identity of the running server. The Floating Lyrics wrapper uses the pid
/// to check that the process answering on the port is the executable it
/// installed (and not a leftover from an older run).
async fn api_health() -> Response {
    json_response(
        StatusCode::OK,
        json!({
            "name": env!("CARGO_PKG_NAME"),
            "version": env!("CARGO_PKG_VERSION"),
            "pid": std::process::id(),
        }),
    )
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
    // The client embedded in this executable is always a fresh build of the
    // client that shipped with it. A client folder on disk (a leftover of an
    // older release, or a hand-extracted copy) must never shadow it - that is
    // how the same server ended up serving two different UIs. Disk files still
    // serve the legacy page and any other asset under public_dir.
    if uri.path().starts_with("/lyrics/") {
        let embedded = serve_embedded(&method, &uri, &headers);
        if embedded.status() != StatusCode::NOT_FOUND {
            return embedded;
        }
    }
    serve_static(&state.config.public_dir, &method, &uri, &headers).await
}
