//! Pure-Rust YouTube and YouTube Music audio-only provider for Astoria.
//!
//! Features:
//! - Unified Google TV Device OAuth (`google.com/device`) supporting both YouTube Premium
//!   and Free accounts, plus full anonymous playback/search/mixes with zero sign-in required
//! - Regular YouTube first-class support: Home Mixes (`FEwhat_to_watch` + Music Hub fallback),
//!   endless algorithmic Mixes (`RD...` / `RDMM` / `RD<videoId>` with continuation pagination),
//!   User Playlists, Liked Videos (`LL`), Search, and Paste-Any-URL
//! - YouTube Music (`WEB_REMIX`) support: Search, Quick Picks / Supermix (`FEmusic_home`),
//!   and Library Playlists sharing the same account and audio pipeline
//! - Audio-only adaptive stream resolution (`ANDROID_VR` / `IOS` / `TVHTML5` / `WEB` fallback)
//!   with pure-Rust M4A/AAC (`symphonia`) + WebM/Opus (`rusty-opus`) HTTP Range streaming
//!   piped straight into `astoria_audio::ExternalPcmSink`

pub mod format;
pub mod innertube;
pub mod oauth;
pub mod stream;
pub mod url_parse;

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use astoria_audio::{PlayState, SharedAudioBus};
use astoria_providers::{ProviderId, QualityTier, Track};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::watch;

pub use format::{
    parse_adaptive_audio_formats, select_audio_format, AdaptiveAudioFormat, AudioCodec,
    AudioContainer,
};
pub use innertube::{
    HomeFeedResult, MixQueuePage, PlayerProfile, ResolvedAudioStream, YouTubeMixSummary,
};
pub use url_parse::{extract_video_id, parse_youtube_input, video_uri, YouTubeTarget};

use oauth::StoredYouTubeAuth;
use stream::{spawn_playback, PlaybackHandle};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum YouTubeAuthState {
    SignedOut,
    FetchingDeviceCode,
    WaitingForDeviceCode {
        user_code: String,
        verification_url: String,
    },
    Connecting,
    Connected {
        account_name: String,
    },
    Error(String),
}

#[derive(Debug, Clone)]
pub struct YouTubeNowPlaying {
    pub video_id: String,
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub duration_secs: f64,
    pub provider: ProviderId,
}

#[derive(Debug, Clone)]
pub struct YouTubeSnapshot {
    pub auth: YouTubeAuthState,
    pub play_state: PlayState,
    pub now_playing: Option<YouTubeNowPlaying>,
    pub position_secs: f64,
    pub bitrate_kbps: u32,
    pub codec: String,
    pub sample_rate_hz: u32,
    pub home_mixes: Vec<YouTubeMixSummary>,
    pub playlists: Vec<YouTubeMixSummary>,
    pub ytm_mixes: Vec<YouTubeMixSummary>,
    pub active_tracks_label: String,
    pub active_tracks: Vec<Track>,
    pub active_mix_id: Option<String>,
    pub active_mix_continuation: Option<String>,
    pub busy_message: Option<String>,
    pub track_finished_seq: u64,
}

impl Default for YouTubeSnapshot {
    fn default() -> Self {
        Self {
            auth: YouTubeAuthState::SignedOut,
            play_state: PlayState::Stopped,
            now_playing: None,
            position_secs: 0.0,
            bitrate_kbps: 0,
            codec: "IDLE".to_string(),
            sample_rate_hz: 48_000,
            home_mixes: Vec::new(),
            playlists: Vec::new(),
            ytm_mixes: Vec::new(),
            active_tracks_label: "YouTube".to_string(),
            active_tracks: Vec::new(),
            active_mix_id: None,
            active_mix_continuation: None,
            busy_message: None,
            track_finished_seq: 0,
        }
    }
}

enum YouTubeCmd {
    TryAutoSignIn,
    SignInDeviceOAuth,
    CancelSignIn,
    OAuthCompleted {
        attempt_id: u64,
        result: Result<StoredYouTubeAuth, String>,
    },
    SignOut,
    PlayVideo {
        video_id_or_url: String,
        provider_hint: ProviderId,
    },
    PlayUrl(String),
    Play,
    Pause,
    Stop,
    SeekSecs(f64),
    SetQuality(QualityTier),
    LoadHomeMixes,
    LoadMix {
        playlist_id: String,
        seed_video_id: Option<String>,
        title: String,
        autoplay_first: bool,
    },
    LoadMoreMixTracks,
    LoadPlaylist {
        playlist_id: String,
        title: String,
        autoplay_first: bool,
    },
    LoadLikedVideos,
    RefreshPlaylists,
    SearchYouTube(String),
    SearchYtm(String),
    LoadYtmHome,
    LoadYtmLibrary,
    Shutdown,
}

/// Non-blocking manager owning a compact 2-thread `tokio` runtime for YouTube & YouTube Music.
pub struct YouTubeManager {
    tx: UnboundedSender<YouTubeCmd>,
    snap: Arc<Mutex<YouTubeSnapshot>>,
    update_tx: watch::Sender<u64>,
}

impl YouTubeManager {
    pub fn start(audio_bus: SharedAudioBus) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let tx_internal = tx.clone();
        let snap = Arc::new(Mutex::new(YouTubeSnapshot::default()));
        let (update_tx, _update_rx) = watch::channel(0u64);
        let snap_clone = Arc::clone(&snap);
        let update_clone = update_tx.clone();

        thread::Builder::new()
            .name("astoria-youtube".to_string())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("youtube tokio runtime");
                rt.block_on(run_youtube_worker(
                    rx,
                    tx_internal,
                    snap_clone,
                    update_clone,
                    audio_bus,
                ));
            })
            .expect("spawn youtube worker");

        let mgr = Self {
            tx,
            snap,
            update_tx,
        };
        mgr.try_auto_sign_in();
        mgr
    }

    /// Returns a reactive watcher that fires whenever YouTube state changes.
    pub fn subscribe_updates(&self) -> watch::Receiver<u64> {
        self.update_tx.subscribe()
    }

    pub fn snapshot(&self) -> YouTubeSnapshot {
        self.snap.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn try_auto_sign_in(&self) {
        let _ = self.tx.send(YouTubeCmd::TryAutoSignIn);
    }

    pub fn sign_in_device_oauth(&self) {
        if let Ok(mut s) = self.snap.lock() {
            s.auth = YouTubeAuthState::FetchingDeviceCode;
            s.busy_message = Some("Requesting Google TV device sign-in code...".to_string());
        }
        self.update_tx.send_modify(|v| *v = v.wrapping_add(1));
        let _ = self.tx.send(YouTubeCmd::SignInDeviceOAuth);
    }

    pub fn cancel_sign_in(&self) {
        let _ = self.tx.send(YouTubeCmd::CancelSignIn);
    }

    pub fn sign_out(&self) {
        let _ = self.tx.send(YouTubeCmd::SignOut);
    }

    /// Plays a YouTube video by 11-char ID, internal URI (`youtube:video:<id>`), or full URL.
    pub fn play_video(&self, video_id_or_url: String) {
        let provider_hint = if video_id_or_url.contains("music.youtube.com")
            || video_id_or_url.starts_with("ytm:")
        {
            ProviderId::YouTubeMusic
        } else {
            ProviderId::YouTube
        };
        let _ = self.tx.send(YouTubeCmd::PlayVideo {
            video_id_or_url,
            provider_hint,
        });
    }

    /// Plays a YouTube track with explicit provider attribution (`YouTube` vs `YouTubeMusic`).
    pub fn play_video_with_provider(&self, video_id_or_url: String, provider: ProviderId) {
        let _ = self.tx.send(YouTubeCmd::PlayVideo {
            video_id_or_url,
            provider_hint: provider,
        });
    }

    /// Parses any pasted YouTube or YouTube Music URL (video, `youtu.be`, `RD...` Mix, or playlist),
    /// loads its queue if applicable, and begins audio-only playback.
    pub fn play_url(&self, input: String) {
        let _ = self.tx.send(YouTubeCmd::PlayUrl(input));
    }

    pub fn play(&self) {
        let _ = self.tx.send(YouTubeCmd::Play);
    }

    pub fn pause(&self) {
        let _ = self.tx.send(YouTubeCmd::Pause);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(YouTubeCmd::Stop);
    }

    pub fn seek_secs(&self, secs: f64) {
        let _ = self.tx.send(YouTubeCmd::SeekSecs(secs));
    }

    pub fn set_quality(&self, tier: QualityTier) {
        let _ = self.tx.send(YouTubeCmd::SetQuality(tier));
    }

    /// Loads Regular YouTube Home Mixes (`FEwhat_to_watch`, with public Music Hub fallback).
    pub fn load_home_mixes(&self) {
        let _ = self.tx.send(YouTubeCmd::LoadHomeMixes);
    }

    /// Loads an endless algorithmic Mix (`RD...`, `RDMM`, or `RD<videoId>`) via `/youtubei/v1/next`.
    pub fn load_mix(&self, playlist_id: String, seed_video_id: Option<String>, title: String) {
        let _ = self.tx.send(YouTubeCmd::LoadMix {
            playlist_id,
            seed_video_id,
            title,
            autoplay_first: false,
        });
    }

    /// Starts an endless algorithmic Mix (`RD<videoId>`) seeded from any YouTube video ID.
    pub fn start_video_mix(&self, video_id: String, title: String) {
        let Some(vid) = extract_video_id(&video_id) else {
            return;
        };
        let mix_id = format!("RD{vid}");
        let label = if title.trim().is_empty() {
            format!("Mix ({vid})")
        } else {
            format!("Mix: {}", title.trim())
        };
        let _ = self.tx.send(YouTubeCmd::LoadMix {
            playlist_id: mix_id,
            seed_video_id: Some(vid),
            title: label,
            autoplay_first: false,
        });
    }

    /// Loads the next continuation batch of tracks for the active endless Mix.
    pub fn load_more_mix_tracks(&self) {
        let _ = self.tx.send(YouTubeCmd::LoadMoreMixTracks);
    }

    /// Loads a Regular YouTube or YouTube Music playlist (including `LL`, `LM`, `PL...`, `RD...`).
    pub fn load_playlist(&self, playlist_id: String, title: String) {
        let _ = self.tx.send(YouTubeCmd::LoadPlaylist {
            playlist_id,
            title,
            autoplay_first: false,
        });
    }

    /// Loads the signed-in user's Liked Videos (`LL`).
    pub fn load_liked_videos(&self) {
        let _ = self.tx.send(YouTubeCmd::LoadLikedVideos);
    }

    /// Refreshes the signed-in user's Regular YouTube and YouTube Music playlists.
    pub fn refresh_playlists(&self) {
        let _ = self.tx.send(YouTubeCmd::RefreshPlaylists);
    }

    /// Searches Regular YouTube (`WEB` client profile).
    pub fn search_youtube(&self, query: String) {
        let _ = self.tx.send(YouTubeCmd::SearchYouTube(query));
    }

    /// Searches YouTube Music songs (`WEB_REMIX` client profile).
    pub fn search_ytm(&self, query: String) {
        let _ = self.tx.send(YouTubeCmd::SearchYtm(query));
    }

    /// Loads YouTube Music Home (Quick Picks + Supermix / Mixes via `FEmusic_home`).
    pub fn load_ytm_home(&self) {
        let _ = self.tx.send(YouTubeCmd::LoadYtmHome);
    }

    /// Loads YouTube Music Library playlists and Liked Music when signed in.
    pub fn load_ytm_library(&self) {
        let _ = self.tx.send(YouTubeCmd::LoadYtmLibrary);
    }
}

impl Drop for YouTubeManager {
    fn drop(&mut self) {
        let _ = self.tx.send(YouTubeCmd::Shutdown);
    }
}

struct WorkerState {
    http: reqwest::Client,
    auth: Option<StoredYouTubeAuth>,
    oauth_cancel: Option<Arc<AtomicBool>>,
    oauth_attempt_id: u64,
    active_tier: QualityTier,
    playback: Option<PlaybackHandle>,
    active_gen: Arc<AtomicU64>,
    current_video_id: Option<String>,
    current_provider: ProviderId,
    active_mix_id: Option<String>,
    active_mix_continuation: Option<String>,
}

impl WorkerState {
    async fn bearer_token(&mut self) -> Option<String> {
        let auth = self.auth.as_mut()?;
        match oauth::refresh_access_token(&self.http, auth).await {
            Ok(tok) => Some(tok),
            Err(_) => None,
        }
    }

    fn stop_playback(&mut self, snap: &Arc<Mutex<YouTubeSnapshot>>) {
        self.active_gen.fetch_add(1, Ordering::Relaxed);
        if let Some(mut pb) = self.playback.take() {
            pb.stop();
        }
        if let Ok(mut s) = snap.lock() {
            s.play_state = PlayState::Stopped;
            s.position_secs = 0.0;
        }
    }

    async fn start_video_playback(
        &mut self,
        video_id: &str,
        provider: ProviderId,
        seek_after_start: Option<f64>,
        audio_bus: &SharedAudioBus,
        snap: &Arc<Mutex<YouTubeSnapshot>>,
    ) {
        self.stop_playback(snap);
        if let Ok(mut s) = snap.lock() {
            s.busy_message = Some(format!("Resolving YouTube audio ({video_id})..."));
        }

        let token = self.bearer_token().await;
        match innertube::resolve_audio_stream(
            &self.http,
            video_id,
            self.active_tier,
            token.as_deref(),
        )
        .await
        {
            Ok(resolved) => {
                let now_playing = YouTubeNowPlaying {
                    video_id: resolved.video_id.clone(),
                    uri: video_uri(&resolved.video_id),
                    title: resolved.title.clone(),
                    artist: resolved.artist.clone(),
                    duration_secs: resolved.duration_secs,
                    provider,
                };
                self.current_video_id = Some(resolved.video_id.clone());
                self.current_provider = provider;

                let my_gen = self.active_gen.fetch_add(1, Ordering::Relaxed) + 1;
                let handle = spawn_playback(
                    tokio::runtime::Handle::current(),
                    self.http.clone(),
                    resolved,
                    now_playing,
                    audio_bus.clone(),
                    Arc::clone(snap),
                    Arc::clone(&self.active_gen),
                    my_gen,
                );
                if let Some(secs) = seek_after_start {
                    if secs > 0.5 {
                        handle.seek(secs);
                    }
                }
                self.playback = Some(handle);
            }
            Err(e) => {
                if let Ok(mut s) = snap.lock() {
                    s.play_state = PlayState::Stopped;
                    s.busy_message = Some(e);
                }
            }
        }
    }

    async fn load_mix_internal(
        &mut self,
        playlist_id: String,
        seed_video_id: Option<String>,
        title: String,
        autoplay_first: bool,
        audio_bus: &SharedAudioBus,
        snap: &Arc<Mutex<YouTubeSnapshot>>,
    ) {
        if let Ok(mut s) = snap.lock() {
            s.busy_message = Some(format!("Loading {title}..."));
        }
        let token = self.bearer_token().await;
        match innertube::fetch_yt_mix_page(
            &self.http,
            &playlist_id,
            seed_video_id.as_deref(),
            None,
            token.as_deref(),
        )
        .await
        {
            Ok(page) => {
                let label = if title.trim().is_empty() {
                    page.title.clone()
                } else {
                    title
                };
                let first_vid = seed_video_id.or_else(|| {
                    page.tracks
                        .first()
                        .and_then(|t| extract_video_id(&t.id))
                });
                self.active_mix_id = Some(page.playlist_id.clone());
                self.active_mix_continuation = page.continuation.clone();

                if let Ok(mut s) = snap.lock() {
                    s.active_tracks_label = label;
                    s.active_tracks = page.tracks;
                    s.active_mix_id = self.active_mix_id.clone();
                    s.active_mix_continuation = self.active_mix_continuation.clone();
                    s.busy_message = None;
                }

                if autoplay_first {
                    if let Some(vid) = first_vid {
                        self.start_video_playback(&vid, ProviderId::YouTube, None, audio_bus, snap)
                            .await;
                    }
                }
            }
            Err(e) => {
                if let Ok(mut s) = snap.lock() {
                    s.busy_message = Some(format!("Mix load failed: {e}"));
                }
            }
        }
    }

    async fn refresh_playlists_internal(&mut self, snap: &Arc<Mutex<YouTubeSnapshot>>) {
        let Some(tok) = self.bearer_token().await else {
            return;
        };
        let mut combined = Vec::new();
        let mut seen = HashSet::new();

        if let Ok(yt_pls) = innertube::fetch_yt_user_playlists(&self.http, &tok).await {
            for p in yt_pls {
                if seen.insert(p.id.clone()) {
                    combined.push(p);
                }
            }
        }
        if let Ok(ytm_pls) = innertube::fetch_ytm_library_playlists(&self.http, &tok).await {
            for p in ytm_pls {
                if seen.insert(p.id.clone()) {
                    combined.push(p);
                }
            }
        }

        if let Ok(mut s) = snap.lock() {
            s.playlists = combined;
            s.busy_message = None;
        }
    }
}

async fn run_youtube_worker(
    mut rx: UnboundedReceiver<YouTubeCmd>,
    tx_self: UnboundedSender<YouTubeCmd>,
    snap: Arc<Mutex<YouTubeSnapshot>>,
    update_tx: watch::Sender<u64>,
    audio_bus: SharedAudioBus,
) {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .connect_timeout(Duration::from_secs(10))
        .build()
        .expect("youtube reqwest client");

    let mut st = WorkerState {
        http,
        auth: None,
        oauth_cancel: None,
        oauth_attempt_id: 0,
        active_tier: QualityTier::Highest,
        playback: None,
        active_gen: Arc::new(AtomicU64::new(0)),
        current_video_id: None,
        current_provider: ProviderId::YouTube,
        active_mix_id: None,
        active_mix_continuation: None,
    };

    while let Some(cmd) = rx.recv().await {
        match cmd {
            YouTubeCmd::Shutdown => {
                st.oauth_attempt_id = st.oauth_attempt_id.wrapping_add(1);
                if let Some(flag) = st.oauth_cancel.take() {
                    flag.store(true, Ordering::Relaxed);
                }
                st.stop_playback(&snap);
                break;
            }
            YouTubeCmd::TryAutoSignIn => {
                if st.auth.is_some() {
                    continue;
                }
                let Some(mut cached) = oauth::load_cached_auth() else {
                    continue;
                };
                if let Ok(mut s) = snap.lock() {
                    s.auth = YouTubeAuthState::Connecting;
                    s.busy_message = Some("Refreshing YouTube account session...".to_string());
                }
                match oauth::refresh_access_token(&st.http, &mut cached).await {
                    Ok(tok) => {
                        let name = match cached.account_name.clone() {
                            Some(n) if !n.is_empty() => n,
                            _ => {
                                let fetched = innertube::fetch_account_name(&st.http, &tok)
                                    .await
                                    .unwrap_or_else(|| "Google Account".to_string());
                                cached.account_name = Some(fetched.clone());
                                let _ = oauth::save_cached_auth(&cached);
                                fetched
                            }
                        };
                        st.auth = Some(cached);
                        if let Ok(mut s) = snap.lock() {
                            s.auth = YouTubeAuthState::Connected { account_name: name };
                            s.busy_message = None;
                        }
                        st.refresh_playlists_internal(&snap).await;
                    }
                    Err(e) => {
                        if let Ok(mut s) = snap.lock() {
                            s.auth = YouTubeAuthState::SignedOut;
                            s.busy_message = Some(format!(
                                "Saved YouTube login expired ({e}) - click Sign In or browse anonymously."
                            ));
                        }
                    }
                }
            }
            YouTubeCmd::SignInDeviceOAuth => {
                st.oauth_attempt_id = st.oauth_attempt_id.wrapping_add(1);
                let attempt_id = st.oauth_attempt_id;
                if let Some(old_cancel) = st.oauth_cancel.take() {
                    old_cancel.store(true, Ordering::Relaxed);
                }
                if let Ok(mut s) = snap.lock() {
                    s.auth = YouTubeAuthState::FetchingDeviceCode;
                    s.busy_message = Some("Requesting Google TV device sign-in code...".to_string());
                }

                match oauth::request_device_code(&st.http).await {
                    Ok((cfg, dev)) => {
                        let user_code = dev.user_code.clone();
                        let verification_url = dev.verification_url.clone();
                        let _ = open::that_in_background(&verification_url);

                        if let Ok(mut s) = snap.lock() {
                            s.auth = YouTubeAuthState::WaitingForDeviceCode {
                                user_code: user_code.clone(),
                                verification_url: verification_url.clone(),
                            };
                            s.busy_message = Some(format!(
                                "Enter code {user_code} at {verification_url} to link YouTube"
                            ));
                        }

                        let cancel = Arc::new(AtomicBool::new(false));
                        st.oauth_cancel = Some(Arc::clone(&cancel));
                        let http_poll = st.http.clone();
                        let tx_done = tx_self.clone();
                        tokio::spawn(async move {
                            let result =
                                oauth::poll_device_token(&http_poll, &cfg, &dev, &cancel).await;
                            let _ = tx_done.send(YouTubeCmd::OAuthCompleted { attempt_id, result });
                        });
                    }
                    Err(e) => {
                        if let Ok(mut s) = snap.lock() {
                            s.auth = YouTubeAuthState::Error(e.clone());
                            s.busy_message = Some(e);
                        }
                    }
                }
            }
            YouTubeCmd::CancelSignIn => {
                st.oauth_attempt_id = st.oauth_attempt_id.wrapping_add(1);
                if let Some(flag) = st.oauth_cancel.take() {
                    flag.store(true, Ordering::Relaxed);
                }
                if st.auth.is_none() {
                    if let Ok(mut s) = snap.lock() {
                        s.auth = YouTubeAuthState::SignedOut;
                        s.busy_message = Some("YouTube sign-in cancelled.".to_string());
                    }
                }
            }
            YouTubeCmd::OAuthCompleted { attempt_id, result } => {
                if attempt_id != st.oauth_attempt_id {
                    continue;
                }
                st.oauth_cancel = None;
                match result {
                    Ok(mut auth) => {
                        let tok = auth.access_token.clone().unwrap_or_default();
                        let name = innertube::fetch_account_name(&st.http, &tok)
                            .await
                            .unwrap_or_else(|| "Google Account".to_string());
                        auth.account_name = Some(name.clone());
                        let _ = oauth::save_cached_auth(&auth);
                        st.auth = Some(auth);
                        if let Ok(mut s) = snap.lock() {
                            s.auth = YouTubeAuthState::Connected { account_name: name };
                            s.busy_message = Some("Signed in to YouTube. Loading your mixes...".to_string());
                        }
                        st.refresh_playlists_internal(&snap).await;
                        let _ = tx_self.send(YouTubeCmd::LoadHomeMixes);
                        let _ = tx_self.send(YouTubeCmd::LoadYtmHome);
                    }
                    Err(e) => {
                        if st.auth.is_none() {
                            if let Ok(mut s) = snap.lock() {
                                if e.contains("cancelled") {
                                    s.auth = YouTubeAuthState::SignedOut;
                                } else {
                                    s.auth = YouTubeAuthState::Error(e.clone());
                                }
                                s.busy_message = Some(e);
                            }
                        }
                    }
                }
            }
            YouTubeCmd::SignOut => {
                st.oauth_attempt_id = st.oauth_attempt_id.wrapping_add(1);
                if let Some(flag) = st.oauth_cancel.take() {
                    flag.store(true, Ordering::Relaxed);
                }
                st.auth = None;
                oauth::delete_cached_auth();
                if let Ok(mut s) = snap.lock() {
                    s.auth = YouTubeAuthState::SignedOut;
                    s.playlists.clear();
                    s.busy_message = Some("Signed out of YouTube (anonymous mode active).".to_string());
                }
                let _ = tx_self.send(YouTubeCmd::LoadHomeMixes);
            }
            YouTubeCmd::PlayVideo {
                video_id_or_url,
                provider_hint,
            } => {
                let Some(vid) = extract_video_id(&video_id_or_url) else {
                    if let Ok(mut s) = snap.lock() {
                        s.busy_message = Some("Invalid YouTube video ID or URL.".to_string());
                    }
                    continue;
                };
                st.start_video_playback(&vid, provider_hint, None, &audio_bus, &snap)
                    .await;
            }
            YouTubeCmd::PlayUrl(input) => {
                let Some(target) = parse_youtube_input(&input) else {
                    if let Ok(mut s) = snap.lock() {
                        s.busy_message = Some(
                            "Paste a YouTube / YouTube Music URL, youtu.be link, or Mix/Playlist ID."
                                .to_string(),
                        );
                    }
                    continue;
                };
                match target {
                    YouTubeTarget::Video {
                        video_id,
                        playlist_id,
                        is_music,
                    } => {
                        let provider = if is_music {
                            ProviderId::YouTubeMusic
                        } else {
                            ProviderId::YouTube
                        };
                        if let Some(pid) = playlist_id {
                            let tok = st.bearer_token().await;
                            if let Ok(page) =
                                innertube::fetch_yt_playlist_tracks(&st.http, &pid, tok.as_deref())
                                    .await
                            {
                                st.active_mix_id = Some(page.playlist_id);
                                st.active_mix_continuation = page.continuation;
                                if let Ok(mut s) = snap.lock() {
                                    s.active_tracks_label = page.title;
                                    s.active_tracks = page.tracks;
                                    s.active_mix_id = st.active_mix_id.clone();
                                    s.active_mix_continuation = st.active_mix_continuation.clone();
                                }
                            }
                        }
                        st.start_video_playback(&video_id, provider, None, &audio_bus, &snap)
                            .await;
                    }
                    YouTubeTarget::Mix {
                        playlist_id,
                        seed_video_id,
                        ..
                    } => {
                        let label = format!("Mix ({playlist_id})");
                        st.load_mix_internal(
                            playlist_id,
                            seed_video_id,
                            label,
                            true,
                            &audio_bus,
                            &snap,
                        )
                        .await;
                    }
                    YouTubeTarget::Playlist {
                        playlist_id,
                        is_music,
                    } => {
                        let label = format!("Playlist ({playlist_id})");
                        let tok = st.bearer_token().await;
                        match innertube::fetch_yt_playlist_tracks(
                            &st.http,
                            &playlist_id,
                            tok.as_deref(),
                        )
                        .await
                        {
                            Ok(page) => {
                                let first_vid = page
                                    .tracks
                                    .first()
                                    .and_then(|t| extract_video_id(&t.id));
                                let provider = if is_music {
                                    ProviderId::YouTubeMusic
                                } else {
                                    ProviderId::YouTube
                                };
                                st.active_mix_id = Some(page.playlist_id);
                                st.active_mix_continuation = page.continuation;
                                if let Ok(mut s) = snap.lock() {
                                    s.active_tracks_label = if page.title.is_empty() {
                                        label
                                    } else {
                                        page.title
                                    };
                                    s.active_tracks = page.tracks;
                                    s.active_mix_id = st.active_mix_id.clone();
                                    s.active_mix_continuation = st.active_mix_continuation.clone();
                                    s.busy_message = None;
                                }
                                if let Some(vid) = first_vid {
                                    st.start_video_playback(&vid, provider, None, &audio_bus, &snap)
                                        .await;
                                }
                            }
                            Err(e) => {
                                if let Ok(mut s) = snap.lock() {
                                    s.busy_message = Some(format!("Playlist load failed: {e}"));
                                }
                            }
                        }
                    }
                }
            }
            YouTubeCmd::Play => {
                if let Some(ref pb) = st.playback {
                    pb.resume();
                } else if let Some(vid) = st.current_video_id.clone() {
                    let provider = st.current_provider;
                    st.start_video_playback(&vid, provider, None, &audio_bus, &snap)
                        .await;
                }
            }
            YouTubeCmd::Pause => {
                if let Some(ref pb) = st.playback {
                    pb.pause();
                }
            }
            YouTubeCmd::Stop => {
                st.stop_playback(&snap);
            }
            YouTubeCmd::SeekSecs(secs) => {
                if let Some(ref pb) = st.playback {
                    pb.seek(secs);
                }
            }
            YouTubeCmd::SetQuality(tier) => {
                if st.active_tier == tier {
                    continue;
                }
                st.active_tier = tier;
                let was_playing = snap
                    .lock()
                    .map(|s| (s.play_state == PlayState::Playing, s.position_secs))
                    .unwrap_or((false, 0.0));
                if was_playing.0 {
                    if let Some(vid) = st.current_video_id.clone() {
                        let provider = st.current_provider;
                        st.start_video_playback(
                            &vid,
                            provider,
                            Some(was_playing.1),
                            &audio_bus,
                            &snap,
                        )
                        .await;
                    }
                }
            }
            YouTubeCmd::LoadHomeMixes => {
                if let Ok(mut s) = snap.lock() {
                    s.busy_message = Some("Loading YouTube Home Mixes...".to_string());
                }
                let tok = st.bearer_token().await;
                match innertube::fetch_yt_home_mixes(&st.http, tok.as_deref()).await {
                    Ok(feed) => {
                        if let Ok(mut s) = snap.lock() {
                            s.home_mixes = feed.mixes;
                            if s.active_tracks.is_empty() && !feed.tracks.is_empty() {
                                s.active_tracks_label = "YouTube Home".to_string();
                                s.active_tracks = feed.tracks;
                            }
                            s.busy_message = None;
                        }
                    }
                    Err(e) => {
                        if let Ok(mut s) = snap.lock() {
                            s.busy_message = Some(format!("Home Mixes failed: {e}"));
                        }
                    }
                }
            }
            YouTubeCmd::LoadMix {
                playlist_id,
                seed_video_id,
                title,
                autoplay_first,
            } => {
                st.load_mix_internal(
                    playlist_id,
                    seed_video_id,
                    title,
                    autoplay_first,
                    &audio_bus,
                    &snap,
                )
                .await;
            }
            YouTubeCmd::LoadMoreMixTracks => {
                let Some(mix_id) = st.active_mix_id.clone() else {
                    continue;
                };
                let Some(cont) = st.active_mix_continuation.clone() else {
                    continue;
                };
                if let Ok(mut s) = snap.lock() {
                    s.busy_message = Some("Loading more Mix tracks...".to_string());
                }
                let tok = st.bearer_token().await;
                match innertube::fetch_yt_mix_page(
                    &st.http,
                    &mix_id,
                    None,
                    Some(&cont),
                    tok.as_deref(),
                )
                .await
                {
                    Ok(page) => {
                        st.active_mix_continuation = page.continuation.clone();
                        if let Ok(mut s) = snap.lock() {
                            let mut seen: HashSet<String> =
                                s.active_tracks.iter().map(|t| t.id.clone()).collect();
                            for t in page.tracks {
                                if seen.insert(t.id.clone()) {
                                    s.active_tracks.push(t);
                                }
                            }
                            s.active_mix_continuation = st.active_mix_continuation.clone();
                            s.busy_message = None;
                        }
                    }
                    Err(e) => {
                        if let Ok(mut s) = snap.lock() {
                            s.busy_message = Some(format!("Mix continuation failed: {e}"));
                        }
                    }
                }
            }
            YouTubeCmd::LoadPlaylist {
                playlist_id,
                title,
                autoplay_first,
            } => {
                if let Ok(mut s) = snap.lock() {
                    s.busy_message = Some(format!("Loading {title}..."));
                }
                let tok = st.bearer_token().await;
                match innertube::fetch_yt_playlist_tracks(&st.http, &playlist_id, tok.as_deref())
                    .await
                {
                    Ok(page) => {
                        let first_vid = page
                            .tracks
                            .first()
                            .and_then(|t| extract_video_id(&t.id));
                        st.active_mix_id = Some(page.playlist_id);
                        st.active_mix_continuation = page.continuation;
                        if let Ok(mut s) = snap.lock() {
                            s.active_tracks_label = if title.trim().is_empty() {
                                page.title
                            } else {
                                title
                            };
                            s.active_tracks = page.tracks;
                            s.active_mix_id = st.active_mix_id.clone();
                            s.active_mix_continuation = st.active_mix_continuation.clone();
                            s.busy_message = None;
                        }
                        if autoplay_first {
                            if let Some(vid) = first_vid {
                                st.start_video_playback(
                                    &vid,
                                    ProviderId::YouTube,
                                    None,
                                    &audio_bus,
                                    &snap,
                                )
                                .await;
                            }
                        }
                    }
                    Err(e) => {
                        if let Ok(mut s) = snap.lock() {
                            s.busy_message = Some(format!("Playlist load failed: {e}"));
                        }
                    }
                }
            }
            YouTubeCmd::LoadLikedVideos => {
                if st.auth.is_none() {
                    if let Ok(mut s) = snap.lock() {
                        s.busy_message =
                            Some("Sign in with Google TV Device OAuth to load Liked Videos.".to_string());
                    }
                    continue;
                }
                let _ = tx_self.send(YouTubeCmd::LoadPlaylist {
                    playlist_id: "LL".to_string(),
                    title: "Liked Videos".to_string(),
                    autoplay_first: false,
                });
            }
            YouTubeCmd::RefreshPlaylists => {
                if st.auth.is_none() {
                    if let Ok(mut s) = snap.lock() {
                        s.busy_message =
                            Some("Sign in to load your YouTube and YouTube Music playlists.".to_string());
                    }
                    continue;
                }
                if let Ok(mut s) = snap.lock() {
                    s.busy_message = Some("Refreshing playlists...".to_string());
                }
                st.refresh_playlists_internal(&snap).await;
            }
            YouTubeCmd::SearchYouTube(query) => {
                let trimmed = query.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(mut s) = snap.lock() {
                    s.busy_message = Some(format!("Searching YouTube: {trimmed}..."));
                }
                let tok = st.bearer_token().await;
                match innertube::search_youtube(&st.http, trimmed, tok.as_deref()).await {
                    Ok(tracks) => {
                        st.active_mix_id = None;
                        st.active_mix_continuation = None;
                        if let Ok(mut s) = snap.lock() {
                            s.active_tracks_label = format!("YouTube: {trimmed}");
                            s.active_tracks = tracks;
                            s.active_mix_id = None;
                            s.active_mix_continuation = None;
                            s.busy_message = None;
                        }
                    }
                    Err(e) => {
                        if let Ok(mut s) = snap.lock() {
                            s.busy_message = Some(format!("YouTube search failed: {e}"));
                        }
                    }
                }
            }
            YouTubeCmd::SearchYtm(query) => {
                let trimmed = query.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(mut s) = snap.lock() {
                    s.busy_message = Some(format!("Searching YouTube Music: {trimmed}..."));
                }
                let tok = st.bearer_token().await;
                match innertube::search_ytm(&st.http, trimmed, tok.as_deref()).await {
                    Ok(tracks) => {
                        st.active_mix_id = None;
                        st.active_mix_continuation = None;
                        if let Ok(mut s) = snap.lock() {
                            s.active_tracks_label = format!("YT Music: {trimmed}");
                            s.active_tracks = tracks;
                            s.active_mix_id = None;
                            s.active_mix_continuation = None;
                            s.busy_message = None;
                        }
                    }
                    Err(e) => {
                        if let Ok(mut s) = snap.lock() {
                            s.busy_message = Some(format!("YT Music search failed: {e}"));
                        }
                    }
                }
            }
            YouTubeCmd::LoadYtmHome => {
                if let Ok(mut s) = snap.lock() {
                    s.busy_message = Some("Loading YouTube Music Quick Picks...".to_string());
                }
                let tok = st.bearer_token().await;
                match innertube::fetch_ytm_home(&st.http, tok.as_deref()).await {
                    Ok(feed) => {
                        if let Ok(mut s) = snap.lock() {
                            s.ytm_mixes = feed.mixes;
                            if !feed.tracks.is_empty() {
                                s.active_tracks_label = "YT Music Quick Picks".to_string();
                                s.active_tracks = feed.tracks;
                            }
                            s.busy_message = None;
                        }
                    }
                    Err(e) => {
                        if let Ok(mut s) = snap.lock() {
                            s.busy_message = Some(format!("YT Music Home failed: {e}"));
                        }
                    }
                }
            }
            YouTubeCmd::LoadYtmLibrary => {
                if st.auth.is_none() {
                    if let Ok(mut s) = snap.lock() {
                        s.busy_message =
                            Some("Sign in with Google TV Device OAuth to load YT Music Library.".to_string());
                    }
                    continue;
                }
                if let Ok(mut s) = snap.lock() {
                    s.busy_message = Some("Loading YT Music Library...".to_string());
                }
                st.refresh_playlists_internal(&snap).await;
                let _ = tx_self.send(YouTubeCmd::LoadPlaylist {
                    playlist_id: "LM".to_string(),
                    title: "Liked Music".to_string(),
                    autoplay_first: false,
                });
            }
        }
        update_tx.send_modify(|v| *v = v.wrapping_add(1));
    }
}
