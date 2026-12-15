//! Native Spotify Premium backend for Audia built on `librespot` v0.8.
//!
//! Features:
//! - Cancelable, timeout-safe browser OAuth PKCE sign-in (`http://127.0.0.1:8898/login`)
//!   with local credential caching and pre-flight port checks
//! - Native Ogg Vorbis playback (320 / 160 / 96 kbps) piped directly through `audia-audio`'s
//!   10-band biquad EQ and live FFT spectrum/oscilloscope analyzer
//! - Native first-party `spclient` (`login5` + `client-token` + `librespot-metadata`) for
//!   Playlists, Playlist Tracks, Liked Songs, Recently Played, Search, Track Radio, Autoplay,
//!   and Connect device discovery/transfer (no third-party Web API rate-limit bottlenecks)
//! - Spotify Connect receiver (`Spirc`) named "Audia" plus live Jam/Connect state mirroring
//! - Push-based snapshot notification channel so UI updates immediately without idle polling

pub mod oauth;
pub mod web_api;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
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
use librespot_metadata::audio::UniqueFields;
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
    pub bitrate_kbps: u32,
    pub playlists: Vec<SpotifyPlaylistSummary>,
    pub active_tracks_label: String,
    pub active_tracks: Vec<Track>,
    pub busy_message: Option<String>,
    pub track_finished_seq: u64,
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
            bitrate_kbps: 320,
            playlists: Vec::new(),
            active_tracks_label: "Library".to_string(),
            active_tracks: Vec::new(),
            busy_message: None,
            track_finished_seq: 0,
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

pub struct SpotifyManager {
    tx: UnboundedSender<SpotifyCmd>,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
    oauth_cancel: Arc<AtomicBool>,
}

impl SpotifyManager {
    pub fn start(audio_bus: SharedAudioBus) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let snap = Arc::new(Mutex::new(SpotifySnapshot::default()));
        let (update_tx, _update_rx) = watch::channel(0u64);
        let oauth_cancel = Arc::new(AtomicBool::new(false));
        let snap_clone = Arc::clone(&snap);
        let update_clone = update_tx.clone();
        let cancel_clone = Arc::clone(&oauth_cancel);

        thread::Builder::new()
            .name("audia-spotify".to_string())
            .spawn(move || {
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
                ));
            })
            .expect("spawn spotify worker");

        let mgr = Self {
            tx,
            snap,
            update_tx,
            oauth_cancel,
        };
        mgr.try_auto_sign_in();
        mgr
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
        let _ = self.tx.send(SpotifyCmd::TryAutoSignIn);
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
        let _ = self.tx.send(SpotifyCmd::SignInOAuth { timeout });
    }

    /// Cancels an in-progress browser OAuth flow immediately and frees port `127.0.0.1:8898`.
    pub fn cancel_sign_in(&self) {
        self.oauth_cancel.store(true, Ordering::Relaxed);
        let _ = self.tx.send(SpotifyCmd::CancelSignIn);
    }

    pub fn sign_out(&self) {
        self.oauth_cancel.store(true, Ordering::Relaxed);
        let _ = self.tx.send(SpotifyCmd::SignOut);
    }

    pub fn play_uri(&self, uri: String) {
        let _ = self.tx.send(SpotifyCmd::PlayUri(uri));
    }

    pub fn play(&self) {
        let _ = self.tx.send(SpotifyCmd::Play);
    }

    pub fn pause(&self) {
        let _ = self.tx.send(SpotifyCmd::Pause);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(SpotifyCmd::Stop);
    }

    pub fn seek_secs(&self, secs: f64) {
        let ms = (secs.max(0.0) * 1000.0).round() as u32;
        let _ = self.tx.send(SpotifyCmd::SeekMs(ms));
    }

    pub fn next_connect(&self) {
        let _ = self.tx.send(SpotifyCmd::NextConnect);
    }

    pub fn prev_connect(&self) {
        let _ = self.tx.send(SpotifyCmd::PrevConnect);
    }

    pub fn set_quality(&self, tier: QualityTier) {
        let _ = self.tx.send(SpotifyCmd::SetQuality(tier));
    }

    pub fn set_normalize(&self, enabled: bool) {
        let _ = self.tx.send(SpotifyCmd::SetNormalize(enabled));
    }

    pub fn set_shuffle(&self, enabled: bool) {
        let _ = self.tx.send(SpotifyCmd::SetShuffle(enabled));
    }

    pub fn set_repeat(&self, context: bool, track: bool) {
        let _ = self.tx.send(SpotifyCmd::SetRepeat { context, track });
    }

    pub fn set_autoplay(&self, enabled: bool) {
        mutate_snap(&self.snap, &self.update_tx, |s| {
            s.autoplay_enabled = enabled;
        });
        let _ = self.tx.send(SpotifyCmd::SetAutoplay(enabled));
    }

    pub fn autoplay_enabled(&self) -> bool {
        self.snap
            .lock()
            .map(|s| s.autoplay_enabled)
            .unwrap_or(true)
    }

    /// Queries native `spclient` `/connect-state/v1/cluster` to populate `SpotifySnapshot::devices`.
    pub fn load_devices(&self) {
        let _ = self.tx.send(SpotifyCmd::LoadDevices);
    }

    /// Transfers Spotify playback to `device_id` via native `spclient.transfer`.
    /// Works for routing back to `"Audia"` or to an external lossless Spotify Connect device.
    pub fn transfer_playback(&self, device_id: String) {
        let _ = self.tx.send(SpotifyCmd::TransferPlayback(device_id));
    }

    pub fn refresh_playlists(&self) {
        let _ = self.tx.send(SpotifyCmd::RefreshPlaylists);
    }

    pub fn load_playlist_tracks(&self, id: String, name: String) {
        let _ = self.tx.send(SpotifyCmd::LoadPlaylistTracks { id, name });
    }

    pub fn load_liked_songs(&self) {
        let _ = self.tx.send(SpotifyCmd::LoadLikedSongs);
    }

    pub fn load_recently_played(&self) {
        let _ = self.tx.send(SpotifyCmd::LoadRecentlyPlayed);
    }

    pub fn search(&self, query: String) {
        let _ = self.tx.send(SpotifyCmd::Search(query));
    }

    pub fn start_track_radio(&self, uri: String, title: String) {
        let _ = self.tx.send(SpotifyCmd::StartTrackRadio { uri, title });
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
        let _ = self.tx.send(SpotifyCmd::FetchAutoplayNext {
            context_uri,
            recent_uris: recent_track_uris,
        });
    }
}

impl Drop for SpotifyManager {
    fn drop(&mut self) {
        self.oauth_cancel.store(true, Ordering::Relaxed);
        let _ = self.tx.send(SpotifyCmd::Shutdown);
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
        let mut finish_seq: u64 = 0;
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
                    finish_seq = finish_seq.wrapping_add(1);
                    if let Ok(mut p) = pos_ev.lock() {
                        p.set(false, 0.0);
                    }
                    mutate_snap(&snap_ev, &update_ev, |s| {
                        s.play_state = PlayState::Stopped;
                        s.track_finished_seq = finish_seq;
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

    // Register Audia as a native Spotify Connect receiver ("Audia") for phone/Jam/DJ control
    let connect_cfg = ConnectConfig {
        name: "Audia".to_string(),
        device_type: DeviceType::Computer,
        ..ConnectConfig::default()
    };
    let mixer: Arc<dyn Mixer> = Arc::new(AudiaMixer::new(audio_bus));
    let spirc = match Spirc::new(connect_cfg, session.clone(), creds, player.clone(), mixer).await {
        Ok((spirc, task)) => {
            tokio::spawn(task);
            Some(spirc)
        }
        Err(e) => {
            eprintln!("audia-spotify: Spirc Connect init warning: {e}");
            None
        }
    };

    mutate_snap(&snap, &update_tx, |s| {
        s.auth = SpotifyAuthState::Connected { username };
        s.active_device_id = Some(local_device_id.clone());
        s.active_device_name = Some("Audia".to_string());
        s.busy_message = None;
    });

    Ok(LiveSpotify {
        session,
        player,
        spirc,
        local_device_id,
        external_target_device_id,
    })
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
    live: &LiveSpotify,
    snap: &Arc<Mutex<SpotifySnapshot>>,
    update_tx: &watch::Sender<u64>,
) {
    let bytes = match live
        .session
        .spclient()
        .get_rootlist(0, Some(MAX_PLAYLIST_COUNT))
        .await
    {
        Ok(b) => b,
        Err(e) => {
            mutate_snap(snap, update_tx, |s| {
                s.busy_message = Some(format!("Playlists load failed: {e}"));
            });
            return;
        }
    };

    let uris = extract_spotify_uris(&bytes, "playlist", MAX_PLAYLIST_COUNT);
    if uris.is_empty() {
        mutate_snap(snap, update_tx, |s| {
            s.playlists.clear();
            s.busy_message = None;
        });
        return;
    }

    let sem = Arc::new(Semaphore::new(METADATA_CONCURRENCY));
    let mut set = JoinSet::new();
    for (idx, uri) in uris.into_iter().enumerate() {
        let sess = live.session.clone();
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

    mutate_snap(snap, update_tx, |s| {
        s.playlists = playlists;
        s.busy_message = None;
    });
}

async fn refresh_devices_into(
    live: &LiveSpotify,
    snap: &Arc<Mutex<SpotifySnapshot>>,
    update_tx: &watch::Sender<u64>,
) {
    match live
        .session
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

                    if let Some(ref aid) = active_id {
                        let is_local = aid == &live.local_device_id
                            || active_name
                                .as_deref()
                                .map(|n| n.eq_ignore_ascii_case("Audia"))
                                .unwrap_or(false);
                        if is_local {
                            live.set_external_device(None);
                        } else {
                            live.set_external_device(Some(aid.clone()));
                        }
                    }

                    mutate_snap(snap, update_tx, |s| {
                        s.devices = devices;
                        if active_id.is_some() {
                            s.active_device_id = active_id;
                            s.active_device_name = active_name;
                        }
                        s.busy_message = None;
                    });
                }
                Err(e) => {
                    mutate_snap(snap, update_tx, |s| {
                        s.busy_message = Some(format!("Devices: {e}"));
                    });
                }
            }
        }
        Err(e) => {
            mutate_snap(snap, update_tx, |s| {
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
    live: &LiveSpotify,
    snap: &Arc<Mutex<SpotifySnapshot>>,
    update_tx: &watch::Sender<u64>,
) {
    let user = live.session.username();
    let col_uri = format!("spotify:user:{user}:collection");
    match live.session.spclient().get_context(&col_uri).await {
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
            let tracks = resolve_track_uris_concurrent(&live.session, &uris, MAX_LIKED_TRACKS).await;
            mutate_snap(snap, update_tx, |s| {
                s.active_tracks_label = "Liked Songs".to_string();
                s.active_tracks = tracks;
                s.busy_message = None;
            });
        }
        Err(e) => {
            mutate_snap(snap, update_tx, |s| {
                s.busy_message = Some(format!("Liked Songs failed: {e}"));
            });
        }
    }
}

async fn run_spotify_worker(
    mut rx: UnboundedReceiver<SpotifyCmd>,
    snap: Arc<Mutex<SpotifySnapshot>>,
    update_tx: watch::Sender<u64>,
    audio_bus: SharedAudioBus,
    oauth_cancel: Arc<AtomicBool>,
) {
    let mut live: Option<LiveSpotify> = None;
    let mut active_tier = QualityTier::Highest;
    let mut normalize_enabled = audio_bus.normalize();
    let pos_tracker = Arc::new(Mutex::new(PositionTracker::new()));
    let play_notify = Arc::new(Notify::new());

    let (oauth_done_tx, mut oauth_done_rx) =
        mpsc::unbounded_channel::<(u64, Result<oauth::OAuthTokenResult, OAuthError>)>();
    let mut oauth_attempt_id: u64 = 0;
    let mut active_oauth_id: Option<u64> = None;
    let mut active_oauth_cancel: Option<Arc<AtomicBool>> = None;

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

            Some((attempt_id, oauth_res)) = oauth_done_rx.recv() => {
                if active_oauth_id != Some(attempt_id) {
                    continue;
                }
                active_oauth_id = None;
                active_oauth_cancel = None;

                match oauth_res {
                    Ok(token) => {
                        mutate_snap(&snap, &update_tx, |s| {
                            s.auth = SpotifyAuthState::Connecting;
                            s.busy_message = Some("Connecting Spotify session...".to_string());
                        });
                        let creds = Credentials::with_access_token(&token.access_token);
                        let (br, kbps) = quality_to_bitrate(active_tier);
                        mutate_snap(&snap, &update_tx, |s| {
                            s.bitrate_kbps = kbps;
                        });
                        match establish_session(
                            creds,
                            br,
                            normalize_enabled,
                            audio_bus.clone(),
                            Arc::clone(&snap),
                            update_tx.clone(),
                            Arc::clone(&pos_tracker),
                            Arc::clone(&play_notify),
                        )
                        .await
                        {
                            Ok(l) => {
                                refresh_playlists_into(&l, &snap, &update_tx).await;
                                load_liked_tracks_into(&l, &snap, &update_tx).await;
                                refresh_devices_into(&l, &snap, &update_tx).await;
                                live = Some(l);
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
                        oauth_cancel.store(true, Ordering::Relaxed);
                        if let Some(c) = active_oauth_cancel.take() {
                            c.store(true, Ordering::Relaxed);
                        }
                        if let Some(l) = live.take() {
                            l.shutdown().await;
                        }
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
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.auth = SpotifyAuthState::Connecting;
                                    s.bitrate_kbps = kbps;
                                    s.busy_message = Some("Reconnecting to Spotify...".to_string());
                                });
                                match establish_session(
                                    creds,
                                    br,
                                    normalize_enabled,
                                    audio_bus.clone(),
                                    Arc::clone(&snap),
                                    update_tx.clone(),
                                    Arc::clone(&pos_tracker),
                                    Arc::clone(&play_notify),
                                )
                                .await
                                {
                                    Ok(l) => {
                                        refresh_playlists_into(&l, &snap, &update_tx).await;
                                        load_liked_tracks_into(&l, &snap, &update_tx).await;
                                        refresh_devices_into(&l, &snap, &update_tx).await;
                                        live = Some(l);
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
                        active_oauth_cancel = Some(Arc::clone(&attempt_cancel));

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
                        if let Some(old) = live.take() {
                            old.shutdown().await;
                        }
                        let _ = std::fs::remove_dir_all(cache_dir());
                        if let Ok(mut p) = pos_tracker.lock() {
                            p.set(false, 0.0);
                        }
                        mutate_snap(&snap, &update_tx, |s| {
                            *s = SpotifySnapshot::default();
                            s.busy_message = Some("Signed out of Spotify.".to_string());
                        });
                    }
                    SpotifyCmd::PlayUri(uri) => {
                        let Some(l) = live.as_ref() else { continue };
                        if let Some(ext_id) = l.active_external_device() {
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
                            continue;
                        }
                        match SpotifyUri::from_uri(&uri) {
                            Ok(track_uri) => {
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
                        let Some(l) = live.as_ref() else { continue };
                        if let Some(ext_id) = l.active_external_device() {
                            let _ = l
                                .send_connect_command(&ext_id, serde_json::json!({ "endpoint": "resume" }))
                                .await;
                        } else {
                            l.player.play();
                        }
                    }
                    SpotifyCmd::Pause => {
                        let Some(l) = live.as_ref() else { continue };
                        if let Some(ext_id) = l.active_external_device() {
                            let _ = l
                                .send_connect_command(&ext_id, serde_json::json!({ "endpoint": "pause" }))
                                .await;
                        }
                        l.player.pause();
                    }
                    SpotifyCmd::Stop => {
                        if let Some(l) = live.as_ref() {
                            l.player.stop();
                        }
                    }
                    SpotifyCmd::SeekMs(ms) => {
                        let Some(l) = live.as_ref() else { continue };
                        if let Some(ext_id) = l.active_external_device() {
                            let _ = l
                                .send_connect_command(
                                    &ext_id,
                                    serde_json::json!({ "endpoint": "seek_to", "value": ms }),
                                )
                                .await;
                        } else {
                            l.player.seek(ms);
                        }
                    }
                    SpotifyCmd::NextConnect => {
                        let Some(l) = live.as_ref() else { continue };
                        if let Some(ext_id) = l.active_external_device() {
                            let _ = l
                                .send_connect_command(
                                    &ext_id,
                                    serde_json::json!({ "endpoint": "skip_next" }),
                                )
                                .await;
                        } else if let Some(spirc) = l.spirc.as_ref() {
                            let _ = spirc.next();
                        }
                    }
                    SpotifyCmd::PrevConnect => {
                        let Some(l) = live.as_ref() else { continue };
                        if let Some(ext_id) = l.active_external_device() {
                            let _ = l
                                .send_connect_command(
                                    &ext_id,
                                    serde_json::json!({ "endpoint": "skip_prev" }),
                                )
                                .await;
                        } else if let Some(spirc) = l.spirc.as_ref() {
                            let _ = spirc.prev();
                        }
                    }
                    SpotifyCmd::SetQuality(tier) => {
                        let (prev_br, _) = quality_to_bitrate(active_tier);
                        active_tier = tier;
                        let (br, kbps) = quality_to_bitrate(tier);
                        mutate_snap(&snap, &update_tx, |s| {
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
                                        audio_bus.clone(),
                                        Arc::clone(&snap),
                                        update_tx.clone(),
                                        Arc::clone(&pos_tracker),
                                        Arc::clone(&play_notify),
                                    )
                                    .await
                                    {
                                        Ok(new_live) => {
                                            refresh_devices_into(&new_live, &snap, &update_tx).await;
                                            live = Some(new_live);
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
                        normalize_enabled = enabled;
                        audio_bus.set_normalize(enabled);
                    }
                    SpotifyCmd::SetShuffle(enabled) => {
                        mutate_snap(&snap, &update_tx, |s| {
                            s.shuffle = enabled;
                        });
                        if let Some(l) = live.as_ref() {
                            if let Some(ext_id) = l.active_external_device() {
                                let _ = l
                                    .send_connect_command(
                                        &ext_id,
                                        serde_json::json!({
                                            "endpoint": "set_shuffling_context",
                                            "value": enabled
                                        }),
                                    )
                                    .await;
                            } else if let Some(spirc) = l.spirc.as_ref() {
                                let _ = spirc.shuffle(enabled);
                            }
                        }
                    }
                    SpotifyCmd::SetRepeat { context, track } => {
                        mutate_snap(&snap, &update_tx, |s| {
                            s.repeat_context = context;
                            s.repeat_track = track;
                        });
                        if let Some(l) = live.as_ref() {
                            if let Some(ext_id) = l.active_external_device() {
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
                            } else if let Some(spirc) = l.spirc.as_ref() {
                                let _ = spirc.repeat(context);
                                let _ = spirc.repeat_track(track);
                            }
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
                            refresh_devices_into(l, &snap, &update_tx).await;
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
                                } else {
                                    l.player.pause();
                                    l.set_external_device(Some(trimmed.clone()));
                                }
                                mutate_snap(&snap, &update_tx, |s| {
                                    s.active_device_id = Some(trimmed);
                                    s.active_device_name = Some(target_name);
                                    s.busy_message = None;
                                });
                                tokio::time::sleep(Duration::from_millis(350)).await;
                                refresh_devices_into(l, &snap, &update_tx).await;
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
                            refresh_playlists_into(l, &snap, &update_tx).await;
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
                            load_liked_tracks_into(l, &snap, &update_tx).await;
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
                }
            }
        }
    }
}
