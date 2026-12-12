//! WebSocket endpoint: greeting messages, broadcast forwarding and the
//! `/ws` prefix check.

use std::sync::Arc;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::Uri;
use axum::response::Response;
use serde_json::json;

use crate::state::AppState;

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    uri: Uri,
) -> Response {
    let path = uri.path().to_string();
    ws.on_upgrade(move |socket| handle_socket(socket, state, path))
}

async fn handle_socket(mut socket: WebSocket, state: Arc<AppState>, path: String) {
    if !path.starts_with("/ws") {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code: 1008,
                reason: "Unsupported websocket endpoint".into(),
            })))
            .await;
        let _ = socket.recv().await;
        return;
    }

    let total = state.client_connected();
    lyrics_core::log::log_event("info", "WS", &format!("Client connected ({total} total)"));

    // Subscribe before sending the greeting so no update is lost.
    let mut receiver = state.broadcast_tx.subscribe();

    {
        let now = state.clock.now_ms();
        let song = state.song_state.lock().materialize_latest(now);
        if let Some(song) = song {
            let message = json!({"type": "song_updated", "data": song});
            if let Ok(text) = serde_json::to_string(&message) {
                let _ = socket.send(Message::Text(text.into())).await;
            }
        }
    }
    {
        let languages = state.translation_excluded.read().clone();
        let message = json!({
            "type": "translation_exclusions_updated",
            "data": {"languages": languages}
        });
        if let Ok(text) = serde_json::to_string(&message) {
            let _ = socket.send(Message::Text(text.into())).await;
        }
    }

    loop {
        tokio::select! {
            inbound = socket.recv() => {
                match inbound {
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {
                        // The lyrics page does not send control commands.
                    }
                    Some(Err(_)) => break,
                }
            }
            broadcast = receiver.recv() => {
                match broadcast {
                    Ok(text) => {
                        if socket.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        // Skip missed messages and resend the current song.
                        let now = state.clock.now_ms();
                        let song = state.song_state.lock().materialize_latest(now);
                        if let Some(song) = song {
                            let message = json!({"type": "song_updated", "data": song});
                            if let Ok(text) = serde_json::to_string(&message) {
                                if socket.send(Message::Text(text.into())).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }

    let total = state.client_disconnected();
    lyrics_core::log::log_event("info", "WS", &format!("Client disconnected ({total} total)"));
}
