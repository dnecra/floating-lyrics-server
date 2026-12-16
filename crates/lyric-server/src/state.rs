//! Shared server state.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use parking_lot::{Mutex, RwLock};
use serde_json::Value;
use tokio::sync::broadcast;

use crate::config::Config;
use crate::song_state::{Clock, SongState};
use crate::static_files::LyricsPage;
use lyrics_api::{broadcast_from, ImageProxy, LyricsHost};
use lyrics_core::pipeline::{Broadcast, Pipeline};

pub struct AppState {
    pub config: Arc<Config>,
    pub pipeline: Arc<Pipeline>,
    pub song_state: Arc<Mutex<SongState>>,
    pub broadcast_tx: broadcast::Sender<String>,
    pub translation_excluded: Arc<RwLock<Vec<String>>>,
    pub image_proxy: Arc<ImageProxy>,
    pub lyrics_page: Arc<LyricsPage>,
    pub clock: Arc<dyn Clock>,
    pub connected_clients: AtomicUsize,
}

impl AppState {
    /// Serialises and broadcasts a message, skipping serialization when no
    /// client is connected (matching the Node behaviour).
    pub fn broadcast(&self, message: &Value) {
        if self.broadcast_tx.receiver_count() == 0 {
            return;
        }
        if let Ok(text) = serde_json::to_string(message) {
            let _ = self.broadcast_tx.send(text);
        }
    }

    pub fn client_connected(&self) -> usize {
        self.connected_clients.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn client_disconnected(&self) -> usize {
        self.connected_clients
            .fetch_sub(1, Ordering::SeqCst)
            .saturating_sub(1)
    }
}

impl LyricsHost for AppState {
    fn pipeline(&self) -> Arc<Pipeline> {
        Arc::clone(&self.pipeline)
    }

    fn lyrics_broadcast(&self) -> Broadcast {
        broadcast_from(&self.broadcast_tx)
    }

    fn translation_excluded(&self) -> Arc<RwLock<Vec<String>>> {
        Arc::clone(&self.translation_excluded)
    }

    fn image_proxy(&self) -> Arc<ImageProxy> {
        Arc::clone(&self.image_proxy)
    }

    /// Only this app has a song-state machine that can rule a video out.
    fn music_eligible(&self, video_id: &str) -> Option<bool> {
        self.song_state.lock().effective_music_eligibility(video_id)
    }
}
