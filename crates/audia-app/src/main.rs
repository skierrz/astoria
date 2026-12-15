#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
//! Audia - Lightweight, frameless, cross-platform desktop audio instrument in pure Rust.
//!
//! Features:
//! - Zero console popup on Windows; frameless, non-resizable, desktop-DPI scaled window
//! - Authentic Classic Winamp (`.wsz`) default launch + Winamp-proportioned (`275px` wide)
//!   Modernized Winamp stacked shell (`Main 116 + EQ 116 + Playlist/Bay 116 = 348px`)
//! - Granular UI and skin scaling (`50%..=300%` in 1% increments) + Crisp (Nearest) / Smooth
//!   (Linear) texture filtering in Opts and native macOS top menu bar (`View -> Scale`)
//! - Native Spotify Premium (`spclient` + OAuth PKCE), YouTube / YouTube Music, and local audio
//! - Shared 10-band biquad EQ and live 512-pt FFT spectrum/oscilloscope across all sources

mod mac_menu;
mod settings;
mod skin_museum;
mod theme;
mod widgets;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use audia_audio::{
    AudioEngine, AudioSnapshot, EqSettings, MediaCommand, MediaTrackMeta, OsMediaControls,
    PlayState, EQ_BAND_LABELS,
};
use audia_providers::{
    is_supported_audio_path, is_wsz_path, scan_local_folder, track_from_local_path, ProviderId,
    QualityTier, Track, TrackSource,
};
use audia_spotify::{
    SoloistStatus, SpotifyAuthState, SpotifyManager, SpotifyShutdownHandle, SpotifySnapshot,
};
use audia_wsz::{
    ClassicHit, ClassicPlayState, ClassicRenderState, ClassicTrackRow, ClassicVisMode, WszSkin,
    EQ_HEIGHT, MAIN_HEIGHT, PL_HEIGHT, WINAMP_WIDTH,
};
use audia_youtube::{YouTubeAuthState, YouTubeManager, YouTubeSnapshot};
use iced::futures::SinkExt;
use iced::keyboard::{self, key::Named, Key};
use iced::widget::{
    button, canvas, column, container, mouse_area, row, scrollable, slider, space, stack, text,
    text_input, vertical_slider,
};
use iced::{window, Alignment, Color, Element, Event, Length, Size, Subscription, Task, Theme};

use mac_menu::{MacMenuCommand, MacMenuState};
use settings::{
    cache_skin_file, discover_cached_skins, AppSettings, UiMode, DEFAULT_SCALE_PERCENT,
    MAX_SCALE_PERCENT, MIN_SCALE_PERCENT, SCALE_PRESETS,
};
use skin_museum::{default_base_skin_path, MuseumSkinEntry};
use theme::{
    chassis_style, classic_backdrop_style, classic_card_frame_style, classic_menu_card_style,
    eq_fader_style, hw_slider_style, keycap_style, lcd_well_style, panel_style, row_style,
    search_input_style, tab_style, transparent_style, AMBER, CHASSIS_BG, MINT, PEAK_RED,
    TEXT_MUTED, TEXT_PRIMARY,
};
use widgets::{visualizer_canvas, ClassicViewport};

const MODERN_WIDTH: f32 = WINAMP_WIDTH as f32;
const MODERN_SHADE_H: f32 = 22.0;
const MODERN_MAIN_H: f32 = MAIN_HEIGHT as f32;
const MODERN_EQ_H: f32 = EQ_HEIGHT as f32;
const MODERN_PL_H: f32 = PL_HEIGHT as f32;
const MODERN_TABS_H: f32 = 22.0;
const MODERN_FULL_H: f32 = MODERN_MAIN_H + MODERN_EQ_H + MODERN_PL_H; // 348.0 (exact Winamp stack)

const EQ_PRESETS: [(&str, [f32; 10]); 5] = [
    ("FLAT", [0.0; 10]),
    ("WARM", [2.5, 2.0, 1.0, 0.0, -0.5, 0.0, 1.0, 2.0, 2.5, 1.5]),
    ("BASS", [6.0, 5.0, 3.0, 1.0, 0.0, 0.0, 0.5, 1.5, 2.0, 1.0]),
    ("VOCAL", [-2.0, -1.0, 0.0, 2.5, 4.0, 4.0, 2.0, 0.0, -1.0, -2.0]),
    ("ROCK", [4.0, 3.0, 1.0, -1.0, -1.5, 0.5, 2.5, 3.5, 4.0, 3.5]),
];

struct ReactiveBridge {
    spotify_rx: tokio::sync::watch::Receiver<u64>,
    youtube_rx: tokio::sync::watch::Receiver<u64>,
    mac_menu_rx: Option<tokio::sync::mpsc::UnboundedReceiver<MacMenuCommand>>,
}

static REACTIVE_BRIDGE: OnceLock<Mutex<Option<ReactiveBridge>>> = OnceLock::new();
static EXIT_SHUTDOWN_HOOK: OnceLock<Mutex<Option<SpotifyShutdownHandle>>> = OnceLock::new();

fn reactive_event_stream() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(32, async |mut output| {
        let bridge = REACTIVE_BRIDGE
            .get()
            .and_then(|m| m.lock().ok())
            .and_then(|mut g| g.take());
        let Some(mut bridge) = bridge else {
            std::future::pending::<()>().await;
            return;
        };
        let _ = output.send(Message::SyncProviders).await;
        loop {
            tokio::select! {
                res = bridge.spotify_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                    let _ = output.send(Message::SyncProviders).await;
                }
                res = bridge.youtube_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                    let _ = output.send(Message::SyncProviders).await;
                }
                Some(cmd) = async {
                    match bridge.mac_menu_rx.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => std::future::pending().await,
                    }
                } => {
                    let _ = output.send(Message::MacMenu(cmd)).await;
                }
            }
        }
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawerTab {
    Deck,
    Spotify,
    YouTube,
    Skins,
    Opts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassicOverlay {
    None,
    Menu,
    Spotify,
    YouTube,
    Skins,
    Opts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveBackend {
    Local,
    Spotify,
    YouTube,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpotifyPanelView {
    Tracks,
    Playlists,
    Devices,
    Engine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YouTubePanelView {
    Tracks,
    Mixes,
    Music,
    Library,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkinsPanelView {
    Local,
    Museum,
}

#[derive(Debug, Clone)]
pub enum Message {
    Noop,
    Tick,
    SyncProviders,
    MacMenu(MacMenuCommand),
    WindowRawId(u64),
    DragWindow,
    MinimizeWindow,
    CloseWindow,
    ToggleMode,
    SetMode(UiMode),
    OpenOptions,
    ToggleShade,
    SelectQuality(QualityTier),
    CycleQuality,
    QuickStartSpotify,
    DefaultBaseSkinReady(Result<PathBuf, String>),
    SelectDrawerTab(DrawerTab),
    ToggleVisMode,
    ToggleSmoothFilter,
    SetSmoothFilter(bool),
    SetScalePercent(u16),
    AdjustScalePercent(i16),
    ToggleDoubleSize,
    ToggleTimeMode,
    SetClassicOverlay(ClassicOverlay),
    ToggleClassicMenu,
    CloseClassicOverlay,
    PlayPause,
    Stop,
    PrevTrack,
    NextTrack,
    SelectTrack(usize),
    Seek(f64),
    SetVolume(f32),
    SetBalance(f32),
    ToggleNormalize,
    ToggleAutoplay,
    ToggleShuffle,
    ToggleRepeat,
    ToggleEqEnabled,
    SetPreamp(f32),
    SetEqBand(usize, f32),
    ApplyEqPreset(usize),
    CycleEqPreset,
    OpenAudioFiles,
    OpenAudioFolder,
    ClearQueue,
    OpenWszSkinDialog,
    SelectLoadedSkin(usize),
    SelectSkinsView(SkinsPanelView),
    ToggleShowEq,
    ToggleShowPl,
    ClassicPress(Option<ClassicHit>),
    ClassicDrag(ClassicHit),
    ClassicRelease(Option<ClassicHit>),
    ClassicPlaylistScroll(i32),
    // Skin Museum (Archive.org)
    MuseumQueryInput(String),
    MuseumSearchSubmit,
    MuseumLoadPopular,
    MuseumSearchDone(Result<Vec<MuseumSkinEntry>, String>),
    MuseumDownloadSkin(usize),
    MuseumDownloadDone(Result<PathBuf, String>),
    // Spotify messages
    SpotifySignIn,
    SpotifyCancelSignIn,
    SpotifySignOut,
    SpotifySelectView(SpotifyPanelView),
    SpotifySearchInput(String),
    SpotifySearchSubmit,
    SpotifyLoadLiked,
    SpotifyLoadRecent,
    SpotifyRefreshPlaylists,
    SpotifyOpenPlaylist(usize),
    SpotifyPlayTrackFromList(usize),
    SpotifyQueueAllActive,
    SpotifyStartRadio,
    SpotifyRefreshDevices,
    SpotifyTransferDevice(String),
    SpotifySoloistKeyInput(String),
    SpotifySoloistSaveAndStart,
    SpotifySoloistDownload,
    SpotifySoloistBrowseBinary,
    SpotifySoloistStart,
    SpotifySoloistStop,
    SpotifySoloistClearKey,
    SpotifySoloistOpenDocs,
    // YouTube & YouTube Music messages
    YouTubeSignIn,
    YouTubeCancelSignIn,
    YouTubeSignOut,
    YouTubeSelectView(YouTubePanelView),
    YouTubeQueryInput(String),
    YouTubeSearchOrUrlSubmit,
    YouTubePlayUrlSubmit,
    YouTubeRefreshHomeMixes,
    YouTubeLoadYtmHome,
    YouTubeLoadLikedVideos,
    YouTubeRefreshPlaylists,
    YouTubeOpenMix(usize),
    YouTubePlayTrackFromList(usize),
    YouTubeQueueAllActive,
    YouTubeStartVideoMix,
    YouTubeLoadMoreMix,
    AppEvent(Event, iced::event::Status),
}

struct LoadedSkin {
    skin: Arc<WszSkin>,
    path: Option<PathBuf>,
}

struct CliArgs {
    exit_after_ms: Option<u64>,
    skin_path: Option<PathBuf>,
    audio_files: Vec<PathBuf>,
    force_mode: Option<UiMode>,
    force_scale_percent: Option<u16>,
    force_smooth: Option<bool>,
}

fn parse_scale_arg(raw: &str) -> Option<u16> {
    let trimmed = raw.trim().trim_end_matches('%');
    let parsed = trimmed.parse::<u16>().ok()?;
    let pct = if parsed <= 4 {
        parsed.saturating_mul(100)
    } else {
        parsed
    };
    Some(pct.clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT))
}

fn parse_cli_args() -> CliArgs {
    let mut out = CliArgs {
        exit_after_ms: None,
        skin_path: None,
        audio_files: Vec::new(),
        force_mode: None,
        force_scale_percent: None,
        force_smooth: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--exit-after-ms" => {
                if let Some(v) = args.next() {
                    out.exit_after_ms = v.parse::<u64>().ok();
                }
            }
            "--skin" => {
                if let Some(v) = args.next() {
                    out.skin_path = Some(PathBuf::from(v));
                }
            }
            "--classic" => {
                out.force_mode = Some(UiMode::Classic);
            }
            "--modern" => {
                out.force_mode = Some(UiMode::Modernized);
            }
            "--1x" => {
                out.force_scale_percent = Some(100);
            }
            "--2x" => {
                out.force_scale_percent = Some(200);
            }
            "--scale" => {
                if let Some(v) = args.next() {
                    out.force_scale_percent = parse_scale_arg(&v);
                }
            }
            "--smooth" => {
                out.force_smooth = Some(true);
            }
            "--crisp" => {
                out.force_smooth = Some(false);
            }
            other => {
                let p = PathBuf::from(other);
                if is_wsz_path(&p) {
                    out.skin_path = Some(p);
                } else if is_supported_audio_path(&p) {
                    out.audio_files.push(p);
                }
            }
        }
    }
    out
}

struct AudiaApp {
    audio: AudioEngine,
    media_controls: OsMediaControls,
    local_snap: AudioSnapshot,
    last_local_finished_seq: u64,

    spotify: SpotifyManager,
    sp_snap: SpotifySnapshot,
    last_sp_finished_seq: u64,
    last_sp_autoplay_seq: u64,
    sp_search_query: String,
    sp_soloist_key_input: String,
    sp_view: SpotifyPanelView,

    youtube: YouTubeManager,
    yt_snap: YouTubeSnapshot,
    last_yt_finished_seq: u64,
    yt_query: String,
    yt_view: YouTubePanelView,
    yt_home_requested: bool,

    active_backend: ActiveBackend,

    ui_mode: UiMode,
    scale_percent: u16,
    shade_mode: bool,
    drawer_tab: DrawerTab,
    classic_overlay: ClassicOverlay,
    smooth_filter: bool,
    time_remaining: bool,
    window_active: bool,

    quality: QualityTier,
    volume: f32,
    balance: f32,
    normalize: bool,
    shuffle: bool,
    repeat: bool,
    autoplay: bool,
    eq: EqSettings,
    eq_preset_idx: usize,
    vis_mode: ClassicVisMode,

    queue: Vec<Track>,
    current_idx: Option<usize>,
    status_line: String,
    marquee_tick: usize,
    last_classic_clock_sec: u32,
    last_classic_marquee_step: usize,

    skins: Vec<LoadedSkin>,
    active_skin_idx: usize,
    skins_view: SkinsPanelView,
    prefer_builtin_skin: bool,
    user_overrode_skin: bool,
    show_eq: bool,
    show_pl: bool,
    classic_playlist_scroll: usize,
    classic_pressed: Option<ClassicHit>,
    classic_frame: iced::widget::image::Handle,
    classic_state_cache: ClassicRenderState,

    // Archive.org Skin Museum state
    museum_query: String,
    museum_results: Vec<MuseumSkinEntry>,
    museum_loading: bool,
    museum_downloading: Option<String>,
    museum_error: Option<String>,

    // Persistence guards
    persist_enabled: bool,
    settings_dirty: bool,
    last_settings_save: Instant,
}

impl AudiaApp {
    fn boot() -> (Self, Task<Message>) {
        let cli = parse_cli_args();
        let persist_enabled = cli.exit_after_ms.is_none();
        let saved = AppSettings::load();

        let audio = AudioEngine::start();
        let media_controls = if cli.exit_after_ms.is_some() {
            OsMediaControls::disabled()
        } else {
            OsMediaControls::new(None)
        };
        let spotify = SpotifyManager::start_with_config(
            audio.shared_bus(),
            saved.quality,
            saved.normalize,
            saved.volume,
        );
        if let Ok(mut g) = EXIT_SHUTDOWN_HOOK
            .get_or_init(|| Mutex::new(None))
            .lock()
        {
            *g = Some(spotify.shutdown_handle());
        }
        let youtube = YouTubeManager::start(audio.shared_bus());

        let bridge = ReactiveBridge {
            spotify_rx: spotify.subscribe_updates(),
            youtube_rx: youtube.subscribe_updates(),
            mac_menu_rx: mac_menu::take_receiver(),
        };
        let cell = REACTIVE_BRIDGE.get_or_init(|| Mutex::new(None));
        if let Ok(mut g) = cell.lock() {
            *g = Some(bridge);
        }

        let default_skin = Arc::new(WszSkin::default_clean_room());
        let mut skins = vec![LoadedSkin {
            skin: default_skin,
            path: None,
        }];

        for cached_path in discover_cached_skins() {
            if let Ok(skin) = WszSkin::from_path(&cached_path) {
                skins.push(LoadedSkin {
                    skin: Arc::new(skin),
                    path: Some(cached_path),
                });
            }
        }

        let mut active_skin_idx = 0usize;
        let prefer_builtin_skin = saved.prefer_builtin_skin;
        let mut user_overrode_skin = false;
        let mut need_fetch_default_base = false;

        if let Some(ref saved_path) = saved.active_skin_path {
            if let Some(idx) = skins
                .iter()
                .position(|s| s.path.as_ref() == Some(saved_path))
            {
                active_skin_idx = idx;
                user_overrode_skin = true;
            } else if let Ok(skin) = WszSkin::from_path(saved_path) {
                skins.push(LoadedSkin {
                    skin: Arc::new(skin),
                    path: Some(saved_path.clone()),
                });
                active_skin_idx = skins.len() - 1;
                user_overrode_skin = true;
            }
        } else if !prefer_builtin_skin {
            let base_path = default_base_skin_path();
            if let Some(idx) = skins.iter().position(|s| s.path.as_ref() == Some(&base_path)) {
                active_skin_idx = idx;
            } else if base_path.is_file() {
                if let Ok(skin) = WszSkin::from_path(&base_path) {
                    skins.push(LoadedSkin {
                        skin: Arc::new(skin),
                        path: Some(base_path),
                    });
                    active_skin_idx = skins.len() - 1;
                } else {
                    need_fetch_default_base = true;
                }
            } else {
                need_fetch_default_base = true;
            }
        }

        let mut ui_mode = saved.ui_mode;
        let scale_percent = cli
            .force_scale_percent
            .unwrap_or(saved.scale_percent)
            .clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT);
        let smooth_filter = cli.force_smooth.unwrap_or(saved.smooth_filter);
        let mut status_line =
            "Ready. Click Spotify / YouTube in playlist or right-click for Opts.".to_string();

        if let Some(sp) = cli.skin_path {
            match WszSkin::from_path(&sp) {
                Ok(s) => {
                    status_line = format!("Loaded skin: {}", s.name);
                    if let Some(pos) = skins.iter().position(|x| x.path.as_ref() == Some(&sp)) {
                        skins[pos].skin = Arc::new(s);
                        active_skin_idx = pos;
                    } else {
                        skins.push(LoadedSkin {
                            skin: Arc::new(s),
                            path: Some(sp),
                        });
                        active_skin_idx = skins.len() - 1;
                    }
                    ui_mode = UiMode::Classic;
                    user_overrode_skin = true;
                    need_fetch_default_base = false;
                }
                Err(e) => {
                    status_line = format!("Skin load error: {e}");
                }
            }
        }

        if let Some(mode) = cli.force_mode {
            ui_mode = mode;
        }

        let eq = EqSettings {
            enabled: saved.eq_enabled,
            preamp_db: saved.eq_preamp_db,
            bands_db: saved.eq_bands_db,
        };
        audio.set_volume(saved.volume);
        audio.set_balance(saved.balance);
        audio.set_normalize(saved.normalize);
        audio.set_eq(eq);
        spotify.set_autoplay(saved.autoplay);
        spotify.set_shuffle(saved.shuffle);
        spotify.set_repeat(saved.repeat, false);
        youtube.set_quality(saved.quality);

        let initial_sp_snap = spotify.snapshot();
        let initial_yt_snap = youtube.snapshot();

        let mut app = Self {
            audio,
            media_controls,
            local_snap: AudioSnapshot::default(),
            last_local_finished_seq: 0,
            spotify,
            sp_snap: initial_sp_snap,
            last_sp_finished_seq: 0,
            last_sp_autoplay_seq: 0,
            sp_search_query: String::new(),
            sp_soloist_key_input: String::new(),
            sp_view: SpotifyPanelView::Playlists,
            youtube,
            yt_snap: initial_yt_snap,
            last_yt_finished_seq: 0,
            yt_query: String::new(),
            yt_view: YouTubePanelView::Mixes,
            yt_home_requested: false,
            active_backend: ActiveBackend::Local,
            ui_mode,
            scale_percent,
            shade_mode: false,
            drawer_tab: DrawerTab::Deck,
            classic_overlay: ClassicOverlay::None,
            smooth_filter,
            time_remaining: saved.time_remaining,
            window_active: true,
            quality: saved.quality,
            volume: saved.volume,
            balance: saved.balance,
            normalize: saved.normalize,
            shuffle: saved.shuffle,
            repeat: saved.repeat,
            autoplay: saved.autoplay,
            eq,
            eq_preset_idx: 0,
            vis_mode: ClassicVisMode::Spectrum,
            queue: Vec::new(),
            current_idx: None,
            status_line,
            marquee_tick: 0,
            last_classic_clock_sec: u32::MAX,
            last_classic_marquee_step: usize::MAX,
            skins,
            active_skin_idx,
            skins_view: SkinsPanelView::Local,
            prefer_builtin_skin,
            user_overrode_skin,
            show_eq: saved.classic_show_eq,
            show_pl: saved.classic_show_pl,
            classic_playlist_scroll: 0,
            classic_pressed: None,
            classic_frame: iced::widget::image::Handle::from_rgba(1, 1, vec![0, 0, 0, 0]),
            classic_state_cache: ClassicRenderState::default(),
            museum_query: String::new(),
            museum_results: Vec::new(),
            museum_loading: false,
            museum_downloading: None,
            museum_error: None,
            persist_enabled,
            settings_dirty: false,
            last_settings_save: Instant::now(),
        };

        if !cli.audio_files.is_empty() {
            for p in cli.audio_files {
                app.queue.push(track_from_local_path(p));
            }
            app.drawer_tab = DrawerTab::Deck;
            app.play_track_at(0, true);
        }

        app.rebuild_classic_static_frame();
        let target = app.desired_window_size();
        let resize_task = window::latest().and_then(move |id| window::resize(id, target));
        let mut tasks = vec![resize_task];
        if cli.exit_after_ms.is_none() {
            tasks.push(
                window::latest()
                    .and_then(window::raw_id::<Message>)
                    .map(Message::WindowRawId),
            );
        }
        if need_fetch_default_base {
            tasks.push(Task::perform(
                skin_museum::fetch_default_base_skin(),
                Message::DefaultBaseSkinReady,
            ));
        }
        (app, Task::batch(tasks))
    }

    fn scale_factor(&self) -> f32 {
        (self.scale_percent.clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT) as f32) / 100.0
    }

    fn mac_menu_state(&self) -> MacMenuState {
        MacMenuState {
            is_classic: self.ui_mode == UiMode::Classic,
            scale_percent: self.scale_percent,
            smooth_filter: self.smooth_filter,
            show_eq: self.show_eq,
            show_pl: self.show_pl,
            shade_mode: self.shade_mode,
            shuffle: self.shuffle,
            repeat: self.repeat,
        }
    }

    fn sync_mac_menu(&self) {
        mac_menu::sync_state(self.mac_menu_state());
    }

    fn app_style(&self, _theme: &Theme) -> iced::theme::Style {
        match self.ui_mode {
            UiMode::Classic => iced::theme::Style {
                background_color: Color::TRANSPARENT,
                text_color: TEXT_PRIMARY,
            },
            UiMode::Modernized => iced::theme::Style {
                background_color: CHASSIS_BG,
                text_color: TEXT_PRIMARY,
            },
        }
    }

    fn current_settings(&self) -> AppSettings {
        AppSettings {
            ui_mode: self.ui_mode,
            active_skin_path: self
                .skins
                .get(self.active_skin_idx)
                .and_then(|s| s.path.clone()),
            prefer_builtin_skin: self.prefer_builtin_skin,
            scale_percent: self.scale_percent,
            smooth_filter: self.smooth_filter,
            classic_show_eq: self.show_eq,
            classic_show_pl: self.show_pl,
            time_remaining: self.time_remaining,
            volume: self.volume,
            balance: self.balance,
            normalize: self.normalize,
            eq_enabled: self.eq.enabled,
            eq_preamp_db: self.eq.preamp_db,
            eq_bands_db: self.eq.bands_db,
            quality: self.quality,
            shuffle: self.shuffle,
            repeat: self.repeat,
            autoplay: self.autoplay,
        }
    }

    fn persist_settings_now(&mut self) {
        if !self.persist_enabled {
            return;
        }
        let _ = self.current_settings().save();
        self.settings_dirty = false;
        self.last_settings_save = Instant::now();
    }

    fn mark_settings_dirty(&mut self) {
        if !self.persist_enabled {
            return;
        }
        self.settings_dirty = true;
    }

    /// Returns the unscaled 1x base logical window size. `iced_winit` multiplies this by
    /// `window.scale_factor() * self.scale_factor()` so both modes scale smoothly at any %.
    fn desired_window_size(&self) -> Size {
        match self.ui_mode {
            UiMode::Modernized => {
                let h = if self.shade_mode {
                    MODERN_SHADE_H
                } else if self.drawer_tab != DrawerTab::Deck {
                    MODERN_FULL_H
                } else {
                    match (self.show_eq, self.show_pl) {
                        (true, true) => MODERN_FULL_H,
                        (true, false) | (false, true) => MODERN_MAIN_H + MODERN_EQ_H,
                        (false, false) => MODERN_MAIN_H + MODERN_TABS_H,
                    }
                };
                Size::new(MODERN_WIDTH, h)
            }
            UiMode::Classic => {
                let mut lh = self.active_skin().logical_height(&self.classic_state_cache);
                let min_overlay_h = match self.classic_overlay {
                    ClassicOverlay::None => 0,
                    ClassicOverlay::Menu => 176,
                    ClassicOverlay::Spotify
                    | ClassicOverlay::YouTube
                    | ClassicOverlay::Skins
                    | ClassicOverlay::Opts => 272,
                };
                if lh < min_overlay_h {
                    lh = min_overlay_h;
                }
                Size::new(WINAMP_WIDTH as f32, lh as f32)
            }
        }
    }

    fn sync_window_size(&self) -> Task<Message> {
        let target = self.desired_window_size();
        window::latest().and_then(move |id| window::resize(id, target))
    }

    fn active_skin(&self) -> &Arc<WszSkin> {
        &self.skins[self.active_skin_idx].skin
    }

    fn current_play_state(&self) -> PlayState {
        match self.active_backend {
            ActiveBackend::Local => self.local_snap.state,
            ActiveBackend::Spotify => self.sp_snap.play_state,
            ActiveBackend::YouTube => self.yt_snap.play_state,
        }
    }

    fn current_elapsed_secs(&self) -> f64 {
        match self.active_backend {
            ActiveBackend::Local => self.local_snap.position_secs.max(0.0),
            ActiveBackend::Spotify => self.sp_snap.position_secs.max(0.0),
            ActiveBackend::YouTube => self.yt_snap.position_secs.max(0.0),
        }
    }

    fn current_duration_secs(&self) -> f64 {
        match self.active_backend {
            ActiveBackend::Local => self.local_snap.duration_secs.max(0.0),
            ActiveBackend::Spotify => self
                .sp_snap
                .now_playing
                .as_ref()
                .map(|n| n.duration_secs)
                .unwrap_or(0.0),
            ActiveBackend::YouTube => self
                .yt_snap
                .now_playing
                .as_ref()
                .map(|n| n.duration_secs)
                .unwrap_or(0.0),
        }
    }

    fn current_telemetry(&self) -> (String, u32, f32, u16) {
        match self.active_backend {
            ActiveBackend::Local => (
                self.local_snap.codec.clone(),
                self.local_snap.bitrate_kbps,
                self.local_snap.sample_rate_hz as f32 / 1000.0,
                self.local_snap.channels,
            ),
            ActiveBackend::Spotify => (
                self.sp_snap.codec.clone(),
                self.sp_snap.bitrate_kbps,
                44.1,
                2,
            ),
            ActiveBackend::YouTube => (
                self.yt_snap.codec.clone(),
                self.yt_snap.bitrate_kbps,
                self.yt_snap.sample_rate_hz as f32 / 1000.0,
                2,
            ),
        }
    }

    fn current_vis(&self) -> ([f32; 19], [f32; 19], [f32; 76]) {
        match self.active_backend {
            ActiveBackend::Local => (
                self.local_snap.spectrum_bars,
                self.local_snap.spectrum_peaks,
                self.local_snap.oscilloscope,
            ),
            ActiveBackend::Spotify | ActiveBackend::YouTube => {
                let v = self.audio.shared_bus().vis_snapshot();
                (v.spectrum_bars, v.spectrum_peaks, v.oscilloscope)
            }
        }
    }

    fn current_display_meta(&self) -> (String, String, String) {
        if self.active_backend == ActiveBackend::Spotify {
            if let Some(ref np) = self.sp_snap.now_playing {
                let dev = self
                    .sp_snap
                    .active_device_name
                    .as_deref()
                    .unwrap_or("SPOTIFY");
                let sub = if np.artist.is_empty() {
                    format!("{} | {}", np.album, dev)
                } else {
                    format!("{} | {}", np.artist, dev)
                };
                let marquee = if np.artist.is_empty() {
                    np.title.to_ascii_uppercase()
                } else {
                    format!("{} - {}", np.artist, np.title).to_ascii_uppercase()
                };
                return (np.title.clone(), sub, marquee);
            }
        }
        if self.active_backend == ActiveBackend::YouTube {
            if let Some(ref np) = self.yt_snap.now_playing {
                let tag = np.provider.short_tag();
                let sub = if np.artist.is_empty() {
                    tag.to_string()
                } else {
                    format!("{} | {}", np.artist, tag)
                };
                let marquee = if np.artist.is_empty() {
                    np.title.to_ascii_uppercase()
                } else {
                    format!("{} - {}", np.artist, np.title).to_ascii_uppercase()
                };
                return (np.title.clone(), sub, marquee);
            }
        }
        if let Some(t) = self.current_idx.and_then(|i| self.queue.get(i)) {
            let sub = if t.artist.is_empty() {
                format!("{} | {}", t.album, t.provider.short_tag())
            } else {
                format!("{} | {}", t.artist, t.provider.short_tag())
            };
            return (t.title.clone(), sub, t.display_line().to_ascii_uppercase());
        }
        (
            "No track loaded".to_string(),
            "Click Spotify / YT or right-click for Opts".to_string(),
            "AUDIA - CLICK PLAYLIST FOR SPOTIFY / YT OR RIGHT-CLICK OPTS".to_string(),
        )
    }

    fn sync_os_media_controls(&mut self) {
        if !self.media_controls.is_active() {
            return;
        }
        let state = self.current_play_state();
        let pos = Some(self.current_elapsed_secs());
        let dur = self.current_duration_secs();
        let dur_opt = if dur > 0.0 { Some(dur) } else { None };
        let meta = match self.active_backend {
            ActiveBackend::Spotify => self.sp_snap.now_playing.as_ref().map(|np| MediaTrackMeta {
                title: np.title.clone(),
                artist: np.artist.clone(),
                album: np.album.clone(),
                cover_url: None,
                duration_secs: dur_opt,
            }),
            ActiveBackend::YouTube => self.yt_snap.now_playing.as_ref().map(|np| MediaTrackMeta {
                title: np.title.clone(),
                artist: np.artist.clone(),
                album: np.provider.display_name().to_string(),
                cover_url: None,
                duration_secs: dur_opt,
            }),
            ActiveBackend::Local => self
                .current_idx
                .and_then(|i| self.queue.get(i))
                .map(|t| MediaTrackMeta {
                    title: t.title.clone(),
                    artist: t.artist.clone(),
                    album: t.album.clone(),
                    cover_url: None,
                    duration_secs: dur_opt,
                }),
        };
        if let Some(m) = meta {
            self.media_controls.set_metadata(&m);
        }
        self.media_controls.set_playback(state, pos);
    }

    fn ensure_youtube_loaded(&mut self) {
        if !self.yt_home_requested && self.yt_snap.home_mixes.is_empty() {
            self.yt_home_requested = true;
            self.yt_snap.busy_message = Some("Loading YouTube Home Mixes...".to_string());
            self.youtube.load_home_mixes();
        }
    }

    fn play_track_at(&mut self, idx: usize, autoplay: bool) {
        let Some(track) = self.queue.get(idx).cloned() else {
            return;
        };
        self.current_idx = Some(idx);
        if idx < self.classic_playlist_scroll {
            self.classic_playlist_scroll = idx;
        } else if idx >= self.classic_playlist_scroll + 8 {
            self.classic_playlist_scroll = idx.saturating_sub(7);
        }

        let label = track.display_line();
        match track.source {
            TrackSource::LocalPath(path) => {
                self.spotify.pause();
                self.youtube.stop();
                self.active_backend = ActiveBackend::Local;
                self.status_line = format!("Playing: {label}");
                self.audio.load_file(path, autoplay);
                self.local_snap = self.audio.snapshot();
                if autoplay {
                    self.local_snap.state = PlayState::Playing;
                }
            }
            TrackSource::RemoteUri {
                provider: ProviderId::Spotify,
                uri,
            } => {
                self.audio.stop();
                self.youtube.stop();
                self.active_backend = ActiveBackend::Spotify;
                self.status_line = format!("Spotify: {label}");
                self.spotify.play_uri(uri);
            }
            TrackSource::RemoteUri {
                provider: provider @ (ProviderId::YouTube | ProviderId::YouTubeMusic),
                uri,
            } => {
                self.audio.stop();
                self.spotify.pause();
                self.active_backend = ActiveBackend::YouTube;
                self.status_line = format!("{}: {label}", provider.short_tag());
                self.youtube.play_video_with_provider(uri, provider);
            }
            TrackSource::RemoteUri { provider, .. } => {
                self.status_line = format!("{} streaming is planned.", provider.display_name());
            }
        }
        self.sync_os_media_controls();
        self.rebuild_classic_static_frame();
    }

    fn load_wsz_path(&mut self, path: PathBuf, switch_to_classic: bool) {
        match WszSkin::from_path(&path) {
            Ok(skin) => {
                let stored_path = cache_skin_file(&path).unwrap_or(path);
                let warn_count = skin.warnings.len();
                let name = skin.name.clone();
                let skin = Arc::new(skin);
                if let Some(pos) = self
                    .skins
                    .iter()
                    .position(|s| s.path.as_ref() == Some(&stored_path))
                {
                    self.skins[pos].skin = skin;
                    self.active_skin_idx = pos;
                } else {
                    self.skins.push(LoadedSkin {
                        skin,
                        path: Some(stored_path),
                    });
                    self.active_skin_idx = self.skins.len() - 1;
                }
                self.prefer_builtin_skin = false;
                self.user_overrode_skin = true;
                if switch_to_classic {
                    self.ui_mode = UiMode::Classic;
                    self.classic_overlay = ClassicOverlay::None;
                }
                self.status_line = if warn_count == 0 {
                    format!("Loaded .wsz skin: {name}")
                } else {
                    format!("Loaded .wsz skin: {name} ({warn_count} minor fallback)")
                };
                self.rebuild_classic_static_frame();
                self.persist_settings_now();
                self.sync_mac_menu();
            }
            Err(e) => {
                self.status_line = format!("Failed to load .wsz skin: {e}");
            }
        }
    }

    fn build_classic_state(&self) -> ClassicRenderState {
        let (_, _, marquee) = self.current_display_meta();
        let (_, bitrate_kbps, khz, channels) = self.current_telemetry();

        let rows: Vec<ClassicTrackRow> = if self.queue.is_empty() {
            let sp_row = match &self.sp_snap.auth {
                SpotifyAuthState::Connected { .. } => {
                    if self.sp_snap.playlists.is_empty() {
                        "OPEN SPOTIFY LIBRARY".to_string()
                    } else {
                        format!("SPOTIFY LIBRARY ({} PL)", self.sp_snap.playlists.len())
                    }
                }
                SpotifyAuthState::WaitingForBrowser | SpotifyAuthState::Connecting => {
                    "SIGNING INTO SPOTIFY...".to_string()
                }
                _ => "SIGN IN TO SPOTIFY".to_string(),
            };
            vec![
                ClassicTrackRow {
                    label: sp_row,
                    duration_text: "GO".to_string(),
                    is_current: false,
                },
                ClassicTrackRow {
                    label: "SIGN IN TO YOUTUBE / MIXES".to_string(),
                    duration_text: "GO".to_string(),
                    is_current: false,
                },
                ClassicTrackRow {
                    label: format!("OPTS / SCALE {}% / SKINS", self.scale_percent),
                    duration_text: "GO".to_string(),
                    is_current: false,
                },
            ]
        } else {
            self.queue
                .iter()
                .enumerate()
                .map(|(i, t)| ClassicTrackRow {
                    label: t.display_line().to_ascii_uppercase(),
                    duration_text: t
                        .duration_secs
                        .map(fmt_mmss)
                        .unwrap_or_else(|| "--:--".to_string()),
                    is_current: self.current_idx == Some(i),
                })
                .collect()
        };

        let max_scroll = rows.len().saturating_sub(8);
        let scroll = self.classic_playlist_scroll.min(max_scroll);

        let elapsed = self.current_elapsed_secs() as u32;
        let duration = self.current_duration_secs() as u32;

        ClassicRenderState {
            play_state: match self.current_play_state() {
                PlayState::Playing => ClassicPlayState::Playing,
                PlayState::Paused => ClassicPlayState::Paused,
                PlayState::Stopped => ClassicPlayState::Stopped,
            },
            elapsed_secs: elapsed,
            duration_secs: duration,
            time_remaining: self.time_remaining,
            window_active: self.window_active,
            pressed: self.classic_pressed,
            track_marquee: marquee,
            marquee_offset: self.marquee_tick / 3,
            bitrate_kbps,
            sample_rate_khz: khz.round() as u32,
            stereo: channels >= 2,
            volume: self.volume,
            balance: self.balance,
            shuffle: self.shuffle,
            repeat: self.repeat,
            show_eq: self.show_eq,
            show_pl: self.show_pl,
            shade_mode: self.shade_mode,
            eq_enabled: self.eq.enabled,
            eq_preamp_db: self.eq.preamp_db,
            eq_bands_db: self.eq.bands_db,
            vis_mode: self.vis_mode,
            spectrum_bars: [0.0; 19],
            spectrum_peaks: [0.0; 19],
            oscilloscope: [0.0; 76],
            playlist_rows: rows,
            playlist_scroll: scroll,
        }
    }

    fn rebuild_classic_static_frame(&mut self) {
        let st = self.build_classic_state();
        self.last_classic_clock_sec = st.elapsed_secs;
        self.last_classic_marquee_step = st.marquee_offset;
        // Always render at native 1x (275 x lh) so iced's `scale_factor` + `FilterMethod`
        // (Nearest vs Linear) scales crisply or smoothly to any percentage (50%..300%).
        let img = self.active_skin().render_static_scaled(&st, 1);
        self.classic_frame =
            iced::widget::image::Handle::from_rgba(img.width, img.height, img.pixels);
        self.classic_state_cache = st;
    }

    fn pull_provider_snapshots(&mut self) -> bool {
        let prev_sp_auth = self.sp_snap.auth.clone();
        let prev_sp_uri = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone());
        let prev_sp_pl_len = self.sp_snap.playlists.len();
        let prev_sp_soloist = self.sp_snap.soloist_status.clone();
        let prev_sp_codec = self.sp_snap.codec.clone();
        let prev_sp_blocked = self.sp_snap.audio_key_blocked;
        let prev_yt_auth = self.yt_snap.auth.clone();
        let prev_yt_uri = self.yt_snap.now_playing.as_ref().map(|n| n.uri.clone());
        let prev_yt_count = self.yt_snap.active_tracks.len();

        self.local_snap = self.audio.snapshot();
        self.sp_snap = self.spotify.snapshot();
        self.yt_snap = self.youtube.snapshot();

        // Auto-switch active backend if playback starts via Spotify Connect or YouTube URL
        if self.sp_snap.play_state == PlayState::Playing
            && self.active_backend != ActiveBackend::Spotify
        {
            self.audio.stop();
            self.youtube.stop();
            self.active_backend = ActiveBackend::Spotify;
            self.rebuild_classic_static_frame();
        } else if self.yt_snap.play_state == PlayState::Playing
            && self.active_backend != ActiveBackend::YouTube
        {
            self.audio.stop();
            self.spotify.pause();
            self.active_backend = ActiveBackend::YouTube;
            self.rebuild_classic_static_frame();
        }

        // Mirror Spotify Autoplay recommendations into queue when they arrive
        if self.sp_snap.autoplay_seq != self.last_sp_autoplay_seq {
            self.last_sp_autoplay_seq = self.sp_snap.autoplay_seq;
            if !self.sp_snap.autoplay_tracks.is_empty() {
                let start = self.queue.len();
                for tr in self.sp_snap.autoplay_tracks.clone() {
                    if !self.queue.iter().any(|existing| existing.id == tr.id) {
                        self.queue.push(tr);
                    }
                }
                if self.queue.len() > start
                    && self.active_backend == ActiveBackend::Spotify
                    && self.sp_snap.play_state != PlayState::Playing
                {
                    self.play_track_at(start, true);
                }
            }
        }

        // Append endless YouTube Mix continuation tracks when playing that mix
        if self.active_backend == ActiveBackend::YouTube
            && self.yt_snap.active_tracks.len() > prev_yt_count
            && self.yt_snap.active_mix_id.is_some()
        {
            for tr in self.yt_snap.active_tracks.iter().skip(prev_yt_count) {
                if !self.queue.iter().any(|q| q.id == tr.id) {
                    self.queue.push(tr.clone());
                }
            }
        }

        if let Ok(dsp) = self.audio.shared_bus().dsp.lock() {
            if (dsp.volume - self.volume).abs() > 0.015 {
                self.volume = dsp.volume;
                self.mark_settings_dirty();
            }
        }

        if let Some(err) = self.local_snap.last_error.clone() {
            self.status_line = format!("Audio error: {err}");
        } else if let Some(msg) = self.yt_snap.busy_message.clone() {
            self.status_line = msg;
        } else if let Some(msg) = self.sp_snap.busy_message.clone() {
            self.status_line = msg;
        }

        if self.local_snap.track_finished_seq != self.last_local_finished_seq {
            self.last_local_finished_seq = self.local_snap.track_finished_seq;
            if self.active_backend == ActiveBackend::Local {
                self.advance_next();
            }
        }

        if self.sp_snap.track_finished_seq != self.last_sp_finished_seq {
            self.last_sp_finished_seq = self.sp_snap.track_finished_seq;
            if self.active_backend == ActiveBackend::Spotify && !self.queue.is_empty() {
                self.advance_next();
            }
        }

        if self.yt_snap.track_finished_seq != self.last_yt_finished_seq {
            self.last_yt_finished_seq = self.yt_snap.track_finished_seq;
            if self.active_backend == ActiveBackend::YouTube && !self.queue.is_empty() {
                self.advance_next();
            }
        }

        if !prev_sp_blocked
            && self.sp_snap.audio_key_blocked
            && self.sp_snap.soloist_status != SoloistStatus::Ready
        {
            self.shade_mode = false;
            self.sp_view = SpotifyPanelView::Engine;
            if self.ui_mode == UiMode::Classic {
                self.classic_overlay = ClassicOverlay::Spotify;
            } else {
                self.drawer_tab = DrawerTab::Spotify;
            }
        }

        let new_sp_uri = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone());
        let new_yt_uri = self.yt_snap.now_playing.as_ref().map(|n| n.uri.clone());

        prev_sp_auth != self.sp_snap.auth
            || prev_yt_auth != self.yt_snap.auth
            || prev_sp_uri != new_sp_uri
            || prev_yt_uri != new_yt_uri
            || prev_sp_pl_len != self.sp_snap.playlists.len()
            || prev_sp_soloist != self.sp_snap.soloist_status
            || prev_sp_codec != self.sp_snap.codec
            || prev_sp_blocked != self.sp_snap.audio_key_blocked
    }

    fn advance_next(&mut self) {
        if self.queue.is_empty() {
            if self.active_backend == ActiveBackend::Spotify {
                self.spotify.next_connect();
            }
            return;
        }
        let next = if self.shuffle && self.queue.len() > 1 {
            let cur = self.current_idx.unwrap_or(0);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos() as usize)
                .unwrap_or(1);
            let step = (nanos % (self.queue.len() - 1)) + 1;
            (cur + step) % self.queue.len()
        } else {
            match self.current_idx {
                Some(i) if i + 1 < self.queue.len() => i + 1,
                Some(_) if self.repeat => 0,
                None => 0,
                Some(last_idx) => {
                    if self.active_backend == ActiveBackend::Spotify && self.autoplay {
                        if let Some(TrackSource::RemoteUri {
                            provider: ProviderId::Spotify,
                            uri,
                        }) = self.queue.get(last_idx).map(|t| &t.source)
                        {
                            self.spotify.fetch_autoplay_next(uri.clone());
                        }
                    } else if self.active_backend == ActiveBackend::YouTube
                        && self.yt_snap.active_mix_continuation.is_some()
                    {
                        self.youtube.load_more_mix_tracks();
                    }
                    return;
                }
            }
        };
        if self.active_backend == ActiveBackend::YouTube
            && next + 2 >= self.queue.len()
            && self.yt_snap.active_mix_continuation.is_some()
        {
            self.youtube.load_more_mix_tracks();
        }
        self.play_track_at(next, true);
    }

    fn advance_prev(&mut self) {
        if self.current_elapsed_secs() > 3.0 {
            match self.active_backend {
                ActiveBackend::Local => self.audio.seek(0.0),
                ActiveBackend::Spotify => self.spotify.seek_secs(0.0),
                ActiveBackend::YouTube => self.youtube.seek_secs(0.0),
            }
            return;
        }
        if self.queue.is_empty() {
            if self.active_backend == ActiveBackend::Spotify {
                self.spotify.prev_connect();
            }
            return;
        }
        let prev = match self.current_idx {
            Some(i) if i > 0 => i - 1,
            Some(_) => self.queue.len() - 1,
            None => 0,
        };
        self.play_track_at(prev, true);
    }

    fn handle_classic_action(&mut self, hit: ClassicHit) -> Task<Message> {
        match hit {
            ClassicHit::DragWindow => self.update(Message::DragWindow),
            ClassicHit::MinimizeWindow => self.update(Message::MinimizeWindow),
            ClassicHit::CloseWindow => self.update(Message::CloseWindow),
            ClassicHit::Prev => {
                self.advance_prev();
                Task::none()
            }
            ClassicHit::Play => {
                if self.current_play_state() != PlayState::Playing {
                    self.update(Message::PlayPause)
                } else {
                    Task::none()
                }
            }
            ClassicHit::Pause => {
                if matches!(
                    self.current_play_state(),
                    PlayState::Playing | PlayState::Paused
                ) {
                    self.update(Message::PlayPause)
                } else {
                    Task::none()
                }
            }
            ClassicHit::Stop => self.update(Message::Stop),
            ClassicHit::Next => {
                self.advance_next();
                Task::none()
            }
            ClassicHit::Eject => self.update(Message::ToggleClassicMenu),
            ClassicHit::Shuffle => self.update(Message::ToggleShuffle),
            ClassicHit::Repeat => self.update(Message::ToggleRepeat),
            ClassicHit::ToggleEq => self.update(Message::ToggleShowEq),
            ClassicHit::TogglePl => self.update(Message::ToggleShowPl),
            ClassicHit::ToggleVis => self.update(Message::ToggleVisMode),
            ClassicHit::ToggleTimeMode => self.update(Message::ToggleTimeMode),
            ClassicHit::ClutterDoubleSize => self.update(Message::ToggleDoubleSize),
            ClassicHit::MainMenu => self.update(Message::ToggleClassicMenu),
            ClassicHit::ToggleShade => self.update(Message::ToggleShade),
            ClassicHit::Seek(frac) => {
                let target = frac as f64 * self.current_duration_secs();
                self.update(Message::Seek(target))
            }
            ClassicHit::Volume(v) => self.update(Message::SetVolume(v)),
            ClassicHit::Balance(b) => self.update(Message::SetBalance(b)),
            ClassicHit::EqToggleOn => self.update(Message::ToggleEqEnabled),
            ClassicHit::EqToggleAuto => self.update(Message::ToggleNormalize),
            ClassicHit::EqPresets => self.update(Message::CycleEqPreset),
            ClassicHit::EqPreamp(db) => self.update(Message::SetPreamp(db)),
            ClassicHit::EqBand(band, db) => self.update(Message::SetEqBand(band, db)),
            ClassicHit::PlaylistRow(idx) => {
                if self.queue.is_empty() {
                    // Stay in Classic Winamp skin mode - open overlays in place instead of forcing Modernized.
                    match idx {
                        0 => self.update(Message::QuickStartSpotify),
                        1 => self.update(Message::SetClassicOverlay(ClassicOverlay::YouTube)),
                        2 => self.update(Message::SetClassicOverlay(ClassicOverlay::Opts)),
                        _ => Task::none(),
                    }
                } else {
                    self.update(Message::SelectTrack(idx))
                }
            }
            ClassicHit::PlaylistScroll(delta) => self.update(Message::ClassicPlaylistScroll(delta)),
        }
    }

    fn update(&mut self, msg: Message) -> Task<Message> {
        match msg {
            Message::Noop => {}
            Message::WindowRawId(raw_id) => {
                #[cfg(target_os = "windows")]
                {
                    let _ = self.media_controls.attach_hwnd(raw_id as isize);
                }
                #[cfg(not(target_os = "windows"))]
                {
                    let _ = raw_id;
                }
                mac_menu::install(self.mac_menu_state());
                self.sync_os_media_controls();
            }
            Message::MacMenu(cmd) => match cmd {
                MacMenuCommand::SetModeClassic => return self.update(Message::SetMode(UiMode::Classic)),
                MacMenuCommand::SetModeModernized => {
                    return self.update(Message::SetMode(UiMode::Modernized));
                }
                MacMenuCommand::ToggleMode => return self.update(Message::ToggleMode),
                MacMenuCommand::SetScalePercent(pct) => {
                    return self.update(Message::SetScalePercent(pct));
                }
                MacMenuCommand::ZoomIn => return self.update(Message::AdjustScalePercent(10)),
                MacMenuCommand::ZoomOut => return self.update(Message::AdjustScalePercent(-10)),
                MacMenuCommand::ResetScale => {
                    return self.update(Message::SetScalePercent(DEFAULT_SCALE_PERCENT));
                }
                MacMenuCommand::ToggleDoubleSize => return self.update(Message::ToggleDoubleSize),
                MacMenuCommand::SetFilterCrisp => return self.update(Message::SetSmoothFilter(false)),
                MacMenuCommand::SetFilterSmooth => return self.update(Message::SetSmoothFilter(true)),
                MacMenuCommand::ToggleEq => return self.update(Message::ToggleShowEq),
                MacMenuCommand::TogglePl => return self.update(Message::ToggleShowPl),
                MacMenuCommand::ToggleShade => return self.update(Message::ToggleShade),
                MacMenuCommand::OpenOptions => return self.update(Message::OpenOptions),
                MacMenuCommand::PlayPause => return self.update(Message::PlayPause),
                MacMenuCommand::Stop => return self.update(Message::Stop),
                MacMenuCommand::PrevTrack => return self.update(Message::PrevTrack),
                MacMenuCommand::NextTrack => return self.update(Message::NextTrack),
                MacMenuCommand::ToggleShuffle => return self.update(Message::ToggleShuffle),
                MacMenuCommand::ToggleRepeat => return self.update(Message::ToggleRepeat),
            },
            Message::SyncProviders => {
                let prev_overlay = self.classic_overlay;
                let prev_tab = self.drawer_tab;
                let prev_shade = self.shade_mode;
                let visual_changed = self.pull_provider_snapshots();
                self.sync_os_media_controls();
                if self.shade_mode != prev_shade {
                    self.sync_mac_menu();
                }
                if self.ui_mode == UiMode::Classic && visual_changed {
                    self.rebuild_classic_static_frame();
                }
                if self.classic_overlay != prev_overlay
                    || self.drawer_tab != prev_tab
                    || self.shade_mode != prev_shade
                {
                    return self.sync_window_size();
                }
            }
            Message::DragWindow => return window::latest().and_then(window::drag),
            Message::MinimizeWindow => {
                return window::latest().and_then(|id| window::minimize(id, true));
            }
            Message::CloseWindow => {
                if self.settings_dirty {
                    self.persist_settings_now();
                }
                self.spotify.shutdown();
                return window::latest().and_then(window::close);
            }
            Message::Tick => {
                let prev_overlay = self.classic_overlay;
                let prev_tab = self.drawer_tab;
                let prev_shade = self.shade_mode;
                let visual_changed = self.pull_provider_snapshots();

                // Poll OS Media Keys (Windows SMTC, macOS Now Playing, Linux MPRIS2)
                let os_cmds = self.media_controls.poll_events();
                for cmd in os_cmds {
                    match cmd {
                        MediaCommand::Play => {
                            if self.current_play_state() != PlayState::Playing {
                                let _ = self.update(Message::PlayPause);
                            }
                        }
                        MediaCommand::Pause => {
                            if self.current_play_state() == PlayState::Playing {
                                let _ = self.update(Message::PlayPause);
                            }
                        }
                        MediaCommand::Toggle => {
                            let _ = self.update(Message::PlayPause);
                        }
                        MediaCommand::Next => self.advance_next(),
                        MediaCommand::Previous => self.advance_prev(),
                        MediaCommand::Stop => {
                            let _ = self.update(Message::Stop);
                        }
                        MediaCommand::SeekForward(d) => {
                            let step = d.map(|x| x.as_secs_f64()).unwrap_or(5.0);
                            let t = self.current_elapsed_secs() + step;
                            let _ = self.update(Message::Seek(t));
                        }
                        MediaCommand::SeekBackward(d) => {
                            let step = d.map(|x| x.as_secs_f64()).unwrap_or(5.0);
                            let t = (self.current_elapsed_secs() - step).max(0.0);
                            let _ = self.update(Message::Seek(t));
                        }
                        MediaCommand::SetPosition(d) => {
                            let _ = self.update(Message::Seek(d.as_secs_f64()));
                        }
                        MediaCommand::Quit => return self.update(Message::CloseWindow),
                        MediaCommand::Raise => {}
                    }
                }

                if self.current_play_state() == PlayState::Playing {
                    self.marquee_tick = self.marquee_tick.wrapping_add(1);
                }

                self.sync_os_media_controls();

                if self.settings_dirty
                    && self.last_settings_save.elapsed() >= Duration::from_millis(450)
                {
                    self.persist_settings_now();
                }

                if self.ui_mode == UiMode::Classic {
                    let cur_sec = self.current_elapsed_secs() as u32;
                    let cur_marquee = self.marquee_tick / 3;
                    let marquee_scrolls = self.classic_state_cache.track_marquee.chars().count() > 30;
                    if visual_changed
                        || cur_sec != self.last_classic_clock_sec
                        || (marquee_scrolls && cur_marquee != self.last_classic_marquee_step)
                    {
                        self.rebuild_classic_static_frame();
                    }
                }
                if self.shade_mode != prev_shade {
                    self.sync_mac_menu();
                }
                if self.classic_overlay != prev_overlay
                    || self.drawer_tab != prev_tab
                    || self.shade_mode != prev_shade
                {
                    return self.sync_window_size();
                }
            }
            Message::ToggleMode => {
                let target = match self.ui_mode {
                    UiMode::Modernized => UiMode::Classic,
                    UiMode::Classic => UiMode::Modernized,
                };
                return self.update(Message::SetMode(target));
            }
            Message::SetMode(mode) => {
                if self.ui_mode == mode {
                    return Task::none();
                }
                self.ui_mode = mode;
                self.classic_overlay = ClassicOverlay::None;
                self.classic_pressed = None;
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
                self.persist_settings_now();
                self.sync_mac_menu();
                return self.sync_window_size();
            }
            Message::OpenOptions => {
                self.shade_mode = false;
                match self.ui_mode {
                    UiMode::Classic => {
                        self.classic_overlay = if self.classic_overlay == ClassicOverlay::Opts {
                            ClassicOverlay::None
                        } else {
                            ClassicOverlay::Opts
                        };
                        self.classic_pressed = None;
                        self.rebuild_classic_static_frame();
                    }
                    UiMode::Modernized => {
                        self.drawer_tab = if self.drawer_tab == DrawerTab::Opts {
                            DrawerTab::Deck
                        } else {
                            DrawerTab::Opts
                        };
                    }
                }
                self.sync_mac_menu();
                return self.sync_window_size();
            }
            Message::ToggleShade => {
                self.shade_mode = !self.shade_mode;
                self.classic_overlay = ClassicOverlay::None;
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
                self.sync_mac_menu();
                return self.sync_window_size();
            }
            Message::SelectQuality(q) => {
                self.quality = q;
                self.spotify.set_quality(q);
                self.youtube.set_quality(q);
                self.status_line = format!("Playback quality set to {}", q.label());
                self.persist_settings_now();
            }
            Message::CycleQuality => {
                let idx = QualityTier::ALL
                    .iter()
                    .position(|&t| t == self.quality)
                    .unwrap_or(0);
                let next = QualityTier::ALL[(idx + 1) % QualityTier::ALL.len()];
                return self.update(Message::SelectQuality(next));
            }
            Message::QuickStartSpotify => {
                // Keep the user in their current mode (Classic Winamp stays Classic Winamp!)
                self.shade_mode = false;
                self.classic_pressed = None;
                if matches!(
                    self.sp_snap.auth,
                    SpotifyAuthState::SignedOut | SpotifyAuthState::Error(_)
                ) {
                    self.spotify.sign_in_oauth();
                    self.sp_snap = self.spotify.snapshot();
                    self.status_line = "Opening browser for Spotify OAuth sign-in...".to_string();
                }
                match self.ui_mode {
                    UiMode::Classic => {
                        self.classic_overlay = ClassicOverlay::Spotify;
                        self.rebuild_classic_static_frame();
                        return self.sync_window_size();
                    }
                    UiMode::Modernized => {
                        self.drawer_tab = DrawerTab::Spotify;
                        return self.sync_window_size();
                    }
                }
            }
            Message::DefaultBaseSkinReady(res) => {
                if let Ok(path) = res {
                    if let Ok(skin) = WszSkin::from_path(&path) {
                        let skin = Arc::new(skin);
                        let idx = if let Some(pos) =
                            self.skins.iter().position(|s| s.path.as_ref() == Some(&path))
                        {
                            self.skins[pos].skin = skin;
                            pos
                        } else {
                            self.skins.push(LoadedSkin {
                                skin,
                                path: Some(path),
                            });
                            self.skins.len() - 1
                        };
                        if !self.user_overrode_skin && !self.prefer_builtin_skin {
                            self.active_skin_idx = idx;
                            self.rebuild_classic_static_frame();
                            if self.ui_mode == UiMode::Classic {
                                return self.sync_window_size();
                            }
                        }
                    }
                }
            }
            Message::SelectDrawerTab(tab) => {
                self.shade_mode = false;
                self.drawer_tab = tab;
                if tab == DrawerTab::YouTube {
                    self.ensure_youtube_loaded();
                }
                return self.sync_window_size();
            }
            Message::ToggleVisMode => {
                self.vis_mode = match self.vis_mode {
                    ClassicVisMode::Spectrum => ClassicVisMode::Oscilloscope,
                    ClassicVisMode::Oscilloscope => ClassicVisMode::Spectrum,
                };
                if self.ui_mode == UiMode::Classic {
                    self.classic_state_cache.vis_mode = self.vis_mode;
                }
            }
            Message::ToggleSmoothFilter => {
                let next = !self.smooth_filter;
                return self.update(Message::SetSmoothFilter(next));
            }
            Message::SetSmoothFilter(smooth) => {
                self.smooth_filter = smooth;
                self.status_line = if self.smooth_filter {
                    format!("Texture filter: Smooth Linear ({}%)", self.scale_percent)
                } else {
                    format!("Texture filter: Crisp Nearest ({}%)", self.scale_percent)
                };
                self.persist_settings_now();
                self.sync_mac_menu();
            }
            Message::SetScalePercent(pct) => {
                let clamped = pct.clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT);
                if self.scale_percent == clamped {
                    return Task::none();
                }
                self.scale_percent = clamped;
                self.status_line = format!("Scale: {}%", self.scale_percent);
                self.mark_settings_dirty();
                self.sync_mac_menu();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
                return self.sync_window_size();
            }
            Message::AdjustScalePercent(delta) => {
                let next = (self.scale_percent as i32 + delta as i32)
                    .clamp(MIN_SCALE_PERCENT as i32, MAX_SCALE_PERCENT as i32)
                    as u16;
                return self.update(Message::SetScalePercent(next));
            }
            Message::ToggleDoubleSize => {
                let next = if self.scale_percent == 200 { 100 } else { 200 };
                return self.update(Message::SetScalePercent(next));
            }
            Message::ToggleTimeMode => {
                self.time_remaining = !self.time_remaining;
                self.persist_settings_now();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::SetClassicOverlay(ov) => {
                self.classic_overlay = ov;
                self.classic_pressed = None;
                if ov == ClassicOverlay::YouTube {
                    self.ensure_youtube_loaded();
                }
                if self.ui_mode == UiMode::Classic {
                    return self.sync_window_size();
                }
            }
            Message::ToggleClassicMenu => {
                self.classic_overlay = if self.classic_overlay == ClassicOverlay::None {
                    ClassicOverlay::Menu
                } else {
                    ClassicOverlay::None
                };
                self.classic_pressed = None;
                if self.ui_mode == UiMode::Classic {
                    return self.sync_window_size();
                }
            }
            Message::CloseClassicOverlay => {
                if self.classic_overlay != ClassicOverlay::None {
                    self.classic_overlay = ClassicOverlay::None;
                    if self.settings_dirty {
                        self.persist_settings_now();
                    }
                    if self.ui_mode == UiMode::Classic {
                        return self.sync_window_size();
                    }
                }
            }
            Message::PlayPause => match self.active_backend {
                ActiveBackend::Local => match self.local_snap.state {
                    PlayState::Playing => {
                        self.audio.pause();
                        self.local_snap.state = PlayState::Paused;
                        self.rebuild_classic_static_frame();
                    }
                    PlayState::Paused => {
                        self.audio.play();
                        self.local_snap.state = PlayState::Playing;
                        self.rebuild_classic_static_frame();
                    }
                    PlayState::Stopped => {
                        if let Some(i) = self.current_idx {
                            self.play_track_at(i, true);
                        } else if !self.queue.is_empty() {
                            self.play_track_at(0, true);
                        }
                    }
                },
                ActiveBackend::Spotify => match self.sp_snap.play_state {
                    PlayState::Playing => {
                        self.spotify.pause();
                        self.sp_snap.play_state = PlayState::Paused;
                        self.rebuild_classic_static_frame();
                    }
                    PlayState::Paused => {
                        self.spotify.play();
                        self.sp_snap.play_state = PlayState::Playing;
                        self.rebuild_classic_static_frame();
                    }
                    PlayState::Stopped => {
                        if let Some(i) = self.current_idx {
                            self.play_track_at(i, true);
                        } else if !self.queue.is_empty() {
                            self.play_track_at(0, true);
                        }
                    }
                },
                ActiveBackend::YouTube => match self.yt_snap.play_state {
                    PlayState::Playing => {
                        self.youtube.pause();
                        self.yt_snap.play_state = PlayState::Paused;
                        self.rebuild_classic_static_frame();
                    }
                    PlayState::Paused => {
                        self.youtube.play();
                        self.yt_snap.play_state = PlayState::Playing;
                        self.rebuild_classic_static_frame();
                    }
                    PlayState::Stopped => {
                        if let Some(i) = self.current_idx {
                            self.play_track_at(i, true);
                        } else if !self.queue.is_empty() {
                            self.play_track_at(0, true);
                        }
                    }
                },
            },
            Message::Stop => {
                self.audio.stop();
                self.spotify.stop();
                self.youtube.stop();
                self.local_snap.state = PlayState::Stopped;
                self.local_snap.position_secs = 0.0;
                self.sp_snap.play_state = PlayState::Stopped;
                self.sp_snap.position_secs = 0.0;
                self.yt_snap.play_state = PlayState::Stopped;
                self.yt_snap.position_secs = 0.0;
                self.sync_os_media_controls();
                self.rebuild_classic_static_frame();
            }
            Message::PrevTrack => self.advance_prev(),
            Message::NextTrack => self.advance_next(),
            Message::SelectTrack(idx) => self.play_track_at(idx, true),
            Message::Seek(secs) => {
                let clamped = secs.clamp(0.0, self.current_duration_secs().max(0.0));
                match self.active_backend {
                    ActiveBackend::Local => {
                        self.audio.seek(clamped);
                        self.local_snap.position_secs = clamped;
                    }
                    ActiveBackend::Spotify => {
                        self.spotify.seek_secs(clamped);
                        self.sp_snap.position_secs = clamped;
                    }
                    ActiveBackend::YouTube => {
                        self.youtube.seek_secs(clamped);
                        self.yt_snap.position_secs = clamped;
                    }
                }
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::SetVolume(v) => {
                self.volume = v.clamp(0.0, 1.0);
                self.audio.set_volume(self.volume);
                self.spotify.set_volume(self.volume);
                self.mark_settings_dirty();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::SetBalance(b) => {
                self.balance = b.clamp(-1.0, 1.0);
                self.audio.set_balance(self.balance);
                self.mark_settings_dirty();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::ToggleNormalize => {
                self.normalize = !self.normalize;
                self.audio.set_normalize(self.normalize);
                self.spotify.set_normalize(self.normalize);
                self.status_line = if self.normalize {
                    "Loudness normalization: ON".to_string()
                } else {
                    "Loudness normalization: OFF".to_string()
                };
                self.persist_settings_now();
            }
            Message::ToggleAutoplay => {
                self.autoplay = !self.autoplay;
                self.spotify.set_autoplay(self.autoplay);
                self.status_line = if self.autoplay {
                    "Spotify Autoplay: ON".to_string()
                } else {
                    "Spotify Autoplay: OFF".to_string()
                };
                self.persist_settings_now();
            }
            Message::ToggleShuffle => {
                self.shuffle = !self.shuffle;
                self.spotify.set_shuffle(self.shuffle);
                self.persist_settings_now();
                self.sync_mac_menu();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::ToggleRepeat => {
                self.repeat = !self.repeat;
                self.spotify.set_repeat(self.repeat, false);
                self.persist_settings_now();
                self.sync_mac_menu();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::ToggleEqEnabled => {
                self.eq.enabled = !self.eq.enabled;
                self.audio.set_eq(self.eq);
                self.persist_settings_now();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::SetPreamp(db) => {
                self.eq.preamp_db = db.clamp(-12.0, 12.0);
                self.audio.set_eq(self.eq);
                self.mark_settings_dirty();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::SetEqBand(band, db) => {
                if band < 10 {
                    self.eq.bands_db[band] = db.clamp(-12.0, 12.0);
                    self.audio.set_eq(self.eq);
                    self.mark_settings_dirty();
                    if self.ui_mode == UiMode::Classic {
                        self.rebuild_classic_static_frame();
                    }
                }
            }
            Message::ApplyEqPreset(idx) => {
                if let Some((name, bands)) = EQ_PRESETS.get(idx) {
                    self.eq_preset_idx = idx;
                    self.eq.bands_db = *bands;
                    self.eq.enabled = true;
                    self.audio.set_eq(self.eq);
                    self.status_line = format!("EQ preset: {name}");
                    self.persist_settings_now();
                    if self.ui_mode == UiMode::Classic {
                        self.rebuild_classic_static_frame();
                    }
                }
            }
            Message::CycleEqPreset => {
                let next = (self.eq_preset_idx + 1) % EQ_PRESETS.len();
                return self.update(Message::ApplyEqPreset(next));
            }
            Message::OpenAudioFiles => {
                self.classic_overlay = ClassicOverlay::None;
                if let Some(files) = rfd::FileDialog::new()
                    .set_title("Add Audio Files to Queue")
                    .add_filter(
                        "Audio Files",
                        &["flac", "mp3", "ogg", "wav", "m4a", "aac", "alac", "aiff"],
                    )
                    .pick_files()
                {
                    let was_empty = self.queue.is_empty();
                    let start_idx = self.queue.len();
                    let mut added = 0usize;
                    for p in files {
                        if is_supported_audio_path(&p) {
                            self.queue.push(track_from_local_path(p));
                            added += 1;
                        }
                    }
                    if added > 0 {
                        self.status_line = format!("Added {added} track(s) to queue");
                        if was_empty {
                            self.play_track_at(start_idx, true);
                        } else if self.ui_mode == UiMode::Classic {
                            self.rebuild_classic_static_frame();
                        }
                    }
                }
                if self.ui_mode == UiMode::Classic {
                    return self.sync_window_size();
                }
            }
            Message::OpenAudioFolder => {
                self.classic_overlay = ClassicOverlay::None;
                if let Some(folder) = rfd::FileDialog::new()
                    .set_title("Add Local Music Folder")
                    .pick_folder()
                {
                    let found = scan_local_folder(&folder, 4);
                    let count = found.len();
                    let was_empty = self.queue.is_empty();
                    let start_idx = self.queue.len();
                    self.queue.extend(found);
                    if count > 0 {
                        self.status_line = format!("Loaded {count} local track(s)");
                        if was_empty {
                            self.play_track_at(start_idx, true);
                        } else if self.ui_mode == UiMode::Classic {
                            self.rebuild_classic_static_frame();
                        }
                    } else {
                        self.status_line = "No supported audio files found in folder.".to_string();
                    }
                }
                if self.ui_mode == UiMode::Classic {
                    return self.sync_window_size();
                }
            }
            Message::ClearQueue => {
                self.audio.stop();
                self.spotify.stop();
                self.youtube.stop();
                self.queue.clear();
                self.current_idx = None;
                self.classic_playlist_scroll = 0;
                self.local_snap.state = PlayState::Stopped;
                self.sp_snap.play_state = PlayState::Stopped;
                self.yt_snap.play_state = PlayState::Stopped;
                self.status_line = "Queue cleared.".to_string();
                self.sync_os_media_controls();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::OpenWszSkinDialog => {
                self.classic_overlay = ClassicOverlay::None;
                if let Some(file) = rfd::FileDialog::new()
                    .set_title("Load Winamp Classic Skin (.wsz)")
                    .add_filter("Winamp Classic Skin", &["wsz", "zip"])
                    .pick_file()
                {
                    self.load_wsz_path(file, true);
                    return self.sync_window_size();
                }
                if self.ui_mode == UiMode::Classic {
                    return self.sync_window_size();
                }
            }
            Message::SelectLoadedSkin(idx) => {
                if idx < self.skins.len() {
                    self.active_skin_idx = idx;
                    self.prefer_builtin_skin = idx == 0;
                    self.user_overrode_skin = true;
                    self.status_line = format!("Active skin: {}", self.active_skin().name);
                    self.ui_mode = UiMode::Classic;
                    self.classic_overlay = ClassicOverlay::None;
                    self.rebuild_classic_static_frame();
                    self.persist_settings_now();
                    self.sync_mac_menu();
                    return self.sync_window_size();
                }
            }
            Message::SelectSkinsView(view) => {
                self.skins_view = view;
            }
            Message::ToggleShowEq => {
                self.show_eq = !self.show_eq;
                if self.ui_mode == UiMode::Modernized {
                    self.drawer_tab = DrawerTab::Deck;
                } else {
                    self.rebuild_classic_static_frame();
                }
                self.persist_settings_now();
                self.sync_mac_menu();
                return self.sync_window_size();
            }
            Message::ToggleShowPl => {
                self.show_pl = !self.show_pl;
                if self.ui_mode == UiMode::Modernized {
                    self.drawer_tab = DrawerTab::Deck;
                } else {
                    self.rebuild_classic_static_frame();
                }
                self.persist_settings_now();
                self.sync_mac_menu();
                return self.sync_window_size();
            }
            Message::ClassicPress(hit) => {
                self.classic_pressed = hit;
                if hit.is_none() && self.settings_dirty {
                    self.persist_settings_now();
                }
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::ClassicDrag(hit) => {
                self.classic_pressed = Some(hit);
                return self.handle_classic_action(hit);
            }
            Message::ClassicRelease(hit) => {
                self.classic_pressed = None;
                if let Some(h) = hit {
                    let task = self.handle_classic_action(h);
                    if self.ui_mode == UiMode::Classic {
                        self.rebuild_classic_static_frame();
                    }
                    return task;
                }
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::ClassicPlaylistScroll(delta) => {
                let max_scroll = self.queue.len().saturating_sub(8);
                if delta < 0 {
                    self.classic_playlist_scroll =
                        self.classic_playlist_scroll.saturating_sub((-delta) as usize);
                } else {
                    self.classic_playlist_scroll =
                        (self.classic_playlist_scroll + delta as usize).min(max_scroll);
                }
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            // Skin Museum (Archive.org)
            Message::MuseumQueryInput(q) => {
                self.museum_query = q;
            }
            Message::MuseumSearchSubmit => {
                self.skins_view = SkinsPanelView::Museum;
                self.museum_loading = true;
                self.museum_error = None;
                let q = self.museum_query.clone();
                self.status_line = "Searching Archive.org Winamp Skin Museum...".to_string();
                return Task::perform(skin_museum::search_museum(q), Message::MuseumSearchDone);
            }
            Message::MuseumLoadPopular => {
                self.skins_view = SkinsPanelView::Museum;
                self.museum_loading = true;
                self.museum_error = None;
                self.museum_query.clear();
                self.status_line = "Loading popular skins from Archive.org...".to_string();
                return Task::perform(
                    skin_museum::search_museum(String::new()),
                    Message::MuseumSearchDone,
                );
            }
            Message::MuseumSearchDone(res) => {
                self.museum_loading = false;
                match res {
                    Ok(items) => {
                        self.status_line = format!("Found {} skin(s) in Museum", items.len());
                        self.museum_results = items;
                    }
                    Err(e) => {
                        self.museum_error = Some(e.clone());
                        self.status_line = e;
                    }
                }
            }
            Message::MuseumDownloadSkin(idx) => {
                if let Some(entry) = self.museum_results.get(idx).cloned() {
                    self.museum_downloading = Some(entry.identifier.clone());
                    self.museum_error = None;
                    self.status_line = format!("Downloading skin: {}...", entry.title);
                    return Task::perform(
                        skin_museum::download_museum_skin(entry.identifier, entry.title),
                        Message::MuseumDownloadDone,
                    );
                }
            }
            Message::MuseumDownloadDone(res) => {
                self.museum_downloading = None;
                match res {
                    Ok(path) => {
                        self.load_wsz_path(path, true);
                        return self.sync_window_size();
                    }
                    Err(e) => {
                        self.museum_error = Some(e.clone());
                        self.status_line = format!("Skin download failed: {e}");
                    }
                }
            }
            // Spotify actions
            Message::SpotifySignIn => {
                self.spotify.sign_in_oauth();
                self.sp_snap = self.spotify.snapshot();
                self.status_line = "Opening browser for Spotify OAuth sign-in...".to_string();
            }
            Message::SpotifyCancelSignIn => {
                self.spotify.cancel_sign_in();
                self.status_line = "Spotify sign-in cancelled.".to_string();
            }
            Message::SpotifySignOut => {
                self.sp_view = SpotifyPanelView::Playlists;
                self.spotify.sign_out();
                self.status_line = "Signed out of Spotify.".to_string();
            }
            Message::SpotifySelectView(view) => {
                self.sp_view = view;
                if view == SpotifyPanelView::Devices {
                    self.spotify.load_devices();
                } else if view == SpotifyPanelView::Playlists && self.sp_snap.playlists.is_empty() {
                    self.spotify.refresh_playlists();
                }
            }
            Message::SpotifySearchInput(q) => {
                self.sp_search_query = q;
            }
            Message::SpotifySearchSubmit => {
                let q = self.sp_search_query.clone();
                if !q.trim().is_empty() {
                    self.sp_view = SpotifyPanelView::Tracks;
                    self.spotify.search(q);
                }
            }
            Message::SpotifyLoadLiked => {
                self.sp_view = SpotifyPanelView::Tracks;
                self.spotify.load_liked_songs();
            }
            Message::SpotifyLoadRecent => {
                self.sp_view = SpotifyPanelView::Tracks;
                self.spotify.load_recently_played();
            }
            Message::SpotifyRefreshPlaylists => {
                self.sp_view = SpotifyPanelView::Playlists;
                self.spotify.refresh_playlists();
            }
            Message::SpotifyOpenPlaylist(idx) => {
                if let Some(pl) = self.sp_snap.playlists.get(idx) {
                    self.sp_view = SpotifyPanelView::Tracks;
                    self.spotify
                        .load_playlist_tracks(pl.id.clone(), pl.name.clone());
                }
            }
            Message::SpotifyPlayTrackFromList(idx) => {
                let tracks = self.sp_snap.active_tracks.clone();
                if idx < tracks.len() {
                    if self.sp_snap.audio_key_blocked
                        || matches!(
                            self.sp_snap.soloist_status,
                            SoloistStatus::NeedsPairing | SoloistStatus::BuildExpired
                        )
                    {
                        self.sp_view = SpotifyPanelView::Engine;
                        return Task::none();
                    }
                    self.queue = tracks;
                    self.classic_overlay = ClassicOverlay::None;
                    self.play_track_at(idx, true);
                    if self.ui_mode == UiMode::Classic {
                        return self.sync_window_size();
                    }
                }
            }
            Message::SpotifyQueueAllActive => {
                let tracks = self.sp_snap.active_tracks.clone();
                if !tracks.is_empty() {
                    if self.sp_snap.audio_key_blocked
                        || matches!(
                            self.sp_snap.soloist_status,
                            SoloistStatus::NeedsPairing | SoloistStatus::BuildExpired
                        )
                    {
                        self.sp_view = SpotifyPanelView::Engine;
                        return Task::none();
                    }
                    self.queue = tracks;
                    self.classic_overlay = ClassicOverlay::None;
                    self.play_track_at(0, true);
                    if self.ui_mode == UiMode::Classic {
                        return self.sync_window_size();
                    }
                }
            }
            Message::SpotifyStartRadio => {
                let seed = self
                    .sp_snap
                    .now_playing
                    .as_ref()
                    .map(|n| (n.uri.clone(), n.title.clone()))
                    .or_else(|| {
                        self.current_idx
                            .and_then(|i| self.queue.get(i))
                            .and_then(|t| match &t.source {
                                TrackSource::RemoteUri {
                                    provider: ProviderId::Spotify,
                                    uri,
                                } => Some((uri.clone(), t.title.clone())),
                                _ => None,
                            })
                    });
                if let Some((uri, title)) = seed {
                    self.sp_view = SpotifyPanelView::Tracks;
                    self.spotify.start_track_radio(uri, title);
                } else {
                    self.status_line = "Play a Spotify track first to start Radio.".to_string();
                }
            }
            Message::SpotifyRefreshDevices => {
                self.spotify.load_devices();
            }
            Message::SpotifyTransferDevice(device_id) => {
                self.spotify.transfer_playback(device_id);
                self.status_line = "Transferring Spotify Connect playback...".to_string();
            }
            Message::SpotifySoloistKeyInput(val) => {
                self.sp_soloist_key_input = val;
            }
            Message::SpotifySoloistSaveAndStart => {
                let key = self.sp_soloist_key_input.trim().to_string();
                if key.is_empty() {
                    self.status_line = "Paste your Spotify Soloist API key first.".to_string();
                } else {
                    self.sp_soloist_key_input.clear();
                    self.spotify.save_soloist_api_key(key);
                    self.status_line = "Saving Soloist API key and starting engine...".to_string();
                }
            }
            Message::SpotifySoloistDownload => {
                self.spotify.download_soloist();
                self.status_line = "Downloading official Spotify Soloist binary...".to_string();
            }
            Message::SpotifySoloistBrowseBinary => {
                let mut dialog = rfd::FileDialog::new()
                    .set_title("Select Official Spotify Soloist Executable");
                #[cfg(target_os = "windows")]
                {
                    dialog = dialog.add_filter("Soloist Executable", &["exe"]);
                }
                if let Some(file) = dialog.pick_file() {
                    self.spotify.set_soloist_binary_path(file);
                    self.status_line = "Saved Spotify Soloist binary path.".to_string();
                }
            }
            Message::SpotifySoloistStart => {
                self.spotify.start_soloist();
                self.status_line = "Starting official Spotify Soloist engine...".to_string();
            }
            Message::SpotifySoloistStop => {
                self.spotify.stop_soloist();
                self.status_line = "Stopped Spotify Soloist engine.".to_string();
            }
            Message::SpotifySoloistClearKey => {
                self.sp_soloist_key_input.clear();
                self.spotify.clear_soloist_api_key();
                self.status_line = "Cleared saved Soloist API key.".to_string();
            }
            Message::SpotifySoloistOpenDocs => {
                self.spotify.open_soloist_docs();
                self.status_line = "Opened Spotify Soloist docs in browser.".to_string();
            }
            // YouTube & YouTube Music actions
            Message::YouTubeSignIn => {
                self.youtube.sign_in_device_oauth();
                self.yt_snap = self.youtube.snapshot();
                self.status_line = "Requesting Google TV device code for YouTube...".to_string();
            }
            Message::YouTubeCancelSignIn => {
                self.youtube.cancel_sign_in();
                self.status_line = "YouTube sign-in cancelled.".to_string();
            }
            Message::YouTubeSignOut => {
                self.youtube.sign_out();
                self.status_line = "Signed out of YouTube (anonymous still works).".to_string();
            }
            Message::YouTubeSelectView(view) => {
                self.yt_view = view;
                match view {
                    YouTubePanelView::Mixes => {
                        if self.yt_snap.home_mixes.is_empty() {
                            self.yt_snap.busy_message =
                                Some("Loading YouTube Home Mixes...".to_string());
                            self.youtube.load_home_mixes();
                        }
                    }
                    YouTubePanelView::Music => {
                        if self.yt_snap.ytm_mixes.is_empty() {
                            self.yt_snap.busy_message =
                                Some("Loading YouTube Music Home...".to_string());
                            self.youtube.load_ytm_home();
                        }
                    }
                    YouTubePanelView::Library => {
                        self.yt_snap.busy_message =
                            Some("Loading YouTube Playlists...".to_string());
                        self.youtube.refresh_playlists();
                    }
                    YouTubePanelView::Tracks => {}
                }
            }
            Message::YouTubeQueryInput(q) => {
                self.yt_query = q;
            }
            Message::YouTubeSearchOrUrlSubmit => {
                let q = self.yt_query.trim().to_string();
                if q.is_empty() {
                    return Task::none();
                }
                let looks_like_url = q.contains("youtube.com")
                    || q.contains("youtu.be")
                    || q.starts_with("http://")
                    || q.starts_with("https://")
                    || q.starts_with("RD");
                self.yt_view = YouTubePanelView::Tracks;
                if looks_like_url {
                    self.audio.stop();
                    self.spotify.pause();
                    self.active_backend = ActiveBackend::YouTube;
                    self.yt_snap.busy_message = Some("Resolving YouTube URL...".to_string());
                    self.youtube.play_url(q);
                } else if self.yt_view == YouTubePanelView::Music {
                    self.yt_snap.busy_message = Some("Searching YouTube Music...".to_string());
                    self.youtube.search_ytm(q);
                } else {
                    self.yt_snap.busy_message = Some("Searching YouTube...".to_string());
                    self.youtube.search_youtube(q);
                }
            }
            Message::YouTubePlayUrlSubmit => {
                let q = self.yt_query.trim().to_string();
                if !q.is_empty() {
                    self.audio.stop();
                    self.spotify.pause();
                    self.active_backend = ActiveBackend::YouTube;
                    self.yt_view = YouTubePanelView::Tracks;
                    self.yt_snap.busy_message = Some("Resolving YouTube URL...".to_string());
                    self.youtube.play_url(q);
                }
            }
            Message::YouTubeRefreshHomeMixes => {
                self.yt_home_requested = true;
                self.yt_view = YouTubePanelView::Mixes;
                self.yt_snap.busy_message = Some("Loading YouTube Home Mixes...".to_string());
                self.youtube.load_home_mixes();
            }
            Message::YouTubeLoadYtmHome => {
                self.yt_view = YouTubePanelView::Music;
                self.yt_snap.busy_message = Some("Loading YouTube Music Home...".to_string());
                self.youtube.load_ytm_home();
            }
            Message::YouTubeLoadLikedVideos => {
                self.yt_view = YouTubePanelView::Tracks;
                self.yt_snap.busy_message = Some("Loading Liked Videos...".to_string());
                self.youtube.load_liked_videos();
            }
            Message::YouTubeRefreshPlaylists => {
                self.yt_snap.busy_message = Some("Loading YouTube Playlists...".to_string());
                self.youtube.refresh_playlists();
            }
            Message::YouTubeOpenMix(idx) => {
                let list = match self.yt_view {
                    YouTubePanelView::Music => &self.yt_snap.ytm_mixes,
                    YouTubePanelView::Library => &self.yt_snap.playlists,
                    _ => &self.yt_snap.home_mixes,
                };
                if let Some(m) = list.get(idx).cloned() {
                    self.yt_view = YouTubePanelView::Tracks;
                    self.yt_snap.busy_message = Some(format!("Loading {}...", m.title));
                    if m.is_mix {
                        self.youtube.load_mix(m.id, m.seed_video_id, m.title);
                    } else {
                        self.youtube.load_playlist(m.id, m.title);
                    }
                }
            }
            Message::YouTubePlayTrackFromList(idx) => {
                let tracks = self.yt_snap.active_tracks.clone();
                if idx < tracks.len() {
                    self.queue = tracks;
                    self.classic_overlay = ClassicOverlay::None;
                    self.play_track_at(idx, true);
                    if self.ui_mode == UiMode::Classic {
                        return self.sync_window_size();
                    }
                }
            }
            Message::YouTubeQueueAllActive => {
                let tracks = self.yt_snap.active_tracks.clone();
                if !tracks.is_empty() {
                    self.queue = tracks;
                    self.classic_overlay = ClassicOverlay::None;
                    self.play_track_at(0, true);
                    if self.ui_mode == UiMode::Classic {
                        return self.sync_window_size();
                    }
                }
            }
            Message::YouTubeStartVideoMix => {
                let seed = self
                    .yt_snap
                    .now_playing
                    .as_ref()
                    .map(|n| (n.video_id.clone(), n.title.clone()))
                    .or_else(|| {
                        self.yt_snap.active_tracks.first().and_then(|t| match &t.source {
                            TrackSource::RemoteUri {
                                provider: ProviderId::YouTube | ProviderId::YouTubeMusic,
                                uri,
                            } => Some((uri.clone(), t.title.clone())),
                            _ => None,
                        })
                    });
                if let Some((vid, title)) = seed {
                    self.yt_view = YouTubePanelView::Tracks;
                    self.yt_snap.busy_message = Some("Starting YouTube Mix...".to_string());
                    self.youtube.start_video_mix(vid, title);
                } else {
                    self.status_line = "Play or search a YouTube track first.".to_string();
                }
            }
            Message::YouTubeLoadMoreMix => {
                self.yt_snap.busy_message = Some("Loading more Mix tracks...".to_string());
                self.youtube.load_more_mix_tracks();
            }
            Message::AppEvent(ev, status) => match ev {
                Event::Window(window::Event::Focused) => {
                    self.window_active = true;
                    if self.ui_mode == UiMode::Classic {
                        self.rebuild_classic_static_frame();
                    }
                }
                Event::Window(window::Event::Unfocused) => {
                    self.window_active = false;
                    self.classic_pressed = None;
                    if self.ui_mode == UiMode::Classic {
                        self.rebuild_classic_static_frame();
                    }
                }
                Event::Window(window::Event::FileDropped(path)) => {
                    if is_wsz_path(&path) {
                        self.load_wsz_path(path, true);
                        return self.sync_window_size();
                    } else if is_supported_audio_path(&path) {
                        let idx = self.queue.len();
                        self.queue.push(track_from_local_path(path));
                        self.play_track_at(idx, true);
                    } else if path.is_dir() {
                        let found = scan_local_folder(&path, 4);
                        if !found.is_empty() {
                            let start = self.queue.len();
                            self.queue.extend(found);
                            if self.current_idx.is_none() {
                                self.play_track_at(start, true);
                            } else if self.ui_mode == UiMode::Classic {
                                self.rebuild_classic_static_frame();
                            }
                        }
                    }
                }
                Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                    let cmd = modifiers.control() || modifiers.command();
                    if cmd && modifiers.shift() {
                        if let Key::Character(ref c) = key {
                            if c.eq_ignore_ascii_case("c") {
                                return self.update(Message::ToggleMode);
                            }
                            if c == "+" || c == "=" {
                                return self.update(Message::AdjustScalePercent(5));
                            }
                            if c == "_" || c == "-" {
                                return self.update(Message::AdjustScalePercent(-5));
                            }
                        }
                    }
                    if cmd && !modifiers.shift() && !modifiers.alt() {
                        if let Key::Character(ref c) = key {
                            if c.eq_ignore_ascii_case("d") {
                                return self.update(Message::ToggleDoubleSize);
                            }
                            if c == "=" || c == "+" {
                                return self.update(Message::AdjustScalePercent(10));
                            }
                            if c == "-" {
                                return self.update(Message::AdjustScalePercent(-10));
                            }
                            if c == "0" {
                                return self.update(Message::SetScalePercent(DEFAULT_SCALE_PERCENT));
                            }
                            if c == "," {
                                return self.update(Message::OpenOptions);
                            }
                        }
                    }
                    if matches!(key, Key::Named(Named::Escape))
                        && self.classic_overlay != ClassicOverlay::None
                    {
                        return self.update(Message::CloseClassicOverlay);
                    }
                    if status == iced::event::Status::Ignored && !cmd && !modifiers.alt() {
                        match key {
                            Key::Named(Named::Space) => return self.update(Message::PlayPause),
                            Key::Named(Named::ArrowLeft) => {
                                let t = (self.current_elapsed_secs() - 5.0).max(0.0);
                                return self.update(Message::Seek(t));
                            }
                            Key::Named(Named::ArrowRight) => {
                                let t = self.current_elapsed_secs() + 5.0;
                                return self.update(Message::Seek(t));
                            }
                            Key::Named(Named::ArrowUp) => {
                                return self.update(Message::SetVolume(self.volume + 0.05));
                            }
                            Key::Named(Named::ArrowDown) => {
                                return self.update(Message::SetVolume(self.volume - 0.05));
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            },
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        let events = iced::event::listen_with(|event, status, _id| match &event {
            Event::Window(
                window::Event::Focused
                | window::Event::Unfocused
                | window::Event::FileDropped(_),
            ) => Some(Message::AppEvent(event, status)),
            Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                let cmd = modifiers.control() || modifiers.command();
                let always_active = (cmd && modifiers.shift())
                    || (cmd && !modifiers.shift() && !modifiers.alt())
                    || matches!(key, Key::Named(Named::Escape));
                if always_active || status == iced::event::Status::Ignored {
                    Some(Message::AppEvent(event, status))
                } else {
                    None
                }
            }
            _ => None,
        });

        let reactive = Subscription::run(reactive_event_stream);
        let playing = self.current_play_state() == PlayState::Playing;
        let media_keys_watch = self.media_controls.is_active()
            && (!self.queue.is_empty()
                || self.yt_snap.now_playing.is_some()
                || self.sp_snap.now_playing.is_some());

        if playing {
            let ticks = iced::time::every(Duration::from_millis(33)).map(|_| Message::Tick);
            Subscription::batch([events, reactive, ticks])
        } else if self.settings_dirty {
            let ticks = iced::time::every(Duration::from_millis(180)).map(|_| Message::Tick);
            Subscription::batch([events, reactive, ticks])
        } else if media_keys_watch {
            let ticks = iced::time::every(Duration::from_millis(500)).map(|_| Message::Tick);
            Subscription::batch([events, reactive, ticks])
        } else {
            Subscription::batch([events, reactive])
        }
    }

    fn view(&self) -> Element<'_, Message> {
        match self.ui_mode {
            UiMode::Modernized => container(self.view_modernized())
                .width(Length::Fill)
                .height(Length::Fill)
                .style(chassis_style)
                .into(),
            UiMode::Classic => container(self.view_classic())
                .width(Length::Fill)
                .height(Length::Fill)
                .style(transparent_style)
                .into(),
        }
    }

    // ---------- Modernized Winamp (Exact 275px Winamp Stacked Geometry) ----------

    fn view_modernized(&self) -> Element<'_, Message> {
        let (track_title, _track_sub, _) = self.current_display_meta();
        let (codec, bitrate, khz, channels) = self.current_telemetry();
        let (bars, peaks, osc) = self.current_vis();
        let elapsed = self.current_elapsed_secs();
        let duration = self.current_duration_secs();
        let playing = self.current_play_state() == PlayState::Playing;
        let play_lbl = if playing { "||" } else { ">" };
        let clock_str = if self.time_remaining && duration > 0.0 {
            format!("-{}", fmt_mmss((duration - elapsed).max(0.0) as u32))
        } else {
            fmt_mmss(elapsed as u32)
        };

        if self.shade_mode {
            let drag_info = mouse_area(
                row![
                    text(clock_str).size(9).color(AMBER),
                    text(truncate_ascii(&track_title, 18))
                        .size(9)
                        .color(TEXT_PRIMARY)
                        .width(Length::Fill),
                ]
                .spacing(4)
                .align_y(Alignment::Center)
                .width(Length::Fill),
            )
            .on_press(Message::DragWindow);

            return container(
                row![
                    button(text(play_lbl).size(8))
                        .padding([1, 5])
                        .style(keycap_style(playing))
                        .on_press(Message::PlayPause),
                    drag_info,
                    button(text("WSZ").size(7))
                        .padding([1, 4])
                        .style(keycap_style(false))
                        .on_press(Message::ToggleMode),
                    button(text("^").size(7))
                        .padding([1, 4])
                        .style(keycap_style(true))
                        .on_press(Message::ToggleShade),
                    button(text("X").size(7))
                        .padding([1, 4])
                        .style(keycap_style(false))
                        .on_press(Message::CloseWindow),
                ]
                .spacing(3)
                .align_y(Alignment::Center),
            )
            .padding([2, 4])
            .width(Length::Fill)
            .height(Length::Fill)
            .style(panel_style)
            .into();
        }

        // Exact 275 x 116 Modernized Main Deck matching Winamp's faceplate silhouette
        let badge = match &self.sp_snap.auth {
            SpotifyAuthState::Connected { .. } => text("SP").size(8).color(MINT),
            SpotifyAuthState::WaitingForBrowser | SpotifyAuthState::Connecting => {
                text("SP..").size(8).color(AMBER)
            }
            _ => text(format!("{}%", self.scale_percent)).size(8).color(TEXT_MUTED),
        };

        let title_drag = mouse_area(
            row![
                text("AUDIA").size(9).color(AMBER),
                text("|").size(8).color(TEXT_MUTED),
                badge,
                space::horizontal(),
            ]
            .spacing(3)
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .on_press(Message::DragWindow);

        let title_bar = row![
            title_drag,
            button(text("WSZ").size(7))
                .padding([1, 4])
                .style(keycap_style(false))
                .on_press(Message::ToggleMode),
            button(text("_").size(7))
                .padding([1, 4])
                .style(keycap_style(false))
                .on_press(Message::MinimizeWindow),
            button(text("^").size(7))
                .padding([1, 4])
                .style(keycap_style(false))
                .on_press(Message::ToggleShade),
            button(text("X").size(7))
                .padding([1, 4])
                .style(keycap_style(false))
                .on_press(Message::CloseWindow),
        ]
        .spacing(2)
        .align_y(Alignment::Center);

        let state_tag = match self.current_play_state() {
            PlayState::Playing => "PLAY",
            PlayState::Paused => "PAUS",
            PlayState::Stopped => "STOP",
        };
        let clock_btn = mouse_area(text(clock_str).size(13).color(AMBER))
            .on_press(Message::ToggleTimeMode);

        let lcd_well = container(
            column![
                row![
                    text(state_tag).size(7).color(MINT),
                    space::horizontal(),
                    clock_btn,
                ]
                .align_y(Alignment::Center),
                visualizer_canvas(bars, peaks, osc, self.vis_mode, 76.0, 18.0),
            ]
            .spacing(2),
        )
        .padding([3, 4])
        .width(86)
        .style(lcd_well_style);

        let marquee_box = container(
            text(truncate_ascii(&track_title, 24))
                .size(9)
                .color(MINT),
        )
        .padding([2, 4])
        .width(Length::Fill)
        .style(lcd_well_style);

        let telemetry_row = row![
            text(format!(
                "{} {}K {:.0}K {}",
                truncate_ascii(&codec, 6),
                bitrate,
                khz,
                if channels >= 2 { "ST" } else { "MO" }
            ))
            .size(7)
            .color(TEXT_MUTED)
            .width(Length::Fill),
            button(text(self.quality.short_label()).size(7))
                .padding([1, 4])
                .style(keycap_style(false))
                .on_press(Message::CycleQuality),
        ]
        .spacing(2)
        .align_y(Alignment::Center);

        let mix_row = row![
            slider(0.0..=1.0, self.volume, Message::SetVolume)
                .step(0.01_f32)
                .style(hw_slider_style)
                .width(58),
            slider(-1.0..=1.0, self.balance, Message::SetBalance)
                .step(0.05_f32)
                .style(hw_slider_style)
                .width(34),
            space::horizontal(),
            button(text("EQ").size(7))
                .padding([1, 4])
                .style(keycap_style(
                    self.drawer_tab == DrawerTab::Deck && self.show_eq
                ))
                .on_press(Message::ToggleShowEq),
            button(text("PL").size(7))
                .padding([1, 4])
                .style(keycap_style(
                    self.drawer_tab == DrawerTab::Deck && self.show_pl
                ))
                .on_press(Message::ToggleShowPl),
        ]
        .spacing(2)
        .align_y(Alignment::Center);

        let right_deck = column![marquee_box, telemetry_row, mix_row]
            .spacing(3)
            .width(Length::Fill);

        let seek_max = duration.max(1.0);
        let seek_slider = slider(0.0..=seek_max, elapsed.min(seek_max), Message::Seek)
            .step(0.5)
            .style(hw_slider_style)
            .width(Length::Fill);

        let transport_row = row![
            button(text("|<").size(8))
                .padding([2, 5])
                .style(keycap_style(false))
                .on_press(Message::PrevTrack),
            button(text(play_lbl).size(8))
                .padding([2, 7])
                .style(keycap_style(playing))
                .on_press(Message::PlayPause),
            button(text("[]").size(8))
                .padding([2, 5])
                .style(keycap_style(false))
                .on_press(Message::Stop),
            button(text(">|").size(8))
                .padding([2, 5])
                .style(keycap_style(false))
                .on_press(Message::NextTrack),
            button(text("^").size(8))
                .padding([2, 5])
                .style(keycap_style(false))
                .on_press(Message::OpenAudioFiles),
            space::horizontal(),
            button(text("SHF").size(7))
                .padding([2, 4])
                .style(keycap_style(self.shuffle))
                .on_press(Message::ToggleShuffle),
            button(text("RPT").size(7))
                .padding([2, 4])
                .style(keycap_style(self.repeat))
                .on_press(Message::ToggleRepeat),
            button(text("OPT").size(7))
                .padding([2, 4])
                .style(keycap_style(self.drawer_tab == DrawerTab::Opts))
                .on_press(Message::OpenOptions),
        ]
        .spacing(2)
        .align_y(Alignment::Center);

        let main_deck = container(
            column![
                title_bar,
                row![lcd_well, right_deck]
                    .spacing(4)
                    .align_y(Alignment::Center),
                seek_slider,
                transport_row,
            ]
            .spacing(3),
        )
        .padding([4, 5])
        .width(Length::Fill)
        .height(MODERN_MAIN_H)
        .style(panel_style);

        let tab_bar = container(
            row![
                button(text("DECK").size(8).align_x(Alignment::Center).width(Length::Fill))
                    .width(Length::Fill)
                    .padding([3, 2])
                    .style(tab_style(self.drawer_tab == DrawerTab::Deck))
                    .on_press(Message::SelectDrawerTab(DrawerTab::Deck)),
                button(text("SPOTIFY").size(8).align_x(Alignment::Center).width(Length::Fill))
                    .width(Length::Fill)
                    .padding([3, 2])
                    .style(tab_style(self.drawer_tab == DrawerTab::Spotify))
                    .on_press(Message::SelectDrawerTab(DrawerTab::Spotify)),
                button(text("YOUTUBE").size(8).align_x(Alignment::Center).width(Length::Fill))
                    .width(Length::Fill)
                    .padding([3, 2])
                    .style(tab_style(self.drawer_tab == DrawerTab::YouTube))
                    .on_press(Message::SelectDrawerTab(DrawerTab::YouTube)),
                button(text("SKINS").size(8).align_x(Alignment::Center).width(Length::Fill))
                    .width(Length::Fill)
                    .padding([3, 2])
                    .style(tab_style(self.drawer_tab == DrawerTab::Skins))
                    .on_press(Message::SelectDrawerTab(DrawerTab::Skins)),
                button(text("OPTS").size(8).align_x(Alignment::Center).width(Length::Fill))
                    .width(Length::Fill)
                    .padding([3, 2])
                    .style(tab_style(self.drawer_tab == DrawerTab::Opts))
                    .on_press(Message::SelectDrawerTab(DrawerTab::Opts)),
            ]
            .spacing(2)
            .align_y(Alignment::Center),
        )
        .padding([1, 3])
        .width(Length::Fill)
        .height(MODERN_TABS_H);

        let mut root = column![main_deck, tab_bar].width(Length::Fill).height(Length::Fill);

        match self.drawer_tab {
            DrawerTab::Deck => {
                if self.show_eq {
                    root = root.push(self.view_modern_eq_module());
                }
                if self.show_pl {
                    root = root.push(self.view_modern_queue_module());
                }
            }
            DrawerTab::Spotify => {
                root = root.push(
                    container(self.view_spotify_panel())
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .padding(4)
                        .style(panel_style),
                );
            }
            DrawerTab::YouTube => {
                root = root.push(
                    container(self.view_youtube_panel())
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .padding(4)
                        .style(panel_style),
                );
            }
            DrawerTab::Skins => {
                root = root.push(
                    container(self.view_skins_panel())
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .padding(4)
                        .style(panel_style),
                );
            }
            DrawerTab::Opts => {
                root = root.push(
                    container(self.view_opts_panel())
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .padding(4)
                        .style(panel_style),
                );
            }
        }

        root.into()
    }

    fn view_modern_eq_module(&self) -> Element<'_, Message> {
        let preset_name = EQ_PRESETS
            .get(self.eq_preset_idx)
            .map(|(n, _)| *n)
            .unwrap_or("FLAT");

        let top = row![
            text("EQ").size(8).color(AMBER),
            button(text(if self.eq.enabled { "ON" } else { "OFF" }).size(7))
                .padding([1, 4])
                .style(keycap_style(self.eq.enabled))
                .on_press(Message::ToggleEqEnabled),
            button(text(if self.normalize { "NORM" } else { "RAW" }).size(7))
                .padding([1, 4])
                .style(keycap_style(self.normalize))
                .on_press(Message::ToggleNormalize),
            space::horizontal(),
            button(text(format!("PRE:{preset_name}")).size(7))
                .padding([1, 5])
                .style(keycap_style(false))
                .on_press(Message::CycleEqPreset),
        ]
        .spacing(3)
        .align_y(Alignment::Center);

        let mut sliders = row![
            column![
                vertical_slider(-12.0..=12.0, self.eq.preamp_db, Message::SetPreamp)
                    .step(0.5)
                    .style(eq_fader_style)
                    .height(62),
                text("P").size(7).color(AMBER),
            ]
            .spacing(2)
            .align_x(Alignment::Center)
            .width(Length::Fill),
        ]
        .spacing(1)
        .align_y(Alignment::Center);

        const SHORT_BANDS: [&str; 10] = ["60", "170", "310", "600", "1K", "3K", "6K", "12", "14", "16"];
        for i in 0..10 {
            let db = self.eq.bands_db[i];
            let _ = EQ_BAND_LABELS[i];
            sliders = sliders.push(
                column![
                    vertical_slider(-12.0..=12.0, db, move |v| Message::SetEqBand(i, v))
                        .step(0.5)
                        .style(eq_fader_style)
                        .height(62),
                    text(SHORT_BANDS[i]).size(7).color(TEXT_MUTED),
                ]
                .spacing(2)
                .align_x(Alignment::Center)
                .width(Length::Fill),
            );
        }

        container(column![top, sliders].spacing(4))
            .padding([4, 5])
            .width(Length::Fill)
            .height(Length::FillPortion(1))
            .style(panel_style)
            .into()
    }

    fn view_modern_queue_module(&self) -> Element<'_, Message> {
        let header = row![
            text(format!("PLAYLIST ({})", self.queue.len()))
                .size(8)
                .color(AMBER),
            space::horizontal(),
            button(text("+FILE").size(7))
                .padding([1, 4])
                .style(keycap_style(false))
                .on_press(Message::OpenAudioFiles),
            button(text("+DIR").size(7))
                .padding([1, 4])
                .style(keycap_style(false))
                .on_press(Message::OpenAudioFolder),
            button(text("CLR").size(7))
                .padding([1, 4])
                .style(keycap_style(false))
                .on_press(Message::ClearQueue),
        ]
        .spacing(2)
        .align_y(Alignment::Center);

        let list: Element<'_, Message> = if self.queue.is_empty() {
            column![
                button(text("1. Sign in / Open Spotify").size(8))
                    .width(Length::Fill)
                    .padding([3, 5])
                    .style(row_style(false, false))
                    .on_press(Message::QuickStartSpotify),
                button(text("2. Open YouTube / Mixes").size(8))
                    .width(Length::Fill)
                    .padding([3, 5])
                    .style(row_style(false, true))
                    .on_press(Message::SelectDrawerTab(DrawerTab::YouTube)),
                button(text("3. Add Local Music / Drop Files").size(8))
                    .width(Length::Fill)
                    .padding([3, 5])
                    .style(row_style(false, false))
                    .on_press(Message::OpenAudioFiles),
            ]
            .spacing(1)
            .into()
        } else {
            let mut rows = column![].spacing(1);
            for (idx, tr) in self.queue.iter().enumerate() {
                let is_cur = self.current_idx == Some(idx);
                let dur = tr
                    .duration_secs
                    .map(fmt_mmss)
                    .unwrap_or_else(|| tr.provider.short_tag().to_string());
                rows = rows.push(
                    button(
                        row![
                            text(format!("{}.", idx + 1))
                                .size(8)
                                .color(if is_cur { AMBER } else { TEXT_MUTED })
                                .width(18),
                            text(truncate_ascii(&tr.display_line(), 28))
                                .size(8)
                                .width(Length::Fill),
                            text(dur)
                                .size(7)
                                .color(if is_cur { AMBER } else { TEXT_MUTED }),
                        ]
                        .spacing(3)
                        .align_y(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .padding([2, 4])
                    .style(row_style(is_cur, idx % 2 == 1))
                    .on_press(Message::SelectTrack(idx)),
                );
            }
            scrollable(rows).height(Length::Fill).into()
        };

        container(
            column![
                header,
                container(list)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(2)
                    .style(lcd_well_style),
            ]
            .spacing(3),
        )
        .padding([4, 5])
        .width(Length::Fill)
        .height(Length::FillPortion(1))
        .style(panel_style)
        .into()
    }

    // ---------- Compact 260px Shared Panels (Used in BOTH Modernized & Classic Overlays) ----------

    fn view_spotify_panel(&self) -> Element<'_, Message> {
        match &self.sp_snap.auth {
            SpotifyAuthState::SignedOut | SpotifyAuthState::Error(_) => {
                let msg_el: Element<'_, Message> =
                    if let SpotifyAuthState::Error(e) = &self.sp_snap.auth {
                        text(e).size(9).color(PEAK_RED).into()
                    } else {
                        text("Sign in with Spotify Premium via browser OAuth PKCE (stays in your active Winamp skin).")
                            .size(9)
                            .color(TEXT_MUTED)
                            .into()
                    };

                column![
                    text("SPOTIFY PREMIUM (SOLOIST LOSSLESS FLAC)").size(9).color(AMBER),
                    msg_el,
                    text("Browse your Spotify library natively and play 24-bit/44.1 kHz Lossless FLAC via official Spotify Soloist.")
                        .size(8)
                        .color(TEXT_MUTED),
                    button(text("SIGN IN WITH SPOTIFY").size(9))
                        .width(Length::Fill)
                        .padding([5, 8])
                        .style(keycap_style(true))
                        .on_press(Message::SpotifySignIn),
                ]
                .spacing(6)
                .into()
            }
            SpotifyAuthState::WaitingForBrowser | SpotifyAuthState::Connecting => column![
                text("CONNECTING SPOTIFY...").size(9).color(AMBER),
                text(
                    self.sp_snap
                        .busy_message
                        .as_deref()
                        .unwrap_or("Finish signing in inside your browser window.")
                )
                .size(8)
                .color(TEXT_MUTED),
                button(text("CANCEL SIGN-IN").size(8))
                    .padding([4, 8])
                    .style(keycap_style(false))
                    .on_press(Message::SpotifyCancelSignIn),
            ]
            .spacing(6)
            .into(),
            SpotifyAuthState::Connected { username } => {
                let rate_tag = if self.sp_snap.soloist_status == SoloistStatus::Ready {
                    format!("{} {}k", self.sp_snap.codec, self.sp_snap.bitrate_kbps)
                } else {
                    format!("{}k", self.sp_snap.bitrate_kbps)
                };
                let top = row![
                    text(format!("{} | {}", truncate_ascii(username, 11), rate_tag))
                        .size(8)
                        .color(MINT)
                        .width(Length::Fill),
                    button(text(if self.autoplay { "AUTO" } else { "AUTO-" }).size(7))
                        .padding([1, 4])
                        .style(keycap_style(self.autoplay))
                        .on_press(Message::ToggleAutoplay),
                    button(text("RADIO").size(7))
                        .padding([1, 4])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifyStartRadio),
                    button(text("OUT").size(7))
                        .padding([1, 4])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifySignOut),
                ]
                .spacing(2)
                .align_y(Alignment::Center);

                let eng_label = match self.sp_snap.soloist_status {
                    SoloistStatus::Ready => "ENG*",
                    SoloistStatus::NeedsPairing | SoloistStatus::BuildExpired => "ENG!",
                    _ if self.sp_snap.audio_key_blocked => "ENG!",
                    _ => "ENG",
                };

                let sub_tabs = row![
                    button(text(format!("PL({})", self.sp_snap.playlists.len())).size(7))
                        .width(Length::Fill)
                        .padding([2, 2])
                        .style(keycap_style(self.sp_view == SpotifyPanelView::Playlists))
                        .on_press(Message::SpotifySelectView(SpotifyPanelView::Playlists)),
                    button(text("LIKE").size(7))
                        .width(Length::Fill)
                        .padding([2, 2])
                        .style(keycap_style(
                            self.sp_view == SpotifyPanelView::Tracks
                                && self.sp_snap.active_tracks_label == "Liked Songs"
                        ))
                        .on_press(Message::SpotifyLoadLiked),
                    button(text("REC").size(7))
                        .width(Length::Fill)
                        .padding([2, 2])
                        .style(keycap_style(
                            self.sp_view == SpotifyPanelView::Tracks
                                && self.sp_snap.active_tracks_label == "Recently Played"
                        ))
                        .on_press(Message::SpotifyLoadRecent),
                    button(text("TRK").size(7))
                        .width(Length::Fill)
                        .padding([2, 2])
                        .style(keycap_style(self.sp_view == SpotifyPanelView::Tracks))
                        .on_press(Message::SpotifySelectView(SpotifyPanelView::Tracks)),
                    button(text(eng_label).size(7))
                        .width(Length::Fill)
                        .padding([2, 2])
                        .style(keycap_style(self.sp_view == SpotifyPanelView::Engine))
                        .on_press(Message::SpotifySelectView(SpotifyPanelView::Engine)),
                    button(text("DEV").size(7))
                        .width(Length::Fill)
                        .padding([2, 2])
                        .style(keycap_style(self.sp_view == SpotifyPanelView::Devices))
                        .on_press(Message::SpotifySelectView(SpotifyPanelView::Devices)),
                ]
                .spacing(2);

                let search_row = row![
                    text_input("Search Spotify tracks...", &self.sp_search_query)
                        .on_input(Message::SpotifySearchInput)
                        .on_submit(Message::SpotifySearchSubmit)
                        .padding([3, 5])
                        .size(9)
                        .style(search_input_style)
                        .width(Length::Fill),
                    button(text("GO").size(8))
                        .padding([3, 6])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifySearchSubmit),
                ]
                .spacing(3)
                .align_y(Alignment::Center);

                let body: Element<'_, Message> = match self.sp_view {
                    SpotifyPanelView::Playlists => {
                        let mut col = column![
                            row![
                                text("YOUR PLAYLISTS").size(8).color(AMBER).width(Length::Fill),
                                button(text("SYNC").size(7))
                                    .padding([1, 4])
                                    .style(keycap_style(false))
                                    .on_press(Message::SpotifyRefreshPlaylists),
                            ]
                            .align_y(Alignment::Center)
                        ]
                        .spacing(1);
                        if self.sp_snap.playlists.is_empty() {
                            col = col.push(
                                text(
                                    self.sp_snap
                                        .busy_message
                                        .as_deref()
                                        .unwrap_or("Click SYNC to load your Spotify playlists."),
                                )
                                .size(8)
                                .color(TEXT_MUTED),
                            );
                        } else {
                            for (i, pl) in self.sp_snap.playlists.iter().enumerate() {
                                col = col.push(
                                    button(
                                        row![
                                            text(truncate_ascii(&pl.name, 28))
                                                .size(9)
                                                .width(Length::Fill),
                                            text(format!("{}", pl.track_count))
                                                .size(8)
                                                .color(TEXT_MUTED),
                                        ]
                                        .spacing(3)
                                        .align_y(Alignment::Center),
                                    )
                                    .width(Length::Fill)
                                    .padding([2, 4])
                                    .style(row_style(false, i % 2 == 1))
                                    .on_press(Message::SpotifyOpenPlaylist(i)),
                                );
                            }
                        }
                        scrollable(col).height(Length::Fill).into()
                    }
                    SpotifyPanelView::Tracks => {
                        let mut col = column![
                            row![
                                text(truncate_ascii(&self.sp_snap.active_tracks_label, 24))
                                    .size(8)
                                    .color(AMBER)
                                    .width(Length::Fill),
                                button(text("PLAY ALL").size(7))
                                    .padding([1, 5])
                                    .style(keycap_style(true))
                                    .on_press(Message::SpotifyQueueAllActive),
                            ]
                            .align_y(Alignment::Center)
                        ]
                        .spacing(1);
                        if let Some(ref busy) = self.sp_snap.busy_message {
                            col = col.push(text(busy).size(8).color(AMBER));
                        }
                        if self.sp_snap.active_tracks.is_empty() {
                            col = col.push(
                                text("Pick a playlist, click LIKE / REC, or search above.")
                                    .size(8)
                                    .color(TEXT_MUTED),
                            );
                        } else {
                            for (i, tr) in self.sp_snap.active_tracks.iter().enumerate() {
                                let dur = tr
                                    .duration_secs
                                    .map(fmt_mmss)
                                    .unwrap_or_else(|| "--:--".to_string());
                                col = col.push(
                                    button(
                                        row![
                                            text(truncate_ascii(&tr.display_line(), 28))
                                                .size(9)
                                                .width(Length::Fill),
                                            text(dur).size(8).color(TEXT_MUTED),
                                        ]
                                        .spacing(3)
                                        .align_y(Alignment::Center),
                                    )
                                    .width(Length::Fill)
                                    .padding([2, 4])
                                    .style(row_style(false, i % 2 == 1))
                                    .on_press(Message::SpotifyPlayTrackFromList(i)),
                                );
                            }
                        }
                        scrollable(col).height(Length::Fill).into()
                    }
                    SpotifyPanelView::Devices => {
                        let mut col = column![
                            row![
                                text("CONNECT DEVICES").size(8).color(AMBER).width(Length::Fill),
                                button(text("SYNC").size(7))
                                    .padding([1, 4])
                                    .style(keycap_style(false))
                                    .on_press(Message::SpotifyRefreshDevices),
                            ]
                            .align_y(Alignment::Center)
                        ]
                        .spacing(2);
                        if self.sp_snap.devices.is_empty() {
                            col = col.push(
                                text("No active Connect devices found yet. Click SYNC or start Spotify on another device.")
                                    .size(8)
                                    .color(TEXT_MUTED),
                            );
                        } else {
                            for dev in &self.sp_snap.devices {
                                let active = dev.is_active
                                    || self.sp_snap.active_device_id.as_deref()
                                        == Some(dev.id.as_str());
                                col = col.push(
                                    button(
                                        row![
                                            text(truncate_ascii(&dev.name, 22))
                                                .size(9)
                                                .width(Length::Fill),
                                            text(&dev.device_type).size(7).color(TEXT_MUTED),
                                        ]
                                        .spacing(3)
                                        .align_y(Alignment::Center),
                                    )
                                    .width(Length::Fill)
                                    .padding([3, 5])
                                    .style(keycap_style(active))
                                    .on_press(Message::SpotifyTransferDevice(dev.id.clone())),
                                );
                            }
                        }
                        scrollable(col).height(Length::Fill).into()
                    }
                    SpotifyPanelView::Engine => {
                        let (status_txt, status_col) = match &self.sp_snap.soloist_status {
                            SoloistStatus::Ready => (
                                format!(
                                    "READY ({} {}k)",
                                    self.sp_snap.codec, self.sp_snap.bitrate_kbps
                                ),
                                MINT,
                            ),
                            SoloistStatus::NeedsPairing => {
                                ("PAIR 'AUDIA' IN SPOTIFY APP".to_string(), AMBER)
                            }
                            SoloistStatus::Starting => ("STARTING ENGINE...".to_string(), AMBER),
                            SoloistStatus::Downloading => {
                                ("DOWNLOADING BINARY...".to_string(), AMBER)
                            }
                            SoloistStatus::BuildExpired => {
                                ("BUILD EXPIRED (CLICK DOWNLOAD)".to_string(), PEAK_RED)
                            }
                            SoloistStatus::Error(e) => {
                                (format!("ERR: {}", truncate_ascii(e, 34)), PEAK_RED)
                            }
                            SoloistStatus::Stopped => ("STOPPED".to_string(), TEXT_MUTED),
                            SoloistStatus::NotConfigured => {
                                ("NOT CONFIGURED".to_string(), TEXT_MUTED)
                            }
                        };

                        let bin_lbl = if self.sp_snap.soloist_binary_installed {
                            ("1. BINARY: INSTALLED", MINT)
                        } else {
                            ("1. BINARY: MISSING", TEXT_MUTED)
                        };
                        let key_lbl = if self.sp_snap.soloist_has_api_key {
                            ("2. API KEY: SAVED", MINT)
                        } else {
                            ("2. API KEY: REQUIRED", TEXT_MUTED)
                        };

                        let dl_busy =
                            self.sp_snap.soloist_status == SoloistStatus::Downloading;
                        let mut dl_btn = button(
                            text(if dl_busy { "GETTING..." } else { "DOWNLOAD" }).size(7),
                        )
                        .padding([2, 5])
                        .style(keycap_style(!self.sp_snap.soloist_binary_installed && !dl_busy));
                        if self.sp_snap.soloist_supported_platform && !dl_busy {
                            dl_btn = dl_btn.on_press(Message::SpotifySoloistDownload);
                        }

                        let bin_row = row![
                            text(bin_lbl.0).size(8).color(bin_lbl.1).width(Length::Fill),
                            dl_btn,
                            button(text("BROWSE").size(7))
                                .padding([2, 4])
                                .style(keycap_style(false))
                                .on_press(Message::SpotifySoloistBrowseBinary),
                        ]
                        .spacing(2)
                        .align_y(Alignment::Center);

                        let mut key_hdr = row![
                            text(key_lbl.0).size(8).color(key_lbl.1).width(Length::Fill),
                            button(text("GET KEY").size(7))
                                .padding([2, 4])
                                .style(keycap_style(false))
                                .on_press(Message::SpotifySoloistOpenDocs),
                        ]
                        .spacing(2)
                        .align_y(Alignment::Center);
                        if self.sp_snap.soloist_has_api_key {
                            key_hdr = key_hdr.push(
                                button(text("CLR").size(7))
                                    .padding([2, 4])
                                    .style(keycap_style(false))
                                    .on_press(Message::SpotifySoloistClearKey),
                            );
                        }

                        let key_input_row = row![
                            text_input("Paste Soloist API key...", &self.sp_soloist_key_input)
                                .secure(true)
                                .on_input(Message::SpotifySoloistKeyInput)
                                .on_submit(Message::SpotifySoloistSaveAndStart)
                                .padding([2, 4])
                                .size(8)
                                .style(search_input_style)
                                .width(Length::Fill),
                            button(text("SAVE").size(7))
                                .padding([2, 5])
                                .style(keycap_style(!self.sp_soloist_key_input.trim().is_empty()))
                                .on_press(Message::SpotifySoloistSaveAndStart),
                        ]
                        .spacing(2)
                        .align_y(Alignment::Center);

                        let is_running = matches!(
                            self.sp_snap.soloist_status,
                            SoloistStatus::Ready
                                | SoloistStatus::NeedsPairing
                                | SoloistStatus::Starting
                        );
                        let ctrl_row = row![
                            button(
                                text(if is_running { "RESTART" } else { "START" }).size(7)
                            )
                            .width(Length::Fill)
                            .padding([2, 4])
                            .style(keycap_style(
                                self.sp_snap.soloist_binary_installed
                                    && self.sp_snap.soloist_has_api_key
                                    && !is_running
                            ))
                            .on_press(Message::SpotifySoloistStart),
                            button(text("STOP").size(7))
                                .width(Length::Fill)
                                .padding([2, 4])
                                .style(keycap_style(false))
                                .on_press(Message::SpotifySoloistStop),
                        ]
                        .spacing(3);

                        let hint_el: Element<'_, Message> = match &self.sp_snap.soloist_status {
                            SoloistStatus::NeedsPairing => text(
                                "Open Spotify app (desktop/phone) -> Devices -> select 'Audia' once to pair.",
                            )
                            .size(8)
                            .color(AMBER)
                            .into(),
                            SoloistStatus::Ready => text(
                                "Official 24-bit/44.1 kHz Lossless FLAC active. Pick any track to play.",
                            )
                            .size(8)
                            .color(MINT)
                            .into(),
                            _ if self.sp_snap.audio_key_blocked => text(
                                "Spotify blocked legacy playback on this account. Download Soloist + paste your personal API key.",
                            )
                            .size(8)
                            .color(AMBER)
                            .into(),
                            _ => text(
                                "Official headless Spotify engine (Lossless FLAC). Free key at developer.spotify.com.",
                            )
                            .size(8)
                            .color(TEXT_MUTED)
                            .into(),
                        };

                        let col = column![
                            text("OFFICIAL SPOTIFY SOLOIST (FLAC)").size(8).color(AMBER),
                            text(format!("STATUS: {status_txt}")).size(8).color(status_col),
                            bin_row,
                            key_hdr,
                            key_input_row,
                            ctrl_row,
                            hint_el,
                        ]
                        .spacing(4);

                        scrollable(col).height(Length::Fill).into()
                    }
                };

                let mut panel_col = column![top, sub_tabs].spacing(3);
                if self.sp_view != SpotifyPanelView::Engine {
                    panel_col = panel_col.push(search_row);
                    if self.sp_snap.soloist_status == SoloistStatus::NeedsPairing {
                        panel_col = panel_col.push(
                            row![
                                text("PAIR 'AUDIA' IN SPOTIFY APP")
                                    .size(7)
                                    .color(AMBER)
                                    .width(Length::Fill),
                                button(text("ENG").size(7))
                                    .padding([1, 4])
                                    .style(keycap_style(true))
                                    .on_press(Message::SpotifySelectView(
                                        SpotifyPanelView::Engine,
                                    )),
                            ]
                            .spacing(3)
                            .align_y(Alignment::Center),
                        );
                    } else if self.sp_snap.soloist_status == SoloistStatus::BuildExpired {
                        panel_col = panel_col.push(
                            row![
                                text("SOLOIST EXPIRED - UPDATE")
                                    .size(7)
                                    .color(PEAK_RED)
                                    .width(Length::Fill),
                                button(text("UPDATE").size(7))
                                    .padding([1, 4])
                                    .style(keycap_style(true))
                                    .on_press(Message::SpotifySelectView(
                                        SpotifyPanelView::Engine,
                                    )),
                            ]
                            .spacing(3)
                            .align_y(Alignment::Center),
                        );
                    } else if self.sp_snap.audio_key_blocked
                        && self.sp_snap.soloist_status != SoloistStatus::Ready
                    {
                        panel_col = panel_col.push(
                            row![
                                text("PLAY BLOCKED - ENABLE SOLOIST")
                                    .size(7)
                                    .color(AMBER)
                                    .width(Length::Fill),
                                button(text("SETUP").size(7))
                                    .padding([1, 4])
                                    .style(keycap_style(true))
                                    .on_press(Message::SpotifySelectView(
                                        SpotifyPanelView::Engine,
                                    )),
                            ]
                            .spacing(3)
                            .align_y(Alignment::Center),
                        );
                    }
                }

                panel_col
                    .push(
                        container(body)
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .padding(3)
                            .style(lcd_well_style),
                    )
                    .height(Length::Fill)
                    .into()
            }
        }
    }

    fn view_youtube_panel(&self) -> Element<'_, Message> {
        let auth_row: Element<'_, Message> = match &self.yt_snap.auth {
            YouTubeAuthState::SignedOut => row![
                text("YT ANONYMOUS").size(8).color(TEXT_MUTED).width(Length::Fill),
                button(text("GOOGLE SIGN IN").size(7))
                    .padding([1, 5])
                    .style(keycap_style(true))
                    .on_press(Message::YouTubeSignIn),
            ]
            .spacing(3)
            .align_y(Alignment::Center)
            .into(),
            YouTubeAuthState::FetchingDeviceCode | YouTubeAuthState::Connecting => row![
                text("GOOGLE AUTH...").size(8).color(AMBER).width(Length::Fill),
                button(text("CANCEL").size(7))
                    .padding([1, 5])
                    .style(keycap_style(false))
                    .on_press(Message::YouTubeCancelSignIn),
            ]
            .spacing(3)
            .align_y(Alignment::Center)
            .into(),
            YouTubeAuthState::WaitingForDeviceCode {
                user_code,
                verification_url,
            } => row![
                text(format!("{user_code} @ {verification_url}"))
                    .size(7)
                    .color(AMBER)
                    .width(Length::Fill),
                button(text("X").size(7))
                    .padding([1, 4])
                    .style(keycap_style(false))
                    .on_press(Message::YouTubeCancelSignIn),
            ]
            .spacing(2)
            .align_y(Alignment::Center)
            .into(),
            YouTubeAuthState::Connected { account_name } => row![
                text(format!("YT: {}", truncate_ascii(account_name, 18)))
                    .size(8)
                    .color(MINT)
                    .width(Length::Fill),
                button(text("OUT").size(7))
                    .padding([1, 5])
                    .style(keycap_style(false))
                    .on_press(Message::YouTubeSignOut),
            ]
            .spacing(3)
            .align_y(Alignment::Center)
            .into(),
            YouTubeAuthState::Error(err) => row![
                text(truncate_ascii(err, 28))
                    .size(7)
                    .color(PEAK_RED)
                    .width(Length::Fill),
                button(text("RETRY").size(7))
                    .padding([1, 5])
                    .style(keycap_style(true))
                    .on_press(Message::YouTubeSignIn),
            ]
            .spacing(3)
            .align_y(Alignment::Center)
            .into(),
        };

        let sub_tabs = row![
            button(text("MIXES").size(8))
                .width(Length::Fill)
                .padding([2, 3])
                .style(keycap_style(self.yt_view == YouTubePanelView::Mixes))
                .on_press(Message::YouTubeSelectView(YouTubePanelView::Mixes)),
            button(text("YTM").size(8))
                .width(Length::Fill)
                .padding([2, 3])
                .style(keycap_style(self.yt_view == YouTubePanelView::Music))
                .on_press(Message::YouTubeSelectView(YouTubePanelView::Music)),
            button(text("LIB").size(8))
                .width(Length::Fill)
                .padding([2, 3])
                .style(keycap_style(self.yt_view == YouTubePanelView::Library))
                .on_press(Message::YouTubeSelectView(YouTubePanelView::Library)),
            button(text("TRACKS").size(8))
                .width(Length::Fill)
                .padding([2, 3])
                .style(keycap_style(self.yt_view == YouTubePanelView::Tracks))
                .on_press(Message::YouTubeSelectView(YouTubePanelView::Tracks)),
        ]
        .spacing(2);

        let search_row = row![
            text_input("Search YT/YTM or paste URL...", &self.yt_query)
                .on_input(Message::YouTubeQueryInput)
                .on_submit(Message::YouTubeSearchOrUrlSubmit)
                .padding([3, 5])
                .size(9)
                .style(search_input_style)
                .width(Length::Fill),
            button(text("GO").size(8))
                .padding([3, 5])
                .style(keycap_style(false))
                .on_press(Message::YouTubeSearchOrUrlSubmit),
            button(text("URL").size(8))
                .padding([3, 5])
                .style(keycap_style(true))
                .on_press(Message::YouTubePlayUrlSubmit),
        ]
        .spacing(2)
        .align_y(Alignment::Center);

        let body: Element<'_, Message> = match self.yt_view {
            YouTubePanelView::Mixes | YouTubePanelView::Music | YouTubePanelView::Library => {
                let (title, refresh_msg, list) = match self.yt_view {
                    YouTubePanelView::Music => (
                        "YT MUSIC MIXES",
                        Message::YouTubeLoadYtmHome,
                        &self.yt_snap.ytm_mixes,
                    ),
                    YouTubePanelView::Library => (
                        "YOUR PLAYLISTS",
                        Message::YouTubeRefreshPlaylists,
                        &self.yt_snap.playlists,
                    ),
                    _ => (
                        "YOUTUBE HOME MIXES",
                        Message::YouTubeRefreshHomeMixes,
                        &self.yt_snap.home_mixes,
                    ),
                };
                let mut col = column![
                    row![
                        text(title).size(8).color(AMBER).width(Length::Fill),
                        button(text("SYNC").size(7))
                            .padding([1, 4])
                            .style(keycap_style(false))
                            .on_press(refresh_msg),
                    ]
                    .align_y(Alignment::Center)
                ]
                .spacing(1);
                if self.yt_view == YouTubePanelView::Library {
                    col = col.push(
                        button(text("Liked Videos (LL)").size(9))
                            .width(Length::Fill)
                            .padding([2, 4])
                            .style(row_style(false, false))
                            .on_press(Message::YouTubeLoadLikedVideos),
                    );
                }
                if list.is_empty() {
                    col = col.push(
                        text(
                            self.yt_snap
                                .busy_message
                                .as_deref()
                                .unwrap_or("Click SYNC to load mixes or search above."),
                        )
                        .size(8)
                        .color(TEXT_MUTED),
                    );
                } else {
                    for (i, m) in list.iter().enumerate() {
                        let badge = if m.is_mix { "MIX" } else { "PL" };
                        col = col.push(
                            button(
                                row![
                                    text(truncate_ascii(&m.title, 28))
                                        .size(9)
                                        .width(Length::Fill),
                                    text(badge).size(7).color(if m.is_mix {
                                        MINT
                                    } else {
                                        TEXT_MUTED
                                    }),
                                ]
                                .spacing(3)
                                .align_y(Alignment::Center),
                            )
                            .width(Length::Fill)
                            .padding([2, 4])
                            .style(row_style(false, i % 2 == 1))
                            .on_press(Message::YouTubeOpenMix(i)),
                        );
                    }
                }
                scrollable(col).height(Length::Fill).into()
            }
            YouTubePanelView::Tracks => {
                let mut hdr = row![
                    text(truncate_ascii(&self.yt_snap.active_tracks_label, 19))
                        .size(8)
                        .color(AMBER)
                        .width(Length::Fill),
                    button(text("MIX").size(7))
                        .padding([1, 4])
                        .style(keycap_style(false))
                        .on_press(Message::YouTubeStartVideoMix),
                ]
                .spacing(2)
                .align_y(Alignment::Center);
                if self.yt_snap.active_mix_continuation.is_some() {
                    hdr = hdr.push(
                        button(text("+MORE").size(7))
                            .padding([1, 4])
                            .style(keycap_style(false))
                            .on_press(Message::YouTubeLoadMoreMix),
                    );
                }
                hdr = hdr.push(
                    button(text("PLAY").size(7))
                        .padding([1, 4])
                        .style(keycap_style(true))
                        .on_press(Message::YouTubeQueueAllActive),
                );

                let mut col = column![hdr].spacing(1);
                if let Some(ref busy) = self.yt_snap.busy_message {
                    col = col.push(text(busy).size(8).color(AMBER));
                }
                if self.yt_snap.active_tracks.is_empty() {
                    col = col.push(
                        text("Pick a Mix, search, or paste any YouTube / YTM URL above.")
                            .size(8)
                            .color(TEXT_MUTED),
                    );
                } else {
                    for (i, tr) in self.yt_snap.active_tracks.iter().enumerate() {
                        let dur = tr
                            .duration_secs
                            .map(fmt_mmss)
                            .unwrap_or_else(|| tr.provider.short_tag().to_string());
                        col = col.push(
                            button(
                                row![
                                    text(truncate_ascii(&tr.display_line(), 28))
                                        .size(9)
                                        .width(Length::Fill),
                                    text(dur).size(8).color(TEXT_MUTED),
                                ]
                                .spacing(3)
                                .align_y(Alignment::Center),
                            )
                            .width(Length::Fill)
                            .padding([2, 4])
                            .style(row_style(false, i % 2 == 1))
                            .on_press(Message::YouTubePlayTrackFromList(i)),
                        );
                    }
                }
                scrollable(col).height(Length::Fill).into()
            }
        };

        column![
            auth_row,
            sub_tabs,
            search_row,
            container(body)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(3)
                .style(lcd_well_style),
        ]
        .spacing(3)
        .height(Length::Fill)
        .into()
    }

    fn view_skins_panel(&self) -> Element<'_, Message> {
        let top = row![
            button(text("LOCAL").size(8))
                .width(Length::Fill)
                .padding([2, 4])
                .style(keycap_style(self.skins_view == SkinsPanelView::Local))
                .on_press(Message::SelectSkinsView(SkinsPanelView::Local)),
            button(text("MUSEUM").size(8))
                .width(Length::Fill)
                .padding([2, 4])
                .style(keycap_style(self.skins_view == SkinsPanelView::Museum))
                .on_press(Message::SelectSkinsView(SkinsPanelView::Museum)),
            button(text("LOAD .WSZ").size(8))
                .padding([2, 5])
                .style(keycap_style(false))
                .on_press(Message::OpenWszSkinDialog),
        ]
        .spacing(2)
        .align_y(Alignment::Center);

        let body: Element<'_, Message> = match self.skins_view {
            SkinsPanelView::Local => {
                let mut col = column![text("INSTALLED .WSZ SKINS").size(8).color(AMBER)].spacing(2);
                for (idx, item) in self.skins.iter().enumerate() {
                    let active = idx == self.active_skin_idx;
                    let tag = if item.path.is_none() { "built-in" } else { "wsz" };
                    col = col.push(
                        button(
                            row![
                                text(truncate_ascii(&item.skin.name, 26))
                                    .size(9)
                                    .width(Length::Fill),
                                text(tag).size(7).color(TEXT_MUTED),
                            ]
                            .spacing(3)
                            .align_y(Alignment::Center),
                        )
                        .width(Length::Fill)
                        .padding([3, 5])
                        .style(row_style(active, idx % 2 == 1))
                        .on_press(Message::SelectLoadedSkin(idx)),
                    );
                }
                scrollable(col).height(Length::Fill).into()
            }
            SkinsPanelView::Museum => {
                let search = row![
                    text_input("Archive.org skins...", &self.museum_query)
                        .on_input(Message::MuseumQueryInput)
                        .on_submit(Message::MuseumSearchSubmit)
                        .padding([3, 5])
                        .size(9)
                        .style(search_input_style)
                        .width(Length::Fill),
                    button(text(if self.museum_loading { ".." } else { "GO" }).size(8))
                        .padding([3, 5])
                        .style(keycap_style(false))
                        .on_press(Message::MuseumSearchSubmit),
                    button(text("TOP").size(8))
                        .padding([3, 5])
                        .style(keycap_style(false))
                        .on_press(Message::MuseumLoadPopular),
                ]
                .spacing(2);

                let mut list = column![].spacing(2);
                if let Some(ref err) = self.museum_error {
                    list = list.push(text(err).size(8).color(PEAK_RED));
                }
                if self.museum_results.is_empty() {
                    list = list.push(
                        text(if self.museum_loading {
                            "Searching Archive.org winampskins..."
                        } else {
                            "Click TOP or search to install real community .wsz skins in 1 click."
                        })
                        .size(8)
                        .color(TEXT_MUTED),
                    );
                } else {
                    for (idx, item) in self.museum_results.iter().enumerate() {
                        let is_dl =
                            self.museum_downloading.as_deref() == Some(item.identifier.as_str());
                        let dl_btn = if is_dl {
                            button(text("..").size(8))
                                .padding([2, 5])
                                .style(keycap_style(true))
                        } else {
                            button(text("GET").size(8))
                                .padding([2, 5])
                                .style(keycap_style(false))
                                .on_press(Message::MuseumDownloadSkin(idx))
                        };
                        list = list.push(
                            row![
                                text(truncate_ascii(&item.title, 25))
                                    .size(9)
                                    .width(Length::Fill),
                                dl_btn,
                            ]
                            .spacing(3)
                            .align_y(Alignment::Center),
                        );
                    }
                }
                column![search, scrollable(list).height(Length::Fill)]
                    .spacing(3)
                    .height(Length::Fill)
                    .into()
            }
        };

        column![
            top,
            container(body)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(3)
                .style(lcd_well_style),
        ]
        .spacing(3)
        .height(Length::Fill)
        .into()
    }

    /// Granular Options panel (Scaling % 50..300 in 1% increments, Texture Filtering Crisp/Smooth,
    /// Audio Quality, Normalization, Autoplay, Module & Mode toggles).
    fn view_opts_panel(&self) -> Element<'_, Message> {
        let base_sz = self.desired_window_size();
        let scaled_w = (base_sz.width * self.scale_factor()).round() as u32;
        let scaled_h = (base_sz.height * self.scale_factor()).round() as u32;

        let scale_header = row![
            text("SCALE").size(8).color(AMBER),
            space::horizontal(),
            text(format!("{}% ({scaled_w}x{scaled_h})", self.scale_percent))
                .size(8)
                .color(MINT),
            button(text("100%").size(7))
                .padding([1, 4])
                .style(keycap_style(self.scale_percent == 100))
                .on_press(Message::SetScalePercent(100)),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let scale_slider = slider(
            MIN_SCALE_PERCENT..=MAX_SCALE_PERCENT,
            self.scale_percent,
            Message::SetScalePercent,
        )
        .step(1u16)
        .style(hw_slider_style)
        .width(Length::Fill);

        let fine_steps = row![
            button(text("-10").size(7).align_x(Alignment::Center).width(Length::Fill))
                .width(Length::Fill)
                .padding([2, 2])
                .style(keycap_style(false))
                .on_press(Message::AdjustScalePercent(-10)),
            button(text("-5").size(7).align_x(Alignment::Center).width(Length::Fill))
                .width(Length::Fill)
                .padding([2, 2])
                .style(keycap_style(false))
                .on_press(Message::AdjustScalePercent(-5)),
            button(text("-1").size(7).align_x(Alignment::Center).width(Length::Fill))
                .width(Length::Fill)
                .padding([2, 2])
                .style(keycap_style(false))
                .on_press(Message::AdjustScalePercent(-1)),
            button(text("+1").size(7).align_x(Alignment::Center).width(Length::Fill))
                .width(Length::Fill)
                .padding([2, 2])
                .style(keycap_style(false))
                .on_press(Message::AdjustScalePercent(1)),
            button(text("+5").size(7).align_x(Alignment::Center).width(Length::Fill))
                .width(Length::Fill)
                .padding([2, 2])
                .style(keycap_style(false))
                .on_press(Message::AdjustScalePercent(5)),
            button(text("+10").size(7).align_x(Alignment::Center).width(Length::Fill))
                .width(Length::Fill)
                .padding([2, 2])
                .style(keycap_style(false))
                .on_press(Message::AdjustScalePercent(10)),
        ]
        .spacing(2);

        let mut presets_row1 = row![].spacing(2);
        let mut presets_row2 = row![].spacing(2);
        for (i, &pct) in SCALE_PRESETS.iter().enumerate() {
            let btn = button(
                text(format!("{pct}%"))
                    .size(7)
                    .align_x(Alignment::Center)
                    .width(Length::Fill),
            )
            .width(Length::Fill)
            .padding([2, 2])
            .style(keycap_style(self.scale_percent == pct))
            .on_press(Message::SetScalePercent(pct));
            if i < 4 {
                presets_row1 = presets_row1.push(btn);
            } else {
                presets_row2 = presets_row2.push(btn);
            }
        }

        let filter_row = row![
            button(
                text("CRISP (NEAREST)")
                    .size(8)
                    .align_x(Alignment::Center)
                    .width(Length::Fill)
            )
            .width(Length::Fill)
            .padding([3, 4])
            .style(keycap_style(!self.smooth_filter))
            .on_press(Message::SetSmoothFilter(false)),
            button(
                text("SMOOTH (LINEAR)")
                    .size(8)
                    .align_x(Alignment::Center)
                    .width(Length::Fill)
            )
            .width(Length::Fill)
            .padding([3, 4])
            .style(keycap_style(self.smooth_filter))
            .on_press(Message::SetSmoothFilter(true)),
        ]
        .spacing(3);

        let mut quality_row = row![].spacing(2);
        for tier in QualityTier::ALL {
            quality_row = quality_row.push(
                button(
                    text(tier.short_label())
                        .size(7)
                        .align_x(Alignment::Center)
                        .width(Length::Fill),
                )
                .width(Length::Fill)
                .padding([2, 2])
                .style(keycap_style(self.quality == tier))
                .on_press(Message::SelectQuality(tier)),
            );
        }

        let audio_flags = row![
            button(
                text(if self.normalize { "NORM: ON" } else { "NORM: OFF" })
                    .size(7)
                    .align_x(Alignment::Center)
                    .width(Length::Fill)
            )
            .width(Length::Fill)
            .padding([2, 3])
            .style(keycap_style(self.normalize))
            .on_press(Message::ToggleNormalize),
            button(
                text(if self.autoplay { "AUTO: ON" } else { "AUTO: OFF" })
                    .size(7)
                    .align_x(Alignment::Center)
                    .width(Length::Fill)
            )
            .width(Length::Fill)
            .padding([2, 3])
            .style(keycap_style(self.autoplay))
            .on_press(Message::ToggleAutoplay),
            button(
                text(if self.time_remaining {
                    "TIME: REM"
                } else {
                    "TIME: ELAP"
                })
                .size(7)
                .align_x(Alignment::Center)
                .width(Length::Fill)
            )
            .width(Length::Fill)
            .padding([2, 3])
            .style(keycap_style(self.time_remaining))
            .on_press(Message::ToggleTimeMode),
        ]
        .spacing(2);

        let mode_row = row![
            button(
                text("CLASSIC .WSZ")
                    .size(8)
                    .align_x(Alignment::Center)
                    .width(Length::Fill)
            )
            .width(Length::Fill)
            .padding([3, 4])
            .style(keycap_style(self.ui_mode == UiMode::Classic))
            .on_press(Message::SetMode(UiMode::Classic)),
            button(
                text("MODERNIZED")
                    .size(8)
                    .align_x(Alignment::Center)
                    .width(Length::Fill)
            )
            .width(Length::Fill)
            .padding([3, 4])
            .style(keycap_style(self.ui_mode == UiMode::Modernized))
            .on_press(Message::SetMode(UiMode::Modernized)),
        ]
        .spacing(3);

        scrollable(
            column![
                container(
                    column![scale_header, scale_slider, fine_steps, presets_row1, presets_row2]
                        .spacing(3)
                )
                .padding(4)
                .width(Length::Fill)
                .style(lcd_well_style),
                container(
                    column![
                        text("TEXTURE FILTERING (SCALING)").size(8).color(AMBER),
                        filter_row,
                    ]
                    .spacing(3)
                )
                .padding(4)
                .width(Length::Fill)
                .style(lcd_well_style),
                container(
                    column![
                        text("AUDIO QUALITY & PLAYBACK").size(8).color(AMBER),
                        quality_row,
                        audio_flags,
                    ]
                    .spacing(3)
                )
                .padding(4)
                .width(Length::Fill)
                .style(lcd_well_style),
                container(
                    column![
                        text("PLAYER MODE").size(8).color(AMBER),
                        mode_row,
                    ]
                    .spacing(3)
                )
                .padding(4)
                .width(Length::Fill)
                .style(lcd_well_style),
            ]
            .spacing(4),
        )
        .height(Length::Fill)
        .into()
    }

    // ---------- Authentic Classic Winamp `.wsz` Mode ----------

    fn view_classic(&self) -> Element<'_, Message> {
        let logical_h = self.active_skin().logical_height(&self.classic_state_cache);
        let disp_w = WINAMP_WIDTH as f32;
        let disp_h = logical_h as f32;
        let (bars, peaks, osc) = self.current_vis();

        let filter = if self.smooth_filter {
            iced::widget::image::FilterMethod::Linear
        } else {
            iced::widget::image::FilterMethod::Nearest
        };

        // Layer 0: Cached native 1x Winamp Classic skin image scaled by iced `scale_factor`
        // using the user-selected Crisp (Nearest) or Smooth (Linear) texture filter.
        let skin_layer: Element<'_, Message> = iced::widget::image(self.classic_frame.clone())
            .width(disp_w)
            .height(disp_h)
            .filter_method(filter)
            .into();

        // Layer 1: Live 30fps VISCOLOR.TXT visualizer + interactive hit/drag/wheel canvas on top.
        let vis_overlay: Element<'_, Message> = canvas(ClassicViewport {
            skin: Arc::clone(self.active_skin()),
            state: self.classic_state_cache.clone(),
            bars,
            peaks,
            osc,
        })
        .width(disp_w)
        .height(disp_h)
        .into();

        if self.classic_overlay == ClassicOverlay::None {
            return stack![skin_layer, vis_overlay]
                .width(disp_w)
                .height(disp_h)
                .into();
        }

        // Overlay card stays right inside Classic Winamp mode (never switches to Modernized!)
        let nav_bar = row![
            button(text("MENU").size(7))
                .padding([2, 4])
                .style(keycap_style(self.classic_overlay == ClassicOverlay::Menu))
                .on_press(Message::SetClassicOverlay(ClassicOverlay::Menu)),
            button(text("SP").size(7))
                .padding([2, 4])
                .style(keycap_style(self.classic_overlay == ClassicOverlay::Spotify))
                .on_press(Message::SetClassicOverlay(ClassicOverlay::Spotify)),
            button(text("YT").size(7))
                .padding([2, 4])
                .style(keycap_style(self.classic_overlay == ClassicOverlay::YouTube))
                .on_press(Message::SetClassicOverlay(ClassicOverlay::YouTube)),
            button(text("SKIN").size(7))
                .padding([2, 4])
                .style(keycap_style(self.classic_overlay == ClassicOverlay::Skins))
                .on_press(Message::SetClassicOverlay(ClassicOverlay::Skins)),
            button(text("OPTS").size(7))
                .padding([2, 4])
                .style(keycap_style(self.classic_overlay == ClassicOverlay::Opts))
                .on_press(Message::SetClassicOverlay(ClassicOverlay::Opts)),
            space::horizontal(),
            button(text("X").size(7))
                .padding([2, 5])
                .style(keycap_style(false))
                .on_press(Message::CloseClassicOverlay),
        ]
        .spacing(2)
        .align_y(Alignment::Center);

        let sp_menu_lbl = if matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. }) {
            "Spotify Library"
        } else {
            "Sign in to Spotify"
        };

        let card_body: Element<'_, Message> = match self.classic_overlay {
            ClassicOverlay::Menu => column![
                row![
                    button(text(sp_menu_lbl).size(8))
                        .width(Length::Fill)
                        .padding([4, 5])
                        .style(keycap_style(true))
                        .on_press(Message::QuickStartSpotify),
                    button(text("YouTube / Mixes").size(8))
                        .width(Length::Fill)
                        .padding([4, 5])
                        .style(keycap_style(false))
                        .on_press(Message::SetClassicOverlay(ClassicOverlay::YouTube)),
                ]
                .spacing(3),
                row![
                    button(text("Add Local Music").size(8))
                        .width(Length::Fill)
                        .padding([4, 5])
                        .style(keycap_style(false))
                        .on_press(Message::OpenAudioFiles),
                    button(text("Browse / Load Skins").size(8))
                        .width(Length::Fill)
                        .padding([4, 5])
                        .style(keycap_style(false))
                        .on_press(Message::SetClassicOverlay(ClassicOverlay::Skins)),
                ]
                .spacing(3),
                row![
                    button(text(format!("Opts / Scale ({}%)", self.scale_percent)).size(8))
                        .width(Length::Fill)
                        .padding([4, 5])
                        .style(keycap_style(false))
                        .on_press(Message::SetClassicOverlay(ClassicOverlay::Opts)),
                    button(
                        text(if self.smooth_filter {
                            "Filter: Smooth"
                        } else {
                            "Filter: Crisp"
                        })
                        .size(8)
                    )
                    .width(Length::Fill)
                    .padding([4, 5])
                    .style(keycap_style(self.smooth_filter))
                    .on_press(Message::ToggleSmoothFilter),
                ]
                .spacing(3),
                row![
                    button(text(format!("Quality: {}", self.quality.short_label())).size(8))
                        .width(Length::Fill)
                        .padding([4, 5])
                        .style(keycap_style(false))
                        .on_press(Message::CycleQuality),
                    button(text("Modernized Mode").size(8))
                        .width(Length::Fill)
                        .padding([4, 5])
                        .style(keycap_style(false))
                        .on_press(Message::SetMode(UiMode::Modernized)),
                ]
                .spacing(3),
            ]
            .spacing(3)
            .into(),
            ClassicOverlay::Spotify => self.view_spotify_panel(),
            ClassicOverlay::YouTube => self.view_youtube_panel(),
            ClassicOverlay::Skins => self.view_skins_panel(),
            ClassicOverlay::Opts => self.view_opts_panel(),
            ClassicOverlay::None => space::horizontal().into(),
        };

        let card_height = if self.classic_overlay == ClassicOverlay::Menu {
            Length::Shrink
        } else {
            Length::Fixed(256.0)
        };

        let menu_card = container(column![nav_bar, card_body].spacing(4))
            .width(264)
            .height(card_height)
            .padding(5)
            .style(classic_menu_card_style);

        let framed_card = container(menu_card)
            .padding(1)
            .style(classic_card_frame_style);

        let backdrop = mouse_area(
            container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fill)
                .style(classic_backdrop_style),
        )
        .on_press(Message::CloseClassicOverlay)
        .on_right_press(Message::CloseClassicOverlay);

        let centered_card = container(
            mouse_area(framed_card)
                .on_press(Message::Noop)
                .on_right_press(Message::Noop),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);

        stack![skin_layer, vis_overlay, backdrop, centered_card]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

fn truncate_ascii(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let mut out = String::new();
    for _ in 0..max_chars {
        match chars.next() {
            Some(c) => out.push(c),
            None => return out,
        }
    }
    if chars.next().is_some() && max_chars >= 2 {
        out.pop();
        out.push_str("..");
    }
    out
}

fn fmt_mmss(total_secs: u32) -> String {
    let m = total_secs / 60;
    let s = total_secs % 60;
    format!("{m:02}:{s:02}")
}

fn initial_window_size(cli: &CliArgs) -> Size {
    let saved = AppSettings::load();
    let mode = if cli.skin_path.is_some() {
        cli.force_mode.unwrap_or(UiMode::Classic)
    } else {
        cli.force_mode.unwrap_or(saved.ui_mode)
    };
    match mode {
        UiMode::Modernized => {
            let h = match (saved.classic_show_eq, saved.classic_show_pl) {
                (true, true) => MODERN_FULL_H,
                (true, false) | (false, true) => MODERN_MAIN_H + MODERN_EQ_H,
                (false, false) => MODERN_MAIN_H + MODERN_TABS_H,
            };
            Size::new(MODERN_WIDTH, h)
        }
        UiMode::Classic => {
            let mut lh = MAIN_HEIGHT;
            if saved.classic_show_eq {
                lh += EQ_HEIGHT;
            }
            if saved.classic_show_pl {
                lh += PL_HEIGHT;
            }
            Size::new(WINAMP_WIDTH as f32, lh as f32)
        }
    }
}

fn main() -> iced::Result {
    let cli = parse_cli_args();
    let start_size = initial_window_size(&cli);
    if let Some(ms) = cli.exit_after_ms {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            if let Some(hook) = EXIT_SHUTDOWN_HOOK
                .get()
                .and_then(|m| m.lock().ok())
                .and_then(|mut g| g.take())
            {
                hook.shutdown();
            }
            std::process::exit(0);
        });
    }

    iced::application(AudiaApp::boot, AudiaApp::update, AudiaApp::view)
        .title("Audia")
        .theme(Theme::Dark)
        .style(AudiaApp::app_style)
        .scale_factor(AudiaApp::scale_factor)
        .transparent(true)
        .decorations(false)
        .resizable(false)
        .window_size(start_size)
        .subscription(AudiaApp::subscription)
        .run()
}
