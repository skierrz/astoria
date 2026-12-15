//! Native Spotify Premium backend for Audia built on `librespot` v0.8.
//!
//! Features:
//! - Interactive browser OAuth PKCE sign-in (`http://127.0.0.1:8898/login`) with local credential caching
//! - Native Ogg Vorbis playback (320 / 160 / 96 kbps) piped directly through `audia-audio`'s
//!   10-band biquad EQ and live FFT spectrum/oscilloscope analyzer
//! - Spotify Connect receiver (`Spirc`) named "Audia" (supports phone control, Jam output, AI DJ)
//! - Library browsing (Playlists, Liked Songs, Recently Played), Search, and Track Radio

use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, Ordering};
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
use librespot_oauth::OAuthClientBuilder;
use librespot_playback::audio_backend::{Sink, SinkError, SinkResult};
use librespot_playback::config::{Bitrate, PlayerConfig};
use librespot_playback::convert::Converter;
use librespot_playback::decoder::AudioPacket;
use librespot_playback::mixer::{Mixer, MixerConfig, NoOpVolume};
use librespot_playback::player::{Player, PlayerEvent};
use serde::Deserialize;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

const OAUTH_REDIRECT_URI: &str = "http://127.0.0.1:8898/login";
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpotifyAuthState {
    SignedOut,
    WaitingForBrowser,
    Connecting,
    Connected { username: String },
    Error(String),
}

#[derive(Debug, Clone)]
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
        }
    }
}

enum SpotifyCmd {
    TryAutoSignIn,
    SignInOAuth,
    SignOut,
    PlayUri(String),
    Play,
    Pause,
    Stop,
    SeekMs(u32),
    NextConnect,
    PrevConnect,
    SetQuality(QualityTier),
    RefreshPlaylists,
    LoadPlaylistTracks { id: String, name: String },
    LoadLikedSongs,
    LoadRecentlyPlayed,
    Search(String),
    StartTrackRadio { uri: String, title: String },
    Shutdown,
}

pub struct SpotifyManager {
    tx: UnboundedSender<SpotifyCmd>,
    snap: Arc<Mutex<SpotifySnapshot>>,
}

impl SpotifyManager {
    pub fn start(audio_bus: SharedAudioBus) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let snap = Arc::new(Mutex::new(SpotifySnapshot::default()));
        let snap_clone = Arc::clone(&snap);

        thread::Builder::new()
            .name("audia-spotify".to_string())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("spotify tokio runtime");
                rt.block_on(run_spotify_worker(rx, snap_clone, audio_bus));
            })
            .expect("spawn spotify worker");

        let mgr = Self { tx, snap };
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
        let _ = self.tx.send(SpotifyCmd::SignInOAuth);
    }

    pub fn sign_out(&self) {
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
}

impl Drop for SpotifyManager {
    fn drop(&mut self) {
        let _ = self.tx.send(SpotifyCmd::Shutdown);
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
        Self {
            vol: AtomicU16::new(52428), // ~80%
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

fn quality_to_bitrate(tier: QualityTier) -> (Bitrate, u32) {
    match tier {
        QualityTier::Highest => (Bitrate::Bitrate320, 320),
        QualityTier::High => (Bitrate::Bitrate160, 160),
        QualityTier::Medium | QualityTier::DataSaver => (Bitrate::Bitrate96, 96),
    }
}

struct LiveSpotify {
    session: Session,
    player: Arc<Player>,
    spirc: Option<Spirc>,
    oauth_token: Option<(String, Instant)>,
    http: reqwest::Client,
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

async fn establish_session(
    creds: Credentials,
    oauth_token: Option<(String, Instant)>,
    bitrate: Bitrate,
    audio_bus: SharedAudioBus,
    snap: Arc<Mutex<SpotifySnapshot>>,
    pos_tracker: Arc<Mutex<PositionTracker>>,
) -> Result<LiveSpotify, String> {
    let dir = cache_dir();
    let _ = std::fs::create_dir_all(&dir);
    let cache = Cache::new(Some(dir), None, None, None)
        .map_err(|e| format!("failed to open local Spotify cache: {e}"))?;

    let session_cfg = SessionConfig::default();
    let session = Session::new(session_cfg, Some(cache));
    session
        .connect(creds.clone(), true)
        .await
        .map_err(|e| format!("Spotify session connect failed: {e}"))?;

    let username = session.username();

    let player_cfg = PlayerConfig {
        bitrate,
        normalisation: true,
        ..PlayerConfig::default()
    };

    let bus_for_sink = audio_bus.clone();
    let player = Player::new(player_cfg, session.clone(), Box::new(NoOpVolume), move || {
        Box::new(AudiaSpotifySink::new(bus_for_sink.clone()))
    });

    // Spawn player event listener updating SpotifySnapshot live
    let mut ev_rx = player.get_player_event_channel();
    let snap_ev = Arc::clone(&snap);
    let pos_ev = Arc::clone(&pos_tracker);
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
                    let secs = position_ms as f64 / 1000.0;
                    if let Ok(mut p) = pos_ev.lock() {
                        p.set(true, secs);
                    }
                    if let Ok(mut s) = snap_ev.lock() {
                        s.play_state = PlayState::Playing;
                        s.position_secs = secs;
                    }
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
    })
}

// ---------- Spotify Web API JSON models ----------

#[derive(Deserialize)]
struct ApiPlaylistsPage {
    items: Vec<Option<ApiPlaylistItem>>,
}

#[derive(Deserialize)]
struct ApiPlaylistItem {
    id: String,
    name: String,
    owner: Option<ApiOwner>,
    tracks: Option<ApiTracksMeta>,
}

#[derive(Deserialize)]
struct ApiOwner {
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct ApiTracksMeta {
    total: u32,
}

#[derive(Deserialize)]
struct ApiTrackWrapperPage {
    items: Vec<ApiTrackWrapper>,
}

#[derive(Deserialize)]
struct ApiTrackWrapper {
    track: Option<ApiTrack>,
}

#[derive(Deserialize)]
struct ApiSearchResp {
    tracks: Option<ApiTracksList>,
}

#[derive(Deserialize)]
struct ApiTracksList {
    items: Vec<ApiTrack>,
}

#[derive(Deserialize)]
struct ApiTrack {
    uri: String,
    name: String,
    duration_ms: u32,
    artists: Vec<ApiArtist>,
    album: Option<ApiAlbum>,
}

#[derive(Deserialize)]
struct ApiArtist {
    name: String,
}

#[derive(Deserialize)]
struct ApiAlbum {
    name: String,
}

fn api_track_to_audia(t: ApiTrack) -> Track {
    let artist = t
        .artists
        .into_iter()
        .map(|a| a.name)
        .collect::<Vec<_>>()
        .join(", ");
    let album = t.album.map(|a| a.name).unwrap_or_default();
    Track {
        id: t.uri.clone(),
        title: t.name,
        artist,
        album,
        duration_secs: Some(t.duration_ms / 1000),
        provider: ProviderId::Spotify,
        source: TrackSource::RemoteUri {
            provider: ProviderId::Spotify,
            uri: t.uri,
        },
    }
}

async fn api_get_json<T: for<'de> Deserialize<'de>>(
    live: &mut LiveSpotify,
    url: &str,
) -> Result<T, String> {
    let token = live.bearer_token().await?;
    let resp = live
        .http
        .get(url)
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Spotify API HTTP {}", resp.status()));
    }
    resp.json::<T>()
        .await
        .map_err(|e| format!("JSON parse failed: {e}"))
}

async fn refresh_playlists_into(live: &mut LiveSpotify, snap: &Arc<Mutex<SpotifySnapshot>>) {
    match api_get_json::<ApiPlaylistsPage>(
        live,
        "https://api.spotify.com/v1/me/playlists?limit=50",
    )
    .await
    {
        Ok(page) => {
            let list: Vec<SpotifyPlaylistSummary> = page
                .items
                .into_iter()
                .flatten()
                .map(|p| SpotifyPlaylistSummary {
                    id: p.id,
                    name: p.name,
                    owner: p
                        .owner
                        .and_then(|o| o.display_name)
                        .unwrap_or_else(|| "Spotify".to_string()),
                    track_count: p.tracks.map(|t| t.total).unwrap_or(0),
                })
                .collect();
            if let Ok(mut s) = snap.lock() {
                s.playlists = list;
                s.busy_message = None;
            }
        }
        Err(e) => {
            if let Ok(mut s) = snap.lock() {
                s.busy_message = Some(format!("Playlists: {e}"));
            }
        }
    }
}

async fn run_spotify_worker(
    mut rx: UnboundedReceiver<SpotifyCmd>,
    snap: Arc<Mutex<SpotifySnapshot>>,
    audio_bus: SharedAudioBus,
) {
    let mut live: Option<LiveSpotify> = None;
    let mut active_tier = QualityTier::Highest;
    let pos_tracker = Arc::new(Mutex::new(PositionTracker::new()));

    // Lightweight timer to keep interpolated elapsed position fresh ONLY while playing
    let mut tick = tokio::time::interval(Duration::from_millis(200));

    loop {
        tokio::select! {
            _ = tick.tick() => {
                if let Ok(p) = pos_tracker.lock() {
                    if p.playing {
                        let secs = p.current_secs();
                        if let Ok(mut s) = snap.lock() {
                            s.position_secs = secs;
                        }
                    }
                }
            }
            maybe_cmd = rx.recv() => {
                let Some(cmd) = maybe_cmd else { break };
                match cmd {
                    SpotifyCmd::Shutdown => {
                        if let Some(l) = live.take() {
                            l.shutdown().await;
                        }
                        break;
                    }
                    SpotifyCmd::TryAutoSignIn => {
                        if live.is_some() {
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
                                    audio_bus.clone(),
                                    Arc::clone(&snap),
                                    Arc::clone(&pos_tracker),
                                )
                                .await
                                {
                                    Ok(mut l) => {
                                        refresh_playlists_into(&mut l, &snap).await;
                                        live = Some(l);
                                    }
                                    Err(e) => {
                                        if let Ok(mut s) = snap.lock() {
                                            s.auth = SpotifyAuthState::SignedOut;
                                            s.busy_message = Some(format!("Cached login expired ({e}) - click Sign In."));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    SpotifyCmd::SignInOAuth => {
                        if let Some(old) = live.take() {
                            old.shutdown().await;
                        }
                        if let Ok(mut s) = snap.lock() {
                            s.auth = SpotifyAuthState::WaitingForBrowser;
                            s.busy_message = Some("Complete Spotify login in your browser...".to_string());
                        }
                        let client_id = SessionConfig::default().client_id;
                        let oauth_res = tokio::task::spawn_blocking(move || {
                            let client = OAuthClientBuilder::new(
                                &client_id,
                                OAUTH_REDIRECT_URI,
                                OAUTH_SCOPES.to_vec(),
                            )
                            .open_in_browser()
                            .with_custom_message(
                                "<html><body style='background:#16181c;color:#e4e8ee;font-family:system-ui;padding:40px'><h2>Audia connected to Spotify</h2><p>You can close this tab and return to Audia.</p></body></html>",
                            )
                            .build()?;
                            client.get_access_token()
                        })
                        .await;

                        match oauth_res {
                            Ok(Ok(token)) => {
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
                                    audio_bus.clone(),
                                    Arc::clone(&snap),
                                    Arc::clone(&pos_tracker),
                                )
                                .await
                                {
                                    Ok(mut l) => {
                                        refresh_playlists_into(&mut l, &snap).await;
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
                            Ok(Err(e)) => {
                                let msg = format!("Spotify OAuth failed: {e}");
                                if let Ok(mut s) = snap.lock() {
                                    s.auth = SpotifyAuthState::Error(msg.clone());
                                    s.busy_message = Some(msg);
                                }
                            }
                            Err(e) => {
                                let msg = format!("OAuth task error: {e}");
                                if let Ok(mut s) = snap.lock() {
                                    s.auth = SpotifyAuthState::Error(msg.clone());
                                    s.busy_message = Some(msg);
                                }
                            }
                        }
                    }
                    SpotifyCmd::SignOut => {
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
                        let Some(l) = live.as_ref() else { continue };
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
                        if let Some(l) = live.as_ref() {
                            l.player.play();
                        }
                    }
                    SpotifyCmd::Pause => {
                        if let Some(l) = live.as_ref() {
                            l.player.pause();
                        }
                    }
                    SpotifyCmd::Stop => {
                        if let Some(l) = live.as_ref() {
                            l.player.stop();
                        }
                    }
                    SpotifyCmd::SeekMs(ms) => {
                        if let Some(l) = live.as_ref() {
                            l.player.seek(ms);
                        }
                    }
                    SpotifyCmd::NextConnect => {
                        if let Some(l) = live.as_ref() {
                            if let Some(spirc) = l.spirc.as_ref() {
                                let _ = spirc.next();
                            }
                        }
                    }
                    SpotifyCmd::PrevConnect => {
                        if let Some(l) = live.as_ref() {
                            if let Some(spirc) = l.spirc.as_ref() {
                                let _ = spirc.prev();
                            }
                        }
                    }
                    SpotifyCmd::SetQuality(tier) => {
                        active_tier = tier;
                        let (br, kbps) = quality_to_bitrate(tier);
                        if let Ok(mut s) = snap.lock() {
                            s.bitrate_kbps = kbps;
                        }
                        if let Some(old) = live.take() {
                            let saved_tok = old.oauth_token.clone();
                            old.shutdown().await;
                            if let Ok(cache) = Cache::new(Some(cache_dir()), None, None, None) {
                                if let Some(creds) = cache.credentials() {
                                    if let Ok(new_live) = establish_session(
                                        creds,
                                        saved_tok,
                                        br,
                                        audio_bus.clone(),
                                        Arc::clone(&snap),
                                        Arc::clone(&pos_tracker),
                                    )
                                    .await
                                    {
                                        live = Some(new_live);
                                    }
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
                        let url = format!("https://api.spotify.com/v1/playlists/{id}/tracks?limit=100");
                        match api_get_json::<ApiTrackWrapperPage>(l, &url).await {
                            Ok(page) => {
                                let tracks: Vec<Track> = page
                                    .items
                                    .into_iter()
                                    .filter_map(|w| w.track)
                                    .map(api_track_to_audia)
                                    .collect();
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
                        match api_get_json::<ApiTrackWrapperPage>(
                            l,
                            "https://api.spotify.com/v1/me/tracks?limit=50",
                        )
                        .await
                        {
                            Ok(page) => {
                                let tracks: Vec<Track> = page
                                    .items
                                    .into_iter()
                                    .filter_map(|w| w.track)
                                    .map(api_track_to_audia)
                                    .collect();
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
                        match api_get_json::<ApiTrackWrapperPage>(
                            l,
                            "https://api.spotify.com/v1/me/player/recently-played?limit=40",
                        )
                        .await
                        {
                            Ok(page) => {
                                let tracks: Vec<Track> = page
                                    .items
                                    .into_iter()
                                    .filter_map(|w| w.track)
                                    .map(api_track_to_audia)
                                    .collect();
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
                        let encoded: String = trimmed
                            .bytes()
                            .map(|b| match b {
                                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                                    (b as char).to_string()
                                }
                                b' ' => "+".to_string(),
                                _ => format!("%{:02X}", b),
                            })
                            .collect();
                        let url = format!(
                            "https://api.spotify.com/v1/search?q={encoded}&type=track&limit=30"
                        );
                        match api_get_json::<ApiSearchResp>(l, &url).await {
                            Ok(resp) => {
                                let tracks: Vec<Track> = resp
                                    .tracks
                                    .map(|t| t.items.into_iter().map(api_track_to_audia).collect())
                                    .unwrap_or_default();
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
                        let Ok(seed_uri) = SpotifyUri::from_uri(&uri) else { continue };
                        match l.session.spclient().get_radio_for_track(&seed_uri).await {
                            Ok(bytes) => {
                                let mut tracks = Vec::new();
                                if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                                    let uris: Vec<String> = val
                                        .get("tracks")
                                        .and_then(|v| v.as_array())
                                        .map(|arr| {
                                            arr.iter()
                                                .filter_map(|it| {
                                                    it.get("uri")
                                                        .and_then(|u| u.as_str())
                                                        .map(ToString::to_string)
                                                })
                                                .take(20)
                                                .collect()
                                        })
                                        .unwrap_or_default();
                                    for u in uris {
                                        if let Ok(sp_uri) = SpotifyUri::from_uri(&u) {
                                            if let Ok(mt) = MetaTrack::get(&l.session, &sp_uri).await {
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
                                                        uri: u,
                                                    },
                                                });
                                            }
                                        }
                                    }
                                }
                                if let Ok(mut s) = snap.lock() {
                                    s.active_tracks_label = format!("Radio: {title}");
                                    s.active_tracks = tracks;
                                    s.busy_message = None;
                                }
                            }
                            Err(e) => {
                                if let Ok(mut s) = snap.lock() {
                                    s.busy_message = Some(format!("Radio failed: {e}"));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
