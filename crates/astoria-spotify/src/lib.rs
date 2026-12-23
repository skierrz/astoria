//! Native Spotify Premium backend for Astoria built on `librespot` v0.8 + Official Spotify Soloist.
//!
//! Features:
//! - Cancelable, timeout-safe browser OAuth PKCE sign-in (`http://127.0.0.1:8898/login`)
//!   with local credential caching and pre-flight port checks
//! - Official Spotify Soloist playback engine (24-bit/44.1 kHz Lossless FLAC, 320/160/96 kbps)
//!   via local WebSocket JSON API (`ws.addr`/`ws.port`)
//! - Native first-party `spclient` (`login5` + `client-token` + `librespot-metadata`) for
//!   Playlists, Playlist Tracks, Liked Songs, Recently Played, Search, Track Radio, Autoplay,
//!   and Connect device discovery/transfer (no third-party Web API rate-limit bottlenecks)
//! - Legacy `librespot` Ogg Vorbis fallback with instant audio-key cutoff detection
//! - Push-based snapshot notification channel so UI updates immediately without idle polling

pub mod jam;
pub mod oauth;
pub mod soloist;
pub mod web_api;

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use astoria_audio::{ExternalPcmSink, PlayState, SharedAudioBus};
use astoria_providers::{ProviderId, QualityTier, Track, TrackSource};
use librespot_connect::{ConnectConfig, Spirc};
use librespot_core::authentication::Credentials;
use librespot_core::cache::Cache;
use librespot_core::config::{DeviceType, SessionConfig};
use librespot_core::session::Session;
use librespot_core::{SpotifyId, SpotifyUri};
use librespot_metadata::audio::{AudioFileFormat, UniqueFields};
use librespot_metadata::image::ImageSize;
use librespot_metadata::{Metadata, Playlist as MetaPlaylist, Track as MetaTrack};
use librespot_playback::audio_backend::{Sink, SinkError, SinkResult};
use librespot_playback::config::{Bitrate, PlayerConfig};
use librespot_playback::convert::Converter;
use librespot_playback::decoder::AudioPacket;
use librespot_playback::mixer::{Mixer, MixerConfig, NoOpVolume};
use librespot_playback::player::{Player, PlayerEvent};
use librespot_protocol::autoplay_context_request::AutoplayContextRequest;
use librespot_protocol::extended_metadata::{BatchedEntityRequest, EntityRequest, ExtensionQuery};
use librespot_protocol::extension_kind::ExtensionKind;
use librespot_protocol::metadata::Track as ProtoTrack;
use librespot_protocol::playlist4_external::{
    op as playlist_op, source_info as playlist_source_info, Delta as PlaylistDelta,
    Item as PlaylistItem, ListChanges as PlaylistListChanges, ListSignals, Op as PlaylistOp,
    SelectedListContent,
};
use librespot_protocol::signal_model::Signal as PlaylistSignal;
use protobuf::Message as ProtoMessage;
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use reqwest::Method;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::{watch, Notify, Semaphore};
use tokio::task::JoinSet;

pub use jam::{
    format_shareable_jam_url, is_short_jam_url, parse_jam_invite_token, parse_jam_session_json,
    resolve_jam_invite_token, resolve_jam_redirect_url, SpotifyJamMember, SpotifyJamSession,
};
pub use oauth::{encode_query_component, OAuthError, DEFAULT_OAUTH_TIMEOUT};
pub use soloist::{
    normalize_spotify_image_url, SoloistConfigInfo, SoloistQueueEntry, SoloistStatus,
    SoloistTrackMeta, SOLOIST_DOCS_URL,
};
pub use web_api::{
    connect_from_device_candidates, extract_context_page_uris_and_next, extract_radio_playlist_uri,
    extract_radio_track_uris, extract_spotify_uris, parse_connect_cluster_json,
    parse_connect_cluster_with_signals, parse_devices_json, parse_playlists_json,
    parse_retry_after_secs, parse_search_tracks_json, parse_track_wrapper_page_json,
    set_remote_device_volume_on_session, volume_pct_to_connect_u16, SpotifyDevice,
};

/// Canonical Spotify AI DJ ("DJ X") personalized playlist context URI.
pub const SPOTIFY_DJ_URI: &str = "spotify:playlist:37i9dQZF1EYkqdzj48dyYq";

const OAUTH_SCOPES: &[&str] = &[
    "app-remote-control",
    "playlist-modify-private",
    "playlist-modify-public",
    "playlist-read-collaborative",
    "playlist-read-private",
    "streaming",
    "user-follow-read",
    "user-library-modify",
    "user-library-read",
    "user-modify-playback-state",
    "user-read-currently-playing",
    "user-read-email",
    "user-read-playback-position",
    "user-read-playback-state",
    "user-read-private",
    "user-read-recently-played",
    "user-top-read",
];

const MAX_SEARCH_TRACKS: usize = 50;
const MAX_RECENT_TRACKS: usize = 50;
const METADATA_CONCURRENCY: usize = 12;
const EXT_META_BATCH_SIZE: usize = 200;
const EXT_META_CONCURRENCY: usize = 6;
const PROGRESSIVE_WAVE_SIZE: usize = EXT_META_BATCH_SIZE * EXT_META_CONCURRENCY;
const CACHE_FLUSH_EVERY_NEW: usize = 5_000;

/// Official Spotify Song Radio steering chip advertised in `SelectedListContent.available_signals`
/// and labeled via `attributes.format_attributes["session_control_display.displayName.<suffix>"]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotifyRadioChip {
    pub signal_id: String,
    pub label: String,
    pub selected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpotifyAuthState {
    SignedOut,
    WaitingForBrowser,
    Connecting,
    Connected { username: String },
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotifyPlaylistSummary {
    pub id: String,
    pub name: String,
    pub owner: String,
    pub track_count: u32,
    pub collaborative: bool,
    pub can_edit: bool,
}

#[derive(Debug, Clone)]
pub struct SpotifyNowPlaying {
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: f64,
    pub cover_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotifyLyricsLine {
    pub start_time_ms: u64,
    pub words: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpotifyLyrics {
    pub track_uri: String,
    pub lines: Vec<SpotifyLyricsLine>,
    pub synced: bool,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SpotifySnapshot {
    pub auth: SpotifyAuthState,
    pub owner_username: Option<String>,
    pub play_state: PlayState,
    pub now_playing: Option<SpotifyNowPlaying>,
    pub context_uri: Option<String>,
    pub is_dj_active: bool,
    pub lyrics: SpotifyLyrics,
    pub position_secs: f64,
    pub codec: String,
    pub bitrate_kbps: u32,
    pub playlists: Arc<Vec<SpotifyPlaylistSummary>>,
    pub active_playlist_id: Option<String>,
    pub active_tracks_label: String,
    pub active_tracks: Arc<Vec<Track>>,
    pub active_playlist_total_count: usize,
    pub active_playlist_loading: bool,
    pub liked_tracks: Arc<Vec<Track>>,
    pub liked_total_count: usize,
    pub liked_loading: bool,
    pub recent_tracks: Arc<Vec<Track>>,
    pub search_query: String,
    pub search_results: Arc<Vec<Track>>,
    pub radio_label: Option<String>,
    pub radio_playlist_uri: Option<String>,
    pub radio_seed_uri: Option<String>,
    pub radio_revision: Vec<u8>,
    pub radio_chips: Vec<SpotifyRadioChip>,
    pub radio_has_reset: bool,
    pub radio_tracks: Arc<Vec<Track>>,
    pub liked_uris: Arc<HashSet<String>>,
    /// Monotonic revision bumped whenever playlists, tracks, radio, or liked sets change
    /// (unchanged on 200ms playback position ticks so UI caches stay hot).
    pub library_rev: u64,
    pub busy_message: Option<String>,
    pub action_feedback_seq: u64,
    pub action_feedback: Option<String>,
    pub track_finished_seq: u64,
    // Official Spotify Soloist (Lossless 24-bit/44.1 kHz FLAC) state
    pub soloist_status: SoloistStatus,
    pub soloist_binary_installed: bool,
    pub soloist_has_api_key: bool,
    pub soloist_supported_platform: bool,
    pub soloist_logged_in: bool,
    pub soloist_is_active: bool,
    pub soloist_pid: Option<u32>,
    pub audio_key_blocked: bool,
    // Connect, Jam & external target state
    pub devices: Vec<SpotifyDevice>,
    pub active_device_id: Option<String>,
    pub active_device_name: Option<String>,
    pub active_signals: Vec<String>,
    pub jam: Option<SpotifyJamSession>,
    pub jam_loading: bool,
    pub shuffle: bool,
    pub smart_shuffle: bool,
    pub repeat_context: bool,
    pub repeat_track: bool,
    pub autoplay_enabled: bool,
    pub autoplay_tracks: Vec<Track>,
    pub autoplay_seq: u64,
    /// Live Soloist/Connect device volume (`0..=100`) reported by Soloist.
    pub volume_pct: Option<u8>,
    /// Monotonic counter bumped when Soloist reports a remote or initial volume change.
    pub volume_seq: u64,
    pub queue_previous: Vec<Track>,
    pub queue_upcoming: Vec<Track>,
    pub queue_upcoming_sources: Vec<String>,
    /// Monotonic revision bumped whenever `queue_previous` / `queue_upcoming` changes or clears.
    pub queue_rev: u64,
    pub session_client_name: Option<String>,
    pub session_client_brand: Option<String>,
    pub session_client_model: Option<String>,
}

impl Default for SpotifySnapshot {
    fn default() -> Self {
        Self {
            auth: SpotifyAuthState::SignedOut,
            owner_username: None,
            play_state: PlayState::Stopped,
            now_playing: None,
            context_uri: None,
            is_dj_active: false,
            lyrics: SpotifyLyrics::default(),
            position_secs: 0.0,
            codec: "VORBIS".to_string(),
            bitrate_kbps: 320,
            playlists: Arc::new(Vec::new()),
            active_playlist_id: None,
            active_tracks_label: "Library".to_string(),
            active_tracks: Arc::new(Vec::new()),
            active_playlist_total_count: 0,
            active_playlist_loading: false,
            liked_tracks: Arc::new(Vec::new()),
            liked_total_count: 0,
            liked_loading: false,
            recent_tracks: Arc::new(Vec::new()),
            search_query: String::new(),
            search_results: Arc::new(Vec::new()),
            radio_label: None,
            radio_playlist_uri: None,
            radio_seed_uri: None,
            radio_revision: Vec::new(),
            radio_chips: Vec::new(),
            radio_has_reset: false,
            radio_tracks: Arc::new(Vec::new()),
            liked_uris: Arc::new(HashSet::new()),
            library_rev: 0,
            busy_message: None,
            action_feedback_seq: 0,
            action_feedback: None,
            track_finished_seq: 0,
            soloist_status: SoloistStatus::NotConfigured,
            soloist_binary_installed: false,
            soloist_has_api_key: false,
            soloist_supported_platform: soloist::official_cdn_asset().is_some(),
            soloist_logged_in: false,
            soloist_is_active: false,
            soloist_pid: None,
            audio_key_blocked: false,
            devices: Vec::new(),
            active_device_id: None,
            active_device_name: None,
            active_signals: Vec::new(),
            jam: None,
            jam_loading: false,
            shuffle: false,
            smart_shuffle: false,
            repeat_context: false,
            repeat_track: false,
            autoplay_enabled: true,
            autoplay_tracks: Vec::new(),
            autoplay_seq: 0,
            volume_pct: None,
            volume_seq: 0,
            queue_previous: Vec::new(),
            queue_upcoming: Vec::new(),
            queue_upcoming_sources: Vec::new(),
            queue_rev: 0,
            session_client_name: None,
            session_client_brand: None,
            session_client_model: None,
        }
    }
}

enum SpotifyCmd {
    TryAutoSignIn,
    SignInOAuth { timeout: Duration },
    CancelSignIn,
    SignOut,
    PlayUri(String),
    PlayContextUri(String),
    PlayTrackInContext {
        context_uri: String,
        track_uri: String,
    },
    PlayTrackList {
        context_uri: String,
        track_uris: Vec<String>,
        start_uri: String,
    },
    StartDj,
    DjSwitchVibe,
    Play,
    Pause,
    Stop,
    SeekMs(u32),
    NextConnect,
    PrevConnect,
    SetVolume(f32),
    SetQuality(QualityTier),
    SetNormalize(bool),
    SetShuffleMode { shuffle: bool, smart: bool },
    SetSmartShuffle(bool),
    SetRepeat { context: bool, track: bool },
    SetAutoplay(bool),
    AddToQueue(String),
    RefreshQueue,
    SaveTrack(String),
    RemoveSavedTrack(String),
    AddTrackToPlaylist { playlist_id: String, track_uri: String },
    RemoveTrackFromPlaylist { playlist_id: String, track_uri: String },
    LoadDevices,
    TransferPlayback(String),
    SetDeviceVolume { device_id: String, vol_pct: u8 },
    RefreshJam,
    StartJam,
    JoinJamUrl(String),
    SetJamGuestControl(bool),
    KickJamMember { session_id: String, member_id: String },
    LeaveJam(String),
    EndJam(String),
    RefreshPlaylists,
    LoadPlaylistTracks { id: String, name: String },
    LoadLikedSongs,
    LoadRecentlyPlayed,
    Search(String),
    LoadLyrics(String),
    StartTrackRadio { uri: String, title: String },
    ApplyRadioSignal { signal_id: String },
    FetchAutoplayNext { context_uri: String, recent_uris: Vec<String> },
    SoloistDownload,
    SoloistSetBinaryPath(PathBuf),
    SoloistSaveApiKey(String),
    SoloistClearApiKey,
    SoloistStart,
    SoloistStop,
    Shutdown,
    ShutdownKeepSoloist,
}

fn clear_snapshot_queue(s: &mut SpotifySnapshot) {
    s.queue_previous = Vec::new();
    s.queue_upcoming = Vec::new();
    s.queue_upcoming_sources = Vec::new();
    s.queue_rev = s.queue_rev.wrapping_add(1);
}

fn mutate_snap<F>(snap: &Arc<Mutex<SpotifySnapshot>>, notify: &watch::Sender<u64>, f: F)
where
    F: FnOnce(&mut SpotifySnapshot),
{
    if let Ok(mut guard) = snap.lock() {
        f(&mut guard);
    }
    notify.send_modify(|seq| *seq = seq.wrapping_add(1));
}

fn mutate_snap_if_connected<F>(
    snap: &Arc<Mutex<SpotifySnapshot>>,
    notify: &watch::Sender<u64>,
    f: F,
) where
    F: FnOnce(&mut SpotifySnapshot),
{
    let mut updated = false;
    if let Ok(mut guard) = snap.lock() {
        if matches!(guard.auth, SpotifyAuthState::Connected { .. }) {
            f(&mut guard);
            updated = true;
        }
    }
    if updated {
        notify.send_modify(|seq| *seq = seq.wrapping_add(1));
    }
}

struct WorkerDoneSignal(Arc<(Mutex<bool>, Condvar)>);

impl Drop for WorkerDoneSignal {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.0;
        if let Ok(mut done) = lock.lock() {
            *done = true;
        }
        cvar.notify_all();
    }
}

struct SpotifyWorkerControl {
    tx: UnboundedSender<SpotifyCmd>,
    oauth_cancel: Arc<AtomicBool>,
    shutdown_requested: Arc<AtomicBool>,
    keep_soloist_on_shutdown: Arc<AtomicBool>,
    shutdown_notify: Arc<Notify>,
    shutdown_done: Arc<(Mutex<bool>, Condvar)>,
    worker_handle: Mutex<Option<thread::JoinHandle<()>>>,
}

impl SpotifyWorkerControl {
    fn shutdown(&self) {
        self.shutdown_inner(false);
    }

    fn shutdown_keep_soloist(&self) {
        self.shutdown_inner(true);
    }

    fn shutdown_inner(&self, keep_soloist: bool) {
        if keep_soloist {
            self.keep_soloist_on_shutdown.store(true, Ordering::Release);
        }
        self.oauth_cancel.store(true, Ordering::Relaxed);
        self.shutdown_requested.store(true, Ordering::Release);
        self.shutdown_notify.notify_waiters();
        let _ = self.tx.send(if keep_soloist {
            SpotifyCmd::ShutdownKeepSoloist
        } else {
            SpotifyCmd::Shutdown
        });

        let (lock, cvar) = &*self.shutdown_done;
        let mut finished = false;
        if let Ok(mut done) = lock.lock() {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if *done {
                    finished = true;
                    break;
                }
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                match cvar.wait_timeout(done, deadline - now) {
                    Ok((next, res)) => {
                        done = next;
                        if *done {
                            finished = true;
                            break;
                        }
                        if res.timed_out() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        }

        if finished {
            if let Ok(mut h) = self.worker_handle.lock() {
                if let Some(handle) = h.take() {
                    let _ = handle.join();
                }
            }
        }
    }
}

/// Lightweight handle that can cleanly stop the Spotify worker and Soloist child process
/// before hard process exit (for example `--exit-after-ms`).
#[derive(Clone)]
pub struct SpotifyShutdownHandle {
    control: Arc<SpotifyWorkerControl>,
}

impl SpotifyShutdownHandle {
    pub fn shutdown(&self) {
        self.control.shutdown();
    }

    /// Stops the Spotify worker while leaving any running Soloist process alive for
    /// zero-interruption hot-swap by a newly launched Astoria instance.
    pub fn shutdown_keep_soloist(&self) {
        self.control.shutdown_keep_soloist();
    }
}

pub struct SpotifyManager {
    control: Arc<SpotifyWorkerControl>,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
}

impl SpotifyManager {
    pub fn start(audio_bus: SharedAudioBus) -> Self {
        let normalize = audio_bus.normalize();
        let volume = audio_bus.dsp_snapshot().volume;
        Self::start_with_config(audio_bus, QualityTier::Highest, normalize, volume)
    }

    pub fn start_with_config(
        audio_bus: SharedAudioBus,
        quality: QualityTier,
        normalize: bool,
        volume: f32,
    ) -> Self {
        Self::start_inner(audio_bus, quality, normalize, volume, true)
    }

    /// Starts the Spotify worker without auto-signing in or launching/attaching Soloist on boot.
    /// Used by short isolated smoke runs (`--exit-after-ms`) so live user Soloist processes are
    /// never disturbed.
    pub fn start_with_config_offline(
        audio_bus: SharedAudioBus,
        quality: QualityTier,
        normalize: bool,
        volume: f32,
    ) -> Self {
        Self::start_inner(audio_bus, quality, normalize, volume, false)
    }

    fn start_inner(
        audio_bus: SharedAudioBus,
        quality: QualityTier,
        normalize: bool,
        volume: f32,
        auto_connect: bool,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let initial_cfg = soloist::inspect_config();
        let mut initial_snap = SpotifySnapshot::default();
        initial_snap.soloist_binary_installed = initial_cfg.binary_path.is_some();
        initial_snap.soloist_has_api_key = initial_cfg.has_api_key;
        initial_snap.soloist_supported_platform = initial_cfg.supported_platform;
        initial_snap.bitrate_kbps = quality_to_bitrate(quality).1;
        let snap = Arc::new(Mutex::new(initial_snap));
        let (update_tx, _update_rx) = watch::channel(0u64);
        let oauth_cancel = Arc::new(AtomicBool::new(false));
        let shutdown_requested = Arc::new(AtomicBool::new(false));
        let keep_soloist_on_shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_notify = Arc::new(Notify::new());
        let shutdown_done = Arc::new((Mutex::new(false), Condvar::new()));

        let snap_clone = Arc::clone(&snap);
        let update_clone = update_tx.clone();
        let cancel_clone = Arc::clone(&oauth_cancel);
        let shutdown_req_clone = Arc::clone(&shutdown_requested);
        let keep_soloist_clone = Arc::clone(&keep_soloist_on_shutdown);
        let shutdown_notify_clone = Arc::clone(&shutdown_notify);
        let shutdown_done_clone = Arc::clone(&shutdown_done);
        let clamped_volume = volume.clamp(0.0, 1.0);

        let handle = thread::Builder::new()
            .name("astoria-spotify".to_string())
            .stack_size(1024 * 1024)
            .spawn(move || {
                let _done_guard = WorkerDoneSignal(shutdown_done_clone);
                let rt = tokio::runtime::Builder::new_current_thread()
                    .max_blocking_threads(2)
                    .thread_stack_size(512 * 1024)
                    .thread_keep_alive(Duration::from_secs(10))
                    .enable_all()
                    .build()
                    .expect("spotify tokio runtime");
                rt.block_on(run_spotify_worker(
                    rx,
                    snap_clone,
                    update_clone,
                    audio_bus,
                    cancel_clone,
                    shutdown_req_clone,
                    keep_soloist_clone,
                    shutdown_notify_clone,
                    quality,
                    normalize,
                    clamped_volume,
                    auto_connect,
                ));
                rt.shutdown_timeout(Duration::from_millis(500));
            })
            .expect("spawn spotify worker");

        let control = Arc::new(SpotifyWorkerControl {
            tx,
            oauth_cancel,
            shutdown_requested,
            keep_soloist_on_shutdown,
            shutdown_notify,
            shutdown_done,
            worker_handle: Mutex::new(Some(handle)),
        });

        let mgr = Self {
            control,
            snap,
            update_tx,
        };
        if auto_connect {
            mgr.try_auto_sign_in();
        }
        mgr
    }

    /// Cleanly terminates the Spotify worker and any running Soloist child process, waiting up
    /// to 2 seconds for exit. Safe to call multiple times.
    pub fn shutdown(&self) {
        self.control.shutdown();
    }

    /// Cleanly terminates the Spotify worker while leaving any running Soloist engine alive
    /// (with `ws.addr`/`ws.port`/`soloist.pid` intact) for zero-interruption hot-swap.
    pub fn shutdown_keep_soloist(&self) {
        self.control.shutdown_keep_soloist();
    }

    pub fn shutdown_handle(&self) -> SpotifyShutdownHandle {
        SpotifyShutdownHandle {
            control: Arc::clone(&self.control),
        }
    }

    /// Returns a reactive watcher that fires whenever `SpotifySnapshot` changes, enabling
    /// instant UI updates with zero idle polling timers.
    pub fn subscribe_updates(&self) -> watch::Receiver<u64> {
        self.update_tx.subscribe()
    }

    pub fn snapshot(&self) -> SpotifySnapshot {
        self.snap.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn try_auto_sign_in(&self) {
        let _ = self.control.tx.send(SpotifyCmd::TryAutoSignIn);
    }

    pub fn sign_in_oauth(&self) {
        self.sign_in_oauth_with_timeout(DEFAULT_OAUTH_TIMEOUT);
    }

    pub fn sign_in_oauth_with_timeout(&self, timeout: Duration) {
        mutate_snap(&self.snap, &self.update_tx, |s| {
            s.auth = SpotifyAuthState::WaitingForBrowser;
            s.busy_message =
                Some("Opening browser for Spotify sign-in (or click Cancel)...".to_string());
        });
        let _ = self.control.tx.send(SpotifyCmd::SignInOAuth { timeout });
    }

    /// Cancels an in-progress browser OAuth flow immediately and frees port `127.0.0.1:8898`.
    pub fn cancel_sign_in(&self) {
        self.control.oauth_cancel.store(true, Ordering::Relaxed);
        let _ = self.control.tx.send(SpotifyCmd::CancelSignIn);
    }

    pub fn sign_out(&self) {
        self.control.oauth_cancel.store(true, Ordering::Relaxed);
        let _ = self.control.tx.send(SpotifyCmd::SignOut);
    }

    pub fn play_uri(&self, uri: String) {
        let _ = self.control.tx.send(SpotifyCmd::PlayUri(uri));
    }

    /// Plays a Spotify context URI (`spotify:playlist:...`, `spotify:album:...`, `spotify:artist:...`)
    /// natively on Official Soloist or the active external Connect device.
    pub fn play_context_uri(&self, context_uri: String) {
        let _ = self.control.tx.send(SpotifyCmd::PlayContextUri(context_uri));
    }

    /// Plays a specific track inside a Spotify context (`spotify:user:<user>:collection` for Liked Songs,
    /// `spotify:playlist:<id>` for playlists, etc.) so Shuffle and Queue stay inside that context.
    pub fn play_track_in_context(&self, context_uri: String, track_uri: String) {
        let _ = self.control.tx.send(SpotifyCmd::PlayTrackInContext {
            context_uri,
            track_uri,
        });
    }

    /// Plays a custom ordered list of Spotify tracks (such as a Song Radio session) starting at `start_uri`.
    pub fn play_track_list(&self, context_uri: String, track_uris: Vec<String>, start_uri: String) {
        let _ = self.control.tx.send(SpotifyCmd::PlayTrackList {
            context_uri,
            track_uris,
            start_uri,
        });
    }

    /// Starts Spotify AI DJ ("DJ X") via Official Soloist or the active external Connect device.
    pub fn start_dj(&self) {
        let _ = self.control.tx.send(SpotifyCmd::StartDj);
    }

    /// Switches Spotify AI DJ ("DJ X") to the next vibe/set (or starts DJ if inactive).
    pub fn dj_switch_vibe(&self) {
        let _ = self.control.tx.send(SpotifyCmd::DjSwitchVibe);
    }

    pub fn play(&self) {
        let _ = self.control.tx.send(SpotifyCmd::Play);
    }

    pub fn pause(&self) {
        let _ = self.control.tx.send(SpotifyCmd::Pause);
    }

    pub fn stop(&self) {
        let _ = self.control.tx.send(SpotifyCmd::Stop);
    }

    pub fn seek_secs(&self, secs: f64) {
        let ms = (secs.max(0.0) * 1000.0).round() as u32;
        let _ = self.control.tx.send(SpotifyCmd::SeekMs(ms));
    }

    pub fn next_connect(&self) {
        let _ = self.control.tx.send(SpotifyCmd::NextConnect);
    }

    pub fn prev_connect(&self) {
        let _ = self.control.tx.send(SpotifyCmd::PrevConnect);
    }

    pub fn set_volume(&self, volume: f32) {
        let _ = self.control.tx.send(SpotifyCmd::SetVolume(volume.clamp(0.0, 1.0)));
    }

    pub fn set_quality(&self, tier: QualityTier) {
        let _ = self.control.tx.send(SpotifyCmd::SetQuality(tier));
    }

    pub fn set_normalize(&self, enabled: bool) {
        let _ = self.control.tx.send(SpotifyCmd::SetNormalize(enabled));
    }

    pub fn set_shuffle_mode(&self, shuffle: bool, smart: bool) {
        let eff_shuffle = shuffle || smart;
        mutate_snap(&self.snap, &self.update_tx, |s| {
            apply_shuffle_mode_to_snapshot(s, eff_shuffle, smart);
        });
        let _ = self.control.tx.send(SpotifyCmd::SetShuffleMode {
            shuffle: eff_shuffle,
            smart,
        });
    }

    pub fn set_shuffle(&self, enabled: bool) {
        self.set_shuffle_mode(enabled, false);
    }

    pub fn set_smart_shuffle(&self, enabled: bool) {
        if enabled {
            self.set_shuffle_mode(true, true);
        } else {
            mutate_snap(&self.snap, &self.update_tx, |s| {
                s.smart_shuffle = false;
            });
            let _ = self.control.tx.send(SpotifyCmd::SetSmartShuffle(false));
        }
    }

    pub fn set_repeat(&self, context: bool, track: bool) {
        let eff_context = if track { false } else { context };
        mutate_snap(&self.snap, &self.update_tx, |s| {
            s.repeat_context = eff_context;
            s.repeat_track = track;
        });
        let _ = self.control.tx.send(SpotifyCmd::SetRepeat { context, track });
    }

    pub fn add_to_queue(&self, uri: String) {
        let _ = self.control.tx.send(SpotifyCmd::AddToQueue(uri));
    }

    pub fn refresh_queue(&self) {
        let _ = self.control.tx.send(SpotifyCmd::RefreshQueue);
    }

    pub fn save_track(&self, uri: String) {
        let _ = self.control.tx.send(SpotifyCmd::SaveTrack(uri));
    }

    pub fn remove_saved_track(&self, uri: String) {
        let _ = self.control.tx.send(SpotifyCmd::RemoveSavedTrack(uri));
    }

    pub fn toggle_saved_track(&self, uri: String) {
        let trimmed = uri.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let is_saved = self
            .snap
            .lock()
            .map(|s| s.liked_uris.contains(&trimmed))
            .unwrap_or(false);
        if is_saved {
            self.remove_saved_track(trimmed);
        } else {
            self.save_track(trimmed);
        }
    }

    pub fn add_track_to_playlist(&self, playlist_id: String, track_uri: String) {
        let _ = self.control.tx.send(SpotifyCmd::AddTrackToPlaylist {
            playlist_id,
            track_uri,
        });
    }

    pub fn remove_track_from_playlist(&self, playlist_id: String, track_uri: String) {
        let _ = self.control.tx.send(SpotifyCmd::RemoveTrackFromPlaylist {
            playlist_id,
            track_uri,
        });
    }

    pub fn set_autoplay(&self, enabled: bool) {
        mutate_snap(&self.snap, &self.update_tx, |s| {
            s.autoplay_enabled = enabled;
        });
        let _ = self.control.tx.send(SpotifyCmd::SetAutoplay(enabled));
    }

    pub fn autoplay_enabled(&self) -> bool {
        self.snap
            .lock()
            .map(|s| s.autoplay_enabled)
            .unwrap_or(true)
    }

    /// Queries native `spclient` `/connect-state/v1/cluster` to populate `SpotifySnapshot::devices`
    /// and refreshes the active Spotify Jam session alongside it.
    pub fn load_devices(&self) {
        let _ = self.control.tx.send(SpotifyCmd::LoadDevices);
    }

    /// Transfers Spotify playback to `device_id` via native `spclient.transfer`.
    /// Works for routing back to `"Astoria"` or to an external lossless Spotify Connect device.
    pub fn transfer_playback(&self, device_id: String) {
        let _ = self.control.tx.send(SpotifyCmd::TransferPlayback(device_id));
    }

    /// Sets remote volume (`0..=100` percent) on a Spotify Connect device via
    /// `PUT /connect-state/v1/connect/volume/from/{from}/to/{target}`.
    pub fn set_device_volume(&self, device_id: String, vol_pct: u8) {
        let _ = self.control.tx.send(SpotifyCmd::SetDeviceVolume {
            device_id,
            vol_pct: vol_pct.min(100),
        });
    }

    /// Refreshes the active Spotify Jam session (`GET /social-connect/v2/sessions/current`).
    pub fn refresh_jam(&self) {
        mutate_snap_if_connected(&self.snap, &self.update_tx, |s| {
            s.jam_loading = true;
        });
        let _ = self.control.tx.send(SpotifyCmd::RefreshJam);
    }

    /// Starts (or resumes) a Spotify Jam session and updates `SpotifySnapshot::jam` with a
    /// clickable shareable `https://open.spotify.com/socialsession/<token>` invite link.
    pub fn start_jam(&self) {
        mutate_snap_if_connected(&self.snap, &self.update_tx, |s| {
            s.jam_loading = true;
            s.busy_message = Some("Starting Spotify Jam...".to_string());
        });
        let _ = self.control.tx.send(SpotifyCmd::StartJam);
    }

    /// Joins an existing Spotify Jam by URL (`open.spotify.com/socialsession/...`,
    /// `spotify.link/...`), URI (`spotify:socialsession:...`, `hm://social-connect/...`),
    /// or bare join token.
    pub fn join_jam_url(&self, url_or_token: String) {
        let trimmed = url_or_token.trim().to_string();
        if !trimmed.is_empty() {
            mutate_snap_if_connected(&self.snap, &self.update_tx, |s| {
                s.jam_loading = true;
                s.busy_message = Some("Joining Spotify Jam...".to_string());
            });
        }
        let _ = self.control.tx.send(SpotifyCmd::JoinJamUrl(trimmed));
    }

    /// Toggles whether Spotify Jam guests can control playback (`true`) or are queue-only (`false`).
    pub fn set_jam_guest_control(&self, allow_control: bool) {
        mutate_snap_if_connected(&self.snap, &self.update_tx, |s| {
            s.jam_loading = true;
        });
        let _ = self
            .control
            .tx
            .send(SpotifyCmd::SetJamGuestControl(allow_control));
    }

    /// Removes a guest listener from the active Spotify Jam session (host only).
    pub fn kick_jam_member(&self, session_id: String, member_id: String) {
        mutate_snap_if_connected(&self.snap, &self.update_tx, |s| {
            s.jam_loading = true;
        });
        let _ = self.control.tx.send(SpotifyCmd::KickJamMember {
            session_id,
            member_id,
        });
    }

    /// Leaves the active Spotify Jam session as a guest participant.
    pub fn leave_jam(&self, session_id: String) {
        mutate_snap_if_connected(&self.snap, &self.update_tx, |s| {
            s.jam_loading = true;
            s.busy_message = Some("Leaving Spotify Jam...".to_string());
        });
        let _ = self.control.tx.send(SpotifyCmd::LeaveJam(session_id));
    }

    /// Ends the active Spotify Jam session as host.
    pub fn end_jam(&self, session_id: String) {
        mutate_snap_if_connected(&self.snap, &self.update_tx, |s| {
            s.jam_loading = true;
            s.busy_message = Some("Ending Spotify Jam...".to_string());
        });
        let _ = self.control.tx.send(SpotifyCmd::EndJam(session_id));
    }

    pub fn refresh_playlists(&self) {
        let _ = self.control.tx.send(SpotifyCmd::RefreshPlaylists);
    }

    pub fn load_playlist_tracks(&self, id: String, name: String) {
        mutate_snap_if_connected(&self.snap, &self.update_tx, |s| {
            s.active_playlist_id = None;
            s.active_tracks = Arc::new(Vec::new());
            s.active_playlist_total_count = 0;
            s.active_playlist_loading = true;
            s.active_tracks_label = format!("Loading {name}...");
            s.library_rev = s.library_rev.wrapping_add(1);
            s.busy_message = Some(format!("Loading {name}..."));
        });
        let _ = self.control.tx.send(SpotifyCmd::LoadPlaylistTracks { id, name });
    }

    pub fn load_liked_songs(&self) {
        mutate_snap_if_connected(&self.snap, &self.update_tx, |s| {
            s.liked_loading = true;
            s.library_rev = s.library_rev.wrapping_add(1);
            s.busy_message = Some("Loading Liked Songs...".to_string());
        });
        let _ = self.control.tx.send(SpotifyCmd::LoadLikedSongs);
    }

    pub fn load_recently_played(&self) {
        mutate_snap_if_connected(&self.snap, &self.update_tx, |s| {
            s.busy_message = Some("Loading Recently Played...".to_string());
        });
        let _ = self.control.tx.send(SpotifyCmd::LoadRecentlyPlayed);
    }

    pub fn search(&self, query: String) {
        let trimmed = query.trim();
        if !trimmed.is_empty() {
            mutate_snap_if_connected(&self.snap, &self.update_tx, |s| {
                s.search_query = trimmed.to_string();
                s.search_results = Arc::new(Vec::new());
                s.library_rev = s.library_rev.wrapping_add(1);
                s.busy_message = Some(format!("Searching Spotify: {trimmed}..."));
            });
        }
        let _ = self.control.tx.send(SpotifyCmd::Search(query));
    }

    pub fn load_lyrics(&self, track_uri: String) {
        let trimmed = track_uri.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let already_loaded_or_loading = self
            .snap
            .lock()
            .ok()
            .map(|s| {
                s.lyrics.track_uri == trimmed
                    && (s.lyrics.loading || !s.lyrics.lines.is_empty() || s.lyrics.error.is_some())
            })
            .unwrap_or(false);
        if already_loaded_or_loading {
            return;
        }
        mutate_snap_if_connected(&self.snap, &self.update_tx, |s| {
            s.lyrics = SpotifyLyrics {
                track_uri: trimmed.clone(),
                lines: Vec::new(),
                synced: false,
                loading: true,
                error: None,
            };
        });
        let _ = self.control.tx.send(SpotifyCmd::LoadLyrics(trimmed));
    }

    pub fn start_track_radio(&self, uri: String, title: String) {
        mutate_snap_if_connected(&self.snap, &self.update_tx, |s| {
            s.radio_label = Some(format!("Radio: {title}"));
            s.radio_playlist_uri = None;
            s.radio_seed_uri = Some(uri.clone());
            s.radio_revision.clear();
            s.radio_chips.clear();
            s.radio_has_reset = false;
            s.radio_tracks = Arc::new(Vec::new());
            s.library_rev = s.library_rev.wrapping_add(1);
            s.busy_message = Some(format!("Starting Radio for {title}..."));
        });
        let _ = self.control.tx.send(SpotifyCmd::StartTrackRadio { uri, title });
    }

    /// Sends an official Spotify Song Radio steering signal (e.g. `Make it non-personalized`,
    /// `More discovery tracks`, genre leans, or `session-control-reset`) via
    /// `POST /playlist/v2/playlist/{id}/signals`.
    pub fn apply_radio_signal(&self, signal_id: String) {
        let trimmed = signal_id.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        mutate_snap_if_connected(&self.snap, &self.update_tx, |s| {
            s.busy_message = Some("Steering Spotify Radio...".to_string());
        });
        let _ = self
            .control
            .tx
            .send(SpotifyCmd::ApplyRadioSignal { signal_id: trimmed });
    }

    pub fn clear_radio(&self) {
        mutate_snap(&self.snap, &self.update_tx, |s| {
            s.radio_label = None;
            s.radio_playlist_uri = None;
            s.radio_seed_uri = None;
            s.radio_revision.clear();
            s.radio_chips.clear();
            s.radio_has_reset = false;
            s.radio_tracks = Arc::new(Vec::new());
            s.library_rev = s.library_rev.wrapping_add(1);
        });
    }

    /// Resolves autoplay continuation tracks for `context_uri` (track, album, or playlist URI)
    /// into `SpotifySnapshot::autoplay_tracks` and bumps `autoplay_seq`.
    pub fn fetch_autoplay_next(&self, context_uri: String) {
        self.fetch_autoplay_next_with_recent(context_uri, Vec::new());
    }

    pub fn fetch_autoplay_next_with_recent(
        &self,
        context_uri: String,
        recent_track_uris: Vec<String>,
    ) {
        let _ = self.control.tx.send(SpotifyCmd::FetchAutoplayNext {
            context_uri,
            recent_uris: recent_track_uris,
        });
    }

    /// Downloads the official Spotify Soloist binary from `soloist-builds.spotifycdn.com`
    /// into Astoria's local data directory and starts it if an API key is already saved.
    pub fn download_soloist(&self) {
        let _ = self.control.tx.send(SpotifyCmd::SoloistDownload);
    }

    /// Saves a user-selected path to an official Spotify Soloist executable and starts it
    /// if an API key is already saved.
    pub fn set_soloist_binary_path(&self, path: PathBuf) {
        let _ = self.control.tx.send(SpotifyCmd::SoloistSetBinaryPath(path));
    }

    /// Persists the user's personal Spotify Soloist API key securely in OS local app data
    /// (never logged) and starts Soloist if the binary is installed.
    pub fn save_soloist_api_key(&self, key: String) {
        let _ = self.control.tx.send(SpotifyCmd::SoloistSaveApiKey(key));
    }

    /// Stops Soloist and deletes the locally saved Soloist API key.
    pub fn clear_soloist_api_key(&self) {
        let _ = self.control.tx.send(SpotifyCmd::SoloistClearApiKey);
    }

    /// Starts (or restarts) the local official Spotify Soloist process.
    pub fn start_soloist(&self) {
        let _ = self.control.tx.send(SpotifyCmd::SoloistStart);
    }

    /// Stops the local official Spotify Soloist process.
    pub fn stop_soloist(&self) {
        let _ = self.control.tx.send(SpotifyCmd::SoloistStop);
    }

    /// Opens the official Spotify Soloist documentation page in the user's browser.
    pub fn open_soloist_docs(&self) {
        soloist::open_soloist_docs();
    }
}

impl Drop for SpotifyManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Maps a unified Astoria [`QualityTier`] to Spotify's native Vorbis bitrate in kbps.
pub fn quality_to_bitrate_kbps(tier: QualityTier) -> u32 {
    quality_to_bitrate(tier).1
}

/// Applies an atomic 3-state shuffle update to a [`SpotifySnapshot`].
pub fn apply_shuffle_mode_to_snapshot(snap: &mut SpotifySnapshot, shuffle: bool, smart: bool) {
    snap.shuffle = shuffle || smart;
    snap.smart_shuffle = smart;
    if smart {
        snap.autoplay_enabled = true;
    }
}

/// Applies a tri-state Soloist context URI update to a [`SpotifySnapshot`]:
/// - `None`: `"context"` key omitted in partial update -> preserve existing `context_uri` and `is_dj_active`
/// - `Some(None)`: explicit `null` or blank context -> clear `context_uri` and `is_dj_active`
/// - `Some(Some(uri))`: update `context_uri` and set `is_dj_active` iff `uri == SPOTIFY_DJ_URI`
pub fn apply_context_uri_update(snap: &mut SpotifySnapshot, update: Option<Option<String>>) {
    match update {
        Some(Some(ctx)) => {
            snap.is_dj_active = ctx == SPOTIFY_DJ_URI;
            snap.context_uri = Some(ctx);
        }
        Some(None) => {
            snap.context_uri = None;
            snap.is_dj_active = false;
        }
        None => {}
    }
}

/// Resolves Soloist's reported playback state against Astoria's `stopped_at_zero` latch so that
/// explicit Stop (Pause + Seek(0)) stays `PlayState::Stopped` at `0.0` until playback resumes,
/// while Pause preserves the exact frozen position.
pub fn resolve_soloist_playback_state(
    reported: PlayState,
    reported_pos: f64,
    stopped_at_zero: bool,
) -> (PlayState, f64, bool) {
    let clamped_pos = if reported_pos.is_finite() {
        reported_pos.max(0.0)
    } else {
        0.0
    };
    if reported == PlayState::Playing {
        (PlayState::Playing, clamped_pos, false)
    } else if stopped_at_zero {
        (PlayState::Stopped, 0.0, true)
    } else {
        (reported, clamped_pos, false)
    }
}

fn write_proto_varint(out: &mut Vec<u8>, mut val: u64) {
    loop {
        let mut byte = (val & 0x7F) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if val == 0 {
            break;
        }
    }
}

fn write_proto_bytes(out: &mut Vec<u8>, field_num: u32, data: &[u8]) {
    write_proto_varint(out, ((field_num as u64) << 3) | 2);
    write_proto_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

fn write_proto_string(out: &mut Vec<u8>, field_num: u32, s: &str) {
    if !s.is_empty() {
        write_proto_bytes(out, field_num, s.as_bytes());
    }
}

fn write_proto_int32(out: &mut Vec<u8>, field_num: u32, v: i32) {
    if v != 0 {
        write_proto_varint(out, (field_num as u64) << 3);
        write_proto_varint(out, (v as i64) as u64);
    }
}

fn write_proto_bool(out: &mut Vec<u8>, field_num: u32, v: bool) {
    if v {
        write_proto_varint(out, (field_num as u64) << 3);
        out.push(1);
    }
}

/// Extracts a valid 22-character base62 Spotify track ID from `spotify:track:<id>`
/// or a bare 22-character base62 ID.
pub fn extract_spotify_track_id(uri: &str) -> Option<&str> {
    let trimmed = uri.trim();
    let id = trimmed
        .strip_prefix("spotify:track:")
        .or_else(|| {
            if !trimmed.contains(':') {
                Some(trimmed)
            } else {
                None
            }
        })?;
    if id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        Some(id)
    } else {
        None
    }
}

/// Parses Spotify's `/color-lyrics/v2/track/{id}` JSON response into `(is_line_synced, lines)`.
pub fn parse_spotify_lyrics_json(bytes: &[u8]) -> Result<(bool, Vec<SpotifyLyricsLine>), String> {
    let val: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("invalid lyrics JSON: {e}"))?;
    let lyrics_obj = val.get("lyrics").unwrap_or(&val);
    let sync_type = lyrics_obj
        .get("syncType")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let synced = sync_type.eq_ignore_ascii_case("LINE_SYNCED");
    let arr = lyrics_obj
        .get("lines")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "no lyrics lines available".to_string())?;
    let mut lines = Vec::with_capacity(arr.len());
    for item in arr {
        let words = item
            .get("words")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let start_time_ms = item
            .get("startTimeMs")
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
            })
            .unwrap_or(0);
        lines.push(SpotifyLyricsLine {
            start_time_ms,
            words,
        });
    }
    if lines.is_empty() {
        return Err("no lyrics available for this track".to_string());
    }
    Ok((synced, lines))
}

/// Returns the active lyric line index for playback position `pos_ms` when `synced == true`.
pub fn active_lyric_line_index(
    lines: &[SpotifyLyricsLine],
    synced: bool,
    pos_ms: u64,
) -> Option<usize> {
    if !synced || lines.is_empty() {
        return None;
    }
    let mut active = None;
    for (i, line) in lines.iter().enumerate() {
        if line.start_time_ms <= pos_ms {
            active = Some(i);
        } else {
            break;
        }
    }
    active
}

/// Official vendor protobuf media type required by Spotify `POST /collection/v2/write`.
pub const COLLECTION_V2_PROTO_MIME: &str = "application/vnd.collection-v2.spotify.proto";

/// Formats a 64-bit update nonce as the exact 16-char lowercase hex `client_update_id` (`%016llx`)
/// used by Spotify's native collection v2 writer.
pub fn format_collection_update_id(seed: u64) -> String {
    format!("{seed:016x}")
}

/// Persists a Liked Songs add/remove mutation using Spotify's native `spclient`
/// `POST /collection/v2/write` (`application/vnd.collection-v2.spotify.proto`), falling back to
/// official Web API `PUT/DELETE /v1/me/library` (and legacy `/v1/me/tracks`) if needed.
async fn persist_liked_track(
    session: &Session,
    track_uri: &str,
    is_removed: bool,
) -> Result<(), String> {
    let mut last_err = String::new();

    // 1. Primary path: native spclient POST /collection/v2/write with exact vendor media type
    //    and 16-hex client_update_id (matches official Spotify native client, zero extra TLS setup).
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let added_at_secs = now.as_secs().min(i32::MAX as u64) as i32;
    let update_seed = (now.as_nanos() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xA5A5_5A5A_1234_5678;
    let update_id = format_collection_update_id(update_seed);
    let username = session.username();
    let body = encode_collection_write_request(
        &username,
        "collection",
        track_uri,
        added_at_secs,
        is_removed,
        &update_id,
    );
    for ct in [
        COLLECTION_V2_PROTO_MIME,
        "application/protobuf",
        "application/x-protobuf",
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static(ct));
        headers.insert(ACCEPT, HeaderValue::from_static(ct));
        match session
            .spclient()
            .request(&Method::POST, "/collection/v2/write", Some(headers), Some(&body))
            .await
        {
            Ok(_) => return Ok(()),
            Err(e) => {
                last_err = format!("spclient ({ct}): {e}");
            }
        }
    }

    // 2. Fallback: official Web API unified library endpoint (`PUT/DELETE /v1/me/library`)
    //    and legacy `/v1/me/tracks`.
    if let Some(track_id) = extract_spotify_track_id(track_uri) {
        if let Ok(token) = session.login5().auth_token().await {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .pool_max_idle_per_host(0)
                .build()
                .map_err(|e| format!("http client: {e}"))?;
            let method = if is_removed {
                Method::DELETE
            } else {
                Method::PUT
            };

            let lib_body = serde_json::json!({ "uris": [track_uri] }).to_string();
            let lib_url = format!(
                "https://api.spotify.com/v1/me/library?uris={}",
                encode_query_component(track_uri)
            );
            if let Ok(r) = client
                .request(method.clone(), &lib_url)
                .header(AUTHORIZATION, format!("Bearer {}", token.access_token))
                .header(CONTENT_TYPE, "application/json")
                .header(ACCEPT, "application/json")
                .body(lib_body)
                .send()
                .await
            {
                if r.status().is_success() {
                    return Ok(());
                }
                let st = r.status();
                let msg = r.text().await.unwrap_or_default();
                last_err = format!(
                    "Web API /me/library HTTP {}: {}",
                    st.as_u16(),
                    msg.chars().take(120).collect::<String>()
                );
            }

            let legacy_body = serde_json::json!({ "ids": [track_id] }).to_string();
            if let Ok(r) = client
                .request(method, "https://api.spotify.com/v1/me/tracks")
                .header(AUTHORIZATION, format!("Bearer {}", token.access_token))
                .header(CONTENT_TYPE, "application/json")
                .header(ACCEPT, "application/json")
                .body(legacy_body)
                .send()
                .await
            {
                if r.status().is_success() {
                    return Ok(());
                }
            }
        }
    }

    Err(if last_err.is_empty() {
        "failed to update Liked Songs".to_string()
    } else {
        last_err
    })
}

/// Encodes a `spotify.collection.proto.v2.WriteRequest` protobuf payload for
/// `POST /collection/v2/write` (`set = "collection"` for Liked Songs).
pub fn encode_collection_write_request(
    username: &str,
    set: &str,
    uri: &str,
    added_at_secs: i32,
    is_removed: bool,
    client_update_id: &str,
) -> Vec<u8> {
    let mut item = Vec::new();
    write_proto_string(&mut item, 1, uri);
    write_proto_int32(&mut item, 2, added_at_secs);
    write_proto_bool(&mut item, 3, is_removed);

    let mut req = Vec::new();
    write_proto_string(&mut req, 1, username);
    write_proto_string(&mut req, 2, set);
    write_proto_bytes(&mut req, 3, &item);
    write_proto_string(&mut req, 4, client_update_id);
    req
}

/// Extracts and validates a base62 Spotify playlist ID from either a raw ID or a playlist URI.
pub fn normalize_playlist_id(playlist_id: &str) -> Option<String> {
    let trimmed = playlist_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    let raw_id = if let Some(rest) = trimmed.strip_prefix("spotify:playlist:") {
        rest
    } else if let Some(idx) = trimmed.rfind(":playlist:") {
        &trimmed[idx + ":playlist:".len()..]
    } else if trimmed.starts_with("spotify:") {
        return None;
    } else {
        trimmed
    };
    let clean = raw_id.split(['?', '#']).next().unwrap_or("").trim();
    if clean.is_empty() || !clean.chars().all(|c| c.is_ascii_alphanumeric()) {
        None
    } else {
        Some(clean.to_string())
    }
}

fn build_playlist_delta_changes(
    base_revision: Option<&[u8]>,
    op: PlaylistOp,
    username: &str,
    timestamp_ms: i64,
) -> PlaylistListChanges {
    let mut delta = PlaylistDelta::new();
    if let Some(rev) = base_revision.filter(|r| !r.is_empty()) {
        delta.set_base_version(rev.to_vec());
    }
    delta.ops.push(op);
    {
        let info = delta.info.mut_or_insert_default();
        if !username.is_empty() {
            info.set_user(username.to_string());
        }
        if timestamp_ms > 0 {
            info.set_timestamp(timestamp_ms);
        }
        let src = info.source.mut_or_insert_default();
        src.set_client(playlist_source_info::Client::CLIENT);
    }

    let mut changes = PlaylistListChanges::new();
    if let Some(rev) = base_revision.filter(|r| !r.is_empty()) {
        changes.set_base_revision(rev.to_vec());
    }
    changes.deltas.push(delta);
    changes.set_want_resulting_revisions(true);
    changes
}

/// Builds a native `playlist4_external::ListChanges` protobuf payload appending `track_uri`
/// to a playlist via `POST /playlist/v2/playlist/{id}/changes`.
pub fn build_playlist_add_changes(
    base_revision: Option<&[u8]>,
    track_uri: &str,
    username: &str,
    timestamp_ms: i64,
) -> PlaylistListChanges {
    let mut item = PlaylistItem::new();
    item.set_uri(track_uri.to_string());

    let mut op = PlaylistOp::new();
    op.set_kind(playlist_op::Kind::ADD);
    {
        let add = op.add.mut_or_insert_default();
        add.items.push(item);
        add.set_add_last(true);
    }
    build_playlist_delta_changes(base_revision, op, username, timestamp_ms)
}

/// Builds a native `playlist4_external::ListChanges` protobuf payload removing `track_uri`
/// by URI key from a playlist via `POST /playlist/v2/playlist/{id}/changes`.
pub fn build_playlist_remove_changes(
    base_revision: Option<&[u8]>,
    track_uri: &str,
    username: &str,
    timestamp_ms: i64,
) -> PlaylistListChanges {
    let mut item = PlaylistItem::new();
    item.set_uri(track_uri.to_string());

    let mut op = PlaylistOp::new();
    op.set_kind(playlist_op::Kind::REM);
    {
        let rem = op.rem.mut_or_insert_default();
        rem.items.push(item);
        rem.set_items_as_key(true);
    }
    build_playlist_delta_changes(base_revision, op, username, timestamp_ms)
}

fn connect_play_origin(context_uri: &str) -> serde_json::Value {
    serde_json::json!({
        "feature_identifier": "astoria",
        "feature_version": env!("CARGO_PKG_VERSION"),
        "view_uri": context_uri
    })
}

fn connect_logging_params() -> serde_json::Value {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64;
    serde_json::json!({
        "command_initiated_time": now_ms,
        "command_id": format!("astoria-{now_ms}")
    })
}

pub fn build_connect_context_play_cmd(context_uri: &str) -> serde_json::Value {
    serde_json::json!({
        "endpoint": "play",
        "context": {
            "uri": context_uri,
            "url": format!("context://{context_uri}")
        },
        "play_origin": connect_play_origin(context_uri),
        "options": {},
        "logging_params": connect_logging_params()
    })
}

pub fn build_connect_context_play_track_cmd(
    context_uri: &str,
    track_uri: &str,
) -> serde_json::Value {
    serde_json::json!({
        "endpoint": "play",
        "context": {
            "uri": context_uri,
            "url": format!("context://{context_uri}")
        },
        "play_origin": connect_play_origin(context_uri),
        "options": {
            "skip_to": {
                "track_uri": track_uri
            }
        },
        "logging_params": connect_logging_params()
    })
}

pub fn build_connect_track_list_play_cmd(
    context_uri: &str,
    track_uris: &[String],
    start_uri: &str,
) -> serde_json::Value {
    let tracks: Vec<serde_json::Value> = track_uris
        .iter()
        .map(|u| serde_json::json!({ "uri": u }))
        .collect();
    serde_json::json!({
        "endpoint": "play",
        "context": {
            "uri": context_uri,
            "url": format!("context://{context_uri}"),
            "pages": [{ "tracks": tracks }]
        },
        "play_origin": connect_play_origin(context_uri),
        "options": {
            "skip_to": {
                "track_uri": start_uri
            }
        },
        "logging_params": connect_logging_params()
    })
}

/// Compact metadata record persisted in `%LOCALAPPDATA%\astoria\spotify_cache\track_meta.tsv`
/// so 100k-1M+ Liked Songs and large playlists open almost instantaneously on repeat launches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedTrackMeta {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: u32,
}

impl CachedTrackMeta {
    pub fn to_track(&self, track_id: &str) -> Track {
        let uri = if track_id.starts_with("spotify:track:") {
            track_id.to_string()
        } else {
            format!("spotify:track:{track_id}")
        };
        Track {
            id: uri.clone(),
            title: self.title.clone(),
            artist: self.artist.clone(),
            album: self.album.clone(),
            duration_secs: Some(self.duration_secs),
            provider: ProviderId::Spotify,
            source: TrackSource::RemoteUri {
                provider: ProviderId::Spotify,
                uri,
            },
        }
    }
}

fn sanitize_tsv_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\t' | '\r' | '\n' => out.push(' '),
            c => out.push(c),
        }
    }
    out.trim().to_string()
}

fn parse_track_meta_tsv_line(line: &str) -> Option<(String, CachedTrackMeta)> {
    let mut parts = line.splitn(5, '\t');
    let id = parts.next().map(str::trim).filter(|s| !s.is_empty())?;
    let dur_str = parts.next().map(str::trim)?;
    let title = parts.next()?;
    let artist = parts.next()?;
    let album = parts.next().unwrap_or("");
    let duration_secs = dur_str.parse::<u32>().unwrap_or(0);
    Some((
        id.to_string(),
        CachedTrackMeta {
            title: title.to_string(),
            artist: artist.to_string(),
            album: album.to_string(),
            duration_secs,
        },
    ))
}

/// Parses a compact TSV track metadata cache (`<base62_id>\t<dur_secs>\t<title>\t<artist>\t<album>`).
pub fn parse_track_meta_tsv(raw: &str) -> HashMap<String, CachedTrackMeta> {
    let mut map = HashMap::new();
    for line in raw.lines() {
        if let Some((id, meta)) = parse_track_meta_tsv_line(line) {
            map.insert(id, meta);
        }
    }
    map
}

fn parse_track_meta_tsv_reader<R: BufRead>(mut reader: R) -> HashMap<String, CachedTrackMeta> {
    let mut map = HashMap::new();
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if let Some((id, meta)) = parse_track_meta_tsv_line(trimmed) {
                    map.insert(id, meta);
                }
            }
        }
    }
    map
}

fn lookup_track_meta_tsv_subset_reader<R: BufRead>(
    mut reader: R,
    wanted_ids: &HashSet<&str>,
) -> HashMap<String, CachedTrackMeta> {
    let mut found = HashMap::with_capacity(wanted_ids.len());
    if wanted_ids.is_empty() {
        return found;
    }
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let trimmed = line.trim_end_matches(['\r', '\n']);
                let Some(id_prefix) = trimmed.split('\t').next().map(str::trim) else {
                    continue;
                };
                if wanted_ids.contains(id_prefix) {
                    if let Some((id, meta)) = parse_track_meta_tsv_line(trimmed) {
                        found.insert(id, meta);
                        if found.len() >= wanted_ids.len() {
                            break;
                        }
                    }
                }
            }
        }
    }
    found
}

fn write_track_meta_tsv<W: Write>(
    entries: &HashMap<String, CachedTrackMeta>,
    w: &mut W,
) -> std::io::Result<()> {
    for (id, meta) in entries {
        if id.is_empty() {
            continue;
        }
        writeln!(
            w,
            "{}\t{}\t{}\t{}\t{}",
            id,
            meta.duration_secs,
            sanitize_tsv_field(&meta.title),
            sanitize_tsv_field(&meta.artist),
            sanitize_tsv_field(&meta.album),
        )?;
    }
    Ok(())
}

/// Serializes a track metadata cache map into compact TSV lines.
pub fn serialize_track_meta_tsv(entries: &HashMap<String, CachedTrackMeta>) -> String {
    let mut buf = Vec::with_capacity(entries.len().saturating_mul(72));
    let _ = write_track_meta_tsv(entries, &mut buf);
    String::from_utf8(buf).unwrap_or_default()
}

struct TrackMetaCache {
    loaded: bool,
    dirty_count: usize,
    active_resolvers: usize,
    entries: HashMap<String, CachedTrackMeta>,
}

impl TrackMetaCache {
    fn new() -> Self {
        Self {
            loaded: false,
            dirty_count: 0,
            active_resolvers: 0,
            entries: HashMap::new(),
        }
    }

    fn path() -> PathBuf {
        cache_dir().join("track_meta.tsv")
    }

    fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        if let Ok(file) = std::fs::File::open(Self::path()) {
            self.entries = parse_track_meta_tsv_reader(BufReader::new(file));
        }
    }

    fn lookup_disk_subset(&self, uris: &[String]) -> HashMap<String, CachedTrackMeta> {
        let wanted: HashSet<&str> = uris
            .iter()
            .filter_map(|u| extract_spotify_track_id(u))
            .collect();
        if wanted.is_empty() {
            return HashMap::new();
        }
        match std::fs::File::open(Self::path()) {
            Ok(file) => lookup_track_meta_tsv_subset_reader(BufReader::new(file), &wanted),
            Err(_) => HashMap::new(),
        }
    }

    fn get_track(&self, uri: &str) -> Option<Track> {
        let id = extract_spotify_track_id(uri)?;
        self.entries.get(id).map(|m| m.to_track(id))
    }

    fn insert_tracks(&mut self, tracks: &[Track]) -> usize {
        self.ensure_loaded();
        let mut added = 0usize;
        for tr in tracks {
            if let Some(id) = extract_spotify_track_id(&tr.id) {
                let meta = CachedTrackMeta {
                    title: tr.title.clone(),
                    artist: tr.artist.clone(),
                    album: tr.album.clone(),
                    duration_secs: tr.duration_secs.unwrap_or(0),
                };
                if self.entries.get(id) != Some(&meta) {
                    self.entries.insert(id.to_string(), meta);
                    self.dirty_count += 1;
                    added += 1;
                }
            }
        }
        added
    }

    fn flush_to_disk(&mut self) {
        if !self.loaded || self.dirty_count == 0 {
            return;
        }
        let path = Self::path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = path.with_extension("tsv.tmp");
        let write_ok = std::fs::File::create(&tmp).and_then(|file| {
            let mut bw = BufWriter::new(file);
            write_track_meta_tsv(&self.entries, &mut bw)?;
            bw.flush()
        });
        if write_ok.is_ok() {
            if std::fs::rename(&tmp, &path).is_err() {
                let _ = std::fs::remove_file(&path);
                let _ = std::fs::rename(&tmp, &path);
            }
            self.dirty_count = 0;
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }

    fn release_memory(&mut self) {
        if self.dirty_count > 0 {
            self.flush_to_disk();
        }
        // Replace with an empty HashMap so bucket capacity is actually returned to the allocator.
        self.entries = HashMap::new();
        self.loaded = false;
    }

    fn clear(&mut self) {
        self.entries = HashMap::new();
        self.dirty_count = 0;
        self.loaded = false;
    }
}

/// RAII lease ensuring the full in-memory `TrackMetaCache` HashMap is flushed and freed
/// immediately once all concurrent track resolvers finish, avoiding permanent duplicate library RAM.
struct TrackMetaCacheLease {
    cache: Arc<Mutex<TrackMetaCache>>,
}

impl TrackMetaCacheLease {
    fn acquire(cache: &Arc<Mutex<TrackMetaCache>>, load_all: bool) -> Self {
        if let Ok(mut guard) = cache.lock() {
            guard.active_resolvers = guard.active_resolvers.saturating_add(1);
            if load_all {
                guard.ensure_loaded();
            }
        }
        Self {
            cache: Arc::clone(cache),
        }
    }
}

impl Drop for TrackMetaCacheLease {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.cache.lock() {
            guard.active_resolvers = guard.active_resolvers.saturating_sub(1);
            if guard.active_resolvers == 0 {
                guard.release_memory();
            }
        }
    }
}

/// Parsed fields from Spotify's personalized Song Radio `SelectedListContent` protobuf response.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedRadioPlaylist {
    pub title: Option<String>,
    pub revision: Vec<u8>,
    pub track_uris: Vec<String>,
    pub chips: Vec<SpotifyRadioChip>,
    pub has_reset: bool,
}

fn humanize_radio_signal_suffix(suffix: &str) -> String {
    let base = suffix.split(':').next().unwrap_or(suffix).trim();
    if base.eq_ignore_ascii_case("unpersonalized_fresh") {
        return "Make it non-personalized".to_string();
    }
    if base.eq_ignore_ascii_case("more_discovery") {
        return "More discovery tracks".to_string();
    }
    let words = base.replace('_', " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => "Steer".to_string(),
    }
}

/// Parses a personalized Spotify Song Radio `SelectedListContent` protobuf into its title,
/// revision, track URIs, official steering chips (`available_signals` + `format_attributes`),
/// and reset availability (`session-control-reset`).
pub fn parse_radio_playlist_content(slc: &SelectedListContent) -> ParsedRadioPlaylist {
    let title = slc
        .attributes
        .as_ref()
        .map(|a| a.name().trim().to_string())
        .filter(|s| !s.is_empty());
    let revision = slc.revision().to_vec();

    let mut track_uris = Vec::new();
    if let Some(contents) = slc.contents.as_ref() {
        for item in &contents.items {
            let u = item.uri().trim();
            if u.starts_with("spotify:track:") {
                track_uris.push(u.to_string());
            }
        }
    }

    let mut format_attrs: HashMap<&str, &str> = HashMap::new();
    if let Some(attrs) = slc.attributes.as_ref() {
        for fa in &attrs.format_attributes {
            let k = fa.key().trim();
            if !k.is_empty() {
                format_attrs.insert(k, fa.value().trim());
            }
        }
    }

    let mut selected_tokens: HashSet<String> = HashSet::new();
    if let Some(raw_sel) = format_attrs.get("session_control.selected_signals") {
        for part in raw_sel.split([',', '[', ']', '"', ';']) {
            let tok = part.trim();
            if !tok.is_empty() {
                selected_tokens.insert(tok.to_string());
                if let Some(suf) = tok.rsplit('$').next() {
                    if !suf.is_empty() {
                        selected_tokens.insert(suf.to_string());
                    }
                }
            }
        }
    }

    let mut chips = Vec::new();
    let mut seen_signals = HashSet::new();
    let mut has_reset = false;
    if let Some(contents) = slc.contents.as_ref() {
        for sig in &contents.available_signals {
            let id = sig.identifier.trim();
            if id.is_empty() || !seen_signals.insert(id.to_string()) {
                continue;
            }
            if id == "session-control-reset" {
                has_reset = true;
                continue;
            }
            let suffix = id.rsplit('$').next().unwrap_or(id);
            let display_key = format!("session_control_display.displayName.{suffix}");
            let display_label = format_attrs
                .get(display_key.as_str())
                .copied()
                .filter(|s| !s.is_empty());
            if id.starts_with("session_control_display$") || display_label.is_some() {
                let label = display_label
                    .map(str::to_string)
                    .unwrap_or_else(|| humanize_radio_signal_suffix(suffix));
                let selected = selected_tokens.contains(id) || selected_tokens.contains(suffix);
                chips.push(SpotifyRadioChip {
                    signal_id: id.to_string(),
                    label,
                    selected,
                });
            }
        }
    }

    ParsedRadioPlaylist {
        title,
        revision,
        track_uris,
        chips,
        has_reset,
    }
}

/// Prepends `seed_uri` as `#1` and deduplicates all subsequent `spotify:track:` URIs in order.
pub fn prepend_seed_uri_dedup(seed_uri: Option<&str>, track_uris: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::with_capacity(track_uris.len() + 1);
    let mut out = Vec::with_capacity(track_uris.len() + 1);
    if let Some(seed) = seed_uri.map(str::trim).filter(|u| u.starts_with("spotify:track:")) {
        if seen.insert(seed.to_string()) {
            out.push(seed.to_string());
        }
    }
    for u in track_uris {
        let trimmed = u.trim();
        if trimmed.starts_with("spotify:track:") && seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
    out
}

/// Orders Spotify Connect `player_state.signals` candidates for AI DJ vibe switching.
/// Prefers live signals advertised by Spotify's cluster state (`jump`, `dj-*`, `next-*`,
/// `switch-*`, `vibe-*`, followed by any remaining advertised signal), falling back to
/// `["jump", "dj-next-set"]` only if Spotify reported no active signals.
pub fn order_dj_signal_candidates(advertised: &[String]) -> Vec<String> {
    fn push_unique(out: &mut Vec<String>, s: &str) {
        let trimmed = s.trim();
        if !trimmed.is_empty() && !out.iter().any(|x| x == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    let mut out = Vec::new();
    for s in advertised {
        let low = s.to_ascii_lowercase();
        if low.contains("jump")
            || low.contains("dj")
            || low.contains("next")
            || low.contains("switch")
            || low.contains("vibe")
        {
            push_unique(&mut out, s);
        }
    }
    for s in advertised {
        push_unique(&mut out, s);
    }
    if out.is_empty() {
        push_unique(&mut out, "jump");
        push_unique(&mut out, "dj-next-set");
    }
    out
}

fn quality_to_bitrate(tier: QualityTier) -> (Bitrate, u32) {
    match tier {
        QualityTier::Highest => (Bitrate::Bitrate320, 320),
        QualityTier::High => (Bitrate::Bitrate160, 160),
        QualityTier::Medium | QualityTier::DataSaver => (Bitrate::Bitrate96, 96),
    }
}

/// Routes decoded `librespot` PCM straight through `astoria-audio`'s 10-band EQ + FFT + `cpal`.
struct AstoriaSpotifySink {
    pcm: ExternalPcmSink,
}

impl AstoriaSpotifySink {
    fn new(bus: SharedAudioBus) -> Self {
        Self {
            pcm: ExternalPcmSink::new(bus),
        }
    }
}

impl Sink for AstoriaSpotifySink {
    fn start(&mut self) -> SinkResult<()> {
        self.pcm
            .start()
            .map_err(|e| SinkError::OnWrite(format!("audio output start failed: {e}")))
    }

    fn stop(&mut self) -> SinkResult<()> {
        self.pcm.stop();
        Ok(())
    }

    fn write(&mut self, packet: AudioPacket, converter: &mut Converter) -> SinkResult<()> {
        match packet {
            AudioPacket::Samples(samples) => {
                let f32s = converter.f64_to_f32(&samples);
                self.pcm
                    .write_interleaved_f32(&f32s, 44100)
                    .map_err(SinkError::OnWrite)
            }
            AudioPacket::Raw(_) => Ok(()),
        }
    }
}

struct AstoriaMixer {
    vol: AtomicU16,
    bus: SharedAudioBus,
}

impl AstoriaMixer {
    fn new(bus: SharedAudioBus) -> Self {
        let initial = (bus.dsp_snapshot().volume.clamp(0.0, 1.0) * 65535.0).round() as u16;
        Self {
            vol: AtomicU16::new(initial),
            bus,
        }
    }
}

impl Mixer for AstoriaMixer {
    fn open(_config: MixerConfig) -> Result<Self, librespot_core::Error>
    where
        Self: Sized,
    {
        Ok(Self::new(SharedAudioBus::new()))
    }

    fn volume(&self) -> u16 {
        self.vol.load(Ordering::Relaxed)
    }

    fn set_volume(&self, volume: u16) {
        self.vol.store(volume, Ordering::Relaxed);
        self.bus.set_volume(volume as f32 / 65535.0);
    }
}

fn cache_dir() -> PathBuf {
    let base = dirs::data_local_dir().unwrap_or_else(std::env::temp_dir);
    base.join("astoria").join("spotify_cache")
}

struct PlayerInitCtx {
    bitrate: Bitrate,
    normalisation: bool,
    audio_bus: SharedAudioBus,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
    pos_tracker: Arc<Mutex<PositionTracker>>,
    play_notify: Arc<Notify>,
    soloist_owns_playback: Arc<AtomicBool>,
}

fn spawn_librespot_player(
    session: &Session,
    local_device_id: &str,
    external_target_device_id: &Arc<Mutex<Option<String>>>,
    ctx: &PlayerInitCtx,
) -> Arc<Player> {
    let player_cfg = PlayerConfig {
        bitrate: ctx.bitrate,
        normalisation: ctx.normalisation,
        ..PlayerConfig::default()
    };

    let bus_for_sink = ctx.audio_bus.clone();
    let player = Player::new(player_cfg, session.clone(), Box::new(NoOpVolume), move || {
        Box::new(AstoriaSpotifySink::new(bus_for_sink.clone()))
    });

    // Spawn player event listener updating SpotifySnapshot live
    let mut ev_rx = player.get_player_event_channel();
    let snap_ev = Arc::clone(&ctx.snap);
    let update_ev = ctx.update_tx.clone();
    let pos_ev = Arc::clone(&ctx.pos_tracker);
    let notify_ev = Arc::clone(&ctx.play_notify);
    let ext_ev = Arc::clone(external_target_device_id);
    let local_id_ev = local_device_id.to_string();
    let soloist_owns_ev = Arc::clone(&ctx.soloist_owns_playback);
    tokio::spawn(async move {
        while let Some(ev) = ev_rx.recv().await {
            if soloist_owns_ev.load(Ordering::Acquire) {
                match ev {
                    PlayerEvent::TrackChanged { .. }
                    | PlayerEvent::Playing { .. }
                    | PlayerEvent::Paused { .. }
                    | PlayerEvent::Stopped { .. }
                    | PlayerEvent::Seeked { .. }
                    | PlayerEvent::PositionCorrection { .. }
                    | PlayerEvent::EndOfTrack { .. } => continue,
                    _ => {}
                }
            }
            match ev {
                PlayerEvent::TrackChanged { audio_item } => {
                    let (artist, album) = match &audio_item.unique_fields {
                        UniqueFields::Track { artists, album, .. } => {
                            let names: Vec<String> =
                                artists.0.iter().map(|a| a.name.clone()).collect();
                            (names.join(", "), album.clone())
                        }
                        UniqueFields::Episode { show_name, .. } => {
                            (show_name.clone(), "Podcast".to_string())
                        }
                        UniqueFields::Local { artists, album, .. } => (
                            artists.clone().unwrap_or_default(),
                            album.clone().unwrap_or_default(),
                        ),
                    };
                    let cover_url = audio_item
                        .covers
                        .iter()
                        .find(|c| c.size == ImageSize::DEFAULT)
                        .or_else(|| {
                            audio_item
                                .covers
                                .iter()
                                .min_by_key(|c| (c.width - 300).abs())
                        })
                        .and_then(|c| soloist::normalize_spotify_image_url(&c.url));
                    mutate_snap(&snap_ev, &update_ev, |s| {
                        s.now_playing = Some(SpotifyNowPlaying {
                            uri: audio_item.uri.clone(),
                            title: audio_item.name.clone(),
                            artist,
                            album,
                            duration_secs: audio_item.duration_ms as f64 / 1000.0,
                            cover_url,
                        });
                    });
                }
                PlayerEvent::Playing { position_ms, .. } => {
                    if let Ok(mut ext) = ext_ev.lock() {
                        *ext = None;
                    }
                    let secs = position_ms as f64 / 1000.0;
                    if let Ok(mut p) = pos_ev.lock() {
                        p.set(true, secs);
                    }
                    mutate_snap(&snap_ev, &update_ev, |s| {
                        s.play_state = PlayState::Playing;
                        s.position_secs = secs;
                        s.context_uri = None;
                        s.is_dj_active = false;
                        s.active_device_id = Some(local_id_ev.clone());
                        s.active_device_name = Some("Astoria".to_string());
                    });
                    notify_ev.notify_one();
                }
                PlayerEvent::Paused { position_ms, .. } => {
                    let secs = position_ms as f64 / 1000.0;
                    if let Ok(mut p) = pos_ev.lock() {
                        p.set(false, secs);
                    }
                    mutate_snap(&snap_ev, &update_ev, |s| {
                        s.play_state = PlayState::Paused;
                        s.position_secs = secs;
                    });
                }
                PlayerEvent::Stopped { .. } => {
                    if let Ok(mut p) = pos_ev.lock() {
                        p.set(false, 0.0);
                    }
                    mutate_snap(&snap_ev, &update_ev, |s| {
                        s.play_state = PlayState::Stopped;
                        s.position_secs = 0.0;
                    });
                }
                PlayerEvent::Seeked { position_ms, .. }
                | PlayerEvent::PositionCorrection { position_ms, .. } => {
                    let secs = position_ms as f64 / 1000.0;
                    if let Ok(mut p) = pos_ev.lock() {
                        let playing = p.playing;
                        p.set(playing, secs);
                    }
                    mutate_snap(&snap_ev, &update_ev, |s| {
                        s.position_secs = secs;
                    });
                }
                PlayerEvent::EndOfTrack { .. } => {
                    if let Ok(mut p) = pos_ev.lock() {
                        p.set(false, 0.0);
                    }
                    mutate_snap(&snap_ev, &update_ev, |s| {
                        s.play_state = PlayState::Stopped;
                        s.track_finished_seq = s.track_finished_seq.wrapping_add(1);
                    });
                }
                PlayerEvent::Unavailable { .. } => {
                    mutate_snap(&snap_ev, &update_ev, |s| {
                        s.busy_message = Some("Track is unavailable on Spotify.".to_string());
                    });
                }
                PlayerEvent::ShuffleChanged { shuffle } => {
                    mutate_snap(&snap_ev, &update_ev, |s| {
                        s.shuffle = shuffle;
                        if !shuffle {
                            s.smart_shuffle = false;
                        }
                    });
                }
                PlayerEvent::RepeatChanged { context, track } => {
                    mutate_snap(&snap_ev, &update_ev, |s| {
                        s.repeat_context = context;
                        s.repeat_track = track;
                    });
                }
                PlayerEvent::AutoPlayChanged { auto_play } => {
                    mutate_snap(&snap_ev, &update_ev, |s| {
                        s.autoplay_enabled = auto_play;
                    });
                }
                PlayerEvent::SessionClientChanged {
                    client_name,
                    client_brand_name,
                    client_model_name,
                    ..
                } => {
                    mutate_snap(&snap_ev, &update_ev, |s| {
                        s.session_client_name = non_empty_opt(client_name);
                        s.session_client_brand = non_empty_opt(client_brand_name);
                        s.session_client_model = non_empty_opt(client_model_name);
                    });
                }
                PlayerEvent::SessionDisconnected { .. } => {
                    mutate_snap(&snap_ev, &update_ev, |s| {
                        s.session_client_name = None;
                        s.session_client_brand = None;
                        s.session_client_model = None;
                    });
                }
                _ => {}
            }
        }
    });

    player
}

struct LiveSpotify {
    session: Session,
    /// Lazily instantiated only when Spirc or legacy `librespot` playback is actually needed
    /// (avoids spawning `librespot_playback::Player`'s extra OS thread and multi-core Tokio runtime
    /// while Official Soloist owns playback).
    player: Option<Arc<Player>>,
    player_ctx: PlayerInitCtx,
    spirc: Option<Spirc>,
    local_device_id: String,
    external_target_device_id: Arc<Mutex<Option<String>>>,
    legacy_audio_key_verified: bool,
    last_loaded_uri: Option<String>,
    stopped_at_zero: bool,
}

impl LiveSpotify {
    fn active_external_device(&self) -> Option<String> {
        self.external_target_device_id
            .lock()
            .ok()
            .and_then(|g| g.clone())
    }

    fn set_external_device(&self, target: Option<String>) {
        if let Ok(mut g) = self.external_target_device_id.lock() {
            *g = target;
        }
    }

    fn ensure_player(&mut self) -> Arc<Player> {
        if let Some(ref p) = self.player {
            return Arc::clone(p);
        }
        let p = spawn_librespot_player(
            &self.session,
            &self.local_device_id,
            &self.external_target_device_id,
            &self.player_ctx,
        );
        self.player = Some(Arc::clone(&p));
        p
    }

    fn play_player(&self) {
        if let Some(ref p) = self.player {
            p.play();
        }
    }

    fn pause_player(&self) {
        if let Some(ref p) = self.player {
            p.pause();
        }
    }

    fn stop_player(&self) {
        if let Some(ref p) = self.player {
            p.stop();
        }
    }

    fn seek_player(&self, ms: u32) {
        if let Some(ref p) = self.player {
            p.seek(ms);
        }
    }

    fn shutdown_spirc(&mut self) {
        if let Some(spirc) = self.spirc.take() {
            let _ = spirc.shutdown();
        }
    }

    fn shutdown_player(&mut self) {
        if let Some(p) = self.player.take() {
            p.stop();
            tokio::task::spawn_blocking(move || drop(p));
        }
    }

    fn from_device_candidates(&self, target_device_id: &str) -> Vec<String> {
        let (active_id, devices) = self
            .player_ctx
            .snap
            .lock()
            .ok()
            .map(|s| (s.active_device_id.clone(), s.devices.clone()))
            .unwrap_or_default();
        connect_from_device_candidates(
            active_id.as_deref(),
            target_device_id,
            &self.local_device_id,
            self.spirc.is_some(),
            &devices,
        )
    }

    fn jam_local_device_id(&self) -> String {
        if self.spirc.is_some() {
            return self.local_device_id.clone();
        }
        if let Ok(s) = self.player_ctx.snap.lock() {
            if let Some(d) = s
                .devices
                .iter()
                .find(|d| d.is_active && d.name.eq_ignore_ascii_case("Astoria"))
            {
                return d.id.clone();
            }
            if let Some(d) = s
                .devices
                .iter()
                .find(|d| d.name.eq_ignore_ascii_case("Astoria"))
            {
                return d.id.clone();
            }
            if let Some(ref aid) = s.active_device_id {
                if !aid.trim().is_empty() {
                    return aid.clone();
                }
            }
            if let Some(d) = s.devices.iter().find(|d| d.is_active) {
                return d.id.clone();
            }
        }
        self.local_device_id.clone()
    }

    async fn set_remote_device_volume(&self, device_id: &str, vol_pct: u8) -> Result<(), String> {
        let candidates = self.from_device_candidates(device_id);
        set_remote_device_volume_on_session(&self.session, &candidates, device_id, vol_pct).await
    }

    async fn transfer_playback(&self, target_device_id: &str) -> Result<(), String> {
        let target = target_device_id.trim();
        if target.is_empty() {
            return Err("Invalid Connect device ID.".to_string());
        }
        let candidates = self.from_device_candidates(target);
        let mut last_err = String::new();
        for from_id in &candidates {
            match self.session.spclient().transfer(from_id, target, None).await {
                Ok(_) => return Ok(()),
                Err(e) => {
                    last_err = e.to_string();
                }
            }
        }
        Err(if last_err.is_empty() {
            "Transfer failed.".to_string()
        } else {
            last_err
        })
    }

    async fn send_connect_command(
        &self,
        target_device_id: &str,
        command: serde_json::Value,
    ) -> Result<(), String> {
        let body = serde_json::json!({ "command": command }).to_string();
        // When Spirc is disabled (Official Soloist owns the Connect device), `local_device_id` is
        // not registered in Connect; send from `target_device_id` first and fall back if needed.
        let (first_from, second_from) =
            if self.spirc.is_none() && self.local_device_id != target_device_id {
                (target_device_id, Some(self.local_device_id.as_str()))
            } else if self.local_device_id != target_device_id {
                (self.local_device_id.as_str(), Some(target_device_id))
            } else {
                (target_device_id, None)
            };

        let ep1 = format!(
            "/connect-state/v1/player/command/from/{first_from}/to/{target_device_id}"
        );
        match self
            .session
            .spclient()
            .request_as_json(&Method::POST, &ep1, None, Some(&body))
            .await
        {
            Ok(_) => Ok(()),
            Err(err1) => {
                if let Some(alt_from) = second_from {
                    let ep2 = format!(
                        "/connect-state/v1/player/command/from/{alt_from}/to/{target_device_id}"
                    );
                    self.session
                        .spclient()
                        .request_as_json(&Method::POST, &ep2, None, Some(&body))
                        .await
                        .map(|_| ())
                        .map_err(|e2| format!("Connect command failed: {e2} (initial: {err1})"))
                } else {
                    Err(format!("Connect command failed: {err1}"))
                }
            }
        }
    }

    async fn shutdown(mut self) {
        if let Some(spirc) = self.spirc.take() {
            let _ = spirc.shutdown();
        }
        if let Some(p) = self.player.take() {
            p.stop();
            let _ = tokio::time::timeout(
                Duration::from_millis(800),
                tokio::task::spawn_blocking(move || drop(p)),
            )
            .await;
        }
        self.session.shutdown();
    }
}

struct PositionTracker {
    playing: bool,
    base_pos_secs: f64,
    updated_at: Instant,
}

impl PositionTracker {
    fn new() -> Self {
        Self {
            playing: false,
            base_pos_secs: 0.0,
            updated_at: Instant::now(),
        }
    }

    fn current_secs(&self) -> f64 {
        if self.playing {
            self.base_pos_secs + self.updated_at.elapsed().as_secs_f64()
        } else {
            self.base_pos_secs
        }
    }

    fn set(&mut self, playing: bool, pos_secs: f64) {
        self.playing = playing;
        self.base_pos_secs = pos_secs.max(0.0);
        self.updated_at = Instant::now();
    }
}

fn non_empty_opt(s: String) -> Option<String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[allow(clippy::too_many_arguments)]
async fn establish_session(
    creds: Credentials,
    bitrate: Bitrate,
    normalisation: bool,
    enable_spirc: bool,
    audio_bus: SharedAudioBus,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
    pos_tracker: Arc<Mutex<PositionTracker>>,
    play_notify: Arc<Notify>,
    soloist_owns_playback: Arc<AtomicBool>,
) -> Result<LiveSpotify, String> {
    let dir = cache_dir();
    let _ = std::fs::create_dir_all(&dir);
    let cache = Cache::new(Some(dir), None, None, None)
        .map_err(|e| format!("failed to open local Spotify cache: {e}"))?;

    let session_cfg = SessionConfig::default();
    let local_device_id = session_cfg.device_id.clone();
    let session = Session::new(session_cfg, Some(cache));
    session
        .connect(creds.clone(), true)
        .await
        .map_err(|e| format!("Spotify session connect failed: {e}"))?;

    let username = session.username();

    let external_target_device_id = Arc::new(Mutex::new(None::<String>));
    let player_ctx = PlayerInitCtx {
        bitrate,
        normalisation,
        audio_bus: audio_bus.clone(),
        snap: Arc::clone(&snap),
        update_tx: update_tx.clone(),
        pos_tracker,
        play_notify,
        soloist_owns_playback,
    };

    // Only instantiate librespot Player + Spirc when Soloist does NOT own playback/Connect.
    // This avoids spawning Player's extra OS thread and uncapped Tokio runtime in Soloist mode.
    let (player, spirc) = if enable_spirc {
        let player = spawn_librespot_player(
            &session,
            &local_device_id,
            &external_target_device_id,
            &player_ctx,
        );
        let connect_cfg = ConnectConfig {
            name: "Astoria".to_string(),
            device_type: DeviceType::Computer,
            ..ConnectConfig::default()
        };
        let mixer: Arc<dyn Mixer> = Arc::new(AstoriaMixer::new(audio_bus));
        let spirc = match Spirc::new(connect_cfg, session.clone(), creds, player.clone(), mixer).await
        {
            Ok((spirc, task)) => {
                tokio::spawn(task);
                Some(spirc)
            }
            Err(e) => {
                eprintln!("astoria-spotify: Spirc Connect init warning: {e}");
                None
            }
        };
        (Some(player), spirc)
    } else {
        (None, None)
    };

    mutate_snap(&snap, &update_tx, |s| {
        s.owner_username = Some(username.clone());
        s.auth = SpotifyAuthState::Connected { username };
        if !s.soloist_is_active && enable_spirc {
            s.active_device_id = Some(local_device_id.clone());
            s.active_device_name = Some("Astoria".to_string());
        }
        if s.soloist_status != SoloistStatus::NeedsPairing {
            s.busy_message = None;
        }
    });

    Ok(LiveSpotify {
        session,
        player,
        player_ctx,
        spirc,
        local_device_id,
        external_target_device_id,
        legacy_audio_key_verified: false,
        last_loaded_uri: None,
        stopped_at_zero: false,
    })
}

enum LegacyKeyCheck {
    Verified,
    Blocked(String),
    Inconclusive,
}

/// Verifies whether Spotify still serves legacy eSDK v1 audio keys for this account before
/// passing a track to `librespot::Player::load` (which would otherwise fail silently).
async fn check_legacy_audio_key(
    session: &Session,
    track_uri: &SpotifyUri,
    preferred_bitrate: Bitrate,
) -> LegacyKeyCheck {
    let SpotifyUri::Track { id } = track_uri else {
        return LegacyKeyCheck::Inconclusive;
    };
    let Ok(mt) = MetaTrack::get(session, track_uri).await else {
        return LegacyKeyCheck::Inconclusive;
    };
    let order: &[AudioFileFormat] = match preferred_bitrate {
        Bitrate::Bitrate320 => &[
            AudioFileFormat::OGG_VORBIS_320,
            AudioFileFormat::OGG_VORBIS_160,
            AudioFileFormat::OGG_VORBIS_96,
        ],
        Bitrate::Bitrate160 => &[
            AudioFileFormat::OGG_VORBIS_160,
            AudioFileFormat::OGG_VORBIS_96,
            AudioFileFormat::OGG_VORBIS_320,
        ],
        Bitrate::Bitrate96 => &[
            AudioFileFormat::OGG_VORBIS_96,
            AudioFileFormat::OGG_VORBIS_160,
            AudioFileFormat::OGG_VORBIS_320,
        ],
    };
    let file_id = order
        .iter()
        .find_map(|fmt| mt.files.get(fmt).copied())
        .or_else(|| mt.files.values().next().copied());
    let Some(fid) = file_id else {
        return LegacyKeyCheck::Inconclusive;
    };
    match session.audio_key().request(*id, fid).await {
        Ok(_) => LegacyKeyCheck::Verified,
        Err(e) => {
            let low = e.to_string().to_ascii_lowercase();
            if low.contains("audio key") || low.contains("unavailable") {
                LegacyKeyCheck::Blocked(
                    "Spotify blocked legacy audio key. Set up Official Soloist (Lossless FLAC) in SP -> ENG."
                        .to_string(),
                )
            } else {
                LegacyKeyCheck::Inconclusive
            }
        }
    }
}

async fn resolve_track_uris_concurrent(
    session: &Session,
    uris: &[String],
    limit: usize,
) -> Vec<Track> {
    let sem = Arc::new(Semaphore::new(METADATA_CONCURRENCY));
    let mut set = JoinSet::new();

    for (idx, uri) in uris.iter().take(limit).enumerate() {
        let sess = session.clone();
        let u = uri.clone();
        let permit_sem = Arc::clone(&sem);
        set.spawn(async move {
            let _permit = permit_sem.acquire_owned().await.ok()?;
            let sp_uri = SpotifyUri::from_uri(&u).ok()?;
            let mt = MetaTrack::get(&sess, &sp_uri).await.ok()?;
            let artist_names = mt
                .artists_with_role
                .0
                .iter()
                .map(|a| a.name.clone())
                .collect::<Vec<_>>()
                .join(", ");
            Some((
                idx,
                Track {
                    id: u.clone(),
                    title: mt.name,
                    artist: artist_names,
                    album: mt.album.name,
                    duration_secs: Some((mt.duration.max(0) / 1000) as u32),
                    provider: ProviderId::Spotify,
                    source: TrackSource::RemoteUri {
                        provider: ProviderId::Spotify,
                        uri: u,
                    },
                },
            ))
        });
    }

    let mut indexed = Vec::new();
    while let Some(res) = set.join_next().await {
        if let Ok(Some(item)) = res {
            indexed.push(item);
        }
    }
    indexed.sort_by_key(|(idx, _)| *idx);
    indexed.into_iter().map(|(_, tr)| tr).collect()
}

/// Fetches up to 200 tracks in a single native `spclient` extended-metadata `TRACK_V4` RPC.
async fn fetch_track_v4_batch(session: &Session, uris: &[String]) -> HashMap<String, Track> {
    let mut out = HashMap::with_capacity(uris.len());
    if uris.is_empty() {
        return out;
    }

    let mut req = BatchedEntityRequest::new();
    for uri in uris {
        if !uri.starts_with("spotify:track:") {
            continue;
        }
        let mut q = ExtensionQuery::new();
        q.extension_kind = ExtensionKind::TRACK_V4.into();
        let mut er = EntityRequest::new();
        er.entity_uri = uri.clone();
        er.query.push(q);
        req.entity_request.push(er);
    }
    if req.entity_request.is_empty() {
        return out;
    }

    let Ok(resp) = session.spclient().get_extended_metadata(req).await else {
        return out;
    };

    for arr in resp.extended_metadata {
        for ext in arr.extension_data {
            let Some(any) = ext.extension_data.into_option() else {
                continue;
            };
            if any.value.is_empty() {
                continue;
            }
            let Ok(pt) = ProtoTrack::parse_from_bytes(&any.value) else {
                continue;
            };
            let uri = if ext.entity_uri.starts_with("spotify:track:") {
                ext.entity_uri
            } else if let Ok(id) = SpotifyId::from_raw(pt.gid()) {
                match id.to_base62() {
                    Ok(b62) => format!("spotify:track:{b62}"),
                    Err(_) => continue,
                }
            } else {
                continue;
            };
            let title = {
                let raw = pt.name().trim();
                if raw.is_empty() {
                    "Untitled".to_string()
                } else {
                    raw.to_string()
                }
            };
            let artist = pt
                .artist
                .iter()
                .map(|a| a.name().trim())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            let album = pt
                .album
                .as_ref()
                .map(|a| a.name().trim().to_string())
                .unwrap_or_default();
            let duration_secs = Some((pt.duration().max(0) / 1000) as u32);
            let tr = Track {
                id: uri.clone(),
                title,
                artist,
                album,
                duration_secs,
                provider: ProviderId::Spotify,
                source: TrackSource::RemoteUri {
                    provider: ProviderId::Spotify,
                    uri: uri.clone(),
                },
            };
            out.insert(uri, tr);
        }
    }
    out
}

/// Resolves an ordered slice of track URIs via the persistent TSV cache + concurrent 200-track
/// `TRACK_V4` extended metadata RPCs (with single-track `MetaTrack::get` fallback for small sets).
async fn resolve_track_uris_batched(
    session: &Session,
    meta_cache: &Arc<Mutex<TrackMetaCache>>,
    uris: &[String],
) -> Vec<Track> {
    if uris.is_empty() {
        return Vec::new();
    }

    let mut slots: Vec<Option<Track>> = vec![None; uris.len()];
    let mut missing_uris: Vec<String> = Vec::new();
    let mut missing_seen: HashSet<String> = HashSet::new();

    // Small batches avoid loading the entire TSV cache into RAM when no full scan is active.
    let use_subset_scan = uris.len() <= 64
        && meta_cache
            .lock()
            .map(|c| !c.loaded)
            .unwrap_or(false);

    let _lease = if use_subset_scan {
        let subset = meta_cache
            .lock()
            .map(|c| c.lookup_disk_subset(uris))
            .unwrap_or_default();
        for (i, u) in uris.iter().enumerate() {
            if let Some(id) = extract_spotify_track_id(u) {
                if let Some(meta) = subset.get(id) {
                    slots[i] = Some(meta.to_track(id));
                    continue;
                }
            }
            if missing_seen.insert(u.clone()) {
                missing_uris.push(u.clone());
            }
        }
        None
    } else {
        let lease = TrackMetaCacheLease::acquire(meta_cache, true);
        if let Ok(cache) = meta_cache.lock() {
            for (i, u) in uris.iter().enumerate() {
                if let Some(tr) = cache.get_track(u) {
                    slots[i] = Some(tr);
                } else if missing_seen.insert(u.clone()) {
                    missing_uris.push(u.clone());
                }
            }
        } else {
            for u in uris {
                if missing_seen.insert(u.clone()) {
                    missing_uris.push(u.clone());
                }
            }
        }
        Some(lease)
    };

    if !missing_uris.is_empty() {
        let mut fetched_map: HashMap<String, Track> = HashMap::with_capacity(missing_uris.len());
        let sem = Arc::new(Semaphore::new(EXT_META_CONCURRENCY));
        let mut set = JoinSet::new();

        for chunk in missing_uris.chunks(EXT_META_BATCH_SIZE) {
            let sess = session.clone();
            let batch = chunk.to_vec();
            let permit_sem = Arc::clone(&sem);
            set.spawn(async move {
                let _permit = permit_sem.acquire_owned().await.ok()?;
                Some(fetch_track_v4_batch(&sess, &batch).await)
            });
        }
        while let Some(res) = set.join_next().await {
            if let Ok(Some(map)) = res {
                fetched_map.extend(map);
            }
        }

        // Small-batch fallback for any stragglers that TRACK_V4 didn't return (e.g. relinked tracks).
        let stragglers: Vec<String> = missing_uris
            .iter()
            .filter(|u| !fetched_map.contains_key(*u))
            .take(25)
            .cloned()
            .collect();
        if !stragglers.is_empty() {
            for tr in resolve_track_uris_concurrent(session, &stragglers, stragglers.len()).await {
                fetched_map.insert(tr.id.clone(), tr);
            }
        }

        let newly_fetched: Vec<Track> = fetched_map.values().cloned().collect();
        if !newly_fetched.is_empty() {
            let _write_lease = if _lease.is_none() {
                Some(TrackMetaCacheLease::acquire(meta_cache, true))
            } else {
                None
            };
            if let Ok(mut cache) = meta_cache.lock() {
                cache.insert_tracks(&newly_fetched);
                cache.flush_to_disk();
            }
        }

        for (i, u) in uris.iter().enumerate() {
            if slots[i].is_none() {
                if let Some(tr) = fetched_map.get(u) {
                    slots[i] = Some(tr.clone());
                }
            }
        }
    }

    let mut out: Vec<Track> = slots.into_iter().flatten().collect();
    out.shrink_to_fit();
    out
}

/// Progressively resolves arbitrarily large track lists (10k - 1M+) in exact Spotify order:
/// - Warm cache: publishes the entire list in a single instant wave (~15-30 ms).
/// - Cold/partial cache: resolves the first 200 missing tracks first (~105 ms), publishes
///   immediately so the top of the list is playable right away, then streams waves of 1,200
///   tracks concurrently until 100% resolved, flushing the TSV cache periodically.
async fn stream_resolve_tracks<FIsCurrent, FOnWave>(
    session: &Session,
    meta_cache: &Arc<Mutex<TrackMetaCache>>,
    uris: &[String],
    is_current: FIsCurrent,
    mut on_wave: FOnWave,
) where
    FIsCurrent: Fn() -> bool,
    FOnWave: FnMut(Arc<Vec<Track>>, bool),
{
    if !is_current() {
        return;
    }
    if uris.is_empty() {
        on_wave(Arc::new(Vec::new()), true);
        return;
    }

    let _cache_lease = TrackMetaCacheLease::acquire(meta_cache, true);
    let mut slots: Vec<Option<Track>> = vec![None; uris.len()];
    let mut missing_order: Vec<String> = Vec::new();
    let mut missing_seen: HashSet<String> = HashSet::new();
    let mut cached_hits = 0usize;

    if let Ok(cache) = meta_cache.lock() {
        for (i, u) in uris.iter().enumerate() {
            if let Some(tr) = cache.get_track(u) {
                slots[i] = Some(tr);
                cached_hits += 1;
            } else if missing_seen.insert(u.clone()) {
                missing_order.push(u.clone());
            }
        }
    } else {
        for u in uris {
            if missing_seen.insert(u.clone()) {
                missing_order.push(u.clone());
            }
        }
    }
    drop(missing_seen);

    // Warm cache fast path: zero RPCs, publish all tracks in one shot.
    if missing_order.is_empty() {
        let mut tracks: Vec<Track> = slots.into_iter().flatten().collect();
        tracks.shrink_to_fit();
        on_wave(Arc::new(tracks), true);
        return;
    }

    // If the leading page is already cached, publish cached tracks immediately while fetching the rest.
    if cached_hits >= EXT_META_BATCH_SIZE || slots.first().is_some_and(Option::is_some) {
        let initial: Vec<Track> = slots.iter().filter_map(|t| t.clone()).collect();
        if !initial.is_empty() {
            on_wave(Arc::new(initial), false);
        }
    }

    let mut cursor = 0usize;
    let mut new_since_flush = 0usize;

    while cursor < missing_order.len() {
        if !is_current() {
            break;
        }
        // First wave is 1 fast 200-track RPC (~105 ms) for instant first paint; subsequent waves
        // fire 6 concurrent 200-track RPCs (1,200 tracks/wave).
        let wave_len = if cursor == 0 {
            EXT_META_BATCH_SIZE
        } else {
            PROGRESSIVE_WAVE_SIZE
        };
        let end = (cursor + wave_len).min(missing_order.len());
        let wave_slice = &missing_order[cursor..end];
        cursor = end;

        let sem = Arc::new(Semaphore::new(EXT_META_CONCURRENCY));
        let mut set = JoinSet::new();
        for chunk in wave_slice.chunks(EXT_META_BATCH_SIZE) {
            let sess = session.clone();
            let batch = chunk.to_vec();
            let permit_sem = Arc::clone(&sem);
            set.spawn(async move {
                let _permit = permit_sem.acquire_owned().await.ok()?;
                Some(fetch_track_v4_batch(&sess, &batch).await)
            });
        }

        let mut fetched_map: HashMap<String, Track> = HashMap::with_capacity(wave_slice.len());
        while let Some(res) = set.join_next().await {
            if let Ok(Some(map)) = res {
                fetched_map.extend(map);
            }
        }

        if !is_current() {
            if !fetched_map.is_empty() {
                if let Ok(mut cache) = meta_cache.lock() {
                    let newly: Vec<Track> = fetched_map.values().cloned().collect();
                    cache.insert_tracks(&newly);
                    cache.flush_to_disk();
                }
            }
            return;
        }

        if !fetched_map.is_empty() {
            for (i, u) in uris.iter().enumerate() {
                if slots[i].is_none() {
                    if let Some(tr) = fetched_map.get(u) {
                        slots[i] = Some(tr.clone());
                    }
                }
            }
            if let Ok(mut cache) = meta_cache.lock() {
                let newly: Vec<Track> = fetched_map.values().cloned().collect();
                new_since_flush += cache.insert_tracks(&newly);
                if new_since_flush >= CACHE_FLUSH_EVERY_NEW {
                    cache.flush_to_disk();
                    new_since_flush = 0;
                }
            }
        }

        let done = cursor >= missing_order.len();
        let mut snapshot_tracks: Vec<Track> = if done {
            // Move instead of cloning on the final wave to avoid a 2x peak RAM spike.
            std::mem::take(&mut slots).into_iter().flatten().collect()
        } else {
            slots.iter().filter_map(|t| t.clone()).collect()
        };
        if done {
            snapshot_tracks.shrink_to_fit();
        }
        on_wave(Arc::new(snapshot_tracks), done);
    }

    if let Ok(mut cache) = meta_cache.lock() {
        cache.flush_to_disk();
    }
}

async fn refresh_playlists_into(
    session: Session,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
) {
    const ROOTLIST_PAGE: usize = 300;
    const MAX_ROOTLIST_PAGES: usize = 64; // up to 19,200 playlists safely bounded

    let mut uris: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut offset = 0usize;

    for _ in 0..MAX_ROOTLIST_PAGES {
        let bytes = match session
            .spclient()
            .get_rootlist(offset, Some(ROOTLIST_PAGE))
            .await
        {
            Ok(b) => b,
            Err(e) => {
                if uris.is_empty() {
                    mutate_snap_if_connected(&snap, &update_tx, |s| {
                        s.busy_message = Some(format!("Playlists load failed: {e}"));
                    });
                    return;
                }
                break;
            }
        };

        if let Ok(slc) = SelectedListContent::parse_from_bytes(&bytes) {
            let items = slc
                .contents
                .as_ref()
                .map(|c| c.items.as_slice())
                .unwrap_or(&[]);
            for item in items {
                let u = item.uri().trim();
                if u.starts_with("spotify:playlist:") && seen.insert(u.to_string()) {
                    uris.push(u.to_string());
                }
            }
            let truncated = slc.contents.as_ref().map(|c| c.truncated()).unwrap_or(false);
            if !truncated || items.is_empty() {
                break;
            }
            offset = offset.saturating_add(items.len());
        } else {
            for u in extract_spotify_uris(&bytes, "playlist", 2_000) {
                if seen.insert(u.clone()) {
                    uris.push(u);
                }
            }
            break;
        }
    }

    if uris.is_empty() {
        mutate_snap_if_connected(&snap, &update_tx, |s| {
            s.playlists = Arc::new(Vec::new());
            s.library_rev = s.library_rev.wrapping_add(1);
            if s.soloist_status != SoloistStatus::NeedsPairing && !s.audio_key_blocked {
                s.busy_message = None;
            }
        });
        return;
    }

    let current_user = session.username();
    let sem = Arc::new(Semaphore::new(METADATA_CONCURRENCY));
    let mut set = JoinSet::new();
    for (idx, uri) in uris.into_iter().enumerate() {
        let sess = session.clone();
        let permit_sem = Arc::clone(&sem);
        let cur_user = current_user.clone();
        set.spawn(async move {
            let _permit = permit_sem.acquire_owned().await.ok()?;
            let clean_id = normalize_playlist_id(&uri)?;
            // Header-only playlist metadata query (`length=0` skips downloading thousands of track items).
            let ep = format!(
                "/playlist/v2/playlist/{clean_id}?decorate=revision,attributes,length,owner,capabilities&from=0&length=0"
            );
            if let Ok(bytes) = sess.spclient().request(&Method::GET, &ep, None, None).await {
                if let Ok(slc) = SelectedListContent::parse_from_bytes(&bytes) {
                    let owner = {
                        let raw = slc.owner_username().trim();
                        if raw.is_empty() {
                            "Spotify".to_string()
                        } else {
                            raw.to_string()
                        }
                    };
                    let name = slc
                        .attributes
                        .as_ref()
                        .map(|a| a.name().trim().to_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "Untitled Playlist".to_string());
                    let collaborative = slc
                        .attributes
                        .as_ref()
                        .map(|a| a.collaborative())
                        .unwrap_or(false);
                    let can_edit_cap = slc
                        .capabilities
                        .as_ref()
                        .map(|c| c.can_edit_items())
                        .unwrap_or(false);
                    let can_edit = can_edit_cap
                        || collaborative
                        || owner.eq_ignore_ascii_case(&cur_user);
                    return Some((
                        idx,
                        SpotifyPlaylistSummary {
                            id: clean_id,
                            name,
                            owner,
                            track_count: slc.length().max(0) as u32,
                            collaborative,
                            can_edit,
                        },
                    ));
                }
            }
            // Fallback to MetaPlaylist if header-only endpoint returned unexpected format.
            let sp_uri = SpotifyUri::from_uri(&uri).ok()?;
            let pl = MetaPlaylist::get(&sess, &sp_uri).await.ok()?;
            let owner = match &pl.id {
                SpotifyUri::Playlist { user: Some(u), .. } if !u.trim().is_empty() => u.clone(),
                _ => "Spotify".to_string(),
            };
            let name = {
                let raw = pl.name().trim();
                if raw.is_empty() {
                    "Untitled Playlist".to_string()
                } else {
                    raw.to_string()
                }
            };
            let collaborative = pl.attributes.is_collaborative;
            let can_edit = pl.capabilities.can_edit_items
                || collaborative
                || owner.eq_ignore_ascii_case(&cur_user);
            Some((
                idx,
                SpotifyPlaylistSummary {
                    id: clean_id,
                    name,
                    owner,
                    track_count: pl.length.max(0) as u32,
                    collaborative,
                    can_edit,
                },
            ))
        });
    }

    let mut resolved = Vec::new();
    while let Some(res) = set.join_next().await {
        if let Ok(Some(item)) = res {
            resolved.push(item);
        }
    }
    resolved.sort_by_key(|(idx, _)| *idx);
    let mut playlists: Vec<SpotifyPlaylistSummary> =
        resolved.into_iter().map(|(_, p)| p).collect();
    playlists.shrink_to_fit();

    mutate_snap_if_connected(&snap, &update_tx, |s| {
        s.playlists = Arc::new(playlists);
        s.library_rev = s.library_rev.wrapping_add(1);
        if s.soloist_status != SoloistStatus::NeedsPairing && !s.audio_key_blocked {
            s.busy_message = None;
        }
    });
}

async fn load_playlist_tracks_into(
    session: Session,
    meta_cache: Arc<Mutex<TrackMetaCache>>,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
    playlist_gen: Arc<AtomicU64>,
    my_gen: u64,
    id: String,
    name: String,
) {
    const PL_PAGE_SIZE: usize = 300;
    let is_current = || playlist_gen.load(Ordering::Acquire) == my_gen;

    let full_uri = if id.starts_with("spotify:") {
        id.clone()
    } else {
        format!("spotify:playlist:{id}")
    };
    let Some(clean_pl_id) = normalize_playlist_id(&full_uri) else {
        if is_current() {
            mutate_snap(&snap, &update_tx, |s| {
                s.active_playlist_loading = false;
                s.busy_message = Some("Invalid Spotify playlist URI.".to_string());
            });
        }
        return;
    };

    let mut uris: Vec<String> = Vec::new();
    let mut offset = 0usize;
    let mut load_err: Option<String> = None;

    loop {
        if !is_current() {
            return;
        }
        let ep = format!(
            "/playlist/v2/playlist/{clean_pl_id}?decorate=revision,attributes,length,owner,capabilities&from={offset}&length={PL_PAGE_SIZE}"
        );
        match session.spclient().request(&Method::GET, &ep, None, None).await {
            Ok(bytes) => match SelectedListContent::parse_from_bytes(&bytes) {
                Ok(slc) => {
                    let items = slc
                        .contents
                        .as_ref()
                        .map(|c| c.items.as_slice())
                        .unwrap_or(&[]);
                    for item in items {
                        let u = item.uri().trim();
                        if u.starts_with("spotify:track:") {
                            uris.push(u.to_string());
                        }
                    }
                    let truncated = slc.contents.as_ref().map(|c| c.truncated()).unwrap_or(false);
                    if !truncated || items.is_empty() {
                        break;
                    }
                    offset = offset.saturating_add(items.len());
                }
                Err(e) => {
                    load_err = Some(format!("Playlist parse failed: {e}"));
                    break;
                }
            },
            Err(e) => {
                load_err = Some(format!("Playlist load failed: {e}"));
                break;
            }
        }
    }

    if !is_current() {
        return;
    }

    if uris.is_empty() {
        if let Some(err) = load_err {
            mutate_snap_if_connected(&snap, &update_tx, |s| {
                s.active_playlist_loading = false;
                s.busy_message = Some(err);
            });
            return;
        }
    }

    let total_count = uris.len();
    mutate_snap_if_connected(&snap, &update_tx, |s| {
        s.active_playlist_id = Some(clean_pl_id.clone());
        s.active_tracks_label = name.clone();
        s.active_playlist_total_count = total_count;
        s.active_playlist_loading = total_count > 0;
        s.library_rev = s.library_rev.wrapping_add(1);
    });

    stream_resolve_tracks(&session, &meta_cache, &uris, is_current, |tracks, done| {
        mutate_snap_if_connected(&snap, &update_tx, |s| {
            s.active_playlist_id = Some(clean_pl_id.clone());
            s.active_tracks_label = name.clone();
            s.active_tracks = tracks;
            s.active_playlist_total_count = total_count.max(s.active_tracks.len());
            s.active_playlist_loading = !done;
            s.library_rev = s.library_rev.wrapping_add(1);
            if done && s.soloist_status != SoloistStatus::NeedsPairing && !s.audio_key_blocked {
                s.busy_message = None;
            }
        });
    })
    .await;
}

async fn refresh_devices_into(
    session: Session,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
) {
    match session
        .spclient()
        .request_as_json(&Method::GET, "/connect-state/v1/cluster", None, None)
        .await
    {
        Ok(bytes) => {
            let raw = String::from_utf8_lossy(&bytes);
            match parse_connect_cluster_with_signals(&raw) {
                Ok((devices, active_id, signals)) => {
                    let active_name = active_id.as_ref().and_then(|aid| {
                        devices
                            .iter()
                            .find(|d| &d.id == aid)
                            .map(|d| d.name.clone())
                    });

                    // Never auto-hijack local playback by setting external_target_device_id here;
                    // external routing is only activated on explicit user TransferPlayback.
                    mutate_snap_if_connected(&snap, &update_tx, |s| {
                        s.devices = devices;
                        s.active_signals = signals;
                        if active_id.is_some() {
                            s.active_device_id = active_id;
                            if !s.soloist_is_active {
                                s.active_device_name = active_name;
                            }
                        }
                        if s.soloist_status != SoloistStatus::NeedsPairing && !s.audio_key_blocked {
                            s.busy_message = None;
                        }
                    });
                }
                Err(e) => {
                    mutate_snap_if_connected(&snap, &update_tx, |s| {
                        s.busy_message = Some(format!("Devices: {e}"));
                    });
                }
            }
        }
        Err(e) => {
            mutate_snap_if_connected(&snap, &update_tx, |s| {
                s.busy_message = Some(format!("Devices: {e}"));
            });
        }
    }
}

async fn resolve_autoplay_uris(
    session: &Session,
    context_uri: &str,
    recent_uris: Vec<String>,
    limit: usize,
) -> Result<Vec<String>, String> {
    let mut seen: HashSet<String> = recent_uris.iter().cloned().collect();
    if context_uri.starts_with("spotify:track:") {
        seen.insert(context_uri.to_string());
    }

    let req = AutoplayContextRequest {
        context_uri: Some(context_uri.to_string()),
        recent_track_uri: recent_uris,
        ..Default::default()
    };

    let mut collected = Vec::new();
    match session.spclient().get_autoplay_context(&req).await {
        Ok(ctx) => {
            for page in &ctx.pages {
                for tr in &page.tracks {
                    let uri = tr.uri();
                    if uri.starts_with("spotify:track:") && seen.insert(uri.to_string()) {
                        collected.push(uri.to_string());
                        if collected.len() >= limit {
                            return Ok(collected);
                        }
                    }
                }
            }
        }
        Err(e) => {
            if let Ok(seed_uri) = SpotifyUri::from_uri(context_uri) {
                if let Ok(bytes) = session.spclient().get_radio_for_track(&seed_uri).await {
                    let radio = extract_radio_track_uris(&bytes, Some(context_uri), limit);
                    if !radio.is_empty() {
                        return Ok(radio);
                    }
                }
            }
            return Err(format!("autoplay context failed: {e}"));
        }
    }

    if collected.is_empty() {
        if let Ok(seed_uri) = SpotifyUri::from_uri(context_uri) {
            if let Ok(bytes) = session.spclient().get_radio_for_track(&seed_uri).await {
                collected = extract_radio_track_uris(&bytes, Some(context_uri), limit);
            }
        }
    }

    Ok(collected)
}

async fn load_liked_tracks_into(
    session: Session,
    meta_cache: Arc<Mutex<TrackMetaCache>>,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
    liked_gen: Arc<AtomicU64>,
    my_gen: u64,
) {
    let is_current = || liked_gen.load(Ordering::Acquire) == my_gen;
    let user = session.username();
    let col_uri = format!("spotify:user:{user}:collection");

    let ctx = match session.spclient().get_context(&col_uri).await {
        Ok(c) => c,
        Err(e) => {
            if is_current() {
                mutate_snap_if_connected(&snap, &update_tx, |s| {
                    s.liked_loading = false;
                    s.busy_message = Some(format!("Liked Songs failed: {e}"));
                });
            }
            return;
        }
    };

    if !is_current() {
        return;
    }

    let mut uris: Vec<String> = Vec::new();
    let mut all_liked: HashSet<String> = HashSet::new();
    let mut pending_urls: VecDeque<String> = VecDeque::new();
    let mut visited_urls: HashSet<String> = HashSet::new();

    for page in &ctx.pages {
        for tr in &page.tracks {
            let u = tr.uri().trim();
            if u.starts_with("spotify:track:") && all_liked.insert(u.to_string()) {
                uris.push(u.to_string());
            }
        }
        if page.tracks.is_empty() {
            let pu = page.page_url().trim();
            if !pu.is_empty() && visited_urls.insert(pu.to_string()) {
                pending_urls.push_back(pu.to_string());
            }
        }
        let nu = page.next_page_url().trim();
        if !nu.is_empty() && visited_urls.insert(nu.to_string()) {
            pending_urls.push_back(nu.to_string());
        }
    }

    // Follow any paginated context pages without artificial caps (supports 100k - 1M+ liked songs).
    while let Some(next_url) = pending_urls.pop_front() {
        if !is_current() {
            return;
        }
        if let Ok(bytes) = session.spclient().get_next_page(&next_url).await {
            let (page_uris, maybe_next) = extract_context_page_uris_and_next(&bytes);
            for u in page_uris {
                if all_liked.insert(u.clone()) {
                    uris.push(u);
                }
            }
            if let Some(nu) = maybe_next {
                if visited_urls.insert(nu.clone()) {
                    pending_urls.push_back(nu);
                }
            }
        }
    }

    if !is_current() {
        return;
    }

    drop(pending_urls);
    drop(visited_urls);

    let total_count = uris.len();
    all_liked.shrink_to_fit();
    let liked_set_arc = Arc::new(all_liked);

    // Publish full liked URI membership immediately so Like/Unlike hearts are 100% accurate at once.
    mutate_snap_if_connected(&snap, &update_tx, |s| {
        s.liked_uris = Arc::clone(&liked_set_arc);
        s.liked_total_count = total_count;
        s.liked_loading = total_count > 0;
        s.library_rev = s.library_rev.wrapping_add(1);
        if total_count == 0 {
            s.liked_tracks = Arc::new(Vec::new());
            if s.soloist_status != SoloistStatus::NeedsPairing && !s.audio_key_blocked {
                s.busy_message = None;
            }
        }
    });

    if total_count == 0 {
        return;
    }

    stream_resolve_tracks(&session, &meta_cache, &uris, is_current, |tracks, done| {
        mutate_snap_if_connected(&snap, &update_tx, |s| {
            s.liked_tracks = tracks;
            s.liked_total_count = total_count.max(s.liked_tracks.len());
            s.liked_loading = !done;
            s.library_rev = s.library_rev.wrapping_add(1);
            if done && s.soloist_status != SoloistStatus::NeedsPairing && !s.audio_key_blocked {
                s.busy_message = None;
            }
        });
    })
    .await;
}

async fn load_recently_played_into(
    session: Session,
    meta_cache: Arc<Mutex<TrackMetaCache>>,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
) {
    let user = session.username();
    let ep = format!(
        "/recently-played/v3/user/{user}/recently-played?limit={MAX_RECENT_TRACKS}&filter=default,collection-new-episodes"
    );
    match session.spclient().request(&Method::GET, &ep, None, None).await {
        Ok(bytes) => {
            let mut track_uris = extract_spotify_uris(&bytes, "track", MAX_RECENT_TRACKS);
            let mut seen: HashSet<String> = track_uris.iter().cloned().collect();

            if track_uris.len() < MAX_RECENT_TRACKS {
                let mut ctx_uris = extract_spotify_uris(&bytes, "playlist", 4);
                ctx_uris.extend(extract_spotify_uris(&bytes, "album", 4));
                ctx_uris.extend(extract_spotify_uris(&bytes, "artist", 3));

                for ctx_uri in ctx_uris.into_iter().take(5) {
                    if track_uris.len() >= MAX_RECENT_TRACKS {
                        break;
                    }
                    if let Ok(ctx) = session.spclient().get_context(&ctx_uri).await {
                        let mut added_from_ctx = 0usize;
                        for page in &ctx.pages {
                            for tr in &page.tracks {
                                let u = tr.uri();
                                if u.starts_with("spotify:track:") && seen.insert(u.to_string()) {
                                    track_uris.push(u.to_string());
                                    added_from_ctx += 1;
                                    if added_from_ctx >= 5 || track_uris.len() >= MAX_RECENT_TRACKS {
                                        break;
                                    }
                                }
                            }
                            if added_from_ctx >= 5 || track_uris.len() >= MAX_RECENT_TRACKS {
                                break;
                            }
                        }
                    }
                }
            }

            let tracks = resolve_track_uris_batched(&session, &meta_cache, &track_uris).await;
            mutate_snap_if_connected(&snap, &update_tx, |s| {
                s.recent_tracks = Arc::new(tracks);
                s.library_rev = s.library_rev.wrapping_add(1);
                if s.soloist_status != SoloistStatus::NeedsPairing && !s.audio_key_blocked {
                    s.busy_message = None;
                }
            });
        }
        Err(e) => {
            mutate_snap_if_connected(&snap, &update_tx, |s| {
                s.busy_message = Some(format!("Recently Played failed: {e}"));
            });
        }
    }
}

async fn search_tracks_into(
    session: Session,
    meta_cache: Arc<Mutex<TrackMetaCache>>,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
    search_gen: Arc<AtomicU64>,
    my_gen: u64,
    query: String,
) {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return;
    }
    let encoded = encode_query_component(trimmed);
    let ctx_uri = format!("spotify:search:{encoded}");
    match session.spclient().get_context(&ctx_uri).await {
        Ok(ctx) => {
            if search_gen.load(Ordering::Acquire) != my_gen {
                return;
            }
            let mut uris = Vec::new();
            let mut seen = HashSet::new();
            for page in &ctx.pages {
                for tr in &page.tracks {
                    let u = tr.uri();
                    if u.starts_with("spotify:track:") && seen.insert(u.to_string()) {
                        uris.push(u.to_string());
                        if uris.len() >= MAX_SEARCH_TRACKS {
                            break;
                        }
                    }
                }
                if uris.len() >= MAX_SEARCH_TRACKS {
                    break;
                }
            }
            let tracks = resolve_track_uris_batched(&session, &meta_cache, &uris).await;
            if search_gen.load(Ordering::Acquire) != my_gen {
                return;
            }
            mutate_snap_if_connected(&snap, &update_tx, |s| {
                s.search_query = trimmed.to_string();
                s.search_results = Arc::new(tracks);
                s.library_rev = s.library_rev.wrapping_add(1);
                if s.soloist_status != SoloistStatus::NeedsPairing && !s.audio_key_blocked {
                    s.busy_message = None;
                }
            });
        }
        Err(e) => {
            if search_gen.load(Ordering::Acquire) == my_gen {
                mutate_snap_if_connected(&snap, &update_tx, |s| {
                    s.busy_message = Some(format!("Search failed: {e}"));
                });
            }
        }
    }
}

async fn fetch_radio_playlist_slc(
    session: &Session,
    clean_pl_id: &str,
) -> Result<SelectedListContent, String> {
    let ep = format!(
        "/playlist/v2/playlist/{clean_pl_id}?decorate=revision,attributes,length,owner,capabilities,status_code&from=0&length=100"
    );
    let bytes = session
        .spclient()
        .request(&Method::GET, &ep, None, None)
        .await
        .map_err(|e| format!("radio playlist fetch failed: {e}"))?;
    SelectedListContent::parse_from_bytes(&bytes)
        .map_err(|e| format!("radio playlist decode failed: {e}"))
}

async fn start_track_radio_into(
    session: Session,
    meta_cache: Arc<Mutex<TrackMetaCache>>,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
    radio_gen: Arc<AtomicU64>,
    my_gen: u64,
    uri: String,
    title: String,
) {
    let is_current = || radio_gen.load(Ordering::Acquire) == my_gen;
    let Ok(seed_uri) = SpotifyUri::from_uri(&uri) else {
        if is_current() {
            mutate_snap(&snap, &update_tx, |s| {
                s.busy_message = Some("Invalid track URI for Radio.".to_string());
            });
        }
        return;
    };

    let mut radio_playlist_uri: Option<String> = None;
    let mut parsed: Option<ParsedRadioPlaylist> = None;
    let mut fallback_uris: Vec<String> = Vec::new();

    if let Ok(bytes) = session.spclient().get_radio_for_track(&seed_uri).await {
        if let Some(pl_uri) = extract_radio_playlist_uri(&bytes) {
            if let Some(clean_pl_id) = normalize_playlist_id(&pl_uri) {
                if let Ok(slc) = fetch_radio_playlist_slc(&session, &clean_pl_id).await {
                    let p = parse_radio_playlist_content(&slc);
                    if !p.track_uris.is_empty() {
                        radio_playlist_uri = Some(pl_uri);
                        parsed = Some(p);
                    }
                }
            }
        }
        if parsed.is_none() {
            fallback_uris = extract_radio_track_uris(&bytes, Some(&uri), 50);
        }
    }

    if !is_current() {
        return;
    }

    if parsed.is_none() && fallback_uris.is_empty() {
        if let Ok(ap) = resolve_autoplay_uris(&session, &uri, vec![uri.clone()], 50).await {
            fallback_uris = ap;
        }
    }

    if !is_current() {
        return;
    }

    let (label, raw_uris, revision, chips, has_reset) = if let Some(p) = parsed {
        let lbl = p.title.unwrap_or_else(|| format!("{title} Radio"));
        (lbl, p.track_uris, p.revision, p.chips, p.has_reset)
    } else {
        (
            format!("{title} Radio"),
            fallback_uris,
            Vec::new(),
            Vec::new(),
            false,
        )
    };

    // Always place the seed song at #1 (deduplicated), followed by Spotify's personalized Radio tracks.
    let ordered_uris = prepend_seed_uri_dedup(Some(&uri), raw_uris);
    let tracks = resolve_track_uris_batched(&session, &meta_cache, &ordered_uris).await;

    if !is_current() {
        return;
    }

    mutate_snap_if_connected(&snap, &update_tx, |s| {
        if tracks.is_empty() {
            s.busy_message = Some("No Radio recommendations returned.".to_string());
        } else {
            s.radio_label = Some(label);
            s.radio_playlist_uri = radio_playlist_uri;
            s.radio_seed_uri = Some(uri);
            s.radio_revision = revision;
            s.radio_chips = chips;
            s.radio_has_reset = has_reset;
            s.radio_tracks = Arc::new(tracks);
            s.library_rev = s.library_rev.wrapping_add(1);
            if s.soloist_status != SoloistStatus::NeedsPairing && !s.audio_key_blocked {
                s.busy_message = None;
            }
        }
    });
}

async fn apply_radio_signal_into(
    session: Session,
    meta_cache: Arc<Mutex<TrackMetaCache>>,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
    radio_gen: Arc<AtomicU64>,
    my_gen: u64,
    signal_id: String,
) {
    let is_current = || radio_gen.load(Ordering::Acquire) == my_gen;
    let (pl_uri_opt, seed_uri_opt, base_rev, chips) = snap
        .lock()
        .ok()
        .map(|s| {
            (
                s.radio_playlist_uri.clone(),
                s.radio_seed_uri.clone(),
                s.radio_revision.clone(),
                s.radio_chips.clone(),
            )
        })
        .unwrap_or_default();

    let Some(pl_uri) = pl_uri_opt else {
        mutate_snap_if_connected(&snap, &update_tx, |s| {
            s.busy_message = Some("Radio steering unavailable for this session.".to_string());
        });
        return;
    };
    let Some(clean_pl_id) = normalize_playlist_id(&pl_uri) else {
        return;
    };

    // Clicking an already-selected steering chip toggles back to default via session-control-reset.
    let clicked_chip = chips.iter().find(|c| c.signal_id == signal_id).cloned();
    let effective_signal = if signal_id == "session-control-reset"
        || clicked_chip.as_ref().is_some_and(|c| c.selected)
    {
        "session-control-reset".to_string()
    } else {
        signal_id.clone()
    };
    let feedback_text = if effective_signal == "session-control-reset" {
        "RADIO: RESET TO DEFAULT".to_string()
    } else if let Some(ref chip) = clicked_chip {
        format!("RADIO: {}", chip.label.to_ascii_uppercase())
    } else {
        "RADIO UPDATED".to_string()
    };

    let mut sig = PlaylistSignal::new();
    sig.identifier = effective_signal.clone();
    let mut req = ListSignals::new();
    if !base_rev.is_empty() {
        req.set_base_revision(base_rev);
    }
    req.emitted_signals.push(sig);

    let ep = format!("/playlist/v2/playlist/{clean_pl_id}/signals");
    let slc_res = match session
        .spclient()
        .request_with_protobuf(&Method::POST, &ep, None, &req)
        .await
    {
        Ok(bytes) => match SelectedListContent::parse_from_bytes(&bytes) {
            Ok(slc) => {
                let has_items = slc
                    .contents
                    .as_ref()
                    .map(|c| !c.items.is_empty())
                    .unwrap_or(false);
                if has_items {
                    Ok(slc)
                } else {
                    fetch_radio_playlist_slc(&session, &clean_pl_id).await
                }
            }
            Err(_) => fetch_radio_playlist_slc(&session, &clean_pl_id).await,
        },
        Err(e) => Err(format!("Radio steering failed: {e}")),
    };

    if !is_current() {
        return;
    }

    match slc_res {
        Ok(slc) => {
            let parsed = parse_radio_playlist_content(&slc);
            let ordered_uris = prepend_seed_uri_dedup(seed_uri_opt.as_deref(), parsed.track_uris);
            let tracks = resolve_track_uris_batched(&session, &meta_cache, &ordered_uris).await;
            if !is_current() {
                return;
            }
            mutate_snap_if_connected(&snap, &update_tx, |s| {
                if let Some(title) = parsed.title {
                    s.radio_label = Some(title);
                }
                if !parsed.revision.is_empty() {
                    s.radio_revision = parsed.revision;
                }
                if !parsed.chips.is_empty() || effective_signal == "session-control-reset" {
                    s.radio_chips = parsed.chips;
                }
                s.radio_has_reset = parsed.has_reset;
                if !tracks.is_empty() {
                    s.radio_tracks = Arc::new(tracks);
                }
                s.library_rev = s.library_rev.wrapping_add(1);
                s.action_feedback = Some(feedback_text);
                s.action_feedback_seq = s.action_feedback_seq.wrapping_add(1);
                if s.soloist_status != SoloistStatus::NeedsPairing && !s.audio_key_blocked {
                    s.busy_message = None;
                }
            });
        }
        Err(e) => {
            mutate_snap_if_connected(&snap, &update_tx, |s| {
                s.busy_message = Some(e.clone());
                s.action_feedback = Some(format!("! {e}"));
                s.action_feedback_seq = s.action_feedback_seq.wrapping_add(1);
            });
        }
    }
}

fn pick_jam_device_from_snap(snap: &Arc<Mutex<SpotifySnapshot>>, fallback_local_id: &str) -> Option<String> {
    if let Ok(s) = snap.lock() {
        if let Some(d) = s
            .devices
            .iter()
            .find(|d| d.is_active && d.name.eq_ignore_ascii_case("Astoria"))
        {
            return Some(d.id.clone());
        }
        if let Some(d) = s
            .devices
            .iter()
            .find(|d| d.name.eq_ignore_ascii_case("Astoria"))
        {
            return Some(d.id.clone());
        }
        if let Some(ref aid) = s.active_device_id {
            if !aid.trim().is_empty() {
                return Some(aid.clone());
            }
        }
        if let Some(d) = s.devices.iter().find(|d| d.is_active) {
            return Some(d.id.clone());
        }
    }
    let fb = fallback_local_id.trim();
    if fb.is_empty() {
        None
    } else {
        Some(fb.to_string())
    }
}

async fn refresh_jam_into(
    session: Session,
    local_device_id: Option<String>,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
    report_errors: bool,
) {
    match jam::fetch_current_jam(&session, local_device_id.as_deref()).await {
        Ok(jam_opt) => {
            mutate_snap_if_connected(&snap, &update_tx, |s| {
                s.jam = jam_opt;
                s.jam_loading = false;
            });
        }
        Err(e) => {
            mutate_snap_if_connected(&snap, &update_tx, |s| {
                s.jam_loading = false;
                if report_errors {
                    s.busy_message = Some(e.clone());
                    s.action_feedback = Some(format!("! {e}"));
                    s.action_feedback_seq = s.action_feedback_seq.wrapping_add(1);
                }
            });
        }
    }
}

async fn refresh_devices_and_jam_into(
    session: Session,
    fallback_local_id: String,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
) {
    refresh_devices_into(session.clone(), Arc::clone(&snap), update_tx.clone()).await;
    let jam_dev = pick_jam_device_from_snap(&snap, &fallback_local_id);
    refresh_jam_into(session, jam_dev, snap, update_tx, false).await;
}

fn spawn_initial_library_refresh(
    session: Session,
    fallback_local_id: String,
    meta_cache: Arc<Mutex<TrackMetaCache>>,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
    liked_gen: Arc<AtomicU64>,
) {
    let my_liked_gen = liked_gen.fetch_add(1, Ordering::AcqRel) + 1;
    tokio::spawn(async move {
        let s1 = session.clone();
        let s2 = session.clone();
        let s3 = session;
        tokio::join!(
            refresh_playlists_into(s1, Arc::clone(&snap), update_tx.clone()),
            load_liked_tracks_into(
                s2,
                meta_cache,
                Arc::clone(&snap),
                update_tx.clone(),
                liked_gen,
                my_liked_gen,
            ),
            refresh_devices_and_jam_into(s3, fallback_local_id, snap, update_tx),
        );
    });
}

fn sync_soloist_config_snap(snap: &Arc<Mutex<SpotifySnapshot>>, update_tx: &watch::Sender<u64>) -> SoloistConfigInfo {
    let cfg = soloist::inspect_config();
    mutate_snap(snap, update_tx, |s| {
        s.soloist_binary_installed = cfg.binary_path.is_some();
        s.soloist_has_api_key = cfg.has_api_key;
        s.soloist_supported_platform = cfg.supported_platform;
    });
    cfg
}

struct SoloistSupervisor {
    running: Option<soloist::RunningSoloist>,
    ev_rx: Option<UnboundedReceiver<soloist::SoloistDriverMsg>>,
    spawn_tx: UnboundedSender<(
        u64,
        Result<(soloist::RunningSoloist, UnboundedReceiver<soloist::SoloistDriverMsg>), String>,
    )>,
    spawn_rx: UnboundedReceiver<(
        u64,
        Result<(soloist::RunningSoloist, UnboundedReceiver<soloist::SoloistDriverMsg>), String>,
    )>,
    spawn_id: u64,
    active_spawn_id: Option<u64>,
    spawn_handle: Option<tokio::task::JoinHandle<()>>,
    spawn_cancel: Option<watch::Sender<bool>>,
    spawn_lock: Arc<tokio::sync::Mutex<()>>,
    logged_in: bool,
    is_active: bool,
    was_playing: bool,
    last_pos_secs: f64,
    last_dur_secs: f64,
    manual_stop: bool,
    stopped_at_zero: bool,
    downloading: bool,
    local_smart_shuffle: bool,
    owns_playback: Arc<AtomicBool>,
}

impl SoloistSupervisor {
    fn new(owns_playback: Arc<AtomicBool>) -> Self {
        let (spawn_tx, spawn_rx) = mpsc::unbounded_channel();
        Self {
            running: None,
            ev_rx: None,
            spawn_tx,
            spawn_rx,
            spawn_id: 0,
            active_spawn_id: None,
            spawn_handle: None,
            spawn_cancel: None,
            spawn_lock: Arc::new(tokio::sync::Mutex::new(())),
            logged_in: false,
            is_active: false,
            was_playing: false,
            last_pos_secs: 0.0,
            last_dur_secs: 0.0,
            manual_stop: false,
            stopped_at_zero: false,
            downloading: false,
            local_smart_shuffle: false,
            owns_playback,
        }
    }

    async fn detach_keep_running(&mut self) {
        self.active_spawn_id = None;
        if let Some(cancel_tx) = self.spawn_cancel.take() {
            let _ = cancel_tx.send(true);
        }
        if let Some(mut handle) = self.spawn_handle.take() {
            if tokio::time::timeout(Duration::from_millis(800), &mut handle)
                .await
                .is_err()
            {
                handle.abort();
                let _ = handle.await;
            }
        }
        if let Some(running) = self.running.take() {
            self.ev_rx = None;
            running.detach_keep_running();
        }
        while let Ok((_, res)) = self.spawn_rx.try_recv() {
            if let Ok((sol, _)) = res {
                sol.detach_keep_running();
            }
        }
        self.owns_playback.store(false, Ordering::Release);
        self.logged_in = false;
        self.is_active = false;
        self.was_playing = false;
        self.stopped_at_zero = false;
        self.last_pos_secs = 0.0;
        self.last_dur_secs = 0.0;
        self.local_smart_shuffle = false;
    }

    async fn stop_and_cancel(&mut self) {
        self.active_spawn_id = None;
        if let Some(cancel_tx) = self.spawn_cancel.take() {
            let _ = cancel_tx.send(true);
        }
        if let Some(mut handle) = self.spawn_handle.take() {
            if tokio::time::timeout(Duration::from_millis(1500), &mut handle)
                .await
                .is_err()
            {
                handle.abort();
                let _ = handle.await;
            }
        }
        {
            let _guard = self.spawn_lock.lock().await;
        }
        while let Ok((_, res)) = self.spawn_rx.try_recv() {
            if let Ok((stale, _)) = res {
                stale.shutdown().await;
            }
        }
        if let Some(old) = self.running.take() {
            self.ev_rx = None;
            old.shutdown().await;
        }
        self.owns_playback.store(false, Ordering::Release);
        self.logged_in = false;
        self.is_active = false;
        self.was_playing = false;
        self.stopped_at_zero = false;
        self.last_pos_secs = 0.0;
        self.last_dur_secs = 0.0;
        self.local_smart_shuffle = false;
    }

    #[allow(clippy::too_many_arguments)]
    async fn launch_spawn(
        &mut self,
        active_tier: QualityTier,
        normalize_enabled: bool,
        volume_pct: u8,
        snap: &Arc<Mutex<SpotifySnapshot>>,
        update_tx: &watch::Sender<u64>,
        explicit_request: bool,
        allow_attach: bool,
    ) -> bool {
        let cfg = sync_soloist_config_snap(snap, update_tx);

        // Zero-interruption attach: if a live Soloist daemon is already serving on loopback
        // (for example across an Astoria hot-swap), attach to it directly before spawning a new child.
        if allow_attach
            && self.running.is_none()
            && self.active_spawn_id.is_none()
            && soloist::read_ws_endpoint(&soloist::soloist_data_dir()).is_some()
        {
            let (ev_tx, ev_rx) = mpsc::unbounded_channel();
            if let Some(sol) = soloist::RunningSoloist::try_attach_existing(ev_tx).await {
                let pid = sol.pid();
                let (codec, kbps) = soloist::quality_tier_to_soloist_telemetry(active_tier);
                self.running = Some(sol);
                self.ev_rx = Some(ev_rx);
                self.owns_playback.store(true, Ordering::Release);
                self.logged_in = false;
                self.is_active = false;
                self.was_playing = false;
                self.stopped_at_zero = false;
                mutate_snap(snap, update_tx, |s| {
                    s.soloist_status = SoloistStatus::Starting;
                    s.soloist_pid = pid;
                    s.codec = codec.to_string();
                    s.bitrate_kbps = kbps;
                });
                return true;
            }
        }

        let Some(bin_path) = cfg.binary_path else {
            if explicit_request {
                mutate_snap(snap, update_tx, |s| {
                    s.soloist_status = SoloistStatus::NotConfigured;
                    s.busy_message = Some(
                        "Soloist binary not installed yet. Click DOWNLOAD or BROWSE in SP -> ENG."
                            .to_string(),
                    );
                });
            }
            return false;
        };
        let Some(api_key) = soloist::load_api_key() else {
            if explicit_request {
                mutate_snap(snap, update_tx, |s| {
                    s.soloist_status = SoloistStatus::NotConfigured;
                    s.busy_message = Some(
                        "Soloist API key not set yet. Paste your key in SP -> ENG and click SAVE."
                            .to_string(),
                    );
                });
            }
            return false;
        };

        // Always cancel/await any prior spawn and stop any running child first so two Soloist
        // processes can never touch the shared data_dir (prefs, ws.addr, ws.port) concurrently.
        self.stop_and_cancel().await;

        self.spawn_id = self.spawn_id.wrapping_add(1);
        let my_id = self.spawn_id;
        self.active_spawn_id = Some(my_id);

        let (codec, kbps) = soloist::quality_tier_to_soloist_telemetry(active_tier);
        mutate_snap(snap, update_tx, |s| {
            s.soloist_status = SoloistStatus::Starting;
            s.soloist_logged_in = false;
            s.soloist_is_active = false;
            s.soloist_pid = None;
            s.context_uri = None;
            s.is_dj_active = false;
            clear_snapshot_queue(s);
            s.codec = codec.to_string();
            s.bitrate_kbps = kbps;
            s.busy_message = Some("Starting official Spotify Soloist engine...".to_string());
        });

        let (cancel_tx, cancel_rx) = watch::channel(false);
        self.spawn_cancel = Some(cancel_tx);
        let tx = self.spawn_tx.clone();
        let lock = Arc::clone(&self.spawn_lock);
        let handle = tokio::spawn(async move {
            let _guard = lock.lock().await;
            let (ev_tx, ev_rx) = mpsc::unbounded_channel();
            let res = soloist::RunningSoloist::spawn_cancelable(
                &bin_path,
                &api_key,
                active_tier,
                normalize_enabled,
                volume_pct,
                ev_tx,
                Some(cancel_rx),
            )
            .await
            .map(|sol| (sol, ev_rx));
            let _ = tx.send((my_id, res));
        });
        self.spawn_handle = Some(handle);
        true
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_spotify_worker(
    rx: UnboundedReceiver<SpotifyCmd>,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
    audio_bus: SharedAudioBus,
    oauth_cancel: Arc<AtomicBool>,
    shutdown_requested: Arc<AtomicBool>,
    keep_soloist_on_shutdown: Arc<AtomicBool>,
    shutdown_notify: Arc<Notify>,
    initial_quality: QualityTier,
    initial_normalize: bool,
    initial_volume: f32,
    auto_connect: bool,
) {
    let mut live: Option<LiveSpotify> = None;
    let mut active_oauth_cancel: Option<Arc<AtomicBool>> = None;
    let soloist_owns_playback = Arc::new(AtomicBool::new(false));
    let mut soloist = SoloistSupervisor::new(Arc::clone(&soloist_owns_playback));

    let shutdown_fut = async {
        loop {
            let notified = shutdown_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if shutdown_requested.load(Ordering::Acquire) {
                break;
            }
            notified.await;
        }
    };

    tokio::select! {
        _ = run_spotify_worker_loop(
            rx,
            Arc::clone(&snap),
            update_tx.clone(),
            audio_bus,
            Arc::clone(&oauth_cancel),
            Arc::clone(&shutdown_requested),
            Arc::clone(&keep_soloist_on_shutdown),
            initial_quality,
            initial_normalize,
            initial_volume,
            auto_connect,
            &mut live,
            &mut active_oauth_cancel,
            &mut soloist,
        ) => {}
        _ = shutdown_fut => {}
    }

    // Unconditional cleanup so Soloist child processes and OAuth listeners are never orphaned
    // on normal app exit, while `shutdown_keep_soloist()` cleanly detaches for zero-gap hot-swap.
    oauth_cancel.store(true, Ordering::Relaxed);
    if let Some(c) = active_oauth_cancel.take() {
        c.store(true, Ordering::Relaxed);
    }
    if keep_soloist_on_shutdown.load(Ordering::Acquire) {
        soloist.detach_keep_running().await;
    } else {
        soloist.stop_and_cancel().await;
        mutate_snap(&snap, &update_tx, |s| {
            s.soloist_pid = None;
            s.soloist_logged_in = false;
            s.soloist_is_active = false;
            s.context_uri = None;
            s.is_dj_active = false;
            clear_snapshot_queue(s);
        });
    }
    if let Some(l) = live.take() {
        l.shutdown().await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_spotify_worker_loop(
    mut rx: UnboundedReceiver<SpotifyCmd>,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
    audio_bus: SharedAudioBus,
    oauth_cancel: Arc<AtomicBool>,
    shutdown_requested: Arc<AtomicBool>,
    keep_soloist_on_shutdown: Arc<AtomicBool>,
    initial_quality: QualityTier,
    initial_normalize: bool,
    initial_volume: f32,
    auto_connect: bool,
    live: &mut Option<LiveSpotify>,
    active_oauth_cancel: &mut Option<Arc<AtomicBool>>,
    soloist: &mut SoloistSupervisor,
) {
    let mut active_tier = initial_quality;
    let mut normalize_enabled = initial_normalize;
    let mut volume_pct: u8 = (initial_volume.clamp(0.0, 1.0) * 100.0).round() as u8;
    let pos_tracker = Arc::new(Mutex::new(PositionTracker::new()));
    let play_notify = Arc::new(Notify::new());
    let meta_cache = Arc::new(Mutex::new(TrackMetaCache::new()));
    let liked_gen = Arc::new(AtomicU64::new(0));
    let playlist_gen = Arc::new(AtomicU64::new(0));
    let search_gen = Arc::new(AtomicU64::new(0));
    let radio_gen = Arc::new(AtomicU64::new(0));

    let (oauth_done_tx, mut oauth_done_rx) =
        mpsc::unbounded_channel::<(u64, Result<oauth::OAuthTokenResult, OAuthError>)>();
    let mut oauth_attempt_id: u64 = 0;
    let mut active_oauth_id: Option<u64> = None;

    let (soloist_dl_tx, mut soloist_dl_rx) = mpsc::unbounded_channel::<Result<PathBuf, String>>();

    // Auto-start (or hot-attach to) Official Spotify Soloist on boot if already running/configured
    if auto_connect && !shutdown_requested.load(Ordering::Acquire) {
        let _ = soloist
            .launch_spawn(
                active_tier,
                normalize_enabled,
                volume_pct,
                &snap,
                &update_tx,
                false,
                true,
            )
            .await;
    }

    loop {
        let is_playing = pos_tracker.lock().map(|p| p.playing).unwrap_or(false);

        tokio::select! {
            // Zero wakeups when stopped/paused/signed-out; smooth 200ms position updates while playing.
            _ = tokio::time::sleep(Duration::from_millis(200)), if is_playing => {
                if let Ok(p) = pos_tracker.lock() {
                    if p.playing {
                        let secs = p.current_secs();
                        mutate_snap(&snap, &update_tx, |s| {
                            s.position_secs = secs;
                        });
                    }
                }
            }
            _ = play_notify.notified(), if !is_playing => {}

            Some(dl_res) = soloist_dl_rx.recv() => {
                soloist.downloading = false;
                match dl_res {
                    Ok(_) => {
                        let cfg = sync_soloist_config_snap(&snap, &update_tx);
                        if cfg.has_api_key {
                            if let Some(l) = live.as_mut() {
                                l.shutdown_spirc();
                                l.shutdown_player();
                            }
                            soloist
                                .launch_spawn(
                                    active_tier,
                                    normalize_enabled,
                                    volume_pct,
                                    &snap,
                                    &update_tx,
                                    false,
                                    false,
                                )
                                .await;
                        } else {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.soloist_status = SoloistStatus::NotConfigured;
                                s.busy_message = Some(
                                    "Soloist installed! Paste your personal API key in SP -> ENG."
                                        .to_string(),
                                );
                            });
                        }
                    }
                    Err(e) => {
                        let _ = sync_soloist_config_snap(&snap, &update_tx);
                        mutate_snap(&snap, &update_tx, |s| {
                            s.soloist_status = SoloistStatus::Error(e.clone());
                            s.busy_message = Some(e);
                        });
                    }
                }
            }

            Some((sid, spawn_res)) = soloist.spawn_rx.recv() => {
                if soloist.active_spawn_id != Some(sid) {
                    if let Ok((stale, _)) = spawn_res {
                        stale.shutdown().await;
                    }
                    continue;
                }
                soloist.active_spawn_id = None;
                soloist.spawn_handle = None;
                soloist.spawn_cancel = None;
                match spawn_res {
                    Ok((sol, ev_rx)) => {
                        if let Some(old) = soloist.running.take() {
                            old.shutdown().await;
                        }
                        if let Some(l) = live.as_mut() {
                            l.shutdown_spirc();
                            l.shutdown_player();
                        }
                        let pid = sol.pid();
                        soloist.running = Some(sol);
                        soloist.ev_rx = Some(ev_rx);
                        soloist.owns_playback.store(true, Ordering::Release);
                        soloist.logged_in = false;
                        soloist.is_active = false;
                        soloist.was_playing = false;
                        soloist.stopped_at_zero = false;
                        mutate_snap(&snap, &update_tx, |s| {
                            s.soloist_pid = pid;
                        });
                    }
                    Err(e) => {
                        soloist.owns_playback.store(false, Ordering::Release);
                        let is_expired = e == "BUILD_EXPIRED";
                        let (_, kbps) = quality_to_bitrate(active_tier);
                        mutate_snap(&snap, &update_tx, |s| {
                            s.codec = "VORBIS".to_string();
                            s.bitrate_kbps = kbps;
                            s.soloist_logged_in = false;
                            s.soloist_is_active = false;
                            s.soloist_pid = None;
                            s.context_uri = None;
                            s.is_dj_active = false;
                            clear_snapshot_queue(s);
                            if is_expired {
                                s.soloist_status = SoloistStatus::BuildExpired;
                                s.busy_message = Some(
                                    "Spotify Soloist 90-day build expired. Click DOWNLOAD in SP -> ENG."
                                        .to_string(),
                                );
                            } else {
                                s.soloist_status = SoloistStatus::Error(e.clone());
                                s.busy_message = Some(e);
                            }
                        });
                    }
                }
            }

            Some(drv_msg) = async {
                match soloist.ev_rx.as_mut() {
                    Some(rx_ev) => rx_ev.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                match drv_msg {
                    soloist::SoloistDriverMsg::Connected => {
                        // Re-apply latest desired volume on fresh spawn (preserve live volume on attach).
                        if let Some(ref sol) = soloist.running {
                            if !sol.is_attached() {
                                sol.send(soloist::SoloistWsCmd::SetVolume(volume_pct));
                            }
                        }
                    }
                    soloist::SoloistDriverMsg::Event(ev) => match ev {
                        soloist::SoloistEvent::AuthState {
                            logged_in,
                            is_active,
                            ..
                        } => {
                            let newly_logged_in = logged_in && !soloist.logged_in;
                            soloist.logged_in = logged_in;
                            soloist.is_active = is_active;
                            if newly_logged_in {
                                if let Some(ref sol) = soloist.running {
                                    sol.send(soloist::SoloistWsCmd::GetQueue);
                                }
                                // Discover Soloist's live Connect device ID immediately so the very
                                // first context play (Liked Songs, Playlist, Radio) routes directly.
                                if let Some(l) = live.as_ref() {
                                    tokio::spawn(refresh_devices_and_jam_into(
                                        l.session.clone(),
                                        l.local_device_id.clone(),
                                        Arc::clone(&snap),
                                        update_tx.clone(),
                                    ));
                                }
                            }
                            let (codec, kbps) = soloist::quality_tier_to_soloist_telemetry(active_tier);
                            mutate_snap(&snap, &update_tx, |s| {
                                s.soloist_logged_in = logged_in;
                                s.soloist_is_active = is_active;
                                s.codec = codec.to_string();
                                s.bitrate_kbps = kbps;
                                if logged_in {
                                    s.soloist_status = SoloistStatus::Ready;
                                    s.audio_key_blocked = false;
                                    if is_active {
                                        s.active_device_name = Some("Astoria (Soloist)".to_string());
                                    }
                                    s.busy_message = None;
                                } else {
                                    s.soloist_status = SoloistStatus::NeedsPairing;
                                    s.context_uri = None;
                                    s.is_dj_active = false;
                                    clear_snapshot_queue(s);
                                    s.busy_message = Some(
                                        "Soloist ready to pair: select \"Astoria\" once in the Spotify app (Devices)."
                                            .to_string(),
                                    );
                                }
                            });
                        }
                        soloist::SoloistEvent::PlaybackState {
                            play_state,
                            buffering,
                            item,
                            context_uri,
                            position,
                            volume_pct: vol_opt,
                            is_active,
                            shuffle,
                            smart_shuffle,
                            repeat_context,
                            repeat_track,
                        } => {
                            let tracked_pos = pos_tracker
                                .lock()
                                .map(|p| p.current_secs())
                                .unwrap_or(soloist.last_pos_secs);
                            let pos_advancing = position.as_ref().map_or(true, |p| p.is_advancing());
                            let is_advancing =
                                play_state == PlayState::Playing && !buffering && pos_advancing;
                            let new_pos_secs = position
                                .as_ref()
                                .map(|p| p.interpolated_secs(is_advancing));

                            let near_end = soloist.last_dur_secs > 1.0
                                && soloist.last_pos_secs.max(tracked_pos)
                                    >= (soloist.last_dur_secs - 3.5).max(0.0);
                            let ended_naturally = soloist.was_playing
                                && !soloist.manual_stop
                                && near_end
                                && ((play_state == PlayState::Stopped && !buffering)
                                    || (play_state == PlayState::Paused
                                        && new_pos_secs.map(|x| x <= 0.5).unwrap_or(false)));

                            if play_state == PlayState::Playing {
                                soloist.manual_stop = false;
                                soloist.was_playing = true;
                                soloist.logged_in = true;
                            } else if matches!(play_state, PlayState::Stopped | PlayState::Paused) {
                                soloist.was_playing = false;
                            }

                            let raw_pos = if let Some(secs) = new_pos_secs {
                                secs
                            } else if play_state == PlayState::Stopped {
                                0.0
                            } else {
                                tracked_pos
                            };
                            let (effective_play_state, updated_pos, next_stopped) =
                                resolve_soloist_playback_state(
                                    play_state,
                                    raw_pos,
                                    soloist.stopped_at_zero,
                                );
                            soloist.stopped_at_zero = next_stopped;
                            let effective_advancing = effective_play_state == PlayState::Playing
                                && !buffering
                                && pos_advancing;
                            soloist.last_pos_secs = updated_pos;
                            if let Ok(mut p) = pos_tracker.lock() {
                                p.set(effective_advancing, updated_pos);
                            }
                            if effective_advancing {
                                play_notify.notify_one();
                            }

                            if let Some(ref tr) = item {
                                soloist.last_dur_secs = tr.duration_secs;
                            }
                            if let Some(act) = is_active {
                                soloist.is_active = act;
                            }
                            let remote_vol_changed = vol_opt.is_some_and(|vp| vp != volume_pct);
                            if let Some(vp) = vol_opt {
                                volume_pct = vp;
                                audio_bus.set_external_vis_volume(vp as f32 / 100.0);
                            }
                            let (codec, kbps) = soloist::quality_tier_to_soloist_telemetry(active_tier);
                            if ended_naturally {
                                soloist.was_playing = false;
                            }
                            if shuffle == Some(false) || smart_shuffle == Some(true) {
                                soloist.local_smart_shuffle = false;
                            }
                            let keep_local_smart = soloist.local_smart_shuffle;

                            mutate_snap(&snap, &update_tx, |s| {
                                s.play_state = effective_play_state;
                                s.position_secs = updated_pos;
                                s.codec = codec.to_string();
                                s.bitrate_kbps = kbps;
                                if let Some(vp) = vol_opt {
                                    let first_report = s.volume_pct.is_none();
                                    s.volume_pct = Some(vp);
                                    if remote_vol_changed || first_report {
                                        s.volume_seq = s.volume_seq.wrapping_add(1);
                                    }
                                }
                                if let Some(tr) = item {
                                    let prev_cover = s
                                        .now_playing
                                        .as_ref()
                                        .filter(|cur| cur.uri == tr.uri)
                                        .and_then(|cur| cur.cover_url.clone());
                                    s.now_playing = Some(SpotifyNowPlaying {
                                        uri: tr.uri,
                                        title: tr.title,
                                        artist: tr.artist,
                                        album: tr.album,
                                        duration_secs: tr.duration_secs,
                                        cover_url: tr.cover_url.or(prev_cover),
                                    });
                                }
                                apply_context_uri_update(s, context_uri);
                                if let Some(sh) = shuffle {
                                    s.shuffle = sh;
                                }
                                if let Some(ss) = smart_shuffle {
                                    if ss {
                                        s.smart_shuffle = true;
                                    } else if !keep_local_smart {
                                        s.smart_shuffle = false;
                                    }
                                }
                                if shuffle == Some(false) {
                                    s.smart_shuffle = false;
                                }
                                if let Some(rc) = repeat_context {
                                    s.repeat_context = rc;
                                }
                                if let Some(rt) = repeat_track {
                                    s.repeat_track = rt;
                                }
                                if let Some(act) = is_active {
                                    s.soloist_is_active = act;
                                    if act {
                                        s.active_device_name = Some("Astoria (Soloist)".to_string());
                                    }
                                }
                                if soloist.logged_in {
                                    s.soloist_logged_in = true;
                                    s.soloist_status = SoloistStatus::Ready;
                                    s.audio_key_blocked = false;
                                }
                                if ended_naturally {
                                    s.play_state = PlayState::Stopped;
                                    s.track_finished_seq = s.track_finished_seq.wrapping_add(1);
                                }
                            });
                        }
                        soloist::SoloistEvent::TrackChanged { item } => {
                            if let Some(tr) = item {
                                let uri_changed = snap
                                    .lock()
                                    .ok()
                                    .and_then(|s| s.now_playing.as_ref().map(|n| n.uri.clone()))
                                    .as_deref()
                                    != Some(tr.uri.as_str());
                                if uri_changed {
                                    soloist.stopped_at_zero = false;
                                }
                                soloist.last_dur_secs = tr.duration_secs;
                                soloist.last_pos_secs = 0.0;
                                if let Ok(mut p) = pos_tracker.lock() {
                                    let playing = p.playing;
                                    p.set(playing, 0.0);
                                }
                                mutate_snap(&snap, &update_tx, |s| {
                                    let prev_cover = s
                                        .now_playing
                                        .as_ref()
                                        .filter(|cur| cur.uri == tr.uri)
                                        .and_then(|cur| cur.cover_url.clone());
                                    s.position_secs = 0.0;
                                    s.now_playing = Some(SpotifyNowPlaying {
                                        uri: tr.uri,
                                        title: tr.title,
                                        artist: tr.artist,
                                        album: tr.album,
                                        duration_secs: tr.duration_secs,
                                        cover_url: tr.cover_url.or(prev_cover),
                                    });
                                });
                            }
                        }
                        soloist::SoloistEvent::ContextChanged { context_uri } => {
                            mutate_snap(&snap, &update_tx, |s| {
                                apply_context_uri_update(s, Some(context_uri));
                            });
                        }
                        soloist::SoloistEvent::PositionSync(pos) => {
                            if pos.is_advancing() {
                                soloist.stopped_at_zero = false;
                                soloist.manual_stop = false;
                                soloist.was_playing = true;
                                soloist.logged_in = true;
                                let secs = pos.interpolated_secs(true);
                                soloist.last_pos_secs = secs;
                                if let Ok(mut p) = pos_tracker.lock() {
                                    p.set(true, secs);
                                }
                                play_notify.notify_one();
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.play_state = PlayState::Playing;
                                    s.position_secs = secs;
                                    s.soloist_logged_in = true;
                                    s.soloist_status = SoloistStatus::Ready;
                                });
                            } else {
                                if soloist.stopped_at_zero {
                                    continue;
                                }
                                let secs = pos.interpolated_secs(false);
                                soloist.last_pos_secs = secs;
                                if let Ok(mut p) = pos_tracker.lock() {
                                    p.set(false, secs);
                                }
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.position_secs = secs;
                                });
                            }
                        }
                        soloist::SoloistEvent::VolumeChanged(v) => {
                            let clamped = v.min(100);
                            let changed = clamped != volume_pct;
                            volume_pct = clamped;
                            audio_bus.set_external_vis_volume(clamped as f32 / 100.0);
                            mutate_snap(&snap, &update_tx, |s| {
                                let first_report = s.volume_pct.is_none();
                                s.volume_pct = Some(clamped);
                                if changed || first_report {
                                    s.volume_seq = s.volume_seq.wrapping_add(1);
                                }
                            });
                        }
                        soloist::SoloistEvent::DeviceChanged { is_active } => {
                            soloist.is_active = is_active;
                            mutate_snap(&snap, &update_tx, |s| {
                                s.soloist_is_active = is_active;
                                if is_active {
                                    s.active_device_name = Some("Astoria (Soloist)".to_string());
                                }
                            });
                        }
                        soloist::SoloistEvent::OptionsChanged {
                            shuffle,
                            smart_shuffle,
                            repeat_context,
                            repeat_track,
                        } => {
                            if !shuffle || smart_shuffle == Some(true) {
                                soloist.local_smart_shuffle = false;
                            }
                            let keep_local_smart = soloist.local_smart_shuffle;
                            mutate_snap(&snap, &update_tx, |s| {
                                s.shuffle = shuffle;
                                if !shuffle {
                                    s.smart_shuffle = false;
                                } else if let Some(ss) = smart_shuffle {
                                    if ss {
                                        s.smart_shuffle = true;
                                    } else if !keep_local_smart {
                                        s.smart_shuffle = false;
                                    }
                                }
                                s.repeat_context = repeat_context;
                                s.repeat_track = repeat_track;
                            });
                        }
                        soloist::SoloistEvent::QueueChanged { previous, upcoming } => {
                            let prev_tracks: Vec<Track> = previous
                                .iter()
                                .map(soloist::SoloistQueueEntry::to_track)
                                .collect();
                            let mut up_tracks = Vec::with_capacity(upcoming.len());
                            let mut up_sources = Vec::with_capacity(upcoming.len());
                            for entry in &upcoming {
                                up_tracks.push(entry.to_track());
                                up_sources.push(entry.source.clone());
                            }
                            mutate_snap(&snap, &update_tx, |s| {
                                s.queue_previous = prev_tracks;
                                s.queue_upcoming = up_tracks;
                                s.queue_upcoming_sources = up_sources;
                                s.queue_rev = s.queue_rev.wrapping_add(1);
                            });
                        }
                        soloist::SoloistEvent::Error(msg) => {
                            let low = msg.to_ascii_lowercase();
                            let benign_unpaired = !soloist.logged_in
                                && (low.contains("not logged in") || low.contains("no active"));
                            if !benign_unpaired {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.busy_message = Some(format!("Soloist: {msg}"));
                                });
                            }
                        }
                        soloist::SoloistEvent::CommandResult(_)
                        | soloist::SoloistEvent::Unknown(_) => {}
                    },
                    soloist::SoloistDriverMsg::Disconnected(reason) => {
                        let mut exit_code: Option<i32> = None;
                        if let Some(mut old) = soloist.running.take() {
                            if let Ok(code) = tokio::time::timeout(
                                Duration::from_millis(250),
                                old.wait_exit(),
                            )
                            .await
                            {
                                exit_code = code;
                            }
                            old.shutdown().await;
                        }
                        soloist.owns_playback.store(false, Ordering::Release);
                        soloist.ev_rx = None;
                        soloist.logged_in = false;
                        soloist.is_active = false;
                        soloist.was_playing = false;
                        soloist.stopped_at_zero = false;
                        soloist.last_pos_secs = 0.0;
                        soloist.last_dur_secs = 0.0;
                        soloist.local_smart_shuffle = false;
                        if let Ok(mut p) = pos_tracker.lock() {
                            p.set(false, 0.0);
                        }
                        let (_, kbps) = quality_to_bitrate(active_tier);
                        mutate_snap(&snap, &update_tx, |s| {
                            s.play_state = PlayState::Stopped;
                            s.codec = "VORBIS".to_string();
                            s.bitrate_kbps = kbps;
                            s.soloist_logged_in = false;
                            s.soloist_is_active = false;
                            s.soloist_pid = None;
                            s.context_uri = None;
                            s.is_dj_active = false;
                            clear_snapshot_queue(s);
                            if exit_code == Some(soloist::SOLOIST_EXIT_BUILD_EXPIRED) {
                                s.soloist_status = SoloistStatus::BuildExpired;
                                s.busy_message = Some(
                                    "Spotify Soloist 90-day build expired. Click DOWNLOAD in SP -> ENG."
                                        .to_string(),
                                );
                            } else {
                                s.soloist_status = SoloistStatus::Error(reason.clone());
                                s.busy_message = Some(reason);
                            }
                        });
                    }
                    soloist::SoloistDriverMsg::ProcessExited(code) => {
                        if let Some(old) = soloist.running.take() {
                            old.shutdown().await;
                        }
                        soloist.owns_playback.store(false, Ordering::Release);
                        soloist.ev_rx = None;
                        soloist.logged_in = false;
                        soloist.is_active = false;
                        soloist.was_playing = false;
                        soloist.stopped_at_zero = false;
                        soloist.last_pos_secs = 0.0;
                        soloist.last_dur_secs = 0.0;
                        soloist.local_smart_shuffle = false;
                        if let Ok(mut p) = pos_tracker.lock() {
                            p.set(false, 0.0);
                        }
                        let (_, kbps) = quality_to_bitrate(active_tier);
                        mutate_snap(&snap, &update_tx, |s| {
                            s.play_state = PlayState::Stopped;
                            s.codec = "VORBIS".to_string();
                            s.bitrate_kbps = kbps;
                            s.soloist_logged_in = false;
                            s.soloist_is_active = false;
                            s.soloist_pid = None;
                            s.context_uri = None;
                            s.is_dj_active = false;
                            clear_snapshot_queue(s);
                            if code == Some(soloist::SOLOIST_EXIT_BUILD_EXPIRED) {
                                s.soloist_status = SoloistStatus::BuildExpired;
                                s.busy_message = Some(
                                    "Spotify Soloist 90-day build expired. Click DOWNLOAD in SP -> ENG."
                                        .to_string(),
                                );
                            } else {
                                let msg = format!(
                                    "Soloist process exited (code {}).",
                                    code.map(|c| c.to_string()).unwrap_or_else(|| "?".to_string())
                                );
                                s.soloist_status = SoloistStatus::Error(msg.clone());
                                s.busy_message = Some(msg);
                            }
                        });
                    }
                }
            }

            Some((attempt_id, oauth_res)) = oauth_done_rx.recv() => {
                if active_oauth_id != Some(attempt_id) {
                    continue;
                }
                active_oauth_id = None;
                *active_oauth_cancel = None;

                match oauth_res {
                    Ok(token) => {
                        mutate_snap(&snap, &update_tx, |s| {
                            s.auth = SpotifyAuthState::Connecting;
                            s.busy_message = Some("Connecting Spotify session...".to_string());
                        });
                        let creds = Credentials::with_access_token(&token.access_token);
                        let (br, kbps) = quality_to_bitrate(active_tier);
                        let soloist_owns_connect = soloist.running.is_some()
                            || soloist.active_spawn_id.is_some()
                            || soloist.downloading
                            || {
                                let cfg = soloist::inspect_config();
                                cfg.binary_path.is_some() && cfg.has_api_key
                            };
                        if !soloist_owns_connect {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.codec = "VORBIS".to_string();
                                s.bitrate_kbps = kbps;
                            });
                        }
                        match establish_session(
                            creds,
                            br,
                            normalize_enabled,
                            !soloist_owns_connect,
                            audio_bus.clone(),
                            Arc::clone(&snap),
                            update_tx.clone(),
                            Arc::clone(&pos_tracker),
                            Arc::clone(&play_notify),
                            Arc::clone(&soloist.owns_playback),
                        )
                        .await
                        {
                            Ok(l) => {
                                let sess = l.session.clone();
                                let local_id = l.local_device_id.clone();
                                *live = Some(l);
                                spawn_initial_library_refresh(
                                    sess,
                                    local_id,
                                    Arc::clone(&meta_cache),
                                    Arc::clone(&snap),
                                    update_tx.clone(),
                                    Arc::clone(&liked_gen),
                                );
                                if soloist_owns_connect
                                    && soloist.running.is_none()
                                    && soloist.active_spawn_id.is_none()
                                    && !soloist.downloading
                                {
                                    soloist
                                        .launch_spawn(
                                            active_tier,
                                            normalize_enabled,
                                            volume_pct,
                                            &snap,
                                            &update_tx,
                                            false,
                                            true,
                                        )
                                        .await;
                                }
                            }
                            Err(e) => {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.auth = SpotifyAuthState::Error(e.clone());
                                    s.busy_message = Some(e);
                                });
                            }
                        }
                    }
                    Err(OAuthError::Cancelled) => {
                        mutate_snap(&snap, &update_tx, |s| {
                            s.auth = SpotifyAuthState::SignedOut;
                            s.busy_message = Some("Spotify sign-in cancelled.".to_string());
                        });
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        mutate_snap(&snap, &update_tx, |s| {
                            s.auth = SpotifyAuthState::Error(msg.clone());
                            s.busy_message = Some(msg);
                        });
                    }
                }
            }

            maybe_cmd = rx.recv() => {
                let Some(cmd) = maybe_cmd else { break };
                match cmd {
                    SpotifyCmd::Shutdown => {
                        break;
                    }
                    SpotifyCmd::ShutdownKeepSoloist => {
                        keep_soloist_on_shutdown.store(true, Ordering::Release);
                        break;
                    }
                    SpotifyCmd::TryAutoSignIn => {
                        if live.is_some() || active_oauth_id.is_some() {
                            continue;
                        }
                        let dir = cache_dir();
                        if let Ok(cache) = Cache::new(Some(dir), None, None, None) {
                            if let Some(creds) = cache.credentials() {
                                let (br, kbps) = quality_to_bitrate(active_tier);
                                let soloist_owns_connect = soloist.running.is_some()
                                    || soloist.active_spawn_id.is_some()
                                    || soloist.downloading
                                    || {
                                        let cfg = soloist::inspect_config();
                                        cfg.binary_path.is_some() && cfg.has_api_key
                                    };
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.auth = SpotifyAuthState::Connecting;
                                    if !soloist_owns_connect {
                                        s.codec = "VORBIS".to_string();
                                        s.bitrate_kbps = kbps;
                                    }
                                    s.busy_message = Some("Reconnecting to Spotify...".to_string());
                                });
                                match establish_session(
                                    creds,
                                    br,
                                    normalize_enabled,
                                    !soloist_owns_connect,
                                    audio_bus.clone(),
                                    Arc::clone(&snap),
                                    update_tx.clone(),
                                    Arc::clone(&pos_tracker),
                                    Arc::clone(&play_notify),
                                    Arc::clone(&soloist.owns_playback),
                                )
                                .await
                                {
                                    Ok(l) => {
                                        let sess = l.session.clone();
                                        let local_id = l.local_device_id.clone();
                                        *live = Some(l);
                                        spawn_initial_library_refresh(
                                            sess,
                                            local_id,
                                            Arc::clone(&meta_cache),
                                            Arc::clone(&snap),
                                            update_tx.clone(),
                                            Arc::clone(&liked_gen),
                                        );
                                        if soloist_owns_connect
                                            && soloist.running.is_none()
                                            && soloist.active_spawn_id.is_none()
                                            && !soloist.downloading
                                        {
                                            soloist
                                                .launch_spawn(
                                                    active_tier,
                                                    normalize_enabled,
                                                    volume_pct,
                                                    &snap,
                                                    &update_tx,
                                                    false,
                                                    true,
                                                )
                                                .await;
                                        }
                                    }
                                    Err(e) => {
                                        mutate_snap(&snap, &update_tx, |s| {
                                            s.auth = SpotifyAuthState::SignedOut;
                                            s.busy_message = Some(format!(
                                                "Cached login expired ({e}) - click Sign In."
                                            ));
                                        });
                                    }
                                }
                            }
                        }
                    }
                    SpotifyCmd::SignInOAuth { timeout } => {
                        if let Some(prev_cancel) = active_oauth_cancel.take() {
                            prev_cancel.store(true, Ordering::Relaxed);
                            tokio::time::sleep(Duration::from_millis(80)).await;
                        }
                        if let Some(old) = live.take() {
                            old.shutdown().await;
                        }
                        oauth_cancel.store(false, Ordering::Relaxed);

                        oauth_attempt_id = oauth_attempt_id.wrapping_add(1);
                        let attempt_id = oauth_attempt_id;
                        active_oauth_id = Some(attempt_id);

                        let attempt_cancel = Arc::new(AtomicBool::new(false));
                        *active_oauth_cancel = Some(Arc::clone(&attempt_cancel));

                        mutate_snap(&snap, &update_tx, |s| {
                            s.auth = SpotifyAuthState::WaitingForBrowser;
                            s.busy_message = Some(
                                "Complete Spotify login in your browser (or click Cancel)...".to_string(),
                            );
                        });

                        let client_id = SessionConfig::default().client_id;
                        let done_tx = oauth_done_tx.clone();
                        let shared_cancel = Arc::clone(&oauth_cancel);
                        let task_cancel = Arc::clone(&attempt_cancel);

                        tokio::spawn(async move {
                            let bridge_cancel = Arc::clone(&task_cancel);
                            let bridge_shared = Arc::clone(&shared_cancel);
                            let bridge = tokio::spawn(async move {
                                while !bridge_cancel.load(Ordering::Relaxed) {
                                    if bridge_shared.load(Ordering::Relaxed) {
                                        bridge_cancel.store(true, Ordering::Relaxed);
                                        break;
                                    }
                                    tokio::time::sleep(Duration::from_millis(40)).await;
                                }
                            });

                            let res = oauth::run_pkce_sign_in(
                                client_id,
                                OAUTH_SCOPES,
                                timeout,
                                Arc::clone(&task_cancel),
                            )
                            .await;
                            task_cancel.store(true, Ordering::Relaxed);
                            bridge.abort();
                            let _ = done_tx.send((attempt_id, res));
                        });
                    }
                    SpotifyCmd::CancelSignIn => {
                        oauth_cancel.store(true, Ordering::Relaxed);
                        if let Some(c) = active_oauth_cancel.take() {
                            c.store(true, Ordering::Relaxed);
                        }
                        active_oauth_id = None;
                        mutate_snap(&snap, &update_tx, |s| {
                            if matches!(s.auth, SpotifyAuthState::WaitingForBrowser) {
                                s.auth = SpotifyAuthState::SignedOut;
                                s.busy_message = Some("Spotify sign-in cancelled.".to_string());
                            }
                        });
                    }
                    SpotifyCmd::SignOut => {
                        oauth_cancel.store(true, Ordering::Relaxed);
                        if let Some(c) = active_oauth_cancel.take() {
                            c.store(true, Ordering::Relaxed);
                        }
                        active_oauth_id = None;
                        soloist.manual_stop = true;
                        soloist.stop_and_cancel().await;
                        if let Some(old) = live.take() {
                            old.shutdown().await;
                        }
                        let _ = std::fs::remove_dir_all(cache_dir());
                        if let Ok(mut c) = meta_cache.lock() {
                            c.clear();
                        }
                        liked_gen.fetch_add(1, Ordering::AcqRel);
                        playlist_gen.fetch_add(1, Ordering::AcqRel);
                        search_gen.fetch_add(1, Ordering::AcqRel);
                        radio_gen.fetch_add(1, Ordering::AcqRel);
                        if let Ok(mut p) = pos_tracker.lock() {
                            p.set(false, 0.0);
                        }
                        let cfg = soloist::inspect_config();
                        let stopped_status = if cfg.binary_path.is_some() && cfg.has_api_key {
                            SoloistStatus::Stopped
                        } else {
                            SoloistStatus::NotConfigured
                        };
                        mutate_snap(&snap, &update_tx, |s| {
                            *s = SpotifySnapshot::default();
                            s.soloist_status = stopped_status;
                            s.soloist_binary_installed = cfg.binary_path.is_some();
                            s.soloist_has_api_key = cfg.has_api_key;
                            s.soloist_supported_platform = cfg.supported_platform;
                            s.busy_message = Some("Signed out of Spotify.".to_string());
                        });
                    }
                    SpotifyCmd::PlayUri(uri) => {
                        if let Some(ext_id) = live.as_ref().and_then(|l| l.active_external_device()) {
                            if let Some(l) = live.as_ref() {
                                let cmd = build_connect_track_list_play_cmd(
                                    &uri,
                                    std::slice::from_ref(&uri),
                                    &uri,
                                );
                                match l.send_connect_command(&ext_id, cmd).await {
                                    Ok(()) => {
                                        let is_track = uri.starts_with("spotify:track:");
                                        let is_dj = uri == SPOTIFY_DJ_URI;
                                        mutate_snap(&snap, &update_tx, |s| {
                                            s.context_uri = if is_track { None } else { Some(uri) };
                                            s.is_dj_active = is_dj;
                                            s.busy_message = None;
                                        });
                                    }
                                    Err(e) => {
                                        mutate_snap(&snap, &update_tx, |s| {
                                            s.busy_message = Some(format!("Remote play failed: {e}"));
                                        });
                                    }
                                }
                            }
                            continue;
                        }
                        if soloist.downloading {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Downloading Spotify Soloist...".to_string());
                            });
                            continue;
                        }
                        if soloist.active_spawn_id.is_some() {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Spotify Soloist is starting...".to_string());
                            });
                            continue;
                        }
                        if let Some(ref sol) = soloist.running {
                            if soloist.logged_in {
                                soloist.manual_stop = true;
                                soloist.stopped_at_zero = false;
                                if !soloist.is_active {
                                    sol.send(soloist::SoloistWsCmd::Activate);
                                }
                                let is_track = uri.starts_with("spotify:track:");
                                let is_dj = uri == SPOTIFY_DJ_URI;
                                sol.send(soloist::SoloistWsCmd::Play { uri: Some(uri.clone()) });
                                if !is_track {
                                    sol.send(soloist::SoloistWsCmd::GetQueue);
                                }
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.context_uri = if is_track { None } else { Some(uri) };
                                    s.is_dj_active = is_dj;
                                    s.audio_key_blocked = false;
                                    s.busy_message = None;
                                });
                            } else {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.busy_message = Some(
                                        "Pair \"Astoria\" once in the Spotify app (Devices -> Astoria) to unlock Soloist playback."
                                            .to_string(),
                                    );
                                });
                            }
                            continue;
                        }
                        let Some(l) = live.as_mut() else { continue };
                        match SpotifyUri::from_uri(&uri) {
                            Ok(track_uri) => {
                                if !l.legacy_audio_key_verified {
                                    let (br, _) = quality_to_bitrate(active_tier);
                                    match check_legacy_audio_key(&l.session, &track_uri, br).await {
                                        LegacyKeyCheck::Verified => {
                                            l.legacy_audio_key_verified = true;
                                            mutate_snap(&snap, &update_tx, |s| {
                                                s.audio_key_blocked = false;
                                            });
                                        }
                                        LegacyKeyCheck::Blocked(msg) => {
                                            mutate_snap(&snap, &update_tx, |s| {
                                                s.audio_key_blocked = true;
                                                s.play_state = PlayState::Stopped;
                                                s.busy_message = Some(msg);
                                            });
                                            continue;
                                        }
                                        LegacyKeyCheck::Inconclusive => {}
                                    }
                                }
                                l.last_loaded_uri = Some(uri);
                                l.stopped_at_zero = false;
                                l.ensure_player().load(track_uri, true, 0);
                            }
                            Err(e) => {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.busy_message = Some(format!("Invalid Spotify URI: {e}"));
                                });
                            }
                        }
                    }
                    SpotifyCmd::PlayContextUri(context_uri) => {
                        let trimmed = context_uri.trim().to_string();
                        if trimmed.is_empty() || !trimmed.starts_with("spotify:") {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Invalid Spotify context URI.".to_string());
                            });
                            continue;
                        }
                        let is_dj = trimmed == SPOTIFY_DJ_URI;
                        if let Some(ext_id) = live.as_ref().and_then(|l| l.active_external_device()) {
                            if let Some(l) = live.as_ref() {
                                let cmd = build_connect_context_play_cmd(&trimmed);
                                match l.send_connect_command(&ext_id, cmd).await {
                                    Ok(()) => {
                                        mutate_snap(&snap, &update_tx, |s| {
                                            s.context_uri = Some(trimmed);
                                            s.is_dj_active = is_dj;
                                            s.busy_message = None;
                                        });
                                    }
                                    Err(e) => {
                                        mutate_snap(&snap, &update_tx, |s| {
                                            s.busy_message =
                                                Some(format!("Remote context play failed: {e}"));
                                        });
                                    }
                                }
                            }
                            continue;
                        }
                        if soloist.downloading {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Downloading Spotify Soloist...".to_string());
                            });
                            continue;
                        }
                        if soloist.active_spawn_id.is_some() {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Spotify Soloist is starting...".to_string());
                            });
                            continue;
                        }
                        if let Some(ref sol) = soloist.running {
                            if soloist.logged_in {
                                soloist.manual_stop = true;
                                soloist.stopped_at_zero = false;
                                if !soloist.is_active {
                                    sol.send(soloist::SoloistWsCmd::Activate);
                                }
                                sol.send(soloist::SoloistWsCmd::Play {
                                    uri: Some(trimmed.clone()),
                                });
                                sol.send(soloist::SoloistWsCmd::GetQueue);
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.context_uri = Some(trimmed);
                                    s.is_dj_active = is_dj;
                                    s.audio_key_blocked = false;
                                    s.busy_message = None;
                                });
                            } else {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.busy_message = Some(
                                        "Pair \"Astoria\" once in the Spotify app (Devices -> Astoria) to unlock Soloist playback."
                                            .to_string(),
                                    );
                                });
                            }
                            continue;
                        }
                        mutate_snap(&snap, &update_tx, |s| {
                            s.busy_message = Some(if is_dj {
                                "Spotify AI DJ requires Official Soloist (set up in Preferences) or a Connect device."
                                    .to_string()
                            } else {
                                "Native context playback requires Official Soloist (set up in Preferences) or a Connect device."
                                    .to_string()
                            });
                        });
                    }
                    SpotifyCmd::PlayTrackInContext {
                        context_uri,
                        track_uri,
                    } => {
                        let ctx_trimmed = context_uri.trim().to_string();
                        let trk_trimmed = track_uri.trim().to_string();
                        if ctx_trimmed.is_empty() || trk_trimmed.is_empty() {
                            continue;
                        }
                        if soloist.downloading {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Downloading Spotify Soloist...".to_string());
                            });
                            continue;
                        }
                        if soloist.active_spawn_id.is_some() {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Spotify Soloist is starting...".to_string());
                            });
                            continue;
                        }
                        let using_soloist = soloist.running.is_some() && soloist.logged_in;
                        if using_soloist {
                            if let Some(ref sol) = soloist.running {
                                soloist.manual_stop = true;
                                soloist.stopped_at_zero = false;
                                if !soloist.is_active {
                                    sol.send(soloist::SoloistWsCmd::Activate);
                                }
                            }
                        }
                        let pick_target = |snap: &Arc<Mutex<SpotifySnapshot>>| {
                            snap.lock().ok().and_then(|s| {
                                if using_soloist {
                                    s.devices
                                        .iter()
                                        .find(|d| d.name.eq_ignore_ascii_case("Astoria"))
                                        .map(|d| d.id.clone())
                                        .or_else(|| s.active_device_id.clone())
                                        .or_else(|| {
                                            s.devices
                                                .iter()
                                                .find(|d| d.is_active)
                                                .map(|d| d.id.clone())
                                        })
                                } else {
                                    s.active_device_id.clone().or_else(|| {
                                        s.devices
                                            .iter()
                                            .find(|d| d.is_active)
                                            .or_else(|| {
                                                s.devices.iter().find(|d| {
                                                    d.name.eq_ignore_ascii_case("Astoria")
                                                })
                                            })
                                            .map(|d| d.id.clone())
                                    })
                                }
                            })
                        };
                        let needs_soloist_discovery = using_soloist
                            && snap
                                .lock()
                                .map(|s| {
                                    !s.devices
                                        .iter()
                                        .any(|d| d.name.eq_ignore_ascii_case("Astoria"))
                                })
                                .unwrap_or(true);
                        let mut target_connect_id = live
                            .as_ref()
                            .and_then(|l| l.active_external_device())
                            .or_else(|| {
                                if needs_soloist_discovery {
                                    None
                                } else {
                                    pick_target(&snap)
                                }
                            });
                        if target_connect_id.is_none() {
                            if let Some(l) = live.as_ref() {
                                refresh_devices_into(
                                    l.session.clone(),
                                    Arc::clone(&snap),
                                    update_tx.clone(),
                                )
                                .await;
                                target_connect_id = pick_target(&snap);
                            }
                        }
                        let mut sent_context = false;
                        if let (Some(l), Some(dev_id)) =
                            (live.as_ref(), target_connect_id.as_deref())
                        {
                            let cmd = build_connect_context_play_track_cmd(
                                &ctx_trimmed,
                                &trk_trimmed,
                            );
                            if l.send_connect_command(dev_id, cmd).await.is_ok() {
                                sent_context = true;
                            }
                        }
                        if sent_context {
                            if let Some(ref sol) = soloist.running {
                                if soloist.logged_in {
                                    sol.send(soloist::SoloistWsCmd::GetQueue);
                                }
                            }
                            mutate_snap(&snap, &update_tx, |s| {
                                s.context_uri = Some(ctx_trimmed);
                                s.is_dj_active = false;
                                s.audio_key_blocked = false;
                                s.busy_message = None;
                            });
                            continue;
                        }
                        // Fallback if Connect target was unavailable: start track directly.
                        if let Some(ref sol) = soloist.running {
                            if soloist.logged_in {
                                sol.send(soloist::SoloistWsCmd::Play {
                                    uri: Some(trk_trimmed),
                                });
                                sol.send(soloist::SoloistWsCmd::GetQueue);
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.context_uri = Some(ctx_trimmed);
                                    s.is_dj_active = false;
                                    s.busy_message = None;
                                });
                                continue;
                            }
                        }
                        if let Some(l) = live.as_mut() {
                            if let Ok(sp_uri) = SpotifyUri::from_uri(&trk_trimmed) {
                                l.last_loaded_uri = Some(trk_trimmed);
                                l.stopped_at_zero = false;
                                l.ensure_player().load(sp_uri, true, 0);
                            }
                        }
                    }
                    SpotifyCmd::PlayTrackList {
                        context_uri,
                        track_uris,
                        start_uri,
                    } => {
                        if track_uris.is_empty() {
                            continue;
                        }
                        let using_soloist = soloist.running.is_some() && soloist.logged_in;
                        if using_soloist {
                            if let Some(ref sol) = soloist.running {
                                soloist.manual_stop = true;
                                soloist.stopped_at_zero = false;
                                if !soloist.is_active {
                                    sol.send(soloist::SoloistWsCmd::Activate);
                                }
                            }
                        }
                        let pick_target = |snap: &Arc<Mutex<SpotifySnapshot>>| {
                            snap.lock().ok().and_then(|s| {
                                if using_soloist {
                                    s.devices
                                        .iter()
                                        .find(|d| d.name.eq_ignore_ascii_case("Astoria"))
                                        .map(|d| d.id.clone())
                                        .or_else(|| s.active_device_id.clone())
                                        .or_else(|| {
                                            s.devices
                                                .iter()
                                                .find(|d| d.is_active)
                                                .map(|d| d.id.clone())
                                        })
                                } else {
                                    s.active_device_id.clone().or_else(|| {
                                        s.devices
                                            .iter()
                                            .find(|d| d.is_active)
                                            .or_else(|| {
                                                s.devices.iter().find(|d| {
                                                    d.name.eq_ignore_ascii_case("Astoria")
                                                })
                                            })
                                            .map(|d| d.id.clone())
                                    })
                                }
                            })
                        };
                        let needs_soloist_discovery = using_soloist
                            && snap
                                .lock()
                                .map(|s| {
                                    !s.devices
                                        .iter()
                                        .any(|d| d.name.eq_ignore_ascii_case("Astoria"))
                                })
                                .unwrap_or(true);
                        let mut target_connect_id = live
                            .as_ref()
                            .and_then(|l| l.active_external_device())
                            .or_else(|| {
                                if needs_soloist_discovery {
                                    None
                                } else {
                                    pick_target(&snap)
                                }
                            });
                        if target_connect_id.is_none() {
                            if let Some(l) = live.as_ref() {
                                refresh_devices_into(
                                    l.session.clone(),
                                    Arc::clone(&snap),
                                    update_tx.clone(),
                                )
                                .await;
                                target_connect_id = pick_target(&snap);
                            }
                        }
                        let mut sent = false;
                        if let (Some(l), Some(dev_id)) =
                            (live.as_ref(), target_connect_id.as_deref())
                        {
                            let cmd = build_connect_track_list_play_cmd(
                                &context_uri,
                                &track_uris,
                                &start_uri,
                            );
                            if l.send_connect_command(dev_id, cmd).await.is_ok() {
                                sent = true;
                            }
                        }
                        if sent {
                            if let Some(ref sol) = soloist.running {
                                if soloist.logged_in {
                                    sol.send(soloist::SoloistWsCmd::GetQueue);
                                }
                            }
                            mutate_snap(&snap, &update_tx, |s| {
                                s.context_uri = Some(context_uri);
                                s.is_dj_active = false;
                                s.busy_message = None;
                            });
                            continue;
                        }
                        if let Some(ref sol) = soloist.running {
                            if soloist.logged_in {
                                sol.send(soloist::SoloistWsCmd::Play {
                                    uri: Some(start_uri),
                                });
                                sol.send(soloist::SoloistWsCmd::GetQueue);
                                continue;
                            }
                        }
                        if let Some(l) = live.as_mut() {
                            if let Ok(sp_uri) = SpotifyUri::from_uri(&start_uri) {
                                l.last_loaded_uri = Some(start_uri);
                                l.stopped_at_zero = false;
                                l.ensure_player().load(sp_uri, true, 0);
                            }
                        }
                    }
                    SpotifyCmd::StartDj => {
                        if let Some(ext_id) = live.as_ref().and_then(|l| l.active_external_device()) {
                            if let Some(l) = live.as_ref() {
                                let cmd = build_connect_context_play_cmd(SPOTIFY_DJ_URI);
                                match l.send_connect_command(&ext_id, cmd).await {
                                    Ok(()) => {
                                        mutate_snap(&snap, &update_tx, |s| {
                                            s.context_uri = Some(SPOTIFY_DJ_URI.to_string());
                                            s.is_dj_active = true;
                                            s.busy_message = None;
                                        });
                                    }
                                    Err(e) => {
                                        mutate_snap(&snap, &update_tx, |s| {
                                            s.busy_message =
                                                Some(format!("Start Spotify AI DJ failed: {e}"));
                                        });
                                    }
                                }
                            }
                            continue;
                        }
                        if soloist.downloading {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Downloading Spotify Soloist...".to_string());
                            });
                            continue;
                        }
                        if soloist.active_spawn_id.is_some() {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Spotify Soloist is starting...".to_string());
                            });
                            continue;
                        }
                        if let Some(ref sol) = soloist.running {
                            if soloist.logged_in {
                                soloist.manual_stop = true;
                                soloist.stopped_at_zero = false;
                                if !soloist.is_active {
                                    sol.send(soloist::SoloistWsCmd::Activate);
                                }
                                sol.send(soloist::SoloistWsCmd::Play {
                                    uri: Some(SPOTIFY_DJ_URI.to_string()),
                                });
                                sol.send(soloist::SoloistWsCmd::GetQueue);
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.context_uri = Some(SPOTIFY_DJ_URI.to_string());
                                    s.is_dj_active = true;
                                    s.audio_key_blocked = false;
                                    s.busy_message = None;
                                });
                            } else {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.busy_message = Some(
                                        "Pair \"Astoria\" once in the Spotify app (Devices -> Astoria) to unlock Spotify AI DJ."
                                            .to_string(),
                                    );
                                });
                            }
                            continue;
                        }
                        mutate_snap(&snap, &update_tx, |s| {
                            s.busy_message = Some(
                                "Spotify AI DJ requires Official Soloist (set up in SP -> ENG) or a Connect device."
                                    .to_string(),
                            );
                        });
                    }
                    SpotifyCmd::DjSwitchVibe => {
                        let dj_active = snap.lock().map(|s| s.is_dj_active).unwrap_or(false);
                        // Resolve target Connect device: external device if active, otherwise Soloist's
                        // own Connect device ID so Spotify receives a true vibe-switch signal instead of
                        // restarting DJ X from track 0 ("hey welcome back").
                        let mut target_connect_id = live
                            .as_ref()
                            .and_then(|l| l.active_external_device())
                            .or_else(|| {
                                snap.lock().ok().and_then(|s| {
                                    s.active_device_id.clone().or_else(|| {
                                        s.devices
                                            .iter()
                                            .find(|d| d.is_active)
                                            .or_else(|| {
                                                s.devices.iter().find(|d| {
                                                    d.name.eq_ignore_ascii_case("Astoria")
                                                })
                                            })
                                            .map(|d| d.id.clone())
                                    })
                                })
                            });
                        if dj_active {
                            // Refresh live Connect cluster state so we use the exact official
                            // `player_state.signals` identifier advertised by Spotify's DJ session.
                            if let Some(l) = live.as_ref() {
                                refresh_devices_into(
                                    l.session.clone(),
                                    Arc::clone(&snap),
                                    update_tx.clone(),
                                )
                                .await;
                                if target_connect_id.is_none() {
                                    target_connect_id = snap.lock().ok().and_then(|s| {
                                        s.active_device_id.clone().or_else(|| {
                                            s.devices
                                                .iter()
                                                .find(|d| d.is_active)
                                                .or_else(|| {
                                                    s.devices.iter().find(|d| {
                                                        d.name.eq_ignore_ascii_case("Astoria")
                                                    })
                                                })
                                                .map(|d| d.id.clone())
                                        })
                                    });
                                }
                            }
                            let advertised_signals = snap
                                .lock()
                                .map(|s| s.active_signals.clone())
                                .unwrap_or_default();
                            let signal_candidates =
                                order_dj_signal_candidates(&advertised_signals);
                            let mut signal_ok = false;
                            if let (Some(l), Some(dev_id)) =
                                (live.as_ref(), target_connect_id.as_deref())
                            {
                                for sig in &signal_candidates {
                                    let signal_cmd = serde_json::json!({
                                        "endpoint": "signal",
                                        "signal_id": sig
                                    });
                                    if l.send_connect_command(dev_id, signal_cmd).await.is_ok() {
                                        signal_ok = true;
                                        break;
                                    }
                                }
                            }
                            if signal_ok {
                                if let Some(ref sol) = soloist.running {
                                    if soloist.logged_in {
                                        sol.send(soloist::SoloistWsCmd::GetQueue);
                                    }
                                }
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.context_uri = Some(SPOTIFY_DJ_URI.to_string());
                                    s.is_dj_active = true;
                                    s.busy_message = None;
                                });
                                continue;
                            }
                            // Never re-play SPOTIFY_DJ_URI from 0 when DJ is already active
                            // (that restarts the intro greeting); skip forward cleanly instead.
                            if let Some(ref sol) = soloist.running {
                                if soloist.logged_in {
                                    sol.send(soloist::SoloistWsCmd::SkipNext);
                                    sol.send(soloist::SoloistWsCmd::GetQueue);
                                    mutate_snap(&snap, &update_tx, |s| {
                                        s.busy_message = None;
                                    });
                                    continue;
                                }
                            } else if let (Some(l), Some(dev_id)) =
                                (live.as_ref(), target_connect_id.as_deref())
                            {
                                let _ = l
                                    .send_connect_command(
                                        dev_id,
                                        serde_json::json!({ "endpoint": "skip_next" }),
                                    )
                                    .await;
                                continue;
                            }
                        }

                        // DJ not yet active: start DJ X normally.
                        if let Some(ext_id) = live.as_ref().and_then(|l| l.active_external_device()) {
                            if let Some(l) = live.as_ref() {
                                match l
                                    .send_connect_command(
                                        &ext_id,
                                        build_connect_context_play_cmd(SPOTIFY_DJ_URI),
                                    )
                                    .await
                                {
                                    Ok(()) => {
                                        mutate_snap(&snap, &update_tx, |s| {
                                            s.context_uri = Some(SPOTIFY_DJ_URI.to_string());
                                            s.is_dj_active = true;
                                            s.busy_message = None;
                                        });
                                    }
                                    Err(e) => {
                                        mutate_snap(&snap, &update_tx, |s| {
                                            s.busy_message =
                                                Some(format!("Start Spotify AI DJ failed: {e}"));
                                        });
                                    }
                                }
                            }
                            continue;
                        }
                        if soloist.downloading {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Downloading Spotify Soloist...".to_string());
                            });
                            continue;
                        }
                        if soloist.active_spawn_id.is_some() {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Spotify Soloist is starting...".to_string());
                            });
                            continue;
                        }
                        if let Some(ref sol) = soloist.running {
                            if soloist.logged_in {
                                soloist.manual_stop = true;
                                soloist.stopped_at_zero = false;
                                if !soloist.is_active {
                                    sol.send(soloist::SoloistWsCmd::Activate);
                                }
                                sol.send(soloist::SoloistWsCmd::Play {
                                    uri: Some(SPOTIFY_DJ_URI.to_string()),
                                });
                                sol.send(soloist::SoloistWsCmd::GetQueue);
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.context_uri = Some(SPOTIFY_DJ_URI.to_string());
                                    s.is_dj_active = true;
                                    s.audio_key_blocked = false;
                                    s.busy_message = None;
                                });
                            } else {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.busy_message = Some(
                                        "Pair \"Astoria\" once in the Spotify app (Devices -> Astoria) to unlock Spotify AI DJ."
                                            .to_string(),
                                    );
                                });
                            }
                            continue;
                        }
                        mutate_snap(&snap, &update_tx, |s| {
                            s.busy_message = Some(
                                "Spotify AI DJ requires Official Soloist (set up in Preferences) or a Connect device."
                                    .to_string(),
                            );
                        });
                    }
                    SpotifyCmd::Play => {
                        if let Some(ext_id) = live.as_ref().and_then(|l| l.active_external_device()) {
                            if let Some(l) = live.as_ref() {
                                let _ = l
                                    .send_connect_command(&ext_id, serde_json::json!({ "endpoint": "resume" }))
                                    .await;
                            }
                        } else if let Some(ref sol) = soloist.running {
                            if soloist.logged_in {
                                let was_stopped = soloist.stopped_at_zero;
                                soloist.manual_stop = false;
                                soloist.stopped_at_zero = false;
                                if !soloist.is_active {
                                    sol.send(soloist::SoloistWsCmd::Activate);
                                }
                                if was_stopped {
                                    sol.send(soloist::SoloistWsCmd::SeekMs(0));
                                }
                                sol.send(soloist::SoloistWsCmd::Play { uri: None });
                            }
                        } else if let Some(l) = live.as_mut() {
                            if l.stopped_at_zero {
                                l.stopped_at_zero = false;
                                let reload_uri = l.last_loaded_uri.clone().or_else(|| {
                                    snap.lock()
                                        .ok()
                                        .and_then(|s| s.now_playing.as_ref().map(|n| n.uri.clone()))
                                });
                                if let Some(uri) = reload_uri {
                                    if let Ok(sp_uri) = SpotifyUri::from_uri(&uri) {
                                        l.ensure_player().load(sp_uri, true, 0);
                                        continue;
                                    }
                                }
                            }
                            l.play_player();
                        }
                    }
                    SpotifyCmd::Pause => {
                        soloist.manual_stop = true;
                        if let Some(ext_id) = live.as_ref().and_then(|l| l.active_external_device()) {
                            if let Some(l) = live.as_ref() {
                                let _ = l
                                    .send_connect_command(&ext_id, serde_json::json!({ "endpoint": "pause" }))
                                    .await;
                            }
                        } else if let Some(ref sol) = soloist.running {
                            sol.send(soloist::SoloistWsCmd::Pause);
                            let cur = if let Ok(mut p) = pos_tracker.lock() {
                                let c = p.current_secs();
                                p.set(false, c);
                                c
                            } else {
                                soloist.last_pos_secs
                            };
                            soloist.last_pos_secs = cur;
                            soloist.was_playing = false;
                            if !soloist.stopped_at_zero {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.play_state = PlayState::Paused;
                                    s.position_secs = cur;
                                });
                            }
                        } else if let Some(l) = live.as_ref() {
                            if !l.stopped_at_zero {
                                let cur = if let Ok(mut p) = pos_tracker.lock() {
                                    let c = p.current_secs();
                                    p.set(false, c);
                                    c
                                } else {
                                    0.0
                                };
                                mutate_snap(&snap, &update_tx, |s| {
                                    if s.play_state == PlayState::Playing {
                                        s.play_state = PlayState::Paused;
                                        s.position_secs = cur;
                                    }
                                });
                                l.pause_player();
                            }
                        }
                    }
                    SpotifyCmd::Stop => {
                        soloist.manual_stop = true;
                        soloist.was_playing = false;
                        soloist.stopped_at_zero = true;
                        soloist.last_pos_secs = 0.0;
                        if let Some(ext_id) = live.as_ref().and_then(|l| l.active_external_device()) {
                            if let Some(l) = live.as_ref() {
                                let _ = l
                                    .send_connect_command(&ext_id, serde_json::json!({ "endpoint": "pause" }))
                                    .await;
                                let _ = l
                                    .send_connect_command(
                                        &ext_id,
                                        serde_json::json!({ "endpoint": "seek_to", "value": 0 }),
                                    )
                                    .await;
                            }
                            if let Ok(mut p) = pos_tracker.lock() {
                                p.set(false, 0.0);
                            }
                            mutate_snap(&snap, &update_tx, |s| {
                                s.play_state = PlayState::Stopped;
                                s.position_secs = 0.0;
                            });
                        } else if let Some(ref sol) = soloist.running {
                            sol.send(soloist::SoloistWsCmd::Pause);
                            sol.send(soloist::SoloistWsCmd::SeekMs(0));
                            if let Ok(mut p) = pos_tracker.lock() {
                                p.set(false, 0.0);
                            }
                            mutate_snap(&snap, &update_tx, |s| {
                                s.play_state = PlayState::Stopped;
                                s.position_secs = 0.0;
                            });
                        } else if let Some(l) = live.as_mut() {
                            l.stopped_at_zero = true;
                            l.stop_player();
                            if let Ok(mut p) = pos_tracker.lock() {
                                p.set(false, 0.0);
                            }
                            mutate_snap(&snap, &update_tx, |s| {
                                s.play_state = PlayState::Stopped;
                                s.position_secs = 0.0;
                            });
                        }
                    }
                    SpotifyCmd::SeekMs(ms) => {
                        soloist.stopped_at_zero = false;
                        if let Some(ext_id) = live.as_ref().and_then(|l| l.active_external_device()) {
                            if let Some(l) = live.as_ref() {
                                let _ = l
                                    .send_connect_command(
                                        &ext_id,
                                        serde_json::json!({ "endpoint": "seek_to", "value": ms }),
                                    )
                                    .await;
                            }
                        } else if let Some(ref sol) = soloist.running {
                            sol.send(soloist::SoloistWsCmd::SeekMs(ms));
                        } else if let Some(l) = live.as_mut() {
                            if l.stopped_at_zero {
                                l.stopped_at_zero = false;
                                let reload_uri = l.last_loaded_uri.clone().or_else(|| {
                                    snap.lock()
                                        .ok()
                                        .and_then(|s| s.now_playing.as_ref().map(|n| n.uri.clone()))
                                });
                                if let Some(uri) = reload_uri {
                                    if let Ok(sp_uri) = SpotifyUri::from_uri(&uri) {
                                        l.ensure_player().load(sp_uri, false, ms);
                                        continue;
                                    }
                                }
                            }
                            l.seek_player(ms);
                        }
                    }
                    SpotifyCmd::NextConnect => {
                        soloist.manual_stop = true;
                        soloist.stopped_at_zero = false;
                        if let Some(ext_id) = live.as_ref().and_then(|l| l.active_external_device()) {
                            if let Some(l) = live.as_ref() {
                                let _ = l
                                    .send_connect_command(
                                        &ext_id,
                                        serde_json::json!({ "endpoint": "skip_next" }),
                                    )
                                    .await;
                            }
                        } else if let Some(ref sol) = soloist.running {
                            sol.send(soloist::SoloistWsCmd::SkipNext);
                        } else if let Some(spirc) = live.as_ref().and_then(|l| l.spirc.as_ref()) {
                            let _ = spirc.next();
                        }
                    }
                    SpotifyCmd::PrevConnect => {
                        soloist.manual_stop = true;
                        soloist.stopped_at_zero = false;
                        if let Some(ext_id) = live.as_ref().and_then(|l| l.active_external_device()) {
                            if let Some(l) = live.as_ref() {
                                let _ = l
                                    .send_connect_command(
                                        &ext_id,
                                        serde_json::json!({ "endpoint": "skip_prev" }),
                                    )
                                    .await;
                            }
                        } else if let Some(ref sol) = soloist.running {
                            sol.send(soloist::SoloistWsCmd::SkipPrev);
                        } else if let Some(spirc) = live.as_ref().and_then(|l| l.spirc.as_ref()) {
                            let _ = spirc.prev();
                        }
                    }
                    SpotifyCmd::SetVolume(vol) => {
                        let clamped = vol.clamp(0.0, 1.0);
                        let new_pct = (clamped * 100.0).round() as u8;
                        audio_bus.set_external_vis_volume(clamped);
                        if new_pct != volume_pct {
                            volume_pct = new_pct;
                            if let Ok(mut s) = snap.lock() {
                                s.volume_pct = Some(volume_pct);
                            }
                            if let Some(ref sol) = soloist.running {
                                sol.send(soloist::SoloistWsCmd::SetVolume(volume_pct));
                            }
                        }
                    }
                    SpotifyCmd::SetQuality(tier) => {
                        let prev_tier = active_tier;
                        let (prev_br, _) = quality_to_bitrate(prev_tier);
                        active_tier = tier;

                        if soloist.running.is_some() || soloist.active_spawn_id.is_some() {
                            let (codec, kbps) = soloist::quality_tier_to_soloist_telemetry(tier);
                            mutate_snap(&snap, &update_tx, |s| {
                                s.codec = codec.to_string();
                                s.bitrate_kbps = kbps;
                            });
                            if prev_tier != tier {
                                soloist.manual_stop = true;
                                soloist
                                    .launch_spawn(
                                        active_tier,
                                        normalize_enabled,
                                        volume_pct,
                                        &snap,
                                        &update_tx,
                                        false,
                                        false,
                                    )
                                    .await;
                            }
                            continue;
                        }

                        let (br, kbps) = quality_to_bitrate(tier);
                        mutate_snap(&snap, &update_tx, |s| {
                            s.codec = "VORBIS".to_string();
                            s.bitrate_kbps = kbps;
                        });
                        if prev_br == br {
                            continue;
                        }
                        if let Some(old) = live.take() {
                            if let Ok(mut p) = pos_tracker.lock() {
                                p.set(false, 0.0);
                            }
                            mutate_snap(&snap, &update_tx, |s| {
                                s.auth = SpotifyAuthState::Connecting;
                                s.play_state = PlayState::Stopped;
                                s.busy_message =
                                    Some(format!("Switching Spotify quality to {kbps} kbps..."));
                            });
                            old.shutdown().await;

                            let creds = Cache::new(Some(cache_dir()), None, None, None)
                                .ok()
                                .and_then(|cache| cache.credentials());

                            match creds {
                                Some(creds) => {
                                    match establish_session(
                                        creds,
                                        br,
                                        normalize_enabled,
                                        true,
                                        audio_bus.clone(),
                                        Arc::clone(&snap),
                                        update_tx.clone(),
                                        Arc::clone(&pos_tracker),
                                        Arc::clone(&play_notify),
                                        Arc::clone(&soloist.owns_playback),
                                    )
                                    .await
                                    {
                                        Ok(new_live) => {
                                            let sess = new_live.session.clone();
                                            let local_id = new_live.local_device_id.clone();
                                            *live = Some(new_live);
                                            tokio::spawn(refresh_devices_and_jam_into(
                                                sess,
                                                local_id,
                                                Arc::clone(&snap),
                                                update_tx.clone(),
                                            ));
                                        }
                                        Err(e) => {
                                            let msg =
                                                format!("Reconnect failed after quality switch: {e}");
                                            mutate_snap(&snap, &update_tx, |s| {
                                                s.auth = SpotifyAuthState::Error(msg.clone());
                                                s.play_state = PlayState::Stopped;
                                                s.busy_message = Some(msg);
                                            });
                                        }
                                    }
                                }
                                None => {
                                    mutate_snap(&snap, &update_tx, |s| {
                                        s.auth = SpotifyAuthState::SignedOut;
                                        s.play_state = PlayState::Stopped;
                                        s.busy_message = Some(
                                            "Spotify credentials unavailable after quality switch - click Sign In."
                                                .to_string(),
                                        );
                                    });
                                }
                            }
                        }
                    }
                    SpotifyCmd::SetNormalize(enabled) => {
                        let changed = normalize_enabled != enabled;
                        normalize_enabled = enabled;
                        audio_bus.set_normalize(enabled);
                        if !changed {
                            continue;
                        }
                        if soloist.running.is_some() {
                            let is_playing = snap
                                .lock()
                                .map(|s| s.play_state == PlayState::Playing)
                                .unwrap_or(false)
                                || soloist.was_playing;
                            if is_playing {
                                let data_dir = soloist::soloist_data_dir();
                                match soloist::write_audio_prefs(
                                    &data_dir,
                                    active_tier,
                                    normalize_enabled,
                                ) {
                                    Ok(()) => {
                                        mutate_snap(&snap, &update_tx, |s| {
                                            s.busy_message = Some(
                                                "Normalization saved (applies on next Soloist restart)."
                                                    .to_string(),
                                            );
                                        });
                                    }
                                    Err(e) => {
                                        mutate_snap(&snap, &update_tx, |s| {
                                            s.busy_message = Some(format!(
                                                "Save Soloist normalization failed: {e}"
                                            ));
                                        });
                                    }
                                }
                            } else {
                                soloist.manual_stop = true;
                                soloist
                                    .launch_spawn(
                                        active_tier,
                                        normalize_enabled,
                                        volume_pct,
                                        &snap,
                                        &update_tx,
                                        false,
                                        false,
                                    )
                                    .await;
                            }
                        } else if soloist.active_spawn_id.is_some() {
                            soloist.manual_stop = true;
                            soloist
                                .launch_spawn(
                                    active_tier,
                                    normalize_enabled,
                                    volume_pct,
                                    &snap,
                                    &update_tx,
                                    false,
                                    false,
                                )
                                .await;
                        }
                    }
                    SpotifyCmd::SetShuffleMode { shuffle, smart } => {
                        let eff_shuffle = shuffle || smart;
                        soloist.local_smart_shuffle = smart;
                        mutate_snap(&snap, &update_tx, |s| {
                            apply_shuffle_mode_to_snapshot(s, eff_shuffle, smart);
                        });
                        if let Some(ext_id) = live.as_ref().and_then(|l| l.active_external_device()) {
                            if let Some(l) = live.as_ref() {
                                let _ = l
                                    .send_connect_command(
                                        &ext_id,
                                        serde_json::json!({
                                            "endpoint": "set_shuffling_context",
                                            "value": eff_shuffle
                                        }),
                                    )
                                    .await;
                            }
                        } else if let Some(ref sol) = soloist.running {
                            sol.send(soloist::SoloistWsCmd::SetShuffle(eff_shuffle));
                            sol.send(soloist::SoloistWsCmd::GetQueue);
                        } else if let Some(spirc) = live.as_ref().and_then(|l| l.spirc.as_ref()) {
                            let _ = spirc.shuffle(eff_shuffle);
                        }
                    }
                    SpotifyCmd::SetSmartShuffle(enabled) => {
                        soloist.local_smart_shuffle = enabled;
                        mutate_snap(&snap, &update_tx, |s| {
                            s.smart_shuffle = enabled;
                            if enabled {
                                s.shuffle = true;
                                s.autoplay_enabled = true;
                            }
                        });
                        if enabled {
                            if let Some(ext_id) =
                                live.as_ref().and_then(|l| l.active_external_device())
                            {
                                if let Some(l) = live.as_ref() {
                                    let _ = l
                                        .send_connect_command(
                                            &ext_id,
                                            serde_json::json!({
                                                "endpoint": "set_shuffling_context",
                                                "value": true
                                            }),
                                        )
                                        .await;
                                }
                            } else if let Some(ref sol) = soloist.running {
                                sol.send(soloist::SoloistWsCmd::SetShuffle(true));
                                sol.send(soloist::SoloistWsCmd::GetQueue);
                            } else if let Some(spirc) =
                                live.as_ref().and_then(|l| l.spirc.as_ref())
                            {
                                let _ = spirc.shuffle(true);
                            }
                        }
                    }
                    SpotifyCmd::SetRepeat { context, track } => {
                        let eff_context = if track { false } else { context };
                        mutate_snap(&snap, &update_tx, |s| {
                            s.repeat_context = eff_context;
                            s.repeat_track = track;
                        });
                        if let Some(ext_id) = live.as_ref().and_then(|l| l.active_external_device()) {
                            if let Some(l) = live.as_ref() {
                                if track {
                                    let _ = l
                                        .send_connect_command(
                                            &ext_id,
                                            serde_json::json!({
                                                "endpoint": "set_repeating_track",
                                                "value": true
                                            }),
                                        )
                                        .await;
                                } else {
                                    let _ = l
                                        .send_connect_command(
                                            &ext_id,
                                            serde_json::json!({
                                                "endpoint": "set_repeating_track",
                                                "value": false
                                            }),
                                        )
                                        .await;
                                    let _ = l
                                        .send_connect_command(
                                            &ext_id,
                                            serde_json::json!({
                                                "endpoint": "set_repeating_context",
                                                "value": eff_context
                                            }),
                                        )
                                        .await;
                                }
                            }
                        } else if let Some(ref sol) = soloist.running {
                            for ws_cmd in soloist::repeat_commands_for_soloist(context, track) {
                                sol.send(ws_cmd);
                            }
                        } else if let Some(spirc) = live.as_ref().and_then(|l| l.spirc.as_ref()) {
                            if track {
                                let _ = spirc.repeat_track(true);
                            } else {
                                let _ = spirc.repeat_track(false);
                                let _ = spirc.repeat(eff_context);
                            }
                        }
                    }
                    SpotifyCmd::SetAutoplay(enabled) => {
                        mutate_snap(&snap, &update_tx, |s| {
                            s.autoplay_enabled = enabled;
                        });
                    }
                    SpotifyCmd::AddToQueue(uri) => {
                        let trimmed = uri.trim().to_string();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if let Some(ext_id) = live.as_ref().and_then(|l| l.active_external_device()) {
                            if let Some(l) = live.as_ref() {
                                let _ = l
                                    .send_connect_command(
                                        &ext_id,
                                        serde_json::json!({
                                            "endpoint": "add_to_queue",
                                            "track": { "uri": trimmed }
                                        }),
                                    )
                                    .await;
                            }
                        } else if let Some(ref sol) = soloist.running {
                            if soloist.logged_in {
                                sol.send(soloist::SoloistWsCmd::AddToQueue(trimmed));
                                sol.send(soloist::SoloistWsCmd::GetQueue);
                            } else {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.busy_message = Some(
                                        "Pair \"Astoria\" once in the Spotify app (Devices -> Astoria) to use Soloist queue."
                                            .to_string(),
                                    );
                                });
                            }
                        }
                    }
                    SpotifyCmd::RefreshQueue => {
                        if let Some(ref sol) = soloist.running {
                            sol.send(soloist::SoloistWsCmd::GetQueue);
                        }
                    }
                    SpotifyCmd::SaveTrack(ref uri) | SpotifyCmd::RemoveSavedTrack(ref uri) => {
                        let is_removed = matches!(cmd, SpotifyCmd::RemoveSavedTrack(_));
                        let trimmed = uri.trim().to_string();
                        if trimmed.is_empty() || SpotifyUri::from_uri(&trimmed).is_err() {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Invalid Spotify track URI.".to_string());
                            });
                            continue;
                        }
                        let Some(l) = live.as_ref() else {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message =
                                    Some("Sign in to Spotify to update Liked Songs.".to_string());
                            });
                            continue;
                        };
                        let was_present = snap
                            .lock()
                            .map(|s| s.liked_uris.contains(&trimmed))
                            .unwrap_or(false);
                        // Optimistic update for instant heart toggle feedback
                        mutate_snap(&snap, &update_tx, |s| {
                            if is_removed {
                                Arc::make_mut(&mut s.liked_uris).remove(&trimmed);
                            } else {
                                Arc::make_mut(&mut s.liked_uris).insert(trimmed.clone());
                            }
                            s.library_rev = s.library_rev.wrapping_add(1);
                        });

                        let sess_like = l.session.clone();
                        let cache_like = Arc::clone(&meta_cache);
                        let snap_like = Arc::clone(&snap);
                        let tx_like = update_tx.clone();
                        tokio::spawn(async move {
                            match persist_liked_track(&sess_like, &trimmed, is_removed).await {
                                Ok(_) => {
                                    let added_track = if !is_removed {
                                        resolve_track_uris_batched(
                                            &sess_like,
                                            &cache_like,
                                            std::slice::from_ref(&trimmed),
                                        )
                                        .await
                                        .into_iter()
                                        .next()
                                    } else {
                                        None
                                    };
                                    mutate_snap_if_connected(&snap_like, &tx_like, |s| {
                                        if is_removed {
                                            Arc::make_mut(&mut s.liked_uris).remove(&trimmed);
                                            let lt = Arc::make_mut(&mut s.liked_tracks);
                                            let before = lt.len();
                                            lt.retain(|t| t.id != trimmed);
                                            if lt.len() < before {
                                                s.liked_total_count =
                                                    s.liked_total_count.saturating_sub(before - lt.len());
                                            }
                                            if s.active_playlist_id.is_none()
                                                && s.active_tracks_label == "Liked Songs"
                                            {
                                                Arc::make_mut(&mut s.active_tracks)
                                                    .retain(|t| t.id != trimmed);
                                            }
                                            s.library_rev = s.library_rev.wrapping_add(1);
                                            s.action_feedback =
                                                Some("- REMOVED FROM LIKED SONGS".to_string());
                                            s.action_feedback_seq =
                                                s.action_feedback_seq.wrapping_add(1);
                                        } else {
                                            Arc::make_mut(&mut s.liked_uris).insert(trimmed.clone());
                                            let added_title =
                                                added_track.as_ref().map(|t| t.title.clone());
                                            if let Some(tr) = added_track {
                                                let lt = Arc::make_mut(&mut s.liked_tracks);
                                                if !lt.iter().any(|t| t.id == tr.id) {
                                                    lt.insert(0, tr.clone());
                                                    s.liked_total_count =
                                                        s.liked_total_count.saturating_add(1);
                                                }
                                                if s.active_playlist_id.is_none()
                                                    && s.active_tracks_label == "Liked Songs"
                                                {
                                                    let at = Arc::make_mut(&mut s.active_tracks);
                                                    if !at.iter().any(|t| t.id == tr.id) {
                                                        at.insert(0, tr);
                                                    }
                                                }
                                            }
                                            s.library_rev = s.library_rev.wrapping_add(1);
                                            s.action_feedback = Some(match added_title {
                                                Some(title) => format!("+ SAVED TO LIKED: {title}"),
                                                None => "+ SAVED TO LIKED SONGS".to_string(),
                                            });
                                            s.action_feedback_seq =
                                                s.action_feedback_seq.wrapping_add(1);
                                        }
                                        if s.soloist_status != SoloistStatus::NeedsPairing
                                            && !s.audio_key_blocked
                                        {
                                            s.busy_message = None;
                                        }
                                    });
                                }
                                Err(e) => {
                                    mutate_snap(&snap_like, &tx_like, |s| {
                                        if was_present {
                                            Arc::make_mut(&mut s.liked_uris).insert(trimmed.clone());
                                        } else {
                                            Arc::make_mut(&mut s.liked_uris).remove(&trimmed);
                                        }
                                        s.library_rev = s.library_rev.wrapping_add(1);
                                        s.busy_message =
                                            Some(format!("Liked Songs update failed: {e}"));
                                        s.action_feedback =
                                            Some(format!("! LIKED SONGS FAILED: {e}"));
                                        s.action_feedback_seq =
                                            s.action_feedback_seq.wrapping_add(1);
                                    });
                                }
                            }
                        });
                    }
                    SpotifyCmd::AddTrackToPlaylist {
                        ref playlist_id,
                        ref track_uri,
                    }
                    | SpotifyCmd::RemoveTrackFromPlaylist {
                        ref playlist_id,
                        ref track_uri,
                    } => {
                        let is_remove =
                            matches!(cmd, SpotifyCmd::RemoveTrackFromPlaylist { .. });
                        let trimmed_track = track_uri.trim().to_string();
                        let Some(clean_pl_id) = normalize_playlist_id(playlist_id) else {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Invalid Spotify playlist ID.".to_string());
                            });
                            continue;
                        };
                        if trimmed_track.is_empty()
                            || SpotifyUri::from_uri(&trimmed_track).is_err()
                        {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Invalid Spotify track URI.".to_string());
                            });
                            continue;
                        }
                        let Some(l) = live.as_ref() else {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message =
                                    Some("Sign in to Spotify to edit playlists.".to_string());
                            });
                            continue;
                        };
                        let username = l.session.username();
                        let pl_uri_str = format!("spotify:playlist:{clean_pl_id}");
                        let base_rev = if let Ok(sp_pl_uri) = SpotifyUri::from_uri(&pl_uri_str) {
                            match MetaPlaylist::get(&l.session, &sp_pl_uri).await {
                                Ok(pl) => {
                                    let owner_matches = match &pl.id {
                                        SpotifyUri::Playlist { user: Some(u), .. } => {
                                            u.eq_ignore_ascii_case(&username)
                                        }
                                        _ => false,
                                    };
                                    if !pl.capabilities.can_edit_items
                                        && !pl.attributes.is_collaborative
                                        && !owner_matches
                                    {
                                        mutate_snap(&snap, &update_tx, |s| {
                                            s.busy_message =
                                                Some("This playlist is read-only.".to_string());
                                        });
                                        continue;
                                    }
                                    Some(pl.revision)
                                }
                                Err(_) => None,
                            }
                        } else {
                            None
                        };

                        let now_ms = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis()
                            .min(i64::MAX as u128) as i64;
                        let changes = if is_remove {
                            build_playlist_remove_changes(
                                base_rev.as_deref(),
                                &trimmed_track,
                                &username,
                                now_ms,
                            )
                        } else {
                            build_playlist_add_changes(
                                base_rev.as_deref(),
                                &trimmed_track,
                                &username,
                                now_ms,
                            )
                        };
                        let ep = format!("/playlist/v2/playlist/{clean_pl_id}/changes");
                        match l
                            .session
                            .spclient()
                            .request_with_protobuf(&Method::POST, &ep, None, &changes)
                            .await
                        {
                            Ok(_) => {
                                let viewing_pl = snap
                                    .lock()
                                    .map(|s| {
                                        s.active_playlist_id.as_deref()
                                            == Some(clean_pl_id.as_str())
                                    })
                                    .unwrap_or(false);
                                let added_track = if !is_remove && viewing_pl {
                                    resolve_track_uris_batched(
                                        &l.session,
                                        &meta_cache,
                                        std::slice::from_ref(&trimmed_track),
                                    )
                                    .await
                                    .into_iter()
                                    .next()
                                } else {
                                    None
                                };
                                mutate_snap_if_connected(&snap, &update_tx, |s| {
                                    let mut pl_name = "PLAYLIST".to_string();
                                    if let Some(pl) = Arc::make_mut(&mut s.playlists)
                                        .iter_mut()
                                        .find(|p| p.id == clean_pl_id)
                                    {
                                        pl_name = pl.name.clone();
                                        if is_remove {
                                            pl.track_count = pl.track_count.saturating_sub(1);
                                        } else {
                                            pl.track_count = pl.track_count.saturating_add(1);
                                        }
                                    }
                                    if s.active_playlist_id.as_deref()
                                        == Some(clean_pl_id.as_str())
                                    {
                                        let at = Arc::make_mut(&mut s.active_tracks);
                                        if is_remove {
                                            let before = at.len();
                                            at.retain(|t| t.id != trimmed_track);
                                            s.active_playlist_total_count = s
                                                .active_playlist_total_count
                                                .saturating_sub(before.saturating_sub(at.len()));
                                        } else if let Some(tr) = added_track {
                                            at.push(tr);
                                            s.active_playlist_total_count =
                                                s.active_playlist_total_count.saturating_add(1);
                                        }
                                    }
                                    s.library_rev = s.library_rev.wrapping_add(1);
                                    s.action_feedback = Some(if is_remove {
                                        format!("- REMOVED FROM \"{pl_name}\"")
                                    } else {
                                        format!("+ ADDED TO \"{pl_name}\"")
                                    });
                                    s.action_feedback_seq =
                                        s.action_feedback_seq.wrapping_add(1);
                                    if s.soloist_status != SoloistStatus::NeedsPairing
                                        && !s.audio_key_blocked
                                    {
                                        s.busy_message = None;
                                    }
                                });
                            }
                            Err(e) => {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.busy_message = Some(format!("Playlist update failed: {e}"));
                                    s.action_feedback =
                                        Some(format!("! PLAYLIST UPDATE FAILED: {e}"));
                                    s.action_feedback_seq =
                                        s.action_feedback_seq.wrapping_add(1);
                                });
                            }
                        }
                    }
                    SpotifyCmd::LoadDevices => {
                        if let Some(l) = live.as_ref() {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Refreshing Connect devices & Jam...".to_string());
                            });
                            tokio::spawn(refresh_devices_and_jam_into(
                                l.session.clone(),
                                l.local_device_id.clone(),
                                Arc::clone(&snap),
                                update_tx.clone(),
                            ));
                        }
                    }
                    SpotifyCmd::TransferPlayback(device_id) => {
                        let Some(l) = live.as_ref() else { continue };
                        let trimmed = device_id.trim().to_string();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let target_name = snap
                            .lock()
                            .ok()
                            .and_then(|s| {
                                s.devices
                                    .iter()
                                    .find(|d| d.id == trimmed)
                                    .map(|d| d.name.clone())
                            })
                            .unwrap_or_else(|| "Connect device".to_string());

                        mutate_snap(&snap, &update_tx, |s| {
                            s.busy_message = Some(format!("Transferring playback to {target_name}..."));
                        });

                        match l.transfer_playback(&trimmed).await {
                            Ok(()) => {
                                let is_local = trimmed == l.local_device_id
                                    || target_name.eq_ignore_ascii_case("Astoria");
                                if is_local {
                                    l.set_external_device(None);
                                    if let Some(ref sol) = soloist.running {
                                        sol.send(soloist::SoloistWsCmd::Activate);
                                    }
                                } else {
                                    l.pause_player();
                                    l.set_external_device(Some(trimmed.clone()));
                                }
                                let feedback_name = target_name.clone();
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.active_device_id = Some(trimmed);
                                    s.active_device_name = Some(target_name);
                                    s.busy_message = None;
                                    s.action_feedback = Some(format!("PLAYING ON {feedback_name}"));
                                    s.action_feedback_seq = s.action_feedback_seq.wrapping_add(1);
                                });
                                tokio::time::sleep(Duration::from_millis(350)).await;
                                refresh_devices_and_jam_into(
                                    l.session.clone(),
                                    l.local_device_id.clone(),
                                    Arc::clone(&snap),
                                    update_tx.clone(),
                                )
                                .await;
                            }
                            Err(e) => {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.busy_message = Some(format!("Transfer failed: {e}"));
                                    s.action_feedback = Some(format!("! TRANSFER FAILED: {e}"));
                                    s.action_feedback_seq = s.action_feedback_seq.wrapping_add(1);
                                });
                            }
                        }
                    }
                    SpotifyCmd::SetDeviceVolume { device_id, vol_pct } => {
                        let Some(l) = live.as_ref() else {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message =
                                    Some("Sign in to Spotify to adjust device volume.".to_string());
                            });
                            continue;
                        };
                        let trimmed = device_id.trim().to_string();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let clamped = vol_pct.min(100);
                        let dev_name = snap
                            .lock()
                            .ok()
                            .and_then(|s| {
                                s.devices
                                    .iter()
                                    .find(|d| d.id == trimmed)
                                    .map(|d| d.name.clone())
                            })
                            .unwrap_or_else(|| "Device".to_string());
                        let is_local_soloist = soloist.running.is_some()
                            && dev_name.eq_ignore_ascii_case("Astoria");
                        if is_local_soloist {
                            volume_pct = clamped;
                            audio_bus.set_external_vis_volume(clamped as f32 / 100.0);
                            if let Some(ref sol) = soloist.running {
                                sol.send(soloist::SoloistWsCmd::SetVolume(clamped));
                            }
                        }
                        match l.set_remote_device_volume(&trimmed, clamped).await {
                            Ok(()) => {
                                mutate_snap_if_connected(&snap, &update_tx, |s| {
                                    if let Some(d) = s.devices.iter_mut().find(|d| d.id == trimmed) {
                                        d.volume_percent = Some(clamped as u32);
                                    }
                                    s.action_feedback =
                                        Some(format!("VOLUME: {dev_name} {clamped}%"));
                                    s.action_feedback_seq = s.action_feedback_seq.wrapping_add(1);
                                    if s.soloist_status != SoloistStatus::NeedsPairing
                                        && !s.audio_key_blocked
                                    {
                                        s.busy_message = None;
                                    }
                                });
                            }
                            Err(e) if is_local_soloist => {
                                mutate_snap_if_connected(&snap, &update_tx, |s| {
                                    if let Some(d) = s.devices.iter_mut().find(|d| d.id == trimmed) {
                                        d.volume_percent = Some(clamped as u32);
                                    }
                                    s.action_feedback =
                                        Some(format!("VOLUME: {dev_name} {clamped}%"));
                                    s.action_feedback_seq = s.action_feedback_seq.wrapping_add(1);
                                });
                                let _ = e;
                            }
                            Err(e) => {
                                mutate_snap_if_connected(&snap, &update_tx, |s| {
                                    s.busy_message = Some(e.clone());
                                    s.action_feedback = Some(format!("! {e}"));
                                    s.action_feedback_seq = s.action_feedback_seq.wrapping_add(1);
                                });
                            }
                        }
                    }
                    SpotifyCmd::RefreshJam => {
                        let Some(l) = live.as_ref() else {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.jam_loading = false;
                            });
                            continue;
                        };
                        let dev_id = l.jam_local_device_id();
                        tokio::spawn(refresh_jam_into(
                            l.session.clone(),
                            Some(dev_id),
                            Arc::clone(&snap),
                            update_tx.clone(),
                            true,
                        ));
                    }
                    SpotifyCmd::StartJam => {
                        let Some(l) = live.as_ref() else {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.jam_loading = false;
                                s.busy_message =
                                    Some("Sign in to Spotify to start a Jam.".to_string());
                            });
                            continue;
                        };
                        let sess = l.session.clone();
                        let fallback_local_id = l.local_device_id.clone();
                        let initial_dev = l.jam_local_device_id();
                        let needs_devices = snap
                            .lock()
                            .map(|s| s.devices.is_empty())
                            .unwrap_or(true);
                        let snap_j = Arc::clone(&snap);
                        let tx_j = update_tx.clone();
                        tokio::spawn(async move {
                            let dev_id = if needs_devices {
                                refresh_devices_into(
                                    sess.clone(),
                                    Arc::clone(&snap_j),
                                    tx_j.clone(),
                                )
                                .await;
                                pick_jam_device_from_snap(&snap_j, &fallback_local_id)
                                    .unwrap_or(initial_dev)
                            } else {
                                initial_dev
                            };
                            match jam::start_jam(&sess, &dev_id).await {
                                Ok(jam_sess) => {
                                    let count = jam_sess.members.len().max(1);
                                    mutate_snap_if_connected(&snap_j, &tx_j, |s| {
                                        s.jam = Some(jam_sess);
                                        s.jam_loading = false;
                                        s.action_feedback = Some(format!(
                                            "JAM STARTED ({count} LISTENER{}) - INVITE LINK READY",
                                            if count == 1 { "" } else { "S" }
                                        ));
                                        s.action_feedback_seq =
                                            s.action_feedback_seq.wrapping_add(1);
                                        if s.soloist_status != SoloistStatus::NeedsPairing
                                            && !s.audio_key_blocked
                                        {
                                            s.busy_message = None;
                                        }
                                    });
                                    refresh_devices_into(sess, snap_j, tx_j).await;
                                }
                                Err(e) => {
                                    mutate_snap_if_connected(&snap_j, &tx_j, |s| {
                                        s.jam_loading = false;
                                        s.busy_message = Some(e.clone());
                                        s.action_feedback = Some(format!("! {e}"));
                                        s.action_feedback_seq =
                                            s.action_feedback_seq.wrapping_add(1);
                                    });
                                }
                            }
                        });
                    }
                    SpotifyCmd::JoinJamUrl(raw_input) => {
                        let trimmed = raw_input.trim().to_string();
                        if trimmed.is_empty() {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.jam_loading = false;
                                s.action_feedback =
                                    Some("! PASTE A SPOTIFY JAM LINK OR CODE".to_string());
                                s.action_feedback_seq = s.action_feedback_seq.wrapping_add(1);
                            });
                            continue;
                        }
                        let Some(l) = live.as_ref() else {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.jam_loading = false;
                                s.busy_message =
                                    Some("Sign in to Spotify to join a Jam.".to_string());
                            });
                            continue;
                        };
                        let sess = l.session.clone();
                        let fallback_local_id = l.local_device_id.clone();
                        let initial_dev = l.jam_local_device_id();
                        let needs_devices = snap
                            .lock()
                            .map(|s| s.devices.is_empty())
                            .unwrap_or(true);
                        let snap_j = Arc::clone(&snap);
                        let tx_j = update_tx.clone();
                        tokio::spawn(async move {
                            let dev_id = if needs_devices {
                                refresh_devices_into(
                                    sess.clone(),
                                    Arc::clone(&snap_j),
                                    tx_j.clone(),
                                )
                                .await;
                                pick_jam_device_from_snap(&snap_j, &fallback_local_id)
                                    .unwrap_or(initial_dev)
                            } else {
                                initial_dev
                            };
                            match jam::join_jam(&sess, &trimmed, &dev_id).await {
                                Ok(jam_sess) => {
                                    let count = jam_sess.members.len().max(1);
                                    mutate_snap_if_connected(&snap_j, &tx_j, |s| {
                                        s.jam = Some(jam_sess);
                                        s.jam_loading = false;
                                        s.action_feedback = Some(format!(
                                            "JOINED JAM ({count} LISTENER{})",
                                            if count == 1 { "" } else { "S" }
                                        ));
                                        s.action_feedback_seq =
                                            s.action_feedback_seq.wrapping_add(1);
                                        if s.soloist_status != SoloistStatus::NeedsPairing
                                            && !s.audio_key_blocked
                                        {
                                            s.busy_message = None;
                                        }
                                    });
                                    refresh_devices_into(sess, snap_j, tx_j).await;
                                }
                                Err(e) => {
                                    mutate_snap_if_connected(&snap_j, &tx_j, |s| {
                                        s.jam_loading = false;
                                        s.busy_message = Some(e.clone());
                                        s.action_feedback = Some(format!("! {e}"));
                                        s.action_feedback_seq =
                                            s.action_feedback_seq.wrapping_add(1);
                                    });
                                }
                            }
                        });
                    }
                    SpotifyCmd::SetJamGuestControl(allow_control) => {
                        let Some(l) = live.as_ref() else {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.jam_loading = false;
                            });
                            continue;
                        };
                        let sess = l.session.clone();
                        let snap_j = Arc::clone(&snap);
                        let tx_j = update_tx.clone();
                        tokio::spawn(async move {
                            match jam::set_jam_guest_control(&sess, allow_control).await {
                                Ok(updated_opt) => {
                                    let msg = if allow_control {
                                        "JAM: GUESTS CAN CONTROL PLAYBACK"
                                    } else {
                                        "JAM: GUESTS QUEUE-ONLY"
                                    };
                                    mutate_snap_if_connected(&snap_j, &tx_j, |s| {
                                        if let Some(updated) = updated_opt {
                                            s.jam = Some(updated);
                                        } else if let Some(ref mut cur) = s.jam {
                                            cur.queue_only_mode = !allow_control;
                                        }
                                        s.jam_loading = false;
                                        s.action_feedback = Some(msg.to_string());
                                        s.action_feedback_seq =
                                            s.action_feedback_seq.wrapping_add(1);
                                        if s.soloist_status != SoloistStatus::NeedsPairing
                                            && !s.audio_key_blocked
                                        {
                                            s.busy_message = None;
                                        }
                                    });
                                }
                                Err(e) => {
                                    mutate_snap_if_connected(&snap_j, &tx_j, |s| {
                                        s.jam_loading = false;
                                        s.busy_message = Some(e.clone());
                                        s.action_feedback = Some(format!("! {e}"));
                                        s.action_feedback_seq =
                                            s.action_feedback_seq.wrapping_add(1);
                                    });
                                }
                            }
                        });
                    }
                    SpotifyCmd::KickJamMember {
                        session_id,
                        member_id,
                    } => {
                        let Some(l) = live.as_ref() else {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.jam_loading = false;
                            });
                            continue;
                        };
                        let (sid, member_name) = snap
                            .lock()
                            .ok()
                            .map(|s| {
                                let resolved_sid = if session_id.trim().is_empty() {
                                    s.jam
                                        .as_ref()
                                        .map(|j| j.session_id.clone())
                                        .unwrap_or_default()
                                } else {
                                    session_id.trim().to_string()
                                };
                                let mname = s
                                    .jam
                                    .as_ref()
                                    .and_then(|j| {
                                        j.members
                                            .iter()
                                            .find(|m| {
                                                m.id == member_id || m.username == member_id
                                            })
                                            .map(|m| m.display_name.clone())
                                    })
                                    .unwrap_or_else(|| "listener".to_string());
                                (resolved_sid, mname)
                            })
                            .unwrap_or_else(|| {
                                (session_id.trim().to_string(), "listener".to_string())
                            });
                        let sess = l.session.clone();
                        let dev_id = l.jam_local_device_id();
                        let snap_j = Arc::clone(&snap);
                        let tx_j = update_tx.clone();
                        tokio::spawn(async move {
                            match jam::kick_jam_member(&sess, &sid, &member_id).await {
                                Ok(()) => {
                                    mutate_snap_if_connected(&snap_j, &tx_j, |s| {
                                        if let Some(ref mut cur) = s.jam {
                                            cur.members.retain(|m| {
                                                m.id != member_id && m.username != member_id
                                            });
                                        }
                                        s.jam_loading = false;
                                        s.action_feedback = Some(format!(
                                            "REMOVED {} FROM JAM",
                                            member_name.to_ascii_uppercase()
                                        ));
                                        s.action_feedback_seq =
                                            s.action_feedback_seq.wrapping_add(1);
                                        if s.soloist_status != SoloistStatus::NeedsPairing
                                            && !s.audio_key_blocked
                                        {
                                            s.busy_message = None;
                                        }
                                    });
                                    refresh_jam_into(sess, Some(dev_id), snap_j, tx_j, false).await;
                                }
                                Err(e) => {
                                    mutate_snap_if_connected(&snap_j, &tx_j, |s| {
                                        s.jam_loading = false;
                                        s.busy_message = Some(e.clone());
                                        s.action_feedback = Some(format!("! {e}"));
                                        s.action_feedback_seq =
                                            s.action_feedback_seq.wrapping_add(1);
                                    });
                                }
                            }
                        });
                    }
                    SpotifyCmd::LeaveJam(session_id) => {
                        let Some(l) = live.as_ref() else {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.jam_loading = false;
                            });
                            continue;
                        };
                        let sid = if session_id.trim().is_empty() {
                            snap.lock()
                                .ok()
                                .and_then(|s| s.jam.as_ref().map(|j| j.session_id.clone()))
                                .unwrap_or_default()
                        } else {
                            session_id.trim().to_string()
                        };
                        let sess = l.session.clone();
                        let snap_j = Arc::clone(&snap);
                        let tx_j = update_tx.clone();
                        tokio::spawn(async move {
                            match jam::leave_jam(&sess, &sid).await {
                                Ok(()) => {
                                    mutate_snap_if_connected(&snap_j, &tx_j, |s| {
                                        s.jam = None;
                                        s.jam_loading = false;
                                        s.action_feedback =
                                            Some("LEFT SPOTIFY JAM".to_string());
                                        s.action_feedback_seq =
                                            s.action_feedback_seq.wrapping_add(1);
                                        if s.soloist_status != SoloistStatus::NeedsPairing
                                            && !s.audio_key_blocked
                                        {
                                            s.busy_message = None;
                                        }
                                    });
                                    refresh_devices_into(sess, snap_j, tx_j).await;
                                }
                                Err(e) => {
                                    mutate_snap_if_connected(&snap_j, &tx_j, |s| {
                                        s.jam_loading = false;
                                        s.busy_message = Some(e.clone());
                                        s.action_feedback = Some(format!("! {e}"));
                                        s.action_feedback_seq =
                                            s.action_feedback_seq.wrapping_add(1);
                                    });
                                }
                            }
                        });
                    }
                    SpotifyCmd::EndJam(session_id) => {
                        let Some(l) = live.as_ref() else {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.jam_loading = false;
                            });
                            continue;
                        };
                        let sid = if session_id.trim().is_empty() {
                            snap.lock()
                                .ok()
                                .and_then(|s| s.jam.as_ref().map(|j| j.session_id.clone()))
                                .unwrap_or_default()
                        } else {
                            session_id.trim().to_string()
                        };
                        let sess = l.session.clone();
                        let snap_j = Arc::clone(&snap);
                        let tx_j = update_tx.clone();
                        tokio::spawn(async move {
                            match jam::end_jam(&sess, &sid).await {
                                Ok(()) => {
                                    mutate_snap_if_connected(&snap_j, &tx_j, |s| {
                                        s.jam = None;
                                        s.jam_loading = false;
                                        s.action_feedback =
                                            Some("ENDED SPOTIFY JAM".to_string());
                                        s.action_feedback_seq =
                                            s.action_feedback_seq.wrapping_add(1);
                                        if s.soloist_status != SoloistStatus::NeedsPairing
                                            && !s.audio_key_blocked
                                        {
                                            s.busy_message = None;
                                        }
                                    });
                                    refresh_devices_into(sess, snap_j, tx_j).await;
                                }
                                Err(e) => {
                                    mutate_snap_if_connected(&snap_j, &tx_j, |s| {
                                        s.jam_loading = false;
                                        s.busy_message = Some(e.clone());
                                        s.action_feedback = Some(format!("! {e}"));
                                        s.action_feedback_seq =
                                            s.action_feedback_seq.wrapping_add(1);
                                    });
                                }
                            }
                        });
                    }
                    SpotifyCmd::RefreshPlaylists => {
                        if let Some(l) = live.as_ref() {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Loading playlists...".to_string());
                            });
                            tokio::spawn(refresh_playlists_into(
                                l.session.clone(),
                                Arc::clone(&snap),
                                update_tx.clone(),
                            ));
                        }
                    }
                    SpotifyCmd::LoadPlaylistTracks { id, name } => {
                        let Some(l) = live.as_ref() else { continue };
                        let my_gen = playlist_gen.fetch_add(1, Ordering::AcqRel) + 1;
                        mutate_snap(&snap, &update_tx, |s| {
                            s.active_playlist_id = None;
                            s.active_tracks = Arc::new(Vec::new());
                            s.active_playlist_total_count = 0;
                            s.active_playlist_loading = true;
                            s.active_tracks_label = format!("Loading {name}...");
                            s.library_rev = s.library_rev.wrapping_add(1);
                            s.busy_message = Some(format!("Loading {name}..."));
                        });
                        tokio::spawn(load_playlist_tracks_into(
                            l.session.clone(),
                            Arc::clone(&meta_cache),
                            Arc::clone(&snap),
                            update_tx.clone(),
                            Arc::clone(&playlist_gen),
                            my_gen,
                            id,
                            name,
                        ));
                    }
                    SpotifyCmd::LoadLikedSongs => {
                        if let Some(l) = live.as_ref() {
                            let my_gen = liked_gen.fetch_add(1, Ordering::AcqRel) + 1;
                            mutate_snap(&snap, &update_tx, |s| {
                                s.liked_loading = true;
                                s.library_rev = s.library_rev.wrapping_add(1);
                                s.busy_message = Some("Loading Liked Songs...".to_string());
                            });
                            tokio::spawn(load_liked_tracks_into(
                                l.session.clone(),
                                Arc::clone(&meta_cache),
                                Arc::clone(&snap),
                                update_tx.clone(),
                                Arc::clone(&liked_gen),
                                my_gen,
                            ));
                        }
                    }
                    SpotifyCmd::LoadRecentlyPlayed => {
                        let Some(l) = live.as_ref() else { continue };
                        mutate_snap(&snap, &update_tx, |s| {
                            s.busy_message = Some("Loading Recently Played...".to_string());
                        });
                        tokio::spawn(load_recently_played_into(
                            l.session.clone(),
                            Arc::clone(&meta_cache),
                            Arc::clone(&snap),
                            update_tx.clone(),
                        ));
                    }
                    SpotifyCmd::Search(query) => {
                        let Some(l) = live.as_ref() else { continue };
                        let trimmed = query.trim().to_string();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let my_gen = search_gen.fetch_add(1, Ordering::AcqRel) + 1;
                        mutate_snap(&snap, &update_tx, |s| {
                            s.search_query = trimmed.clone();
                            s.search_results = Arc::new(Vec::new());
                            s.library_rev = s.library_rev.wrapping_add(1);
                            s.busy_message = Some(format!("Searching Spotify: {trimmed}..."));
                        });
                        tokio::spawn(search_tracks_into(
                            l.session.clone(),
                            Arc::clone(&meta_cache),
                            Arc::clone(&snap),
                            update_tx.clone(),
                            Arc::clone(&search_gen),
                            my_gen,
                            trimmed,
                        ));
                    }
                    SpotifyCmd::LoadLyrics(track_uri) => {
                        let Some(l) = live.as_ref() else {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.lyrics = SpotifyLyrics {
                                    track_uri: track_uri.clone(),
                                    lines: Vec::new(),
                                    synced: false,
                                    loading: false,
                                    error: Some("Sign in to Spotify to load lyrics.".to_string()),
                                };
                            });
                            continue;
                        };
                        let Some(raw_id) = extract_spotify_track_id(&track_uri) else {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.lyrics = SpotifyLyrics {
                                    track_uri: track_uri.clone(),
                                    lines: Vec::new(),
                                    synced: false,
                                    loading: false,
                                    error: Some("Lyrics unavailable for this item.".to_string()),
                                };
                            });
                            continue;
                        };
                        let Ok(spotify_id) = SpotifyId::from_base62(raw_id) else {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.lyrics = SpotifyLyrics {
                                    track_uri: track_uri.clone(),
                                    lines: Vec::new(),
                                    synced: false,
                                    loading: false,
                                    error: Some("Invalid track ID for lyrics.".to_string()),
                                };
                            });
                            continue;
                        };
                        let sess_lyr = l.session.clone();
                        let snap_lyr = Arc::clone(&snap);
                        let tx_lyr = update_tx.clone();
                        tokio::spawn(async move {
                            match sess_lyr.spclient().get_lyrics(&spotify_id).await {
                                Ok(bytes) => match parse_spotify_lyrics_json(&bytes) {
                                    Ok((synced, lines)) => {
                                        mutate_snap_if_connected(&snap_lyr, &tx_lyr, |s| {
                                            s.lyrics = SpotifyLyrics {
                                                track_uri: track_uri.clone(),
                                                lines,
                                                synced,
                                                loading: false,
                                                error: None,
                                            };
                                        });
                                    }
                                    Err(e) => {
                                        mutate_snap_if_connected(&snap_lyr, &tx_lyr, |s| {
                                            s.lyrics = SpotifyLyrics {
                                                track_uri: track_uri.clone(),
                                                lines: Vec::new(),
                                                synced: false,
                                                loading: false,
                                                error: Some(e),
                                            };
                                        });
                                    }
                                },
                                Err(_) => {
                                    mutate_snap_if_connected(&snap_lyr, &tx_lyr, |s| {
                                        s.lyrics = SpotifyLyrics {
                                            track_uri: track_uri.clone(),
                                            lines: Vec::new(),
                                            synced: false,
                                            loading: false,
                                            error: Some(
                                                "No lyrics found for this track.".to_string(),
                                            ),
                                        };
                                    });
                                }
                            }
                        });
                    }
                    SpotifyCmd::StartTrackRadio { uri, title } => {
                        let Some(l) = live.as_ref() else { continue };
                        let my_gen = radio_gen.fetch_add(1, Ordering::AcqRel) + 1;
                        mutate_snap(&snap, &update_tx, |s| {
                            s.radio_label = Some(format!("Radio: {title}"));
                            s.radio_playlist_uri = None;
                            s.radio_seed_uri = Some(uri.clone());
                            s.radio_revision.clear();
                            s.radio_chips.clear();
                            s.radio_has_reset = false;
                            s.radio_tracks = Arc::new(Vec::new());
                            s.library_rev = s.library_rev.wrapping_add(1);
                            s.busy_message = Some(format!("Starting Radio for {title}..."));
                        });
                        tokio::spawn(start_track_radio_into(
                            l.session.clone(),
                            Arc::clone(&meta_cache),
                            Arc::clone(&snap),
                            update_tx.clone(),
                            Arc::clone(&radio_gen),
                            my_gen,
                            uri,
                            title,
                        ));
                    }
                    SpotifyCmd::ApplyRadioSignal { signal_id } => {
                        let Some(l) = live.as_ref() else { continue };
                        let my_gen = radio_gen.fetch_add(1, Ordering::AcqRel) + 1;
                        tokio::spawn(apply_radio_signal_into(
                            l.session.clone(),
                            Arc::clone(&meta_cache),
                            Arc::clone(&snap),
                            update_tx.clone(),
                            Arc::clone(&radio_gen),
                            my_gen,
                            signal_id,
                        ));
                    }
                    SpotifyCmd::FetchAutoplayNext {
                        context_uri,
                        recent_uris,
                    } => {
                        let Some(l) = live.as_ref() else { continue };
                        let enabled = snap.lock().map(|s| s.autoplay_enabled).unwrap_or(true);
                        if !enabled {
                            continue;
                        }
                        mutate_snap(&snap, &update_tx, |s| {
                            s.busy_message = Some("Loading Spotify Autoplay...".to_string());
                        });
                        let sess_ap = l.session.clone();
                        let cache_ap = Arc::clone(&meta_cache);
                        let snap_ap = Arc::clone(&snap);
                        let tx_ap = update_tx.clone();
                        tokio::spawn(async move {
                            match resolve_autoplay_uris(&sess_ap, &context_uri, recent_uris, 20)
                                .await
                            {
                                Ok(uris) => {
                                    let tracks =
                                        resolve_track_uris_batched(&sess_ap, &cache_ap, &uris)
                                            .await;
                                    mutate_snap(&snap_ap, &tx_ap, |s| {
                                        s.autoplay_tracks = tracks;
                                        s.autoplay_seq = s.autoplay_seq.wrapping_add(1);
                                        s.busy_message = None;
                                    });
                                }
                                Err(e) => {
                                    mutate_snap(&snap_ap, &tx_ap, |s| {
                                        s.busy_message = Some(format!("Autoplay: {e}"));
                                    });
                                }
                            }
                        });
                    }
                    SpotifyCmd::SoloistDownload => {
                        if soloist.downloading {
                            continue;
                        }
                        soloist.downloading = true;
                        soloist.manual_stop = true;
                        // Stop any running or starting Soloist binary BEFORE downloading so
                        // Windows never hits ERROR_ACCESS_DENIED overwriting a locked soloist.exe.
                        soloist.stop_and_cancel().await;
                        if let Ok(mut p) = pos_tracker.lock() {
                            p.set(false, 0.0);
                        }
                        mutate_snap(&snap, &update_tx, |s| {
                            s.play_state = PlayState::Stopped;
                            s.soloist_logged_in = false;
                            s.soloist_is_active = false;
                            s.soloist_pid = None;
                            s.context_uri = None;
                            s.is_dj_active = false;
                            clear_snapshot_queue(s);
                            s.soloist_status = SoloistStatus::Downloading;
                            s.busy_message =
                                Some("Downloading official Spotify Soloist binary...".to_string());
                        });
                        let tx = soloist_dl_tx.clone();
                        tokio::spawn(async move {
                            let res = soloist::download_official_soloist().await;
                            let _ = tx.send(res);
                        });
                    }
                    SpotifyCmd::SoloistSetBinaryPath(path) => {
                        match soloist::save_custom_binary_path(&path) {
                            Ok(()) => {
                                let cfg = sync_soloist_config_snap(&snap, &update_tx);
                                if cfg.has_api_key && !soloist.downloading {
                                    if let Some(l) = live.as_mut() {
                                        l.shutdown_spirc();
                                        l.shutdown_player();
                                    }
                                    soloist
                                        .launch_spawn(
                                            active_tier,
                                            normalize_enabled,
                                            volume_pct,
                                            &snap,
                                            &update_tx,
                                            false,
                                            false,
                                        )
                                        .await;
                                } else if !cfg.has_api_key {
                                    mutate_snap(&snap, &update_tx, |s| {
                                        s.busy_message = Some(
                                            "Soloist binary path saved. Paste your API key in SP -> ENG."
                                                .to_string(),
                                        );
                                    });
                                }
                            }
                            Err(e) => {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.soloist_status = SoloistStatus::Error(e.clone());
                                    s.busy_message = Some(e);
                                });
                            }
                        }
                    }
                    SpotifyCmd::SoloistSaveApiKey(key) => {
                        match soloist::save_api_key(&key) {
                            Ok(()) => {
                                let cfg = sync_soloist_config_snap(&snap, &update_tx);
                                if soloist.downloading {
                                    mutate_snap(&snap, &update_tx, |s| {
                                        s.busy_message = Some(
                                            "API key saved. Finishing Soloist download..."
                                                .to_string(),
                                        );
                                    });
                                } else if cfg.binary_path.is_some() {
                                    if let Some(l) = live.as_mut() {
                                        l.shutdown_spirc();
                                        l.shutdown_player();
                                    }
                                    soloist
                                        .launch_spawn(
                                            active_tier,
                                            normalize_enabled,
                                            volume_pct,
                                            &snap,
                                            &update_tx,
                                            true,
                                            false,
                                        )
                                        .await;
                                } else {
                                    mutate_snap(&snap, &update_tx, |s| {
                                        s.soloist_status = SoloistStatus::NotConfigured;
                                        s.busy_message = Some(
                                            "API key saved. Click DOWNLOAD in SP -> ENG to install Soloist."
                                                .to_string(),
                                        );
                                    });
                                }
                            }
                            Err(e) => {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.busy_message = Some(e);
                                });
                            }
                        }
                    }
                    SpotifyCmd::SoloistClearApiKey => {
                        soloist.manual_stop = true;
                        soloist.stop_and_cancel().await;
                        soloist::clear_api_key();
                        let _ = sync_soloist_config_snap(&snap, &update_tx);
                        let (_, kbps) = quality_to_bitrate(active_tier);
                        mutate_snap(&snap, &update_tx, |s| {
                            s.soloist_status = SoloistStatus::NotConfigured;
                            s.soloist_logged_in = false;
                            s.soloist_is_active = false;
                            s.soloist_pid = None;
                            s.context_uri = None;
                            s.is_dj_active = false;
                            clear_snapshot_queue(s);
                            s.codec = "VORBIS".to_string();
                            s.bitrate_kbps = kbps;
                            s.busy_message = Some("Cleared Soloist API key.".to_string());
                        });
                    }
                    SpotifyCmd::SoloistStart => {
                        if soloist.downloading {
                            continue;
                        }
                        if let Some(l) = live.as_mut() {
                            l.shutdown_spirc();
                            l.shutdown_player();
                        }
                        let allow_attach = soloist.running.is_none();
                        soloist
                            .launch_spawn(
                                active_tier,
                                normalize_enabled,
                                volume_pct,
                                &snap,
                                &update_tx,
                                true,
                                allow_attach,
                            )
                            .await;
                    }
                    SpotifyCmd::SoloistStop => {
                        soloist.manual_stop = true;
                        soloist.stop_and_cancel().await;
                        if let Ok(mut p) = pos_tracker.lock() {
                            p.set(false, 0.0);
                        }
                        let cfg = sync_soloist_config_snap(&snap, &update_tx);
                        let stopped_status = if cfg.binary_path.is_some() && cfg.has_api_key {
                            SoloistStatus::Stopped
                        } else {
                            SoloistStatus::NotConfigured
                        };
                        let (_, kbps) = quality_to_bitrate(active_tier);
                        mutate_snap(&snap, &update_tx, |s| {
                            s.play_state = PlayState::Stopped;
                            s.soloist_status = stopped_status;
                            s.soloist_logged_in = false;
                            s.soloist_is_active = false;
                            s.soloist_pid = None;
                            s.context_uri = None;
                            s.is_dj_active = false;
                            clear_snapshot_queue(s);
                            s.codec = "VORBIS".to_string();
                            s.bitrate_kbps = kbps;
                            s.busy_message = Some("Stopped Spotify Soloist engine.".to_string());
                        });
                    }
                }
            }
        }
    }
}
