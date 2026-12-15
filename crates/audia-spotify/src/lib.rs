//! Native Spotify Premium backend for Audia built on `librespot` v0.8.
//!
//! Features:
//! - Cancelable, timeout-safe browser OAuth PKCE sign-in (`http://127.0.0.1:8898/login`)
//!   with local credential caching and pre-flight port checks
//! - Native Ogg Vorbis playback (320 / 160 / 96 kbps) piped directly through `audia-audio`'s
//!   10-band biquad EQ and live FFT spectrum/oscilloscope analyzer
//! - Spotify Connect receiver (`Spirc`) named "Audia" plus Connect device discovery & transfer
//!   so Audia can act as a lightweight remote for external lossless Spotify Connect devices
//! - Live Jam / Connect state mirroring (shuffle, repeat, autoplay, active controller client)
//! - Library browsing with pagination (Playlists, Liked Songs, Recently Played), Search,
//!   Track Radio, and Autoplay context resolution with bounded 429/5xx HTTP retries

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
use librespot_metadata::{Metadata, Track as MetaTrack};
use librespot_playback::audio_backend::{Sink, SinkError, SinkResult};
use librespot_playback::config::{Bitrate, PlayerConfig};
use librespot_playback::convert::Converter;
use librespot_playback::decoder::AudioPacket;
use librespot_playback::mixer::{Mixer, MixerConfig, NoOpVolume};
use librespot_playback::player::{Player, PlayerEvent};
use librespot_protocol::autoplay_context_request::AutoplayContextRequest;
use reqwest::Method;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::Notify;

pub use oauth::{encode_query_component, OAuthError, DEFAULT_OAUTH_TIMEOUT};
pub use web_api::{
    extract_radio_track_uris, parse_devices_json, parse_playlists_json, parse_retry_after_secs,
    parse_search_tracks_json, parse_track_wrapper_page_json, SpotifyDevice,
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

const WEB_API_SCOPES: &str =
    "playlist-read-private,playlist-read-collaborative,user-library-read,user-read-recently-played,user-top-read,user-read-playback-state,user-modify-playback-state";

const MAX_API_RETRIES: usize = 3;
const MAX_PLAYLIST_PAGES: usize = 4;
const MAX_TRACK_PAGES: usize = 3;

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

pub struct SpotifyManager {
    tx: UnboundedSender<SpotifyCmd>,
    snap: Arc<Mutex<SpotifySnapshot>>,
    oauth_cancel: Arc<AtomicBool>,
}

impl SpotifyManager {
    pub fn start(audio_bus: SharedAudioBus) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let snap = Arc::new(Mutex::new(SpotifySnapshot::default()));
        let oauth_cancel = Arc::new(AtomicBool::new(false));
        let snap_clone = Arc::clone(&snap);
        let cancel_clone = Arc::clone(&oauth_cancel);

        thread::Builder::new()
            .name("audia-spotify".to_string())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("spotify tokio runtime");
                rt.block_on(run_spotify_worker(rx, snap_clone, audio_bus, cancel_clone));
            })
            .expect("spawn spotify worker");

        let mgr = Self {
            tx,
            snap,
            oauth_cancel,
        };
        mgr.try_auto_sign_in();
        mgr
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
        if let Ok(mut s) = self.snap.lock() {
            s.autoplay_enabled = enabled;
        }
        let _ = self.tx.send(SpotifyCmd::SetAutoplay(enabled));
    }

    pub fn autoplay_enabled(&self) -> bool {
        self.snap
            .lock()
            .map(|s| s.autoplay_enabled)
            .unwrap_or(true)
    }

    /// Queries `/v1/me/player/devices` to populate `SpotifySnapshot::devices`.
    pub fn load_devices(&self) {
        let _ = self.tx.send(SpotifyCmd::LoadDevices);
    }

    /// Transfers Spotify playback to `device_id` via `PUT /v1/me/player`.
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
    oauth_token: Option<(String, Instant)>,
    http: reqwest::Client,
    local_device_id: String,
    external_target_device_id: Arc<Mutex<Option<String>>>,
}

impl LiveSpotify {
    async fn bearer_token(&mut self) -> Result<String, String> {
        if let Some((ref tok, exp)) = self.oauth_token {
            if Instant::now() + Duration::from_secs(60) < exp {
                return Ok(tok.clone());
            }
        }
        let tok = self
            .session
            .token_provider()
            .get_token(WEB_API_SCOPES)
            .await
            .map_err(|e| format!("Spotify token refresh failed: {e}"))?;
        let exp = Instant::now() + tok.expires_in;
        self.oauth_token = Some((tok.access_token.clone(), exp));
        Ok(tok.access_token)
    }

    fn invalidate_bearer_token(&mut self) {
        self.oauth_token = None;
    }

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
    oauth_token: Option<(String, Instant)>,
    bitrate: Bitrate,
    normalisation: bool,
    audio_bus: SharedAudioBus,
    snap: Arc<Mutex<SpotifySnapshot>>,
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
                    if let Ok(mut s) = snap_ev.lock() {
                        s.now_playing = Some(SpotifyNowPlaying {
                            uri: audio_item.uri.clone(),
                            title: audio_item.name.clone(),
                            artist,
                            album,
                            duration_secs: audio_item.duration_ms as f64 / 1000.0,
                        });
                    }
                }
                PlayerEvent::Playing { position_ms, .. } => {
                    // Local player started playing: Audia is now the active Connect playback target.
                    if let Ok(mut ext) = ext_ev.lock() {
                        *ext = None;
                    }
                    let secs = position_ms as f64 / 1000.0;
                    if let Ok(mut p) = pos_ev.lock() {
                        p.set(true, secs);
                    }
                    if let Ok(mut s) = snap_ev.lock() {
                        s.play_state = PlayState::Playing;
                        s.position_secs = secs;
                        s.active_device_id = Some(local_id_ev.clone());
                        s.active_device_name = Some("Audia".to_string());
                    }
                    notify_ev.notify_one();
                }
                PlayerEvent::Paused { position_ms, .. } => {
                    let secs = position_ms as f64 / 1000.0;
                    if let Ok(mut p) = pos_ev.lock() {
                        p.set(false, secs);
                    }
                    if let Ok(mut s) = snap_ev.lock() {
                        s.play_state = PlayState::Paused;
                        s.position_secs = secs;
                    }
                }
                PlayerEvent::Stopped { .. } => {
                    if let Ok(mut p) = pos_ev.lock() {
                        p.set(false, 0.0);
                    }
                    if let Ok(mut s) = snap_ev.lock() {
                        s.play_state = PlayState::Stopped;
                        s.position_secs = 0.0;
                    }
                }
                PlayerEvent::Seeked { position_ms, .. }
                | PlayerEvent::PositionCorrection { position_ms, .. } => {
                    let secs = position_ms as f64 / 1000.0;
                    if let Ok(mut p) = pos_ev.lock() {
                        let playing = p.playing;
                        p.set(playing, secs);
                    }
                    if let Ok(mut s) = snap_ev.lock() {
                        s.position_secs = secs;
                    }
                }
                PlayerEvent::EndOfTrack { .. } => {
                    finish_seq = finish_seq.wrapping_add(1);
                    if let Ok(mut p) = pos_ev.lock() {
                        p.set(false, 0.0);
                    }
                    if let Ok(mut s) = snap_ev.lock() {
                        s.play_state = PlayState::Stopped;
                        s.track_finished_seq = finish_seq;
                    }
                }
                PlayerEvent::Unavailable { .. } => {
                    if let Ok(mut s) = snap_ev.lock() {
                        s.busy_message = Some("Track is unavailable on Spotify.".to_string());
                    }
                }
                PlayerEvent::ShuffleChanged { shuffle } => {
                    if let Ok(mut s) = snap_ev.lock() {
                        s.shuffle = shuffle;
                    }
                }
                PlayerEvent::RepeatChanged { context, track } => {
                    if let Ok(mut s) = snap_ev.lock() {
                        s.repeat_context = context;
                        s.repeat_track = track;
                    }
                }
                PlayerEvent::AutoPlayChanged { auto_play } => {
                    if let Ok(mut s) = snap_ev.lock() {
                        s.autoplay_enabled = auto_play;
                    }
                }
                PlayerEvent::SessionClientChanged {
                    client_name,
                    client_brand_name,
                    client_model_name,
                    ..
                } => {
                    if let Ok(mut s) = snap_ev.lock() {
                        s.session_client_name = non_empty_opt(client_name);
                        s.session_client_brand = non_empty_opt(client_brand_name);
                        s.session_client_model = non_empty_opt(client_model_name);
                    }
                }
                PlayerEvent::SessionDisconnected { .. } => {
                    if let Ok(mut s) = snap_ev.lock() {
                        s.session_client_name = None;
                        s.session_client_brand = None;
                        s.session_client_model = None;
                    }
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

    if let Ok(mut s) = snap.lock() {
        s.auth = SpotifyAuthState::Connected { username };
        s.busy_message = None;
    }

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| format!("http client build failed: {e}"))?;

    Ok(LiveSpotify {
        session,
        player,
        spirc,
        oauth_token,
        http,
        local_device_id,
        external_target_device_id,
    })
}

/// Executes a Spotify Web API request with bounded retry on HTTP 429 (`Retry-After`),
/// transient 5xx, network errors, and a single automatic token refresh on HTTP 401.
async fn api_request_text_with_retry(
    live: &mut LiveSpotify,
    method: Method,
    url: &str,
    json_body: Option<&serde_json::Value>,
) -> Result<String, String> {
    let mut refreshed_on_401 = false;

    for attempt in 0..=MAX_API_RETRIES {
        let token = live.bearer_token().await?;
        let mut req = live.http.request(method.clone(), url).bearer_auth(&token);
        if let Some(body) = json_body {
            req = req.json(body);
        }

        match req.send().await {
            Ok(resp) => {
                let status = resp.status();
                if status.is_success() {
                    return resp
                        .text()
                        .await
                        .map_err(|e| format!("response read failed: {e}"));
                }

                if status.as_u16() == 401 && !refreshed_on_401 {
                    refreshed_on_401 = true;
                    live.invalidate_bearer_token();
                    continue;
                }

                if status.as_u16() == 429 && attempt < MAX_API_RETRIES {
                    let wait_secs = resp
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|v| v.to_str().ok())
                        .and_then(parse_retry_after_secs)
                        .unwrap_or_else(|| (1u64 << attempt).min(8));
                    tokio::time::sleep(Duration::from_secs(wait_secs)).await;
                    continue;
                }

                if status.is_server_error() && attempt < MAX_API_RETRIES {
                    let backoff_ms = match attempt {
                        0 => 300,
                        1 => 800,
                        _ => 1600,
                    };
                    tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                    continue;
                }

                return Err(format!("Spotify API HTTP {status}"));
            }
            Err(e) => {
                if attempt < MAX_API_RETRIES {
                    let backoff_ms = match attempt {
                        0 => 300,
                        1 => 800,
                        _ => 1600,
                    };
                    tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                    continue;
                }
                return Err(format!("request failed: {e}"));
            }
        }
    }

    Err("Spotify API request exhausted retries".to_string())
}

async fn refresh_playlists_into(live: &mut LiveSpotify, snap: &Arc<Mutex<SpotifySnapshot>>) {
    let mut all = Vec::new();
    let mut next_url = Some("https://api.spotify.com/v1/me/playlists?limit=50".to_string());

    for _ in 0..MAX_PLAYLIST_PAGES {
        let Some(url) = next_url.take() else { break };
        match api_request_text_with_retry(live, Method::GET, &url, None).await {
            Ok(raw) => match parse_playlists_json(&raw) {
                Ok((page_items, next)) => {
                    all.extend(page_items);
                    next_url = next;
                }
                Err(e) => {
                    if all.is_empty() {
                        if let Ok(mut s) = snap.lock() {
                            s.busy_message = Some(format!("Playlists: {e}"));
                        }
                        return;
                    }
                    break;
                }
            },
            Err(e) => {
                if all.is_empty() {
                    if let Ok(mut s) = snap.lock() {
                        s.busy_message = Some(format!("Playlists: {e}"));
                    }
                    return;
                }
                break;
            }
        }
    }

    if let Ok(mut s) = snap.lock() {
        s.playlists = all;
        s.busy_message = None;
    }
}

async fn refresh_devices_into(live: &mut LiveSpotify, snap: &Arc<Mutex<SpotifySnapshot>>) {
    match api_request_text_with_retry(
        live,
        Method::GET,
        "https://api.spotify.com/v1/me/player/devices",
        None,
    )
    .await
    {
        Ok(raw) => match parse_devices_json(&raw) {
            Ok(devices) => {
                let active = devices.iter().find(|d| d.is_active);
                let active_id = active.map(|d| d.id.clone());
                let active_name = active.map(|d| d.name.clone());

                if let Some(d) = active {
                    if d.id == live.local_device_id || d.name.eq_ignore_ascii_case("Audia") {
                        live.set_external_device(None);
                    } else {
                        live.set_external_device(Some(d.id.clone()));
                    }
                }

                if let Ok(mut s) = snap.lock() {
                    s.devices = devices;
                    if active_id.is_some() {
                        s.active_device_id = active_id;
                        s.active_device_name = active_name;
                    }
                    s.busy_message = None;
                }
            }
            Err(e) => {
                if let Ok(mut s) = snap.lock() {
                    s.busy_message = Some(format!("Devices: {e}"));
                }
            }
        },
        Err(e) => {
            if let Ok(mut s) = snap.lock() {
                s.busy_message = Some(format!("Devices: {e}"));
            }
        }
    }
}

async fn fetch_paginated_track_wrappers(
    live: &mut LiveSpotify,
    first_url: &str,
    max_pages: usize,
) -> Result<Vec<Track>, String> {
    let mut all = Vec::new();
    let mut next_url = Some(first_url.to_string());
    for _ in 0..max_pages {
        let Some(url) = next_url.take() else { break };
        let raw = match api_request_text_with_retry(live, Method::GET, &url, None).await {
            Ok(r) => r,
            Err(e) => {
                if all.is_empty() {
                    return Err(e);
                }
                break;
            }
        };
        let (items, next) = parse_track_wrapper_page_json(&raw)?;
        all.extend(items);
        next_url = next;
    }
    Ok(all)
}

async fn resolve_track_uris(session: &Session, uris: &[String], limit: usize) -> Vec<Track> {
    let mut tracks = Vec::with_capacity(uris.len().min(limit));
    for u in uris.iter().take(limit) {
        if let Ok(sp_uri) = SpotifyUri::from_uri(u) {
            if let Ok(mt) = MetaTrack::get(session, &sp_uri).await {
                let artist_names = mt
                    .artists_with_role
                    .0
                    .iter()
                    .map(|a| a.name.clone())
                    .collect::<Vec<_>>()
                    .join(", ");
                tracks.push(Track {
                    id: u.clone(),
                    title: mt.name,
                    artist: artist_names,
                    album: mt.album.name,
                    duration_secs: Some((mt.duration.max(0) / 1000) as u32),
                    provider: ProviderId::Spotify,
                    source: TrackSource::RemoteUri {
                        provider: ProviderId::Spotify,
                        uri: u.clone(),
                    },
                });
            }
        }
    }
    tracks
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
            // Fall back to track radio when autoplay context is unavailable for a standalone track.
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

async fn run_spotify_worker(
    mut rx: UnboundedReceiver<SpotifyCmd>,
    snap: Arc<Mutex<SpotifySnapshot>>,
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
                        if let Ok(mut s) = snap.lock() {
                            s.position_secs = secs;
                        }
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
                        if let Ok(mut s) = snap.lock() {
                            s.auth = SpotifyAuthState::Connecting;
                            s.busy_message = Some("Connecting Spotify session...".to_string());
                        }
                        let creds = Credentials::with_access_token(&token.access_token);
                        let (br, kbps) = quality_to_bitrate(active_tier);
                        if let Ok(mut s) = snap.lock() {
                            s.bitrate_kbps = kbps;
                        }
                        match establish_session(
                            creds,
                            Some((token.access_token, token.expires_at)),
                            br,
                            normalize_enabled,
                            audio_bus.clone(),
                            Arc::clone(&snap),
                            Arc::clone(&pos_tracker),
                            Arc::clone(&play_notify),
                        )
                        .await
                        {
                            Ok(mut l) => {
                                refresh_playlists_into(&mut l, &snap).await;
                                refresh_devices_into(&mut l, &snap).await;
                                live = Some(l);
                            }
                            Err(e) => {
                                if let Ok(mut s) = snap.lock() {
                                    s.auth = SpotifyAuthState::Error(e.clone());
                                    s.busy_message = Some(e);
                                }
                            }
                        }
                    }
                    Err(OAuthError::Cancelled) => {
                        if let Ok(mut s) = snap.lock() {
                            s.auth = SpotifyAuthState::SignedOut;
                            s.busy_message = Some("Spotify sign-in cancelled.".to_string());
                        }
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        if let Ok(mut s) = snap.lock() {
                            s.auth = SpotifyAuthState::Error(msg.clone());
                            s.busy_message = Some(msg);
                        }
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
                                if let Ok(mut s) = snap.lock() {
                                    s.auth = SpotifyAuthState::Connecting;
                                    s.busy_message = Some("Reconnecting to Spotify...".to_string());
                                }
                                let (br, kbps) = quality_to_bitrate(active_tier);
                                if let Ok(mut s) = snap.lock() {
                                    s.bitrate_kbps = kbps;
                                }
                                match establish_session(
                                    creds,
                                    None,
                                    br,
                                    normalize_enabled,
                                    audio_bus.clone(),
                                    Arc::clone(&snap),
                                    Arc::clone(&pos_tracker),
                                    Arc::clone(&play_notify),
                                )
                                .await
                                {
                                    Ok(mut l) => {
                                        refresh_playlists_into(&mut l, &snap).await;
                                        refresh_devices_into(&mut l, &snap).await;
                                        live = Some(l);
                                    }
                                    Err(e) => {
                                        if let Ok(mut s) = snap.lock() {
                                            s.auth = SpotifyAuthState::SignedOut;
                                            s.busy_message = Some(format!(
                                                "Cached login expired ({e}) - click Sign In."
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    SpotifyCmd::SignInOAuth { timeout } => {
                        // Cancel any prior in-flight login attempt and give it a brief beat to drop its socket.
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

                        if let Ok(mut s) = snap.lock() {
                            s.auth = SpotifyAuthState::WaitingForBrowser;
                            s.busy_message = Some(
                                "Complete Spotify login in your browser (or click Cancel)...".to_string(),
                            );
                        }

                        let client_id = SessionConfig::default().client_id;
                        let done_tx = oauth_done_tx.clone();
                        let shared_cancel = Arc::clone(&oauth_cancel);
                        let task_cancel = Arc::clone(&attempt_cancel);

                        // Spawn non-blocking OAuth flow so CancelSignIn and Shutdown work immediately.
                        tokio::spawn(async move {
                            // Propagate manager-level cancel_sign_in() into this attempt's flag.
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
                        if let Ok(mut s) = snap.lock() {
                            if matches!(s.auth, SpotifyAuthState::WaitingForBrowser) {
                                s.auth = SpotifyAuthState::SignedOut;
                                s.busy_message = Some("Spotify sign-in cancelled.".to_string());
                            }
                        }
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
                        if let Ok(mut s) = snap.lock() {
                            *s = SpotifySnapshot::default();
                            s.busy_message = Some("Signed out of Spotify.".to_string());
                        }
                    }
                    SpotifyCmd::PlayUri(uri) => {
                        let Some(l) = live.as_mut() else { continue };
                        if let Some(ext_id) = l.active_external_device() {
                            let url = format!(
                                "https://api.spotify.com/v1/me/player/play?device_id={}",
                                encode_query_component(&ext_id)
                            );
                            let body = serde_json::json!({ "uris": [uri] });
                            if let Err(e) =
                                api_request_text_with_retry(l, Method::PUT, &url, Some(&body)).await
                            {
                                if let Ok(mut s) = snap.lock() {
                                    s.busy_message = Some(format!("Remote play failed: {e}"));
                                }
                            }
                            continue;
                        }
                        match SpotifyUri::from_uri(&uri) {
                            Ok(track_uri) => {
                                l.player.load(track_uri, true, 0);
                            }
                            Err(e) => {
                                if let Ok(mut s) = snap.lock() {
                                    s.busy_message = Some(format!("Invalid Spotify URI: {e}"));
                                }
                            }
                        }
                    }
                    SpotifyCmd::Play => {
                        let Some(l) = live.as_mut() else { continue };
                        if let Some(ext_id) = l.active_external_device() {
                            let url = format!(
                                "https://api.spotify.com/v1/me/player/play?device_id={}",
                                encode_query_component(&ext_id)
                            );
                            let _ = api_request_text_with_retry(l, Method::PUT, &url, None).await;
                        } else {
                            l.player.play();
                        }
                    }
                    SpotifyCmd::Pause => {
                        let Some(l) = live.as_mut() else { continue };
                        if let Some(ext_id) = l.active_external_device() {
                            let url = format!(
                                "https://api.spotify.com/v1/me/player/pause?device_id={}",
                                encode_query_component(&ext_id)
                            );
                            let _ = api_request_text_with_retry(l, Method::PUT, &url, None).await;
                        }
                        l.player.pause();
                    }
                    SpotifyCmd::Stop => {
                        if let Some(l) = live.as_ref() {
                            l.player.stop();
                        }
                    }
                    SpotifyCmd::SeekMs(ms) => {
                        let Some(l) = live.as_mut() else { continue };
                        if let Some(ext_id) = l.active_external_device() {
                            let url = format!(
                                "https://api.spotify.com/v1/me/player/seek?position_ms={ms}&device_id={}",
                                encode_query_component(&ext_id)
                            );
                            let _ = api_request_text_with_retry(l, Method::PUT, &url, None).await;
                        } else {
                            l.player.seek(ms);
                        }
                    }
                    SpotifyCmd::NextConnect => {
                        let Some(l) = live.as_mut() else { continue };
                        if let Some(ext_id) = l.active_external_device() {
                            let url = format!(
                                "https://api.spotify.com/v1/me/player/next?device_id={}",
                                encode_query_component(&ext_id)
                            );
                            let _ = api_request_text_with_retry(l, Method::POST, &url, None).await;
                        } else if let Some(spirc) = l.spirc.as_ref() {
                            let _ = spirc.next();
                        }
                    }
                    SpotifyCmd::PrevConnect => {
                        let Some(l) = live.as_mut() else { continue };
                        if let Some(ext_id) = l.active_external_device() {
                            let url = format!(
                                "https://api.spotify.com/v1/me/player/previous?device_id={}",
                                encode_query_component(&ext_id)
                            );
                            let _ = api_request_text_with_retry(l, Method::POST, &url, None).await;
                        } else if let Some(spirc) = l.spirc.as_ref() {
                            let _ = spirc.prev();
                        }
                    }
                    SpotifyCmd::SetQuality(tier) => {
                        let (prev_br, _) = quality_to_bitrate(active_tier);
                        active_tier = tier;
                        let (br, kbps) = quality_to_bitrate(tier);
                        if let Ok(mut s) = snap.lock() {
                            s.bitrate_kbps = kbps;
                        }
                        if prev_br == br {
                            continue;
                        }
                        if let Some(old) = live.take() {
                            let saved_tok = old.oauth_token.clone();
                            if let Ok(mut p) = pos_tracker.lock() {
                                p.set(false, 0.0);
                            }
                            if let Ok(mut s) = snap.lock() {
                                s.auth = SpotifyAuthState::Connecting;
                                s.play_state = PlayState::Stopped;
                                s.busy_message =
                                    Some(format!("Switching Spotify quality to {kbps} kbps..."));
                            }
                            old.shutdown().await;

                            let creds = Cache::new(Some(cache_dir()), None, None, None)
                                .ok()
                                .and_then(|cache| cache.credentials())
                                .or_else(|| {
                                    saved_tok.as_ref().and_then(|(tok, exp)| {
                                        if Instant::now() < *exp {
                                            Some(Credentials::with_access_token(tok))
                                        } else {
                                            None
                                        }
                                    })
                                });

                            match creds {
                                Some(creds) => {
                                    match establish_session(
                                        creds,
                                        saved_tok,
                                        br,
                                        normalize_enabled,
                                        audio_bus.clone(),
                                        Arc::clone(&snap),
                                        Arc::clone(&pos_tracker),
                                        Arc::clone(&play_notify),
                                    )
                                    .await
                                    {
                                        Ok(mut new_live) => {
                                            refresh_devices_into(&mut new_live, &snap).await;
                                            live = Some(new_live);
                                        }
                                        Err(e) => {
                                            let msg =
                                                format!("Reconnect failed after quality switch: {e}");
                                            if let Ok(mut s) = snap.lock() {
                                                s.auth = SpotifyAuthState::Error(msg.clone());
                                                s.play_state = PlayState::Stopped;
                                                s.busy_message = Some(msg);
                                            }
                                        }
                                    }
                                }
                                None => {
                                    if let Ok(mut s) = snap.lock() {
                                        s.auth = SpotifyAuthState::SignedOut;
                                        s.play_state = PlayState::Stopped;
                                        s.busy_message = Some(
                                            "Spotify credentials unavailable after quality switch - click Sign In."
                                                .to_string(),
                                        );
                                    }
                                }
                            }
                        }
                    }
                    SpotifyCmd::SetNormalize(enabled) => {
                        normalize_enabled = enabled;
                        audio_bus.set_normalize(enabled);
                    }
                    SpotifyCmd::SetShuffle(enabled) => {
                        if let Ok(mut s) = snap.lock() {
                            s.shuffle = enabled;
                        }
                        if let Some(l) = live.as_mut() {
                            if let Some(ext_id) = l.active_external_device() {
                                let url = format!(
                                    "https://api.spotify.com/v1/me/player/shuffle?state={enabled}&device_id={}",
                                    encode_query_component(&ext_id)
                                );
                                let _ = api_request_text_with_retry(l, Method::PUT, &url, None).await;
                            } else if let Some(spirc) = l.spirc.as_ref() {
                                let _ = spirc.shuffle(enabled);
                            }
                        }
                    }
                    SpotifyCmd::SetRepeat { context, track } => {
                        if let Ok(mut s) = snap.lock() {
                            s.repeat_context = context;
                            s.repeat_track = track;
                        }
                        if let Some(l) = live.as_mut() {
                            if let Some(ext_id) = l.active_external_device() {
                                let state = if track {
                                    "track"
                                } else if context {
                                    "context"
                                } else {
                                    "off"
                                };
                                let url = format!(
                                    "https://api.spotify.com/v1/me/player/repeat?state={state}&device_id={}",
                                    encode_query_component(&ext_id)
                                );
                                let _ = api_request_text_with_retry(l, Method::PUT, &url, None).await;
                            } else if let Some(spirc) = l.spirc.as_ref() {
                                let _ = spirc.repeat(context);
                                let _ = spirc.repeat_track(track);
                            }
                        }
                    }
                    SpotifyCmd::SetAutoplay(enabled) => {
                        if let Ok(mut s) = snap.lock() {
                            s.autoplay_enabled = enabled;
                        }
                    }
                    SpotifyCmd::LoadDevices => {
                        if let Some(l) = live.as_mut() {
                            if let Ok(mut s) = snap.lock() {
                                s.busy_message = Some("Refreshing Connect devices...".to_string());
                            }
                            refresh_devices_into(l, &snap).await;
                        }
                    }
                    SpotifyCmd::TransferPlayback(device_id) => {
                        let Some(l) = live.as_mut() else { continue };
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

                        if let Ok(mut s) = snap.lock() {
                            s.busy_message = Some(format!("Transferring playback to {target_name}..."));
                        }

                        let body = serde_json::json!({
                            "device_ids": [&trimmed],
                            "play": true
                        });
                        match api_request_text_with_retry(
                            l,
                            Method::PUT,
                            "https://api.spotify.com/v1/me/player",
                            Some(&body),
                        )
                        .await
                        {
                            Ok(_) => {
                                let is_local = trimmed == l.local_device_id
                                    || target_name.eq_ignore_ascii_case("Audia");
                                if is_local {
                                    l.set_external_device(None);
                                } else {
                                    l.player.pause();
                                    l.set_external_device(Some(trimmed.clone()));
                                }
                                if let Ok(mut s) = snap.lock() {
                                    s.active_device_id = Some(trimmed);
                                    s.active_device_name = Some(target_name);
                                    s.busy_message = None;
                                }
                                tokio::time::sleep(Duration::from_millis(350)).await;
                                refresh_devices_into(l, &snap).await;
                            }
                            Err(e) => {
                                if let Ok(mut s) = snap.lock() {
                                    s.busy_message = Some(format!("Transfer failed: {e}"));
                                }
                            }
                        }
                    }
                    SpotifyCmd::RefreshPlaylists => {
                        if let Some(l) = live.as_mut() {
                            if let Ok(mut s) = snap.lock() {
                                s.busy_message = Some("Loading playlists...".to_string());
                            }
                            refresh_playlists_into(l, &snap).await;
                        }
                    }
                    SpotifyCmd::LoadPlaylistTracks { id, name } => {
                        let Some(l) = live.as_mut() else { continue };
                        if let Ok(mut s) = snap.lock() {
                            s.busy_message = Some(format!("Loading {name}..."));
                        }
                        let url = format!(
                            "https://api.spotify.com/v1/playlists/{}/tracks?limit=100",
                            encode_query_component(&id)
                        );
                        match fetch_paginated_track_wrappers(l, &url, MAX_TRACK_PAGES).await {
                            Ok(tracks) => {
                                if let Ok(mut s) = snap.lock() {
                                    s.active_tracks_label = name;
                                    s.active_tracks = tracks;
                                    s.busy_message = None;
                                }
                            }
                            Err(e) => {
                                if let Ok(mut s) = snap.lock() {
                                    s.busy_message = Some(format!("Playlist load failed: {e}"));
                                }
                            }
                        }
                    }
                    SpotifyCmd::LoadLikedSongs => {
                        let Some(l) = live.as_mut() else { continue };
                        if let Ok(mut s) = snap.lock() {
                            s.busy_message = Some("Loading Liked Songs...".to_string());
                        }
                        match fetch_paginated_track_wrappers(
                            l,
                            "https://api.spotify.com/v1/me/tracks?limit=50",
                            MAX_TRACK_PAGES,
                        )
                        .await
                        {
                            Ok(tracks) => {
                                if let Ok(mut s) = snap.lock() {
                                    s.active_tracks_label = "Liked Songs".to_string();
                                    s.active_tracks = tracks;
                                    s.busy_message = None;
                                }
                            }
                            Err(e) => {
                                if let Ok(mut s) = snap.lock() {
                                    s.busy_message = Some(format!("Liked Songs failed: {e}"));
                                }
                            }
                        }
                    }
                    SpotifyCmd::LoadRecentlyPlayed => {
                        let Some(l) = live.as_mut() else { continue };
                        if let Ok(mut s) = snap.lock() {
                            s.busy_message = Some("Loading Recently Played...".to_string());
                        }
                        match api_request_text_with_retry(
                            l,
                            Method::GET,
                            "https://api.spotify.com/v1/me/player/recently-played?limit=40",
                            None,
                        )
                        .await
                        .and_then(|raw| parse_track_wrapper_page_json(&raw))
                        {
                            Ok((tracks, _)) => {
                                if let Ok(mut s) = snap.lock() {
                                    s.active_tracks_label = "Recently Played".to_string();
                                    s.active_tracks = tracks;
                                    s.busy_message = None;
                                }
                            }
                            Err(e) => {
                                if let Ok(mut s) = snap.lock() {
                                    s.busy_message = Some(format!("Recently Played failed: {e}"));
                                }
                            }
                        }
                    }
                    SpotifyCmd::Search(query) => {
                        let Some(l) = live.as_mut() else { continue };
                        let trimmed = query.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if let Ok(mut s) = snap.lock() {
                            s.busy_message = Some(format!("Searching Spotify: {trimmed}..."));
                        }
                        let encoded = encode_query_component(trimmed);
                        let url = format!(
                            "https://api.spotify.com/v1/search?q={encoded}&type=track&limit=30"
                        );
                        match api_request_text_with_retry(l, Method::GET, &url, None)
                            .await
                            .and_then(|raw| parse_search_tracks_json(&raw))
                        {
                            Ok(tracks) => {
                                if let Ok(mut s) = snap.lock() {
                                    s.active_tracks_label = format!("Search: {trimmed}");
                                    s.active_tracks = tracks;
                                    s.busy_message = None;
                                }
                            }
                            Err(e) => {
                                if let Ok(mut s) = snap.lock() {
                                    s.busy_message = Some(format!("Search failed: {e}"));
                                }
                            }
                        }
                    }
                    SpotifyCmd::StartTrackRadio { uri, title } => {
                        let Some(l) = live.as_ref() else { continue };
                        if let Ok(mut s) = snap.lock() {
                            s.busy_message = Some(format!("Starting Radio for {title}..."));
                        }
                        let Ok(seed_uri) = SpotifyUri::from_uri(&uri) else {
                            if let Ok(mut s) = snap.lock() {
                                s.busy_message = Some("Invalid track URI for Radio.".to_string());
                            }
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
                        let tracks = resolve_track_uris(&l.session, &uris, 25).await;
                        if let Ok(mut s) = snap.lock() {
                            if tracks.is_empty() {
                                s.busy_message = Some("No Radio recommendations returned.".to_string());
                            } else {
                                s.active_tracks_label = format!("Radio: {title}");
                                s.active_tracks = tracks;
                                s.busy_message = None;
                            }
                        }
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
                        if let Ok(mut s) = snap.lock() {
                            s.busy_message = Some("Loading Spotify Autoplay...".to_string());
                        }
                        match resolve_autoplay_uris(&l.session, &context_uri, recent_uris, 20).await
                        {
                            Ok(uris) => {
                                let tracks = resolve_track_uris(&l.session, &uris, 20).await;
                                if let Ok(mut s) = snap.lock() {
                                    s.autoplay_tracks = tracks;
                                    s.autoplay_seq = s.autoplay_seq.wrapping_add(1);
                                    s.busy_message = None;
                                }
                            }
                            Err(e) => {
                                if let Ok(mut s) = snap.lock() {
                                    s.busy_message = Some(format!("Autoplay: {e}"));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
