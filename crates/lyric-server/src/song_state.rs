//! Strongly-typed authoritative song & playback state machine.
//!
//! All SMTC metadata debouncing and stale-position guarding lives here so
//! clients can trust every `song_updated` / `song_progress` message immediately
//! without stacking extra settle timers.

use std::sync::atomic::{AtomicI64, Ordering};

use lyrics_smtc::SmtcPayload;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        lyrics_core::cache::now_ms()
    }
}

#[derive(Debug, Default)]
#[allow(dead_code)]
pub struct FakeClock {
    now: AtomicI64,
}

#[allow(dead_code)]
impl FakeClock {
    pub fn new(start: i64) -> Self {
        Self {
            now: AtomicI64::new(start),
        }
    }
    pub fn set(&self, value: i64) {
        self.now.store(value, Ordering::SeqCst);
    }
    pub fn advance(&self, delta: i64) {
        self.now.fetch_add(delta, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now_ms(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }
}

const NEW_SONG_TIMING_GUARD_MS: i64 = 1500;
const NEW_SONG_TIMING_GUARD_MAX_INITIAL_ELAPSED_SECONDS: f64 = 1.0;

/// During a manual skip a player can update title, artist and album one at a time,
/// hashing to transient ids. A new id must stay stable this long before broadcast.
const SONG_SWITCH_HOLD_MS: i64 = 550;
/// Same title under a new id is almost always a partial metadata mix.
const SAME_TITLE_HOLD_MS: i64 = 2000;

/// Authoritative track state serialized to clients in camelCase JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackState {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub image_src: String,
    pub elapsed_seconds: f64,
    pub song_duration: f64,
    pub is_paused: bool,
    pub is_music_eligible: Option<bool>,
    pub sampled_at_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_app_user_model_id: Option<String>,
}

impl TrackState {
    fn from_payload(payload: &SmtcPayload, now_ms: i64) -> Option<Self> {
        let video_id = payload.video_id.as_deref()?.trim();
        if video_id.is_empty() {
            return None;
        }
        let elapsed = if payload.elapsed_seconds.is_finite() && payload.elapsed_seconds > 0.0 {
            payload.elapsed_seconds
        } else {
            0.0
        };
        let duration = if payload.song_duration.is_finite() && payload.song_duration > 0.0 {
            payload.song_duration
        } else {
            0.0
        };
        let sampled_at_ms = if payload.sampled_at_ms > 0 {
            payload.sampled_at_ms
        } else {
            now_ms
        };
        Some(Self {
            video_id: video_id.to_string(),
            title: payload.title.clone().unwrap_or_default(),
            artist: payload.artist.clone().unwrap_or_default(),
            album: payload.album.clone().unwrap_or_default(),
            image_src: payload.image_src.clone().unwrap_or_default(),
            elapsed_seconds: elapsed,
            song_duration: duration,
            is_paused: payload.is_paused,
            is_music_eligible: Some(payload.is_music_eligible),
            sampled_at_ms,
            source_app_user_model_id: payload.source_app_user_model_id.clone(),
        })
    }

    /// Projects `elapsed_seconds` forward to `now_ms` when playing.
    pub fn materialized(&self, now_ms: i64) -> Self {
        if self.is_paused {
            return self.clone();
        }
        let delta = ((now_ms - self.sampled_at_ms) as f64 / 1000.0).max(0.0);
        let mut projected = self.elapsed_seconds + delta;
        if self.song_duration > 0.0 {
            projected = projected.min(self.song_duration);
        }
        Self {
            elapsed_seconds: projected,
            sampled_at_ms: now_ms,
            ..self.clone()
        }
    }

    fn snapshot(&self) -> SongSnapshot {
        SongSnapshot {
            video_id: self.video_id.clone(),
            title: self.title.clone(),
            artist: self.artist.clone(),
            album: self.album.clone(),
            image_src: self.image_src.clone(),
            is_paused: self.is_paused,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SongSnapshot {
    video_id: String,
    title: String,
    artist: String,
    album: String,
    image_src: String,
    is_paused: bool,
}

#[derive(Debug, Default)]
pub struct SongState {
    latest: Option<TrackState>,
    last_snapshot: Option<SongSnapshot>,
    last_progress_second: Option<i64>,
    guard_video_id: Option<String>,
    guard_started_at: i64,
    pending_song: Option<(String, i64)>,
}

impl SongState {
    pub fn materialize_latest(&self, now_ms: i64) -> Option<Value> {
        let track = self.latest.as_ref()?.materialized(now_ms);
        serde_json::to_value(track).ok()
    }

    pub fn effective_music_eligibility(&self, video_id: &str) -> Option<bool> {
        let normalized = video_id.trim();
        let latest = self.latest.as_ref()?;
        if !normalized.is_empty() && latest.video_id == normalized {
            latest.is_music_eligible
        } else {
            None
        }
    }

    /// Processes one typed SMTC payload and returns the minimal set of WS messages to broadcast.
    pub fn on_payload(&mut self, payload: &SmtcPayload, now_ms: i64) -> Vec<Value> {
        let mut messages = Vec::new();
        if let Some(error) = payload.error.as_deref().filter(|e| !e.is_empty()) {
            lyrics_core::log::log_event("error", "SMTC", error);
            return messages;
        }
        if !payload.has_session {
            self.pending_song = None;
            if let Some(latest) = self.latest.as_mut() {
                if !latest.is_paused {
                    latest.is_paused = true;
                    latest.sampled_at_ms = now_ms;
                    self.last_snapshot = Some(latest.snapshot());
                    messages.push(json!({"type": "playback_updated", "data": latest}));
                }
            }
            return messages;
        }
        if !payload.is_music_eligible {
            return messages;
        }
        let Some(mut track) = TrackState::from_payload(payload, now_ms) else {
            return messages;
        };
        // Keep the last cover for the same track so momentary empty-thumbnail polls never drop artwork.
        if track.image_src.is_empty() {
            if let Some(prev) = &self.latest {
                if prev.title == track.title
                    && prev.artist == track.artist
                    && !prev.image_src.is_empty()
                {
                    track.image_src = prev.image_src.clone();
                }
            }
        }
        if !self.song_confirmed(&track, now_ms) {
            return messages;
        }
        self.apply_and_emit(track, now_ms, &mut messages);
        messages
    }

    fn song_confirmed(&mut self, track: &TrackState, now_ms: i64) -> bool {
        let Some(latest) = self.latest.as_ref() else {
            return true;
        };
        if latest.video_id == track.video_id {
            self.pending_song = None;
            return true;
        }
        let since = match &self.pending_song {
            Some((pending, since)) if *pending == track.video_id => *since,
            _ => {
                self.pending_song = Some((track.video_id.clone(), now_ms));
                now_ms
            }
        };
        let hold = if latest.title == track.title {
            SAME_TITLE_HOLD_MS
        } else {
            SONG_SWITCH_HOLD_MS
        };
        if now_ms - since < hold {
            return false;
        }
        self.pending_song = None;
        true
    }

    fn apply_and_emit(&mut self, mut track: TrackState, now_ms: i64, messages: &mut Vec<Value>) {
        let song_changed = self
            .latest
            .as_ref()
            .is_none_or(|prev| prev.video_id != track.video_id);
        if song_changed {
            self.guard_video_id = Some(track.video_id.clone());
            self.guard_started_at = now_ms;
            self.last_progress_second = None;
        }

        // Guard against a new track briefly reporting the previous track's elapsed position.
        if self.guard_video_id.as_deref() == Some(track.video_id.as_str()) {
            let guard_age = (now_ms - self.guard_started_at).max(0);
            let hold = !track.is_paused
                && track.elapsed_seconds > NEW_SONG_TIMING_GUARD_MAX_INITIAL_ELAPSED_SECONDS
                && guard_age <= NEW_SONG_TIMING_GUARD_MS;
            if hold {
                track.elapsed_seconds = 0.0;
                track.sampled_at_ms = now_ms;
            } else {
                self.guard_video_id = None;
                self.guard_started_at = 0;
            }
        }

        let snapshot = track.snapshot();
        let progress_second = track.elapsed_seconds.floor() as i64;
        let snapshot_changed = self.last_snapshot.as_ref() != Some(&snapshot);

        if snapshot_changed {
            self.last_snapshot = Some(snapshot);
            self.last_progress_second = Some(progress_second);
            // Single authoritative message: already includes elapsedSeconds, isPaused, sampledAtMs.
            messages.push(json!({"type": "song_updated", "data": &track}));
        } else if self.last_progress_second != Some(progress_second) {
            self.last_progress_second = Some(progress_second);
            messages.push(json!({
                "type": "song_progress",
                "data": {
                    "elapsedSeconds": track.elapsed_seconds,
                    "songDuration": track.song_duration,
                    "videoId": &track.video_id,
                    "isPaused": track.is_paused,
                    "sampledAtMs": track.sampled_at_ms,
                }
            }));
        }

        self.latest = Some(track);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(video_id: &str, title: &str, elapsed: f64, paused: bool) -> SmtcPayload {
        SmtcPayload {
            has_session: true,
            is_music_eligible: true,
            video_id: Some(video_id.into()),
            title: Some(title.into()),
            artist: Some("Artist".into()),
            album: Some("Album".into()),
            image_src: Some("data:image/png;base64,AA==".into()),
            elapsed_seconds: elapsed,
            song_duration: 200.0,
            is_paused: paused,
            sampled_at_ms: 1000,
            ..Default::default()
        }
    }

    #[test]
    fn new_song_emits_single_song_updated_held_at_zero() {
        let mut state = SongState::default();
        let messages = state.on_payload(&sample("vid1", "Song", 30.0, false), 1000);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["type"], "song_updated");
        assert_eq!(messages[0]["data"]["elapsedSeconds"], json!(0.0));
    }

    #[test]
    fn pause_emits_single_song_updated() {
        let mut state = SongState::default();
        state.on_payload(&sample("vid1", "Song", 30.0, false), 1000);
        let messages = state.on_payload(&sample("vid1", "Song", 30.0, true), 1100);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["type"], "song_updated");
        assert_eq!(messages[0]["data"]["isPaused"], json!(true));
    }

    #[test]
    fn no_session_emits_pause_once() {
        let mut state = SongState::default();
        state.on_payload(&sample("vid1", "Song", 30.0, false), 1000);
        let no_session = SmtcPayload::no_session("no_sessions", 2000);
        let first = state.on_payload(&no_session, 2000);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0]["type"], "playback_updated");
        assert_eq!(first[0]["data"]["isPaused"], json!(true));
        // Already paused: subsequent no-session polls do not spam WS.
        assert!(state.on_payload(&no_session, 3000).is_empty());
    }

    #[test]
    fn half_updated_metadata_during_skip_is_not_broadcast() {
        let mut state = SongState::default();
        state.on_payload(&sample("vid1", "Song", 30.0, false), 1000);
        let mut mix = sample("mix", "Song", 31.0, false);
        mix.artist = Some("Next Artist".into());
        assert!(state.on_payload(&mix, 2000).is_empty());
        let next = sample("vid2", "Next Song", 0.0, false);
        assert!(state.on_payload(&next, 2250).is_empty());
        let messages = state.on_payload(&next, 2900);
        assert_eq!(messages[0]["data"]["videoId"], json!("vid2"));
    }

    #[test]
    fn preserves_cover_when_momentary_poll_omits_image() {
        let mut state = SongState::default();
        state.on_payload(&sample("vid1", "Song", 1.0, false), 1000);
        let mut no_img = sample("vid1", "Song", 2.0, false);
        no_img.image_src = None;
        let messages = state.on_payload(&no_img, 2000);
        // Same cover retained -> emits song_progress instead of resetting cover!
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["type"], "song_progress");
    }

    #[test]
    fn non_music_sessions_are_ignored() {
        let mut state = SongState::default();
        let mut session = sample("vid1", "Video", 30.0, false);
        session.is_music_eligible = false;
        assert!(state.on_payload(&session, 1000).is_empty());
        assert!(state.latest.is_none());
    }
}
