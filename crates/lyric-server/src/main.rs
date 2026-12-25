#![cfg_attr(feature = "no-console", windows_subsystem = "windows")]

mod config;
mod http;
mod song_state;
mod state;
mod static_files;
mod ws;

use std::sync::Arc;

use tokio::sync::broadcast;

use config::Config;
use lyrics_api::ImageProxy;
use lyrics_core::cache::{CacheNaming, LyricsCache, RomanizationCache, TranslationCache};
use lyrics_core::lrc_red::LrcRedClient;
use lyrics_core::lrclib::LrclibClient;
use lyrics_core::pipeline::Pipeline;
use lyrics_core::romanization::Romanizer;
use lyrics_core::translation::TranslateClient;
use lyrics_smtc::SmtcPayload;
use song_state::{Clock, SongState, SystemClock};
use state::AppState;
use static_files::LyricsPage;

fn init_tracing() {
    let filter = std::env::var("RUST_LOG").unwrap_or_else(|_| {
        match std::env::var("LOG_LEVEL").ok().as_deref().map(str::trim) {
            Some(v) if v.eq_ignore_ascii_case("debug") => "debug,hyper=warn,reqwest=warn".into(),
            Some(v) if v.eq_ignore_ascii_case("warn") => "warn".into(),
            Some(v) if v.eq_ignore_ascii_case("error") => "error".into(),
            Some(v) if v.eq_ignore_ascii_case("off") => "off".into(),
            _ => "info,hyper=warn,reqwest=warn".into(),
        }
    });
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
        .with_target(false)
        .compact()
        .try_init();
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    init_tracing();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async_main())
}

async fn async_main() -> Result<(), Box<dyn std::error::Error>> {
    let config = Arc::new(Config::from_env());

    let cache_naming = Arc::new(CacheNaming::new());
    let lyrics_cache = Arc::new(LyricsCache::new(
        &config.lyrics_dir,
        config.lyrics_inmemory_max_entries,
        Arc::clone(&cache_naming),
    ));
    lyrics_cache.init().await?;
    let romanization_cache = Arc::new(RomanizationCache::new(
        &config.lyrics_dir,
        config.romanization_inmemory_max_entries,
        Arc::clone(&cache_naming),
    ));
    let translation_cache = Arc::new(TranslationCache::new(
        &config.lyrics_dir,
        config.translation_inmemory_max_entries,
        Arc::clone(&cache_naming),
    ));

    let romanizer: Arc<dyn Romanizer> = Arc::new(lyrics_romanization::engine());
    let lrc_red = LrcRedClient::new(config.lrc_red_base_url.clone());
    let lrclib = LrclibClient::new(config.lrclib_base_url.clone());
    let translate = TranslateClient::new(config.translate_base_url.clone());
    let pipeline = Arc::new(Pipeline::new(
        romanizer,
        lrc_red,
        lrclib,
        translate,
        Arc::clone(&lyrics_cache),
        Arc::clone(&romanization_cache),
        Arc::clone(&translation_cache),
    ));

    let (broadcast_tx, _) = broadcast::channel::<String>(512);
    let image_proxy = Arc::new(ImageProxy::new(config.image.clone()));
    image_proxy.spawn_cleanup();
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);

    let state = Arc::new(AppState {
        config: Arc::clone(&config),
        pipeline,
        song_state: Arc::new(parking_lot::Mutex::new(SongState::default())),
        broadcast_tx,
        translation_excluded: Arc::new(parking_lot::RwLock::new(Vec::new())),
        image_proxy,
        lyrics_page: Arc::new(LyricsPage::new(&config.public_dir)),
        clock,
        connected_clients: std::sync::atomic::AtomicUsize::new(0),
    });

    let address = format!("{}:{}", config.host, config.port);
    let listener = tokio::net::TcpListener::bind(&address).await?;
    lyrics_core::log::log_block(
        "SERVER",
        "lyrics server ready",
        &[
            ("listening", format!("http://{}:{}/", config.host, config.port)),
            ("smtc", source_description(config.smtc_source.as_deref())),
            ("public", config.public_dir.display().to_string()),
            ("lyrics", config.lyrics_dir.display().to_string()),
            (
                "romanize",
                lyrics_romanization::enabled_features().join(", "),
            ),
        ],
    );

    spawn_smtc_pump(Arc::clone(&state), config.smtc_source.clone());

    axum::serve(listener, http::router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

fn source_description(spec: Option<&str>) -> String {
    match spec {
        Some(value) => value.to_string(),
        #[cfg(windows)]
        None => "in-process Windows SMTC".to_string(),
        #[cfg(not(windows))]
        None => "stub (no SMTC on this platform)".to_string(),
    }
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

/// Reads typed SMTC payloads on a dedicated OS thread and feeds `SongState`.
fn spawn_smtc_pump(state: Arc<AppState>, source_spec: Option<String>) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<SmtcPayload>();
    std::thread::Builder::new()
        .name("smtc-source".into())
        .spawn(move || {
            let mut attempts: u32 = 0;
            loop {
                let explicit = source_spec.is_some();
                let mut source = lyrics_smtc::create_source(source_spec.as_deref());
                let mut produced: u64 = 0;
                while let Some(payload) = source.next_payload() {
                    produced += 1;
                    if tx.send(payload).is_err() {
                        return;
                    }
                }
                if produced > 0 {
                    attempts = 0;
                }
                if explicit || cfg!(not(windows)) {
                    return;
                }
                let delay =
                    (3000u64.saturating_mul(2u64.saturating_pow(attempts.min(4)))).min(30_000);
                attempts = attempts.saturating_add(1);
                lyrics_core::log::log_event(
                    "warn",
                    "SMTC",
                    &format!("SMTC source ended; reconnecting in {}s", delay / 1000),
                );
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
        })
        .expect("spawn SMTC thread");

    tokio::spawn(async move {
        let mut activity = SmtcActivity::default();
        while let Some(payload) = rx.recv().await {
            activity.observe(&payload);
            let now = state.clock.now_ms();
            let messages = {
                let mut song_state = state.song_state.lock();
                song_state.on_payload(&payload, now)
            };
            for message in messages {
                state.broadcast(&message);
            }
        }
        lyrics_core::log::log_event("info", "SMTC", "SMTC source ended");
    });
}

#[derive(Default)]
struct SmtcActivity {
    last_video_id: Option<String>,
    last_paused: Option<bool>,
    had_session: bool,
    last_status_log: i64,
}

impl SmtcActivity {
    fn observe(&mut self, payload: &SmtcPayload) {
        if payload.error.as_deref().is_some_and(|e| !e.is_empty()) {
            self.last_status_log = lyrics_core::cache::now_ms();
            return;
        }
        let now = lyrics_core::cache::now_ms();
        if !payload.has_session {
            if self.had_session {
                self.had_session = false;
                lyrics_core::log::log_event("warn", "SMTC", "Media session lost");
            } else {
                lyrics_core::log::log_once("SMTC", "No media session; waiting for a player…");
            }
            self.last_status_log = now;
            return;
        }

        let video_id = payload.video_id.as_deref().unwrap_or("");
        let title = payload.title.as_deref().unwrap_or("");
        let artist = payload.artist.as_deref().unwrap_or("");
        let is_paused = payload.is_paused;

        let track_changed = self.last_video_id.as_deref() != Some(video_id) || !self.had_session;
        let paused_changed = self.last_paused != Some(is_paused);
        let heartbeat = now - self.last_status_log >= 60_000;

        if track_changed {
            lyrics_core::log::log_event(
                "success",
                "SMTC",
                &format!(
                    "Now playing: \"{title}\" by {artist} [{}] ({})",
                    short_id(video_id),
                    if is_paused { "paused" } else { "playing" }
                ),
            );
        } else if paused_changed {
            lyrics_core::log::log_event(
                "info",
                "SMTC",
                if is_paused { "Playback paused" } else { "Playback resumed" },
            );
        } else if heartbeat {
            lyrics_core::log::log_debug(
                "SMTC",
                &format!(
                    "Status: \"{title}\" {} / {} ({})",
                    format_time(payload.elapsed_seconds),
                    format_time(payload.song_duration),
                    if is_paused { "paused" } else { "playing" }
                ),
            );
        }
        if track_changed || paused_changed || heartbeat {
            self.last_status_log = now;
        }
        self.last_video_id = Some(video_id.to_string());
        self.last_paused = Some(is_paused);
        self.had_session = true;
    }
}

fn short_id(video_id: &str) -> &str {
    if video_id.len() > 8 {
        &video_id[..8]
    } else {
        video_id
    }
}

fn format_time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "--:--".to_string();
    }
    let total = seconds.floor() as u64;
    format!("{:02}:{:02}", total / 60, total % 60)
}
