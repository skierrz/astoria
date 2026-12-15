//! Native Spotify Premium backend for Audia built on `librespot` v0.8 + Official Spotify Soloist.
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

pub mod oauth;
pub mod soloist;
pub mod web_api;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use audia_audio::{ExternalPcmSink, PlayState, SharedAudioBus};
use audia_providers::{ProviderId, QualityTier, Track, TrackSource};
use librespot_connect::{ConnectConfig, Spirc};
use librespot_core::authentication::Credentials;
use librespot_core::cache::Cache;
use librespot_core::config::{DeviceType, SessionConfig};
use librespot_core::session::Session;
use librespot_core::SpotifyUri;
use librespot_metadata::audio::{AudioFileFormat, UniqueFields};
use librespot_metadata::{Metadata, Playlist as MetaPlaylist, Track as MetaTrack};
use librespot_playback::audio_backend::{Sink, SinkError, SinkResult};
use librespot_playback::config::{Bitrate, PlayerConfig};
use librespot_playback::convert::Converter;
use librespot_playback::decoder::AudioPacket;
use librespot_playback::mixer::{Mixer, MixerConfig, NoOpVolume};
use librespot_playback::player::{Player, PlayerEvent};
use librespot_protocol::autoplay_context_request::AutoplayContextRequest;
use reqwest::Method;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::{watch, Notify, Semaphore};
use tokio::task::JoinSet;

pub use oauth::{encode_query_component, OAuthError, DEFAULT_OAUTH_TIMEOUT};
pub use soloist::{SoloistConfigInfo, SoloistStatus, SOLOIST_DOCS_URL};
pub use web_api::{
    extract_radio_track_uris, extract_spotify_uris, parse_connect_cluster_json, parse_devices_json,
    parse_playlists_json, parse_retry_after_secs, parse_search_tracks_json,
    parse_track_wrapper_page_json, SpotifyDevice,
};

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

const MAX_PLAYLIST_COUNT: usize = 80;
const MAX_PLAYLIST_TRACKS: usize = 80;
const MAX_LIKED_TRACKS: usize = 60;
const MAX_SEARCH_TRACKS: usize = 25;
const MAX_RECENT_TRACKS: usize = 25;
const METADATA_CONCURRENCY: usize = 10;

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
}

#[derive(Debug, Clone)]
pub struct SpotifyNowPlaying {
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: f64,
}

#[derive(Debug, Clone)]
pub struct SpotifySnapshot {
    pub auth: SpotifyAuthState,
    pub play_state: PlayState,
    pub now_playing: Option<SpotifyNowPlaying>,
    pub position_secs: f64,
    pub codec: String,
    pub bitrate_kbps: u32,
    pub playlists: Vec<SpotifyPlaylistSummary>,
    pub active_tracks_label: String,
    pub active_tracks: Vec<Track>,
    pub busy_message: Option<String>,
    pub track_finished_seq: u64,
    // Official Spotify Soloist (Lossless 24-bit/44.1 kHz FLAC) state
    pub soloist_status: SoloistStatus,
    pub soloist_binary_installed: bool,
    pub soloist_has_api_key: bool,
    pub soloist_supported_platform: bool,
    pub soloist_logged_in: bool,
    pub soloist_is_active: bool,
    pub audio_key_blocked: bool,
    // Connect, Jam & external target state
    pub devices: Vec<SpotifyDevice>,
    pub active_device_id: Option<String>,
    pub active_device_name: Option<String>,
    pub shuffle: bool,
    pub repeat_context: bool,
    pub repeat_track: bool,
    pub autoplay_enabled: bool,
    pub autoplay_tracks: Vec<Track>,
    pub autoplay_seq: u64,
    pub session_client_name: Option<String>,
    pub session_client_brand: Option<String>,
    pub session_client_model: Option<String>,
}

impl Default for SpotifySnapshot {
    fn default() -> Self {
        Self {
            auth: SpotifyAuthState::SignedOut,
            play_state: PlayState::Stopped,
            now_playing: None,
            position_secs: 0.0,
            codec: "VORBIS".to_string(),
            bitrate_kbps: 320,
            playlists: Vec::new(),
            active_tracks_label: "Library".to_string(),
            active_tracks: Vec::new(),
            busy_message: None,
            track_finished_seq: 0,
            soloist_status: SoloistStatus::NotConfigured,
            soloist_binary_installed: false,
            soloist_has_api_key: false,
            soloist_supported_platform: soloist::official_cdn_asset().is_some(),
            soloist_logged_in: false,
            soloist_is_active: false,
            audio_key_blocked: false,
            devices: Vec::new(),
            active_device_id: None,
            active_device_name: None,
            shuffle: false,
            repeat_context: false,
            repeat_track: false,
            autoplay_enabled: true,
            autoplay_tracks: Vec::new(),
            autoplay_seq: 0,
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
    Play,
    Pause,
    Stop,
    SeekMs(u32),
    NextConnect,
    PrevConnect,
    SetVolume(f32),
    SetQuality(QualityTier),
    SetNormalize(bool),
    SetShuffle(bool),
    SetRepeat { context: bool, track: bool },
    SetAutoplay(bool),
    LoadDevices,
    TransferPlayback(String),
    RefreshPlaylists,
    LoadPlaylistTracks { id: String, name: String },
    LoadLikedSongs,
    LoadRecentlyPlayed,
    Search(String),
    StartTrackRadio { uri: String, title: String },
    FetchAutoplayNext { context_uri: String, recent_uris: Vec<String> },
    SoloistDownload,
    SoloistSetBinaryPath(PathBuf),
    SoloistSaveApiKey(String),
    SoloistClearApiKey,
    SoloistStart,
    SoloistStop,
    Shutdown,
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
    shutdown_notify: Arc<Notify>,
    shutdown_done: Arc<(Mutex<bool>, Condvar)>,
    worker_handle: Mutex<Option<thread::JoinHandle<()>>>,
}

impl SpotifyWorkerControl {
    fn shutdown(&self) {
        self.oauth_cancel.store(true, Ordering::Relaxed);
        self.shutdown_requested.store(true, Ordering::Release);
        self.shutdown_notify.notify_waiters();
        let _ = self.tx.send(SpotifyCmd::Shutdown);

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
        let shutdown_notify = Arc::new(Notify::new());
        let shutdown_done = Arc::new((Mutex::new(false), Condvar::new()));

        let snap_clone = Arc::clone(&snap);
        let update_clone = update_tx.clone();
        let cancel_clone = Arc::clone(&oauth_cancel);
        let shutdown_req_clone = Arc::clone(&shutdown_requested);
        let shutdown_notify_clone = Arc::clone(&shutdown_notify);
        let shutdown_done_clone = Arc::clone(&shutdown_done);
        let clamped_volume = volume.clamp(0.0, 1.0);

        let handle = thread::Builder::new()
            .name("audia-spotify".to_string())
            .spawn(move || {
                let _done_guard = WorkerDoneSignal(shutdown_done_clone);
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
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
                    shutdown_notify_clone,
                    quality,
                    normalize,
                    clamped_volume,
                ));
                rt.shutdown_timeout(Duration::from_millis(500));
            })
            .expect("spawn spotify worker");

        let control = Arc::new(SpotifyWorkerControl {
            tx,
            oauth_cancel,
            shutdown_requested,
            shutdown_notify,
            shutdown_done,
            worker_handle: Mutex::new(Some(handle)),
        });

        let mgr = Self {
            control,
            snap,
            update_tx,
        };
        mgr.try_auto_sign_in();
        mgr
    }

    /// Cleanly terminates the Spotify worker and any running Soloist child process, waiting up
    /// to 2 seconds for exit. Safe to call multiple times.
    pub fn shutdown(&self) {
        self.control.shutdown();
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

    pub fn set_shuffle(&self, enabled: bool) {
        let _ = self.control.tx.send(SpotifyCmd::SetShuffle(enabled));
    }

    pub fn set_repeat(&self, context: bool, track: bool) {
        let _ = self.control.tx.send(SpotifyCmd::SetRepeat { context, track });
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

    /// Queries native `spclient` `/connect-state/v1/cluster` to populate `SpotifySnapshot::devices`.
    pub fn load_devices(&self) {
        let _ = self.control.tx.send(SpotifyCmd::LoadDevices);
    }

    /// Transfers Spotify playback to `device_id` via native `spclient.transfer`.
    /// Works for routing back to `"Audia"` or to an external lossless Spotify Connect device.
    pub fn transfer_playback(&self, device_id: String) {
        let _ = self.control.tx.send(SpotifyCmd::TransferPlayback(device_id));
    }

    pub fn refresh_playlists(&self) {
        let _ = self.control.tx.send(SpotifyCmd::RefreshPlaylists);
    }

    pub fn load_playlist_tracks(&self, id: String, name: String) {
        let _ = self.control.tx.send(SpotifyCmd::LoadPlaylistTracks { id, name });
    }

    pub fn load_liked_songs(&self) {
        let _ = self.control.tx.send(SpotifyCmd::LoadLikedSongs);
    }

    pub fn load_recently_played(&self) {
        let _ = self.control.tx.send(SpotifyCmd::LoadRecentlyPlayed);
    }

    pub fn search(&self, query: String) {
        let _ = self.control.tx.send(SpotifyCmd::Search(query));
    }

    pub fn start_track_radio(&self, uri: String, title: String) {
        let _ = self.control.tx.send(SpotifyCmd::StartTrackRadio { uri, title });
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
    /// into Audia's local data directory and starts it if an API key is already saved.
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

/// Maps a unified Audia [`QualityTier`] to Spotify's native Vorbis bitrate in kbps.
pub fn quality_to_bitrate_kbps(tier: QualityTier) -> u32 {
    quality_to_bitrate(tier).1
}

fn quality_to_bitrate(tier: QualityTier) -> (Bitrate, u32) {
    match tier {
        QualityTier::Highest => (Bitrate::Bitrate320, 320),
        QualityTier::High => (Bitrate::Bitrate160, 160),
        QualityTier::Medium | QualityTier::DataSaver => (Bitrate::Bitrate96, 96),
    }
}

/// Routes decoded `librespot` PCM straight through `audia-audio`'s 10-band EQ + FFT + `cpal`.
struct AudiaSpotifySink {
    pcm: ExternalPcmSink,
}

impl AudiaSpotifySink {
    fn new(bus: SharedAudioBus) -> Self {
        Self {
            pcm: ExternalPcmSink::new(bus),
        }
    }
}

impl Sink for AudiaSpotifySink {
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

struct AudiaMixer {
    vol: AtomicU16,
    bus: SharedAudioBus,
}

impl AudiaMixer {
    fn new(bus: SharedAudioBus) -> Self {
        let initial = (bus.dsp_snapshot().volume.clamp(0.0, 1.0) * 65535.0).round() as u16;
        Self {
            vol: AtomicU16::new(initial),
            bus,
        }
    }
}

impl Mixer for AudiaMixer {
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
    base.join("audia").join("spotify_cache")
}

struct LiveSpotify {
    session: Session,
    player: Arc<Player>,
    spirc: Option<Spirc>,
    local_device_id: String,
    external_target_device_id: Arc<Mutex<Option<String>>>,
    legacy_audio_key_verified: bool,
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

    fn shutdown_spirc(&mut self) {
        if let Some(spirc) = self.spirc.take() {
            let _ = spirc.shutdown();
        }
    }

    async fn send_connect_command(
        &self,
        target_device_id: &str,
        command: serde_json::Value,
    ) -> Result<(), String> {
        let ep = format!(
            "/connect-state/v1/player/command/from/{}/to/{}",
            self.local_device_id, target_device_id
        );
        let body = serde_json::json!({ "command": command }).to_string();
        self.session
            .spclient()
            .request_as_json(&Method::POST, &ep, None, Some(&body))
            .await
            .map(|_| ())
            .map_err(|e| format!("Connect command failed: {e}"))
    }

    async fn shutdown(self) {
        if let Some(spirc) = self.spirc {
            let _ = spirc.shutdown();
        }
        self.player.stop();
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

    let player_cfg = PlayerConfig {
        bitrate,
        normalisation,
        ..PlayerConfig::default()
    };

    let bus_for_sink = audio_bus.clone();
    let player = Player::new(player_cfg, session.clone(), Box::new(NoOpVolume), move || {
        Box::new(AudiaSpotifySink::new(bus_for_sink.clone()))
    });

    let external_target_device_id = Arc::new(Mutex::new(None::<String>));

    // Spawn player event listener updating SpotifySnapshot live
    let mut ev_rx = player.get_player_event_channel();
    let snap_ev = Arc::clone(&snap);
    let update_ev = update_tx.clone();
    let pos_ev = Arc::clone(&pos_tracker);
    let notify_ev = Arc::clone(&play_notify);
    let ext_ev = Arc::clone(&external_target_device_id);
    let local_id_ev = local_device_id.clone();
    tokio::spawn(async move {
        while let Some(ev) = ev_rx.recv().await {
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
                    mutate_snap(&snap_ev, &update_ev, |s| {
                        s.now_playing = Some(SpotifyNowPlaying {
                            uri: audio_item.uri.clone(),
                            title: audio_item.name.clone(),
                            artist,
                            album,
                            duration_secs: audio_item.duration_ms as f64 / 1000.0,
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
                        s.active_device_id = Some(local_id_ev.clone());
                        s.active_device_name = Some("Audia".to_string());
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

    // Register Audia as a native Spotify Connect receiver ("Audia") only when Soloist is not
    // managing the "Audia" Connect device (prevents duplicate Connect entries).
    let spirc = if enable_spirc {
        let connect_cfg = ConnectConfig {
            name: "Audia".to_string(),
            device_type: DeviceType::Computer,
            ..ConnectConfig::default()
        };
        let mixer: Arc<dyn Mixer> = Arc::new(AudiaMixer::new(audio_bus));
        match Spirc::new(connect_cfg, session.clone(), creds, player.clone(), mixer).await {
            Ok((spirc, task)) => {
                tokio::spawn(task);
                Some(spirc)
            }
            Err(e) => {
                eprintln!("audia-spotify: Spirc Connect init warning: {e}");
                None
            }
        }
    } else {
        None
    };

    mutate_snap(&snap, &update_tx, |s| {
        s.auth = SpotifyAuthState::Connected { username };
        if !s.soloist_is_active {
            s.active_device_id = Some(local_device_id.clone());
            s.active_device_name = Some("Audia".to_string());
        }
        if s.soloist_status != SoloistStatus::NeedsPairing {
            s.busy_message = None;
        }
    });

    Ok(LiveSpotify {
        session,
        player,
        spirc,
        local_device_id,
        external_target_device_id,
        legacy_audio_key_verified: false,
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

async fn refresh_playlists_into(
    session: Session,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
) {
    let bytes = match session
        .spclient()
        .get_rootlist(0, Some(MAX_PLAYLIST_COUNT))
        .await
    {
        Ok(b) => b,
        Err(e) => {
            mutate_snap_if_connected(&snap, &update_tx, |s| {
                s.busy_message = Some(format!("Playlists load failed: {e}"));
            });
            return;
        }
    };

    let uris = extract_spotify_uris(&bytes, "playlist", MAX_PLAYLIST_COUNT);
    if uris.is_empty() {
        mutate_snap_if_connected(&snap, &update_tx, |s| {
            s.playlists.clear();
            if s.soloist_status != SoloistStatus::NeedsPairing && !s.audio_key_blocked {
                s.busy_message = None;
            }
        });
        return;
    }

    let sem = Arc::new(Semaphore::new(METADATA_CONCURRENCY));
    let mut set = JoinSet::new();
    for (idx, uri) in uris.into_iter().enumerate() {
        let sess = session.clone();
        let permit_sem = Arc::clone(&sem);
        set.spawn(async move {
            let _permit = permit_sem.acquire_owned().await.ok()?;
            let sp_uri = SpotifyUri::from_uri(&uri).ok()?;
            let pl = MetaPlaylist::get(&sess, &sp_uri).await.ok()?;
            let id = pl.id.to_id().ok().unwrap_or_else(|| {
                uri.strip_prefix("spotify:playlist:")
                    .unwrap_or(&uri)
                    .to_string()
            });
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
            Some((
                idx,
                SpotifyPlaylistSummary {
                    id,
                    name,
                    owner,
                    track_count: pl.length.max(0) as u32,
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
    let playlists: Vec<SpotifyPlaylistSummary> = resolved.into_iter().map(|(_, p)| p).collect();

    mutate_snap_if_connected(&snap, &update_tx, |s| {
        s.playlists = playlists;
        if s.soloist_status != SoloistStatus::NeedsPairing && !s.audio_key_blocked {
            s.busy_message = None;
        }
    });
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
            match parse_connect_cluster_json(&raw) {
                Ok((devices, active_id)) => {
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
                        if active_id.is_some() && !s.soloist_is_active {
                            s.active_device_id = active_id;
                            s.active_device_name = active_name;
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
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
) {
    let user = session.username();
    let col_uri = format!("spotify:user:{user}:collection");
    match session.spclient().get_context(&col_uri).await {
        Ok(ctx) => {
            let mut uris = Vec::new();
            let mut seen = HashSet::new();
            for page in &ctx.pages {
                for tr in &page.tracks {
                    let u = tr.uri();
                    if u.starts_with("spotify:track:") && seen.insert(u.to_string()) {
                        uris.push(u.to_string());
                        if uris.len() >= MAX_LIKED_TRACKS {
                            break;
                        }
                    }
                }
                if uris.len() >= MAX_LIKED_TRACKS {
                    break;
                }
            }
            let tracks = resolve_track_uris_concurrent(&session, &uris, MAX_LIKED_TRACKS).await;
            mutate_snap_if_connected(&snap, &update_tx, |s| {
                s.active_tracks_label = "Liked Songs".to_string();
                s.active_tracks = tracks;
                if s.soloist_status != SoloistStatus::NeedsPairing && !s.audio_key_blocked {
                    s.busy_message = None;
                }
            });
        }
        Err(e) => {
            mutate_snap_if_connected(&snap, &update_tx, |s| {
                s.busy_message = Some(format!("Liked Songs failed: {e}"));
            });
        }
    }
}

fn spawn_initial_library_refresh(
    session: Session,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
) {
    tokio::spawn(async move {
        let s1 = session.clone();
        let s2 = session.clone();
        let s3 = session;
        tokio::join!(
            refresh_playlists_into(s1, Arc::clone(&snap), update_tx.clone()),
            load_liked_tracks_into(s2, Arc::clone(&snap), update_tx.clone()),
            refresh_devices_into(s3, snap, update_tx),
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
    downloading: bool,
}

impl SoloistSupervisor {
    fn new() -> Self {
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
            downloading: false,
        }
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
        self.logged_in = false;
        self.is_active = false;
        self.was_playing = false;
        self.last_pos_secs = 0.0;
        self.last_dur_secs = 0.0;
    }

    async fn launch_spawn(
        &mut self,
        active_tier: QualityTier,
        normalize_enabled: bool,
        volume_pct: u8,
        snap: &Arc<Mutex<SpotifySnapshot>>,
        update_tx: &watch::Sender<u64>,
        explicit_request: bool,
    ) -> bool {
        let cfg = sync_soloist_config_snap(snap, update_tx);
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
    shutdown_notify: Arc<Notify>,
    initial_quality: QualityTier,
    initial_normalize: bool,
    initial_volume: f32,
) {
    let mut live: Option<LiveSpotify> = None;
    let mut active_oauth_cancel: Option<Arc<AtomicBool>> = None;
    let mut soloist = SoloistSupervisor::new();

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
            initial_quality,
            initial_normalize,
            initial_volume,
            &mut live,
            &mut active_oauth_cancel,
            &mut soloist,
        ) => {}
        _ = shutdown_fut => {}
    }

    // Unconditional cleanup so Soloist child processes and OAuth listeners are never orphaned
    // on app exit, even if shutdown arrived during an in-flight network request.
    oauth_cancel.store(true, Ordering::Relaxed);
    if let Some(c) = active_oauth_cancel.take() {
        c.store(true, Ordering::Relaxed);
    }
    soloist.stop_and_cancel().await;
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
    initial_quality: QualityTier,
    initial_normalize: bool,
    initial_volume: f32,
    live: &mut Option<LiveSpotify>,
    active_oauth_cancel: &mut Option<Arc<AtomicBool>>,
    soloist: &mut SoloistSupervisor,
) {
    let mut active_tier = initial_quality;
    let mut normalize_enabled = initial_normalize;
    let mut volume_pct: u8 = (initial_volume.clamp(0.0, 1.0) * 100.0).round() as u8;
    let pos_tracker = Arc::new(Mutex::new(PositionTracker::new()));
    let play_notify = Arc::new(Notify::new());

    let (oauth_done_tx, mut oauth_done_rx) =
        mpsc::unbounded_channel::<(u64, Result<oauth::OAuthTokenResult, OAuthError>)>();
    let mut oauth_attempt_id: u64 = 0;
    let mut active_oauth_id: Option<u64> = None;

    let (soloist_dl_tx, mut soloist_dl_rx) = mpsc::unbounded_channel::<Result<PathBuf, String>>();

    // Auto-start Official Spotify Soloist on boot if already configured (binary + API key)
    if !shutdown_requested.load(Ordering::Acquire) {
        let _ = soloist
            .launch_spawn(
                active_tier,
                normalize_enabled,
                volume_pct,
                &snap,
                &update_tx,
                false,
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
                                l.player.stop();
                            }
                            soloist
                                .launch_spawn(
                                    active_tier,
                                    normalize_enabled,
                                    volume_pct,
                                    &snap,
                                    &update_tx,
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
                            l.player.stop();
                        }
                        soloist.running = Some(sol);
                        soloist.ev_rx = Some(ev_rx);
                        soloist.logged_in = false;
                        soloist.is_active = false;
                        soloist.was_playing = false;
                    }
                    Err(e) => {
                        let is_expired = e == "BUILD_EXPIRED";
                        let (_, kbps) = quality_to_bitrate(active_tier);
                        mutate_snap(&snap, &update_tx, |s| {
                            s.codec = "VORBIS".to_string();
                            s.bitrate_kbps = kbps;
                            s.soloist_logged_in = false;
                            s.soloist_is_active = false;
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
                        // Re-apply latest desired volume so changes made while starting are not lost.
                        if let Some(ref sol) = soloist.running {
                            sol.send(soloist::SoloistWsCmd::SetVolume(volume_pct));
                        }
                    }
                    soloist::SoloistDriverMsg::Event(ev) => match ev {
                        soloist::SoloistEvent::AuthState {
                            logged_in,
                            is_active,
                            ..
                        } => {
                            soloist.logged_in = logged_in;
                            soloist.is_active = is_active;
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
                                        s.active_device_name = Some("Audia (Soloist)".to_string());
                                    }
                                    s.busy_message = None;
                                } else {
                                    s.soloist_status = SoloistStatus::NeedsPairing;
                                    s.busy_message = Some(
                                        "Soloist ready to pair: select \"Audia\" once in the Spotify app (Devices)."
                                            .to_string(),
                                    );
                                }
                            });
                        }
                        soloist::SoloistEvent::PlaybackState {
                            play_state,
                            buffering,
                            item,
                            position,
                            volume_pct: vol_opt,
                            is_active,
                            shuffle,
                            repeat_context,
                            repeat_track,
                        } => {
                            let tracked_pos = pos_tracker
                                .lock()
                                .map(|p| p.current_secs())
                                .unwrap_or(soloist.last_pos_secs);
                            let is_advancing = play_state == PlayState::Playing && !buffering;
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

                            let updated_pos = if let Some(secs) = new_pos_secs {
                                soloist.last_pos_secs = secs;
                                if let Ok(mut p) = pos_tracker.lock() {
                                    p.set(is_advancing, secs);
                                }
                                secs
                            } else {
                                let fallback = if play_state == PlayState::Stopped {
                                    0.0
                                } else {
                                    tracked_pos
                                };
                                if let Ok(mut p) = pos_tracker.lock() {
                                    p.set(is_advancing, fallback);
                                }
                                fallback
                            };
                            if is_advancing {
                                play_notify.notify_one();
                            }

                            if let Some(ref tr) = item {
                                soloist.last_dur_secs = tr.duration_secs;
                            }
                            if let Some(act) = is_active {
                                soloist.is_active = act;
                            }
                            if let Some(vp) = vol_opt {
                                volume_pct = vp;
                            }
                            let (codec, kbps) = soloist::quality_tier_to_soloist_telemetry(active_tier);
                            if ended_naturally {
                                soloist.was_playing = false;
                            }

                            mutate_snap(&snap, &update_tx, |s| {
                                s.play_state = play_state;
                                s.position_secs = updated_pos;
                                s.codec = codec.to_string();
                                s.bitrate_kbps = kbps;
                                if let Some(tr) = item {
                                    s.now_playing = Some(SpotifyNowPlaying {
                                        uri: tr.uri,
                                        title: tr.title,
                                        artist: tr.artist,
                                        album: tr.album,
                                        duration_secs: tr.duration_secs,
                                    });
                                }
                                if let Some(sh) = shuffle {
                                    s.shuffle = sh;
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
                                        s.active_device_name = Some("Audia (Soloist)".to_string());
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
                                soloist.last_dur_secs = tr.duration_secs;
                                soloist.last_pos_secs = 0.0;
                                if let Ok(mut p) = pos_tracker.lock() {
                                    let playing = p.playing;
                                    p.set(playing, 0.0);
                                }
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.position_secs = 0.0;
                                    s.now_playing = Some(SpotifyNowPlaying {
                                        uri: tr.uri,
                                        title: tr.title,
                                        artist: tr.artist,
                                        album: tr.album,
                                        duration_secs: tr.duration_secs,
                                    });
                                });
                            }
                        }
                        soloist::SoloistEvent::PositionSync(pos) => {
                            let playing = pos_tracker.lock().map(|p| p.playing).unwrap_or(false);
                            let secs = pos.interpolated_secs(playing);
                            soloist.last_pos_secs = secs;
                            if let Ok(mut p) = pos_tracker.lock() {
                                p.set(playing, secs);
                            }
                            mutate_snap(&snap, &update_tx, |s| {
                                s.position_secs = secs;
                            });
                        }
                        soloist::SoloistEvent::VolumeChanged(v) => {
                            volume_pct = v;
                        }
                        soloist::SoloistEvent::DeviceChanged { is_active } => {
                            soloist.is_active = is_active;
                            mutate_snap(&snap, &update_tx, |s| {
                                s.soloist_is_active = is_active;
                                if is_active {
                                    s.active_device_name = Some("Audia (Soloist)".to_string());
                                }
                            });
                        }
                        soloist::SoloistEvent::OptionsChanged {
                            shuffle,
                            repeat_context,
                            repeat_track,
                        } => {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.shuffle = shuffle;
                                s.repeat_context = repeat_context;
                                s.repeat_track = repeat_track;
                            });
                        }
                        soloist::SoloistEvent::Error(msg) => {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some(format!("Soloist: {msg}"));
                            });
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
                        soloist.ev_rx = None;
                        soloist.logged_in = false;
                        soloist.is_active = false;
                        soloist.was_playing = false;
                        soloist.last_pos_secs = 0.0;
                        soloist.last_dur_secs = 0.0;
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
                        soloist.ev_rx = None;
                        soloist.logged_in = false;
                        soloist.is_active = false;
                        soloist.was_playing = false;
                        soloist.last_pos_secs = 0.0;
                        soloist.last_dur_secs = 0.0;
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
                        )
                        .await
                        {
                            Ok(l) => {
                                let sess = l.session.clone();
                                *live = Some(l);
                                spawn_initial_library_refresh(
                                    sess,
                                    Arc::clone(&snap),
                                    update_tx.clone(),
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
                                )
                                .await
                                {
                                    Ok(l) => {
                                        let sess = l.session.clone();
                                        *live = Some(l);
                                        spawn_initial_library_refresh(
                                            sess,
                                            Arc::clone(&snap),
                                            update_tx.clone(),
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
                                let cmd = serde_json::json!({
                                    "endpoint": "play",
                                    "context": {
                                        "uri": uri,
                                        "url": format!("context://{uri}"),
                                        "pages": [{ "tracks": [{ "uri": uri }] }]
                                    }
                                });
                                if let Err(e) = l.send_connect_command(&ext_id, cmd).await {
                                    mutate_snap(&snap, &update_tx, |s| {
                                        s.busy_message = Some(format!("Remote play failed: {e}"));
                                    });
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
                                if !soloist.is_active {
                                    sol.send(soloist::SoloistWsCmd::Activate);
                                }
                                sol.send(soloist::SoloistWsCmd::Play { uri: Some(uri) });
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.audio_key_blocked = false;
                                    s.busy_message = None;
                                });
                            } else {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.busy_message = Some(
                                        "Pair \"Audia\" once in the Spotify app (Devices -> Audia) to unlock Soloist playback."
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
                                l.player.load(track_uri, true, 0);
                            }
                            Err(e) => {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.busy_message = Some(format!("Invalid Spotify URI: {e}"));
                                });
                            }
                        }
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
                                soloist.manual_stop = false;
                                if !soloist.is_active {
                                    sol.send(soloist::SoloistWsCmd::Activate);
                                }
                                sol.send(soloist::SoloistWsCmd::Play { uri: None });
                            }
                        } else if let Some(l) = live.as_ref() {
                            l.player.play();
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
                        }
                        if let Some(ref sol) = soloist.running {
                            sol.send(soloist::SoloistWsCmd::Pause);
                        }
                        if let Some(l) = live.as_ref() {
                            l.player.pause();
                        }
                    }
                    SpotifyCmd::Stop => {
                        soloist.manual_stop = true;
                        soloist.was_playing = false;
                        if let Some(ref sol) = soloist.running {
                            sol.send(soloist::SoloistWsCmd::Pause);
                            if let Ok(mut p) = pos_tracker.lock() {
                                p.set(false, 0.0);
                            }
                            mutate_snap(&snap, &update_tx, |s| {
                                s.play_state = PlayState::Stopped;
                                s.position_secs = 0.0;
                            });
                        }
                        if let Some(l) = live.as_ref() {
                            l.player.stop();
                        }
                    }
                    SpotifyCmd::SeekMs(ms) => {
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
                        } else if let Some(l) = live.as_ref() {
                            l.player.seek(ms);
                        }
                    }
                    SpotifyCmd::NextConnect => {
                        soloist.manual_stop = true;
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
                        volume_pct = (vol.clamp(0.0, 1.0) * 100.0).round() as u8;
                        if let Some(ref sol) = soloist.running {
                            sol.send(soloist::SoloistWsCmd::SetVolume(volume_pct));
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
                                    )
                                    .await
                                    {
                                        Ok(new_live) => {
                                            let sess = new_live.session.clone();
                                            *live = Some(new_live);
                                            tokio::spawn(refresh_devices_into(
                                                sess,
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
                        if changed && (soloist.running.is_some() || soloist.active_spawn_id.is_some()) {
                            soloist.manual_stop = true;
                            soloist
                                .launch_spawn(
                                    active_tier,
                                    normalize_enabled,
                                    volume_pct,
                                    &snap,
                                    &update_tx,
                                    false,
                                )
                                .await;
                        }
                    }
                    SpotifyCmd::SetShuffle(enabled) => {
                        mutate_snap(&snap, &update_tx, |s| {
                            s.shuffle = enabled;
                        });
                        if let Some(ext_id) = live.as_ref().and_then(|l| l.active_external_device()) {
                            if let Some(l) = live.as_ref() {
                                let _ = l
                                    .send_connect_command(
                                        &ext_id,
                                        serde_json::json!({
                                            "endpoint": "set_shuffling_context",
                                            "value": enabled
                                        }),
                                    )
                                    .await;
                            }
                        } else if let Some(ref sol) = soloist.running {
                            sol.send(soloist::SoloistWsCmd::SetShuffle(enabled));
                        } else if let Some(spirc) = live.as_ref().and_then(|l| l.spirc.as_ref()) {
                            let _ = spirc.shuffle(enabled);
                        }
                    }
                    SpotifyCmd::SetRepeat { context, track } => {
                        mutate_snap(&snap, &update_tx, |s| {
                            s.repeat_context = context;
                            s.repeat_track = track;
                        });
                        if let Some(ext_id) = live.as_ref().and_then(|l| l.active_external_device()) {
                            if let Some(l) = live.as_ref() {
                                let _ = l
                                    .send_connect_command(
                                        &ext_id,
                                        serde_json::json!({
                                            "endpoint": "set_repeating_context",
                                            "value": context
                                        }),
                                    )
                                    .await;
                                let _ = l
                                    .send_connect_command(
                                        &ext_id,
                                        serde_json::json!({
                                            "endpoint": "set_repeating_track",
                                            "value": track
                                        }),
                                    )
                                    .await;
                            }
                        } else if let Some(ref sol) = soloist.running {
                            sol.send(soloist::SoloistWsCmd::SetRepeatContext(context));
                            sol.send(soloist::SoloistWsCmd::SetRepeatTrack(track));
                        } else if let Some(spirc) = live.as_ref().and_then(|l| l.spirc.as_ref()) {
                            let _ = spirc.repeat(context);
                            let _ = spirc.repeat_track(track);
                        }
                    }
                    SpotifyCmd::SetAutoplay(enabled) => {
                        mutate_snap(&snap, &update_tx, |s| {
                            s.autoplay_enabled = enabled;
                        });
                    }
                    SpotifyCmd::LoadDevices => {
                        if let Some(l) = live.as_ref() {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Refreshing Connect devices...".to_string());
                            });
                            refresh_devices_into(l.session.clone(), Arc::clone(&snap), update_tx.clone()).await;
                        }
                    }
                    SpotifyCmd::TransferPlayback(device_id) => {
                        let Some(l) = live.as_ref() else { continue };
                        let trimmed = device_id.trim().to_string();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let (from_id, target_name) = snap
                            .lock()
                            .ok()
                            .map(|s| {
                                let from = s
                                    .active_device_id
                                    .clone()
                                    .unwrap_or_else(|| l.local_device_id.clone());
                                let name = s
                                    .devices
                                    .iter()
                                    .find(|d| d.id == trimmed)
                                    .map(|d| d.name.clone())
                                    .unwrap_or_else(|| "Connect device".to_string());
                                (from, name)
                            })
                            .unwrap_or_else(|| {
                                (l.local_device_id.clone(), "Connect device".to_string())
                            });

                        mutate_snap(&snap, &update_tx, |s| {
                            s.busy_message = Some(format!("Transferring playback to {target_name}..."));
                        });

                        match l.session.spclient().transfer(&from_id, &trimmed, None).await {
                            Ok(_) => {
                                let is_local = trimmed == l.local_device_id
                                    || target_name.eq_ignore_ascii_case("Audia");
                                if is_local {
                                    l.set_external_device(None);
                                    if let Some(ref sol) = soloist.running {
                                        sol.send(soloist::SoloistWsCmd::Activate);
                                    }
                                } else {
                                    l.player.pause();
                                    if let Some(ref sol) = soloist.running {
                                        sol.send(soloist::SoloistWsCmd::Pause);
                                    }
                                    l.set_external_device(Some(trimmed.clone()));
                                }
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.active_device_id = Some(trimmed);
                                    s.active_device_name = Some(target_name);
                                    s.busy_message = None;
                                });
                                tokio::time::sleep(Duration::from_millis(350)).await;
                                refresh_devices_into(l.session.clone(), Arc::clone(&snap), update_tx.clone()).await;
                            }
                            Err(e) => {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.busy_message = Some(format!("Transfer failed: {e}"));
                                });
                            }
                        }
                    }
                    SpotifyCmd::RefreshPlaylists => {
                        if let Some(l) = live.as_ref() {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Loading playlists...".to_string());
                            });
                            refresh_playlists_into(l.session.clone(), Arc::clone(&snap), update_tx.clone()).await;
                        }
                    }
                    SpotifyCmd::LoadPlaylistTracks { id, name } => {
                        let Some(l) = live.as_ref() else { continue };
                        mutate_snap(&snap, &update_tx, |s| {
                            s.busy_message = Some(format!("Loading {name}..."));
                        });
                        let full_uri = if id.starts_with("spotify:") {
                            id
                        } else {
                            format!("spotify:playlist:{id}")
                        };
                        let Ok(sp_uri) = SpotifyUri::from_uri(&full_uri) else {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Invalid Spotify playlist URI.".to_string());
                            });
                            continue;
                        };
                        match MetaPlaylist::get(&l.session, &sp_uri).await {
                            Ok(pl) => {
                                let uris: Vec<String> = pl
                                    .tracks()
                                    .filter_map(|u| match u {
                                        SpotifyUri::Track { .. } => {
                                            u.to_id().ok().map(|id| format!("spotify:track:{id}"))
                                        }
                                        _ => None,
                                    })
                                    .take(MAX_PLAYLIST_TRACKS)
                                    .collect();
                                let tracks = resolve_track_uris_concurrent(
                                    &l.session,
                                    &uris,
                                    MAX_PLAYLIST_TRACKS,
                                )
                                .await;
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.active_tracks_label = name;
                                    s.active_tracks = tracks;
                                    s.busy_message = None;
                                });
                            }
                            Err(e) => {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.busy_message = Some(format!("Playlist load failed: {e}"));
                                });
                            }
                        }
                    }
                    SpotifyCmd::LoadLikedSongs => {
                        if let Some(l) = live.as_ref() {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Loading Liked Songs...".to_string());
                            });
                            load_liked_tracks_into(l.session.clone(), Arc::clone(&snap), update_tx.clone()).await;
                        }
                    }
                    SpotifyCmd::LoadRecentlyPlayed => {
                        let Some(l) = live.as_ref() else { continue };
                        mutate_snap(&snap, &update_tx, |s| {
                            s.busy_message = Some("Loading Recently Played...".to_string());
                        });
                        let user = l.session.username();
                        let ep = format!(
                            "/recently-played/v3/user/{user}/recently-played?limit=25&filter=default,collection-new-episodes"
                        );
                        match l.session.spclient().request(&Method::GET, &ep, None, None).await {
                            Ok(bytes) => {
                                let mut track_uris =
                                    extract_spotify_uris(&bytes, "track", MAX_RECENT_TRACKS);
                                let mut seen: HashSet<String> =
                                    track_uris.iter().cloned().collect();

                                if track_uris.len() < MAX_RECENT_TRACKS {
                                    let mut ctx_uris = extract_spotify_uris(&bytes, "playlist", 4);
                                    ctx_uris.extend(extract_spotify_uris(&bytes, "album", 4));
                                    ctx_uris.extend(extract_spotify_uris(&bytes, "artist", 3));

                                    for ctx_uri in ctx_uris.into_iter().take(5) {
                                        if track_uris.len() >= MAX_RECENT_TRACKS {
                                            break;
                                        }
                                        if let Ok(ctx) = l.session.spclient().get_context(&ctx_uri).await {
                                            let mut added_from_ctx = 0usize;
                                            for page in &ctx.pages {
                                                for tr in &page.tracks {
                                                    let u = tr.uri();
                                                    if u.starts_with("spotify:track:")
                                                        && seen.insert(u.to_string())
                                                    {
                                                        track_uris.push(u.to_string());
                                                        added_from_ctx += 1;
                                                        if added_from_ctx >= 5
                                                            || track_uris.len() >= MAX_RECENT_TRACKS
                                                        {
                                                            break;
                                                        }
                                                    }
                                                }
                                                if added_from_ctx >= 5
                                                    || track_uris.len() >= MAX_RECENT_TRACKS
                                                {
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                }

                                let tracks = resolve_track_uris_concurrent(
                                    &l.session,
                                    &track_uris,
                                    MAX_RECENT_TRACKS,
                                )
                                .await;
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.active_tracks_label = "Recently Played".to_string();
                                    s.active_tracks = tracks;
                                    s.busy_message = None;
                                });
                            }
                            Err(e) => {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.busy_message = Some(format!("Recently Played failed: {e}"));
                                });
                            }
                        }
                    }
                    SpotifyCmd::Search(query) => {
                        let Some(l) = live.as_ref() else { continue };
                        let trimmed = query.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        mutate_snap(&snap, &update_tx, |s| {
                            s.busy_message = Some(format!("Searching Spotify: {trimmed}..."));
                        });
                        let encoded = encode_query_component(trimmed);
                        let ctx_uri = format!("spotify:search:{encoded}");
                        match l.session.spclient().get_context(&ctx_uri).await {
                            Ok(ctx) => {
                                let mut uris = Vec::new();
                                let mut seen = HashSet::new();
                                for page in &ctx.pages {
                                    for tr in &page.tracks {
                                        let u = tr.uri();
                                        if u.starts_with("spotify:track:")
                                            && seen.insert(u.to_string())
                                        {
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
                                let tracks = resolve_track_uris_concurrent(
                                    &l.session,
                                    &uris,
                                    MAX_SEARCH_TRACKS,
                                )
                                .await;
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.active_tracks_label = format!("Search: {trimmed}");
                                    s.active_tracks = tracks;
                                    s.busy_message = None;
                                });
                            }
                            Err(e) => {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.busy_message = Some(format!("Search failed: {e}"));
                                });
                            }
                        }
                    }
                    SpotifyCmd::StartTrackRadio { uri, title } => {
                        let Some(l) = live.as_ref() else { continue };
                        mutate_snap(&snap, &update_tx, |s| {
                            s.busy_message = Some(format!("Starting Radio for {title}..."));
                        });
                        let Ok(seed_uri) = SpotifyUri::from_uri(&uri) else {
                            mutate_snap(&snap, &update_tx, |s| {
                                s.busy_message = Some("Invalid track URI for Radio.".to_string());
                            });
                            continue;
                        };
                        let mut uris = match l.session.spclient().get_radio_for_track(&seed_uri).await {
                            Ok(bytes) => extract_radio_track_uris(&bytes, Some(&uri), 25),
                            Err(_) => Vec::new(),
                        };
                        if uris.is_empty() {
                            if let Ok(ap) =
                                resolve_autoplay_uris(&l.session, &uri, vec![uri.clone()], 25).await
                            {
                                uris = ap;
                            }
                        }
                        let tracks = resolve_track_uris_concurrent(&l.session, &uris, 25).await;
                        mutate_snap(&snap, &update_tx, |s| {
                            if tracks.is_empty() {
                                s.busy_message = Some("No Radio recommendations returned.".to_string());
                            } else {
                                s.active_tracks_label = format!("Radio: {title}");
                                s.active_tracks = tracks;
                                s.busy_message = None;
                            }
                        });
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
                        match resolve_autoplay_uris(&l.session, &context_uri, recent_uris, 20).await
                        {
                            Ok(uris) => {
                                let tracks =
                                    resolve_track_uris_concurrent(&l.session, &uris, 20).await;
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.autoplay_tracks = tracks;
                                    s.autoplay_seq = s.autoplay_seq.wrapping_add(1);
                                    s.busy_message = None;
                                });
                            }
                            Err(e) => {
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.busy_message = Some(format!("Autoplay: {e}"));
                                });
                            }
                        }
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
                                        l.player.stop();
                                    }
                                    soloist
                                        .launch_spawn(
                                            active_tier,
                                            normalize_enabled,
                                            volume_pct,
                                            &snap,
                                            &update_tx,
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
                                        l.player.stop();
                                    }
                                    soloist
                                        .launch_spawn(
                                            active_tier,
                                            normalize_enabled,
                                            volume_pct,
                                            &snap,
                                            &update_tx,
                                            true,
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
                            l.player.stop();
                        }
                        soloist
                            .launch_spawn(
                                active_tier,
                                normalize_enabled,
                                volume_pct,
                                &snap,
                                &update_tx,
                                true,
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
