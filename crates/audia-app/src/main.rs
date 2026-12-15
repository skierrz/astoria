#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
//! Audia - Lightweight, frameless, cross-platform desktop audio instrument in pure Rust.
//!
//! Features:
//! - Zero console popup on Windows; frameless, non-resizable, desktop-DPI scaled window
//! - Compact Modernized Winamp unified shell + 100% pure Classic Winamp (`.wsz`) mode
//!   with 1x default scale (`275` logical px), instant 1x/2x toggle, transparent `REGION.TXT`
//!   cutouts, authentic pressed bitmaps, and floating Classic options menu
//! - Persisted settings (`settings.json`), local `.wsz` skin library, and 1-click Archive.org
//!   Winamp Skin Museum browser
//! - Native Spotify Premium OAuth PKCE, YouTube / YouTube Music, and local audio playback
//! - Shared 10-band biquad EQ and live 512-pt FFT spectrum/oscilloscope across all sources

mod settings;
mod skin_museum;
mod theme;
mod widgets;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use audia_audio::{
    AudioEngine, AudioSnapshot, EqSettings, MediaCommand, MediaTrackMeta, OsMediaControls,
    PlayState, EQ_BAND_LABELS,
};
use audia_providers::{
    is_supported_audio_path, is_wsz_path, scan_local_folder, track_from_local_path, ProviderId,
    QualityTier, Track, TrackSource,
};
use audia_spotify::{SpotifyAuthState, SpotifyManager, SpotifySnapshot};
use audia_wsz::{
    ClassicHit, ClassicPlayState, ClassicRenderState, ClassicTrackRow, ClassicVisMode, WszSkin,
    EQ_HEIGHT, MAIN_HEIGHT, PL_HEIGHT, WINAMP_WIDTH,
};
use audia_youtube::{YouTubeAuthState, YouTubeManager, YouTubeSnapshot};
use iced::keyboard::{self, key::Named, Key};
use iced::widget::{
    button, canvas, column, container, mouse_area, row, scrollable, slider, space, stack, text,
    text_input, vertical_slider,
};
use iced::{window, Alignment, Color, Element, Event, Length, Size, Subscription, Task, Theme};

use settings::{cache_skin_file, discover_cached_skins, AppSettings, UiMode};
use skin_museum::{default_base_skin_path, MuseumSkinEntry};
use theme::{
    chassis_style, classic_backdrop_style, classic_menu_card_style, eq_fader_style,
    hw_slider_style, keycap_style, lcd_well_style, panel_style, row_style, search_input_style,
    tab_style, transparent_style, AMBER, CHASSIS_BG, MINT, PEAK_RED, TEXT_MUTED, TEXT_PRIMARY,
};
use widgets::{visualizer_canvas, ClassicViewport};

const MODERN_WIDTH: f32 = 500.0;
const MODERN_FULL_H: f32 = 496.0;
const MODERN_COMPACT_H: f32 = 176.0;
const MODERN_SHADE_H: f32 = 40.0;

const EQ_PRESETS: [(&str, [f32; 10]); 5] = [
    ("FLAT", [0.0; 10]),
    ("WARM", [2.5, 2.0, 1.0, 0.0, -0.5, 0.0, 1.0, 2.0, 2.5, 1.5]),
    ("BASS", [6.0, 5.0, 3.0, 1.0, 0.0, 0.0, 0.5, 1.5, 2.0, 1.0]),
    ("VOCAL", [-2.0, -1.0, 0.0, 2.5, 4.0, 4.0, 2.0, 0.0, -1.0, -2.0]),
    ("ROCK", [4.0, 3.0, 1.0, -1.0, -1.5, 0.5, 2.5, 3.5, 4.0, 3.5]),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawerTab {
    YouTube,
    Spotify,
    Queue,
    Eq,
    Skins,
    Sources,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveBackend {
    Local,
    Spotify,
    YouTube,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YouTubeSubMode {
    Regular,
    Music,
    Library,
}

#[derive(Debug, Clone)]
pub enum Message {
    Noop,
    Tick,
    WindowRawId(u64),
    DragWindow,
    MinimizeWindow,
    CloseWindow,
    ToggleMode,
    SwitchToModernTab(DrawerTab),
    ToggleShade,
    ToggleQualityMenu,
    SelectQuality(QualityTier),
    CycleQuality,
    QuickStartSpotify,
    DefaultBaseSkinReady(Result<PathBuf, String>),
    SelectDrawerTab(DrawerTab),
    ToggleDrawer,
    ToggleVisMode,
    ToggleSmoothFilter,
    ToggleClassicScale,
    ToggleTimeMode,
    ToggleClassicMenu,
    CloseClassicMenu,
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
    OpenAudioFiles,
    OpenAudioFolder,
    ClearQueue,
    OpenWszSkinDialog,
    SelectLoadedSkin(usize),
    ToggleClassicEq,
    ToggleClassicPl,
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
    SpotifySearchInput(String),
    SpotifySearchSubmit,
    SpotifyLoadLiked,
    SpotifyLoadRecent,
    SpotifyRefreshPlaylists,
    SpotifyOpenPlaylist(usize),
    SpotifyPlayTrackFromList(usize),
    SpotifyQueueAllActive,
    SpotifyStartRadio,
    SpotifyToggleDevices,
    SpotifyRefreshDevices,
    SpotifyTransferDevice(String),
    // YouTube & YouTube Music messages
    YouTubeSignIn,
    YouTubeCancelSignIn,
    YouTubeSignOut,
    YouTubeSelectSubMode(YouTubeSubMode),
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
    force_scale: Option<u32>,
}

fn parse_cli_args() -> CliArgs {
    let mut out = CliArgs {
        exit_after_ms: None,
        skin_path: None,
        audio_files: Vec::new(),
        force_mode: None,
        force_scale: None,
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
                out.force_scale = Some(1);
            }
            "--2x" => {
                out.force_scale = Some(2);
            }
            "--scale" => {
                if let Some(v) = args.next() {
                    if let Ok(s) = v.parse::<u32>() {
                        out.force_scale = Some(if s >= 2 { 2 } else { 1 });
                    }
                }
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
    sp_devices_open: bool,

    youtube: YouTubeManager,
    yt_snap: YouTubeSnapshot,
    last_yt_finished_seq: u64,
    yt_query: String,
    yt_submode: YouTubeSubMode,
    yt_home_requested: bool,

    active_backend: ActiveBackend,

    ui_mode: UiMode,
    classic_scale: u32,
    shade_mode: bool,
    drawer_open: bool,
    drawer_tab: DrawerTab,
    quality_menu_open: bool,
    classic_menu_open: bool,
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
    prefer_builtin_skin: bool,
    user_overrode_skin: bool,
    classic_show_eq: bool,
    classic_show_pl: bool,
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
        let spotify = SpotifyManager::start(audio.shared_bus());
        let youtube = YouTubeManager::start(audio.shared_bus());

        let default_skin = Arc::new(WszSkin::default_clean_room());
        let mut skins = vec![LoadedSkin {
            skin: default_skin,
            path: None,
        }];

        // Discover cached .wsz skins in local data directory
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
        let classic_scale = cli.force_scale.unwrap_or(saved.classic_scale);
        let mut status_line =
            "Ready. Sign into Spotify, browse Skin Museum, or drop audio / .wsz skins.".to_string();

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
        spotify.set_quality(saved.quality);
        spotify.set_normalize(saved.normalize);
        spotify.set_autoplay(saved.autoplay);
        spotify.set_shuffle(saved.shuffle);
        spotify.set_repeat(saved.repeat, false);
        youtube.set_quality(saved.quality);

        let mut app = Self {
            audio,
            media_controls,
            local_snap: AudioSnapshot::default(),
            last_local_finished_seq: 0,
            spotify,
            sp_snap: SpotifySnapshot::default(),
            last_sp_finished_seq: 0,
            last_sp_autoplay_seq: 0,
            sp_search_query: String::new(),
            sp_devices_open: false,
            youtube,
            yt_snap: YouTubeSnapshot::default(),
            last_yt_finished_seq: 0,
            yt_query: String::new(),
            yt_submode: YouTubeSubMode::Regular,
            yt_home_requested: false,
            active_backend: ActiveBackend::Local,
            ui_mode,
            classic_scale,
            shade_mode: false,
            drawer_open: true,
            drawer_tab: DrawerTab::Spotify,
            quality_menu_open: false,
            classic_menu_open: false,
            smooth_filter: saved.smooth_filter,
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
            prefer_builtin_skin,
            user_overrode_skin,
            classic_show_eq: saved.classic_show_eq,
            classic_show_pl: saved.classic_show_pl,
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
            app.drawer_tab = DrawerTab::Queue;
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
            classic_scale: self.classic_scale,
            smooth_filter: self.smooth_filter,
            classic_show_eq: self.classic_show_eq,
            classic_show_pl: self.classic_show_pl,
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

    fn desired_window_size(&self) -> Size {
        match self.ui_mode {
            UiMode::Modernized => {
                let h = if self.shade_mode {
                    MODERN_SHADE_H
                } else if !self.drawer_open {
                    MODERN_COMPACT_H + if self.quality_menu_open { 34.0 } else { 0.0 }
                } else {
                    MODERN_FULL_H + if self.quality_menu_open { 34.0 } else { 0.0 }
                };
                Size::new(MODERN_WIDTH, h)
            }
            UiMode::Classic => {
                let scale = self.classic_scale.max(1);
                let mut lh = self.active_skin().logical_height(&self.classic_state_cache);
                if self.classic_menu_open && lh < 136 {
                    lh = 136;
                }
                Size::new((WINAMP_WIDTH * scale) as f32, (lh * scale) as f32)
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
                "VORBIS".to_string(),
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
                    format!("{}  |  {}", np.album, dev)
                } else {
                    format!("{}  |  {}  |  {}", np.artist, np.album, dev)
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
                    format!("{}  |  {}", np.artist, tag)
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
                format!("{}  |  {}", t.album, t.provider.short_tag())
            } else {
                format!("{}  |  {}  |  {}", t.artist, t.album, t.provider.short_tag())
            };
            return (t.title.clone(), sub, t.display_line().to_ascii_uppercase());
        }
        (
            "No track loaded".to_string(),
            "Click Spotify / YouTube in playlist or right-click for menu".to_string(),
            "AUDIA - CLICK PLAYLIST TO SIGN IN OR DROP AUDIO / .WSZ".to_string(),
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
                    self.classic_menu_open = false;
                }
                self.status_line = if warn_count == 0 {
                    format!("Loaded .wsz skin: {name}")
                } else {
                    format!("Loaded .wsz skin: {name} ({warn_count} minor fallback)")
                };
                self.rebuild_classic_static_frame();
                self.persist_settings_now();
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
            let sp_row = if matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. }) {
                "OPEN SPOTIFY LIBRARY".to_string()
            } else {
                "SIGN IN TO SPOTIFY".to_string()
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
                    label: "SWITCH TO MODERNIZED MODE / SKINS".to_string(),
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
            show_eq: self.classic_show_eq,
            show_pl: self.classic_show_pl,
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
        let render_scale = if self.smooth_filter && self.classic_scale > 1 {
            1
        } else {
            self.classic_scale.max(1)
        };
        let img = self.active_skin().render_static_scaled(&st, render_scale);
        self.classic_frame =
            iced::widget::image::Handle::from_rgba(img.width, img.height, img.pixels);
        self.classic_state_cache = st;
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
                    // Trigger Spotify Autoplay or YouTube endless Mix continuation at end of queue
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
        // Pre-fetch next page of endless YouTube mix when nearing the end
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
            ClassicHit::ToggleEq => self.update(Message::ToggleClassicEq),
            ClassicHit::TogglePl => self.update(Message::ToggleClassicPl),
            ClassicHit::ToggleVis => self.update(Message::ToggleVisMode),
            ClassicHit::ToggleTimeMode => self.update(Message::ToggleTimeMode),
            ClassicHit::ClutterDoubleSize => self.update(Message::ToggleClassicScale),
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
            ClassicHit::EqPresets => {
                self.eq_preset_idx = (self.eq_preset_idx + 1) % EQ_PRESETS.len();
                self.update(Message::ApplyEqPreset(self.eq_preset_idx))
            }
            ClassicHit::EqPreamp(db) => self.update(Message::SetPreamp(db)),
            ClassicHit::EqBand(band, db) => self.update(Message::SetEqBand(band, db)),
            ClassicHit::PlaylistRow(idx) => {
                if self.queue.is_empty() {
                    match idx {
                        0 => self.update(Message::QuickStartSpotify),
                        1 => self.update(Message::SwitchToModernTab(DrawerTab::YouTube)),
                        2 => self.update(Message::SwitchToModernTab(DrawerTab::Skins)),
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
                self.sync_os_media_controls();
            }
            Message::DragWindow => return window::latest().and_then(window::drag),
            Message::MinimizeWindow => {
                return window::latest().and_then(|id| window::minimize(id, true));
            }
            Message::CloseWindow => {
                if self.settings_dirty {
                    self.persist_settings_now();
                }
                return window::latest().and_then(window::close);
            }
            Message::Tick => {
                self.local_snap = self.audio.snapshot();
                let prev_sp_uri = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone());
                let prev_yt_uri = self.yt_snap.now_playing.as_ref().map(|n| n.uri.clone());
                let prev_yt_count = self.yt_snap.active_tracks.len();
                self.sp_snap = self.spotify.snapshot();
                self.yt_snap = self.youtube.snapshot();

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

                // Auto-switch active backend if user starts playing via Spotify Connect or YouTube URL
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

                // Append newly fetched endless YouTube Mix continuation tracks to queue if playing that mix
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

                if self.current_play_state() == PlayState::Playing {
                    self.marquee_tick = self.marquee_tick.wrapping_add(1);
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

                self.sync_os_media_controls();

                if self.settings_dirty
                    && self.last_settings_save.elapsed() >= Duration::from_millis(450)
                {
                    self.persist_settings_now();
                }

                if self.ui_mode == UiMode::Classic {
                    let cur_sec = self.current_elapsed_secs() as u32;
                    let cur_marquee = self.marquee_tick / 3;
                    let new_sp_uri = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone());
                    let new_yt_uri = self.yt_snap.now_playing.as_ref().map(|n| n.uri.clone());
                    let marquee_scrolls = self.classic_state_cache.track_marquee.chars().count() > 30;
                    if cur_sec != self.last_classic_clock_sec
                        || (marquee_scrolls && cur_marquee != self.last_classic_marquee_step)
                        || prev_sp_uri != new_sp_uri
                        || prev_yt_uri != new_yt_uri
                    {
                        self.rebuild_classic_static_frame();
                    }
                }
            }
            Message::ToggleMode => {
                self.ui_mode = match self.ui_mode {
                    UiMode::Modernized => UiMode::Classic,
                    UiMode::Classic => UiMode::Modernized,
                };
                self.quality_menu_open = false;
                self.classic_menu_open = false;
                self.classic_pressed = None;
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
                self.persist_settings_now();
                return self.sync_window_size();
            }
            Message::SwitchToModernTab(tab) => {
                self.ui_mode = UiMode::Modernized;
                self.classic_menu_open = false;
                self.classic_pressed = None;
                self.shade_mode = false;
                self.drawer_open = true;
                self.drawer_tab = tab;
                if tab == DrawerTab::YouTube {
                    self.ensure_youtube_loaded();
                }
                self.persist_settings_now();
                return self.sync_window_size();
            }
            Message::ToggleShade => {
                self.shade_mode = !self.shade_mode;
                self.quality_menu_open = false;
                self.classic_menu_open = false;
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
                return self.sync_window_size();
            }
            Message::ToggleQualityMenu => {
                self.quality_menu_open = !self.quality_menu_open;
                return self.sync_window_size();
            }
            Message::SelectQuality(q) => {
                self.quality = q;
                self.quality_menu_open = false;
                self.spotify.set_quality(q);
                self.youtube.set_quality(q);
                self.status_line = format!("Playback quality set to {}", q.label());
                self.persist_settings_now();
                return self.sync_window_size();
            }
            Message::CycleQuality => {
                let idx = QualityTier::ALL
                    .iter()
                    .position(|&t| t == self.quality)
                    .unwrap_or(0);
                let next = QualityTier::ALL[(idx + 1) % QualityTier::ALL.len()];
                self.quality = next;
                self.spotify.set_quality(next);
                self.youtube.set_quality(next);
                self.status_line = format!("Playback quality set to {}", next.label());
                self.persist_settings_now();
            }
            Message::QuickStartSpotify => {
                self.classic_menu_open = false;
                self.classic_pressed = None;
                self.ui_mode = UiMode::Modernized;
                self.shade_mode = false;
                self.drawer_open = true;
                self.drawer_tab = DrawerTab::Spotify;
                if matches!(
                    self.sp_snap.auth,
                    SpotifyAuthState::SignedOut | SpotifyAuthState::Error(_)
                ) {
                    self.spotify.sign_in_oauth();
                    self.status_line = "Opening browser for Spotify OAuth sign-in...".to_string();
                }
                self.persist_settings_now();
                return self.sync_window_size();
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
                if self.drawer_open && self.drawer_tab == tab {
                    self.drawer_open = false;
                } else {
                    self.drawer_open = true;
                    self.drawer_tab = tab;
                    if tab == DrawerTab::YouTube {
                        self.ensure_youtube_loaded();
                    }
                }
                return self.sync_window_size();
            }
            Message::ToggleDrawer => {
                self.drawer_open = !self.drawer_open;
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
                self.smooth_filter = !self.smooth_filter;
                self.status_line = if self.smooth_filter {
                    "Classic filter: Smooth (Linear)".to_string()
                } else {
                    format!("Classic filter: Crisp {}x (Nearest)", self.classic_scale)
                };
                self.persist_settings_now();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::ToggleClassicScale => {
                self.classic_scale = if self.classic_scale == 1 { 2 } else { 1 };
                self.status_line = format!(
                    "Classic scale: {}x ({} logical px)",
                    self.classic_scale,
                    WINAMP_WIDTH * self.classic_scale
                );
                self.persist_settings_now();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                    return self.sync_window_size();
                }
            }
            Message::ToggleTimeMode => {
                self.time_remaining = !self.time_remaining;
                self.persist_settings_now();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::ToggleClassicMenu => {
                self.classic_menu_open = !self.classic_menu_open;
                self.classic_pressed = None;
                if self.ui_mode == UiMode::Classic {
                    return self.sync_window_size();
                }
            }
            Message::CloseClassicMenu => {
                if self.classic_menu_open {
                    self.classic_menu_open = false;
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
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::ToggleRepeat => {
                self.repeat = !self.repeat;
                self.spotify.set_repeat(self.repeat, false);
                self.persist_settings_now();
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
                    self.status_line = format!("EQ preset applied: {name}");
                    self.persist_settings_now();
                    if self.ui_mode == UiMode::Classic {
                        self.rebuild_classic_static_frame();
                    }
                }
            }
            Message::OpenAudioFiles => {
                self.classic_menu_open = false;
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
                self.classic_menu_open = false;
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
                    self.classic_menu_open = false;
                    self.rebuild_classic_static_frame();
                    self.persist_settings_now();
                    return self.sync_window_size();
                }
            }
            Message::ToggleClassicEq => {
                self.classic_show_eq = !self.classic_show_eq;
                self.rebuild_classic_static_frame();
                self.persist_settings_now();
                return self.sync_window_size();
            }
            Message::ToggleClassicPl => {
                self.classic_show_pl = !self.classic_show_pl;
                self.rebuild_classic_static_frame();
                self.persist_settings_now();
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
                self.museum_loading = true;
                self.museum_error = None;
                let q = self.museum_query.clone();
                self.status_line = "Searching Archive.org Winamp Skin Museum...".to_string();
                return Task::perform(skin_museum::search_museum(q), Message::MuseumSearchDone);
            }
            Message::MuseumLoadPopular => {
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
                        self.status_line =
                            format!("Found {} skin(s) in Winamp Skin Museum", items.len());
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
                self.sp_snap.busy_message = Some("Opening browser for Spotify OAuth...".to_string());
                self.spotify.sign_in_oauth();
                self.status_line = "Opening browser for Spotify OAuth sign-in...".to_string();
            }
            Message::SpotifyCancelSignIn => {
                self.spotify.cancel_sign_in();
                self.status_line = "Spotify sign-in cancelled.".to_string();
            }
            Message::SpotifySignOut => {
                self.sp_devices_open = false;
                self.spotify.sign_out();
                self.status_line = "Signed out of Spotify.".to_string();
            }
            Message::SpotifySearchInput(q) => {
                self.sp_search_query = q;
            }
            Message::SpotifySearchSubmit => {
                let q = self.sp_search_query.clone();
                self.spotify.search(q);
            }
            Message::SpotifyLoadLiked => {
                self.spotify.load_liked_songs();
            }
            Message::SpotifyLoadRecent => {
                self.spotify.load_recently_played();
            }
            Message::SpotifyRefreshPlaylists => {
                self.spotify.refresh_playlists();
            }
            Message::SpotifyOpenPlaylist(idx) => {
                if let Some(pl) = self.sp_snap.playlists.get(idx) {
                    self.spotify.load_playlist_tracks(pl.id.clone(), pl.name.clone());
                }
            }
            Message::SpotifyPlayTrackFromList(idx) => {
                let tracks = self.sp_snap.active_tracks.clone();
                if idx < tracks.len() {
                    self.queue = tracks;
                    self.play_track_at(idx, true);
                }
            }
            Message::SpotifyQueueAllActive => {
                let tracks = self.sp_snap.active_tracks.clone();
                if !tracks.is_empty() {
                    self.queue = tracks;
                    self.play_track_at(0, true);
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
                    self.spotify.start_track_radio(uri, title);
                } else {
                    self.status_line = "Play a Spotify track first to start Track Radio.".to_string();
                }
            }
            Message::SpotifyToggleDevices => {
                self.sp_devices_open = !self.sp_devices_open;
                if self.sp_devices_open {
                    self.spotify.load_devices();
                }
            }
            Message::SpotifyRefreshDevices => {
                self.spotify.load_devices();
            }
            Message::SpotifyTransferDevice(device_id) => {
                self.spotify.transfer_playback(device_id);
                self.sp_devices_open = false;
                self.status_line = "Transferring Spotify Connect playback...".to_string();
            }
            // YouTube & YouTube Music actions
            Message::YouTubeSignIn => {
                self.yt_snap.busy_message =
                    Some("Requesting Google TV device code...".to_string());
                self.youtube.sign_in_device_oauth();
                self.status_line = "Requesting Google TV device code for YouTube...".to_string();
            }
            Message::YouTubeCancelSignIn => {
                self.youtube.cancel_sign_in();
                self.status_line = "YouTube sign-in cancelled.".to_string();
            }
            Message::YouTubeSignOut => {
                self.youtube.sign_out();
                self.status_line = "Signed out of YouTube (anonymous playback still active).".to_string();
            }
            Message::YouTubeSelectSubMode(mode) => {
                self.yt_submode = mode;
                match mode {
                    YouTubeSubMode::Regular => {
                        if self.yt_snap.home_mixes.is_empty() {
                            self.yt_snap.busy_message =
                                Some("Loading YouTube Home Mixes...".to_string());
                            self.youtube.load_home_mixes();
                        }
                    }
                    YouTubeSubMode::Music => {
                        if self.yt_snap.ytm_mixes.is_empty() {
                            self.yt_snap.busy_message =
                                Some("Loading YouTube Music Home...".to_string());
                            self.youtube.load_ytm_home();
                        }
                    }
                    YouTubeSubMode::Library => {
                        self.yt_snap.busy_message =
                            Some("Loading YouTube Playlists...".to_string());
                        self.youtube.refresh_playlists();
                    }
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
                if looks_like_url {
                    self.audio.stop();
                    self.spotify.pause();
                    self.active_backend = ActiveBackend::YouTube;
                    self.yt_snap.busy_message = Some("Resolving YouTube URL...".to_string());
                    self.youtube.play_url(q);
                } else if self.yt_submode == YouTubeSubMode::Music {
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
                    self.yt_snap.busy_message = Some("Resolving YouTube URL...".to_string());
                    self.youtube.play_url(q);
                }
            }
            Message::YouTubeRefreshHomeMixes => {
                self.yt_home_requested = true;
                self.yt_snap.busy_message = Some("Loading YouTube Home Mixes...".to_string());
                self.youtube.load_home_mixes();
            }
            Message::YouTubeLoadYtmHome => {
                self.yt_snap.busy_message = Some("Loading YouTube Music Home...".to_string());
                self.youtube.load_ytm_home();
            }
            Message::YouTubeLoadLikedVideos => {
                self.yt_snap.busy_message = Some("Loading Liked Videos...".to_string());
                self.youtube.load_liked_videos();
            }
            Message::YouTubeRefreshPlaylists => {
                self.yt_snap.busy_message = Some("Loading YouTube Playlists...".to_string());
                self.youtube.refresh_playlists();
                if self.yt_submode == YouTubeSubMode::Music {
                    self.youtube.load_ytm_library();
                }
            }
            Message::YouTubeOpenMix(idx) => {
                let list = match self.yt_submode {
                    YouTubeSubMode::Regular => &self.yt_snap.home_mixes,
                    YouTubeSubMode::Music => &self.yt_snap.ytm_mixes,
                    YouTubeSubMode::Library => &self.yt_snap.playlists,
                };
                if let Some(m) = list.get(idx).cloned() {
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
                    self.play_track_at(idx, true);
                }
            }
            Message::YouTubeQueueAllActive => {
                let tracks = self.yt_snap.active_tracks.clone();
                if !tracks.is_empty() {
                    self.queue = tracks;
                    self.play_track_at(0, true);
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
                    self.yt_snap.busy_message = Some("Starting YouTube Mix...".to_string());
                    self.youtube.start_video_mix(vid, title);
                } else {
                    self.status_line = "Play or search a YouTube track first to start a Mix.".to_string();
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
                        }
                    }
                    if cmd && !modifiers.shift() && !modifiers.alt() {
                        if let Key::Character(ref c) = key {
                            if c.eq_ignore_ascii_case("d") {
                                return self.update(Message::ToggleClassicScale);
                            }
                        }
                    }
                    if matches!(key, Key::Named(Named::Escape)) {
                        if self.classic_menu_open {
                            return self.update(Message::CloseClassicMenu);
                        }
                        if self.quality_menu_open {
                            return self.update(Message::ToggleQualityMenu);
                        }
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
        let playing = self.current_play_state() == PlayState::Playing;
        let sp_busy = matches!(
            self.sp_snap.auth,
            SpotifyAuthState::WaitingForBrowser | SpotifyAuthState::Connecting
        ) || self.sp_snap.busy_message.is_some();
        let yt_busy = matches!(
            self.yt_snap.auth,
            YouTubeAuthState::FetchingDeviceCode
                | YouTubeAuthState::WaitingForDeviceCode { .. }
                | YouTubeAuthState::Connecting
        ) || self.yt_snap.busy_message.is_some();
        let sp_connected = matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. });
        let media_keys_watch = self.media_controls.is_active()
            && (!self.queue.is_empty()
                || self.yt_snap.now_playing.is_some()
                || self.sp_snap.now_playing.is_some());

        if playing {
            let ticks = iced::time::every(Duration::from_millis(33)).map(|_| Message::Tick);
            Subscription::batch([events, ticks])
        } else if sp_busy || yt_busy || self.settings_dirty {
            let ticks = iced::time::every(Duration::from_millis(180)).map(|_| Message::Tick);
            Subscription::batch([events, ticks])
        } else if sp_connected || media_keys_watch {
            let ticks = iced::time::every(Duration::from_millis(500)).map(|_| Message::Tick);
            Subscription::batch([events, ticks])
        } else {
            events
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

    fn view_modernized(&self) -> Element<'_, Message> {
        let (track_title, track_sub, _) = self.current_display_meta();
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
                column![
                    text(track_title).size(11).color(TEXT_PRIMARY),
                    text(format!(
                        "{} / {}  |  {} {}k",
                        clock_str,
                        fmt_mmss(duration as u32),
                        codec,
                        bitrate
                    ))
                    .size(9)
                    .color(AMBER),
                ]
                .width(Length::Fill),
            )
            .on_press(Message::DragWindow);

            return container(
                row![
                    button(text(play_lbl).size(10))
                        .padding([3, 8])
                        .style(keycap_style(playing))
                        .on_press(Message::PlayPause),
                    drag_info,
                    visualizer_canvas(bars, peaks, osc, self.vis_mode, 76.0, 22.0),
                    button(text(".WSZ").size(9))
                        .padding([3, 6])
                        .style(keycap_style(false))
                        .on_press(Message::ToggleMode),
                    button(text("^").size(9))
                        .padding([3, 6])
                        .style(keycap_style(true))
                        .on_press(Message::ToggleShade),
                    button(text("X").size(9))
                        .padding([3, 6])
                        .style(keycap_style(false))
                        .on_press(Message::CloseWindow),
                ]
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .padding([5, 7])
            .width(Length::Fill)
            .height(Length::Fill)
            .style(panel_style)
            .into();
        }

        let sp_badge = match &self.sp_snap.auth {
            SpotifyAuthState::Connected { username } => {
                text(format!("SP:{username}")).size(9).color(MINT)
            }
            SpotifyAuthState::WaitingForBrowser | SpotifyAuthState::Connecting => {
                text("SP:AUTH...").size(9).color(AMBER)
            }
            _ => text("AUDIO INSTRUMENT").size(9).color(TEXT_MUTED),
        };

        let drag_strip = mouse_area(
            row![
                text("AUDIA").size(11).color(AMBER),
                text("|").size(10).color(TEXT_MUTED),
                sp_badge,
                space::horizontal(),
            ]
            .spacing(5)
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .on_press(Message::DragWindow);

        let top_bar = row![
            drag_strip,
            button(text(format!("Q:{}", self.quality.short_label())).size(9))
                .padding([2, 6])
                .style(keycap_style(self.quality_menu_open))
                .on_press(Message::ToggleQualityMenu),
            button(text("CLASSIC .WSZ").size(9))
                .padding([2, 6])
                .style(keycap_style(false))
                .on_press(Message::ToggleMode),
            button(text("_").size(9))
                .padding([2, 5])
                .style(keycap_style(false))
                .on_press(Message::MinimizeWindow),
            button(text("^").size(9))
                .padding([2, 5])
                .style(keycap_style(false))
                .on_press(Message::ToggleShade),
            button(text("X").size(9))
                .padding([2, 5])
                .style(keycap_style(false))
                .on_press(Message::CloseWindow),
        ]
        .spacing(3)
        .align_y(Alignment::Center);

        let state_tag = match self.current_play_state() {
            PlayState::Playing => "PLAY",
            PlayState::Paused => "PAUS",
            PlayState::Stopped => "STOP",
        };
        let clock_btn = mouse_area(text(clock_str).size(18).color(AMBER))
            .on_press(Message::ToggleTimeMode);

        let lcd_well = container(
            column![
                row![
                    text(state_tag).size(9).color(MINT),
                    space::horizontal(),
                    clock_btn,
                ]
                .align_y(Alignment::Center),
                visualizer_canvas(bars, peaks, osc, self.vis_mode, 152.0, 38.0),
            ]
            .spacing(3),
        )
        .padding(5)
        .width(164)
        .style(lcd_well_style);

        let telemetry_line = row![
            container(
                text(format!(
                    "{} {}K {:.1}K {}",
                    codec,
                    bitrate,
                    khz,
                    if channels >= 2 { "ST" } else { "MO" }
                ))
                .size(9)
                .color(MINT)
            )
            .padding([2, 5])
            .style(lcd_well_style),
            space::horizontal(),
            text(format!(
                "{} / {}",
                fmt_mmss(elapsed as u32),
                fmt_mmss(duration as u32)
            ))
            .size(9)
            .color(TEXT_MUTED),
        ]
        .align_y(Alignment::Center);

        let seek_max = duration.max(1.0);
        let seek_slider = slider(0.0..=seek_max, elapsed.min(seek_max), Message::Seek)
            .step(0.5)
            .style(hw_slider_style)
            .width(Length::Fill);

        let transport_row = row![
            button(text("|<").size(9))
                .padding([3, 6])
                .style(keycap_style(false))
                .on_press(Message::PrevTrack),
            button(text(play_lbl).size(9))
                .padding([3, 10])
                .style(keycap_style(playing))
                .on_press(Message::PlayPause),
            button(text("[]").size(9))
                .padding([3, 6])
                .style(keycap_style(false))
                .on_press(Message::Stop),
            button(text(">|").size(9))
                .padding([3, 6])
                .style(keycap_style(false))
                .on_press(Message::NextTrack),
            button(text("SHF").size(9))
                .padding([3, 5])
                .style(keycap_style(self.shuffle))
                .on_press(Message::ToggleShuffle),
            button(text("RPT").size(9))
                .padding([3, 5])
                .style(keycap_style(self.repeat))
                .on_press(Message::ToggleRepeat),
            space::horizontal(),
            text("VOL").size(9).color(TEXT_MUTED),
            slider(0.0..=1.0, self.volume, Message::SetVolume)
                .step(0.01_f32)
                .style(hw_slider_style)
                .width(62),
        ]
        .spacing(3)
        .align_y(Alignment::Center);

        let right_deck = column![
            text(track_title).size(12).color(TEXT_PRIMARY),
            text(track_sub).size(9).color(TEXT_MUTED),
            telemetry_line,
            seek_slider,
            transport_row,
        ]
        .spacing(3)
        .width(Length::Fill);

        let deck_panel = container(
            row![lcd_well, right_deck]
                .spacing(8)
                .align_y(Alignment::Center),
        )
        .padding(7)
        .style(panel_style);

        let mut root_col = column![top_bar, deck_panel].spacing(5).padding(7);

        if self.quality_menu_open {
            let mut q_row = row![text("QUALITY:").size(9).color(TEXT_MUTED)]
                .spacing(4)
                .align_y(Alignment::Center);
            for tier in QualityTier::ALL {
                q_row = q_row.push(
                    button(text(tier.label()).size(9))
                        .padding([2, 6])
                        .style(keycap_style(self.quality == tier))
                        .on_press(Message::SelectQuality(tier)),
                );
            }
            root_col = root_col.push(container(q_row).padding([4, 7]).style(panel_style));
        }

        let tab_bar = row![
            button(text("YOUTUBE").size(9))
                .padding([4, 7])
                .style(tab_style(
                    self.drawer_open && self.drawer_tab == DrawerTab::YouTube
                ))
                .on_press(Message::SelectDrawerTab(DrawerTab::YouTube)),
            button(text("SPOTIFY").size(9))
                .padding([4, 7])
                .style(tab_style(
                    self.drawer_open && self.drawer_tab == DrawerTab::Spotify
                ))
                .on_press(Message::SelectDrawerTab(DrawerTab::Spotify)),
            button(text(format!("QUEUE({})", self.queue.len())).size(9))
                .padding([4, 7])
                .style(tab_style(
                    self.drawer_open && self.drawer_tab == DrawerTab::Queue
                ))
                .on_press(Message::SelectDrawerTab(DrawerTab::Queue)),
            button(text(if self.eq.enabled { "EQ*" } else { "EQ" }).size(9))
                .padding([4, 7])
                .style(tab_style(
                    self.drawer_open && self.drawer_tab == DrawerTab::Eq
                ))
                .on_press(Message::SelectDrawerTab(DrawerTab::Eq)),
            button(text("SKINS").size(9))
                .padding([4, 7])
                .style(tab_style(
                    self.drawer_open && self.drawer_tab == DrawerTab::Skins
                ))
                .on_press(Message::SelectDrawerTab(DrawerTab::Skins)),
            button(text("SOURCES").size(9))
                .padding([4, 7])
                .style(tab_style(
                    self.drawer_open && self.drawer_tab == DrawerTab::Sources
                ))
                .on_press(Message::SelectDrawerTab(DrawerTab::Sources)),
            space::horizontal(),
            button(text(if self.drawer_open { "COMPACT" } else { "DRAWER" }).size(9))
                .padding([4, 6])
                .style(keycap_style(false))
                .on_press(Message::ToggleDrawer),
        ]
        .spacing(3)
        .align_y(Alignment::Center);

        root_col = root_col.push(tab_bar);

        if self.drawer_open {
            let drawer_body: Element<'_, Message> = match self.drawer_tab {
                DrawerTab::YouTube => self.view_youtube_drawer(),
                DrawerTab::Spotify => self.view_spotify_drawer(),
                DrawerTab::Queue => self.view_queue_drawer(),
                DrawerTab::Eq => self.view_eq_drawer(),
                DrawerTab::Skins => self.view_skins_drawer(),
                DrawerTab::Sources => self.view_sources_drawer(),
            };
            root_col = root_col.push(
                container(drawer_body)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(6)
                    .style(panel_style),
            );
        }

        root_col = root_col.push(
            row![
                text(&self.status_line).size(9).color(TEXT_MUTED),
                space::horizontal(),
                text("Ctrl+Shift+C: .wsz | Ctrl+D: 1x/2x")
                    .size(9)
                    .color(TEXT_MUTED),
            ]
            .align_y(Alignment::Center),
        );

        root_col.into()
    }

    fn view_youtube_drawer(&self) -> Element<'_, Message> {
        let auth_controls: Element<'_, Message> = match &self.yt_snap.auth {
            YouTubeAuthState::SignedOut => row![
                text("YT ANONYMOUS").size(9).color(TEXT_MUTED),
                button(text("GOOGLE SIGN IN").size(9))
                    .padding([2, 6])
                    .style(keycap_style(true))
                    .on_press(Message::YouTubeSignIn),
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .into(),
            YouTubeAuthState::FetchingDeviceCode | YouTubeAuthState::Connecting => row![
                text("GOOGLE AUTH...").size(9).color(AMBER),
                button(text("CANCEL").size(9))
                    .padding([2, 6])
                    .style(keycap_style(false))
                    .on_press(Message::YouTubeCancelSignIn),
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .into(),
            YouTubeAuthState::WaitingForDeviceCode {
                user_code,
                verification_url,
            } => row![
                text(format!("CODE {user_code} @ {verification_url}"))
                    .size(9)
                    .color(AMBER),
                button(text("CANCEL").size(9))
                    .padding([2, 6])
                    .style(keycap_style(false))
                    .on_press(Message::YouTubeCancelSignIn),
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .into(),
            YouTubeAuthState::Connected { account_name } => row![
                text(format!("YT:{account_name}")).size(9).color(MINT),
                button(text("OUT").size(9))
                    .padding([2, 6])
                    .style(keycap_style(false))
                    .on_press(Message::YouTubeSignOut),
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .into(),
            YouTubeAuthState::Error(err) => row![
                text(err).size(9).color(PEAK_RED),
                button(text("RETRY").size(9))
                    .padding([2, 6])
                    .style(keycap_style(true))
                    .on_press(Message::YouTubeSignIn),
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .into(),
        };

        let header = row![
            button(text("YT MIXES").size(9))
                .padding([2, 6])
                .style(keycap_style(self.yt_submode == YouTubeSubMode::Regular))
                .on_press(Message::YouTubeSelectSubMode(YouTubeSubMode::Regular)),
            button(text("YTM").size(9))
                .padding([2, 6])
                .style(keycap_style(self.yt_submode == YouTubeSubMode::Music))
                .on_press(Message::YouTubeSelectSubMode(YouTubeSubMode::Music)),
            button(text("LIBRARY").size(9))
                .padding([2, 6])
                .style(keycap_style(self.yt_submode == YouTubeSubMode::Library))
                .on_press(Message::YouTubeSelectSubMode(YouTubeSubMode::Library)),
            space::horizontal(),
            auth_controls,
        ]
        .spacing(3)
        .align_y(Alignment::Center);

        let search_placeholder = if self.yt_submode == YouTubeSubMode::Music {
            "Search YouTube Music or paste URL / RD... mix"
        } else {
            "Search YouTube or paste any YouTube / Mix URL"
        };
        let search_row = row![
            text_input(search_placeholder, &self.yt_query)
                .on_input(Message::YouTubeQueryInput)
                .on_submit(Message::YouTubeSearchOrUrlSubmit)
                .padding([4, 7])
                .size(10)
                .style(search_input_style)
                .width(Length::Fill),
            button(text("SEARCH").size(9))
                .padding([4, 7])
                .style(keycap_style(false))
                .on_press(Message::YouTubeSearchOrUrlSubmit),
            button(text("URL").size(9))
                .padding([4, 7])
                .style(keycap_style(true))
                .on_press(Message::YouTubePlayUrlSubmit),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let (left_title, refresh_msg, mixes) = match self.yt_submode {
            YouTubeSubMode::Regular => (
                "HOME MIXES",
                Message::YouTubeRefreshHomeMixes,
                &self.yt_snap.home_mixes,
            ),
            YouTubeSubMode::Music => (
                "YTM MIXES",
                Message::YouTubeLoadYtmHome,
                &self.yt_snap.ytm_mixes,
            ),
            YouTubeSubMode::Library => (
                "PLAYLISTS",
                Message::YouTubeRefreshPlaylists,
                &self.yt_snap.playlists,
            ),
        };

        let mut left_col = column![
            row![
                text(left_title).size(9).color(AMBER),
                space::horizontal(),
                button(text("SYNC").size(9))
                    .padding([1, 5])
                    .style(keycap_style(false))
                    .on_press(refresh_msg),
            ]
            .align_y(Alignment::Center)
        ]
        .spacing(2);

        if self.yt_submode == YouTubeSubMode::Library {
            left_col = left_col.push(
                button(text("Liked Videos (LL)").size(10))
                    .width(Length::Fill)
                    .padding([3, 5])
                    .style(row_style(false, false))
                    .on_press(Message::YouTubeLoadLikedVideos),
            );
        }

        if mixes.is_empty() {
            left_col = left_col.push(
                text(if self.yt_submode == YouTubeSubMode::Library {
                    "Sign in with Google TV OAuth to load your playlists & Liked Videos."
                } else {
                    "Click SYNC to load mixes or search above."
                })
                .size(9)
                .color(TEXT_MUTED),
            );
        } else {
            for (i, m) in mixes.iter().enumerate() {
                let badge = if m.is_mix { "MIX" } else { "PL" };
                left_col = left_col.push(
                    button(
                        row![
                            text(&m.title).size(10).width(Length::Fill),
                            text(badge).size(8).color(if m.is_mix { MINT } else { TEXT_MUTED }),
                        ]
                        .spacing(3)
                        .align_y(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .padding([3, 5])
                    .style(row_style(false, i % 2 == 1))
                    .on_press(Message::YouTubeOpenMix(i)),
                );
            }
        }

        let mut right_header = row![
            text(&self.yt_snap.active_tracks_label)
                .size(9)
                .color(AMBER)
                .width(Length::Fill),
            button(text("MIX").size(9))
                .padding([1, 5])
                .style(keycap_style(false))
                .on_press(Message::YouTubeStartVideoMix),
        ]
        .spacing(3)
        .align_y(Alignment::Center);

        if self.yt_snap.active_mix_continuation.is_some() {
            right_header = right_header.push(
                button(text("+MORE").size(9))
                    .padding([1, 5])
                    .style(keycap_style(false))
                    .on_press(Message::YouTubeLoadMoreMix),
            );
        }
        right_header = right_header.push(
            button(text("PLAY ALL").size(9))
                .padding([1, 5])
                .style(keycap_style(false))
                .on_press(Message::YouTubeQueueAllActive),
        );

        let mut tr_col = column![right_header].spacing(2);
        if self.yt_snap.active_tracks.is_empty() {
            tr_col = tr_col.push(
                text("Pick a Mix on the left, search, or paste any YouTube / YTM URL above.")
                    .size(10)
                    .color(TEXT_MUTED),
            );
        } else {
            for (i, tr) in self.yt_snap.active_tracks.iter().enumerate() {
                let dur = tr
                    .duration_secs
                    .map(fmt_mmss)
                    .unwrap_or_else(|| tr.provider.short_tag().to_string());
                tr_col = tr_col.push(
                    button(
                        row![
                            text(tr.display_line()).size(10).width(Length::Fill),
                            text(dur).size(9).color(TEXT_MUTED),
                        ]
                        .spacing(4)
                        .align_y(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .padding([3, 5])
                    .style(row_style(false, i % 2 == 1))
                    .on_press(Message::YouTubePlayTrackFromList(i)),
                );
            }
        }

        let split = row![
            container(scrollable(left_col).height(Length::Fill))
                .width(162)
                .height(Length::Fill)
                .padding(4)
                .style(lcd_well_style),
            container(scrollable(tr_col).height(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(4)
                .style(lcd_well_style),
        ]
        .spacing(5)
        .height(Length::Fill);

        column![header, search_row, split]
            .spacing(5)
            .height(Length::Fill)
            .into()
    }

    fn view_spotify_drawer(&self) -> Element<'_, Message> {
        match &self.sp_snap.auth {
            SpotifyAuthState::SignedOut | SpotifyAuthState::Error(_) => {
                let err_line: Element<'_, Message> =
                    if let SpotifyAuthState::Error(e) = &self.sp_snap.auth {
                        text(e).size(10).color(PEAK_RED).into()
                    } else {
                        text("Sign in via Spotify OAuth PKCE (opens your browser, caches session locally).")
                            .size(10)
                            .color(TEXT_MUTED)
                            .into()
                    };

                column![
                    text("SPOTIFY PREMIUM - NATIVE 320 KBPS VORBIS + CONNECT")
                        .size(10)
                        .color(AMBER),
                    err_line,
                    text("Plays through Audia's 10-band EQ and live FFT spectrum. Also registers 'Audia' as a Spotify Connect speaker for phone control and Spotify Jams.")
                        .size(10)
                        .color(TEXT_MUTED),
                    row![
                        button(text("SIGN IN WITH SPOTIFY").size(11))
                            .padding([6, 12])
                            .style(keycap_style(true))
                            .on_press(Message::SpotifySignIn),
                    ]
                    .padding([4, 0]),
                ]
                .spacing(7)
                .into()
            }
            SpotifyAuthState::WaitingForBrowser | SpotifyAuthState::Connecting => column![
                text("CONNECTING TO SPOTIFY...").size(11).color(AMBER),
                text(
                    self.sp_snap
                        .busy_message
                        .as_deref()
                        .unwrap_or("Finish signing in inside your browser window.")
                )
                .size(10)
                .color(TEXT_MUTED),
                row![
                    button(text("CANCEL SIGN-IN").size(10))
                        .padding([4, 10])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifyCancelSignIn),
                ]
                .padding([4, 0]),
            ]
            .spacing(7)
            .into(),
            SpotifyAuthState::Connected { username } => {
                let dev_name = self
                    .sp_snap
                    .active_device_name
                    .as_deref()
                    .unwrap_or("Audia");
                let jam_tag = self
                    .sp_snap
                    .session_client_name
                    .as_deref()
                    .map(|c| format!(" | Ctrl:{c}"))
                    .unwrap_or_default();
                let header = row![
                    text(format!(
                        "{username} | {dev_name} | {}k{jam_tag}",
                        self.sp_snap.bitrate_kbps
                    ))
                    .size(9)
                    .color(MINT),
                    space::horizontal(),
                    button(text("DEV").size(9))
                        .padding([2, 5])
                        .style(keycap_style(self.sp_devices_open))
                        .on_press(Message::SpotifyToggleDevices),
                    button(text(if self.autoplay { "AUTO" } else { "AUTO-" }).size(9))
                        .padding([2, 5])
                        .style(keycap_style(self.autoplay))
                        .on_press(Message::ToggleAutoplay),
                    button(text("RADIO").size(9))
                        .padding([2, 5])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifyStartRadio),
                    button(text("LIKED").size(9))
                        .padding([2, 5])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifyLoadLiked),
                    button(text("REC").size(9))
                        .padding([2, 5])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifyLoadRecent),
                    button(text("OUT").size(9))
                        .padding([2, 5])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifySignOut),
                ]
                .spacing(3)
                .align_y(Alignment::Center);

                let search_row = row![
                    text_input("Search Spotify tracks...", &self.sp_search_query)
                        .on_input(Message::SpotifySearchInput)
                        .on_submit(Message::SpotifySearchSubmit)
                        .padding([4, 7])
                        .size(10)
                        .style(search_input_style)
                        .width(Length::Fill),
                    button(text("SEARCH").size(9))
                        .padding([4, 8])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifySearchSubmit),
                ]
                .spacing(4)
                .align_y(Alignment::Center);

                let mut pl_col = column![
                    row![
                        text("PLAYLISTS").size(9).color(AMBER),
                        space::horizontal(),
                        button(text("SYNC").size(9))
                            .padding([1, 5])
                            .style(keycap_style(false))
                            .on_press(Message::SpotifyRefreshPlaylists),
                    ]
                    .align_y(Alignment::Center)
                ]
                .spacing(2);

                for (i, pl) in self.sp_snap.playlists.iter().enumerate() {
                    pl_col = pl_col.push(
                        button(
                            row![
                                text(&pl.name).size(10).width(Length::Fill),
                                text(format!("{}", pl.track_count))
                                    .size(9)
                                    .color(TEXT_MUTED),
                            ]
                            .spacing(4)
                            .align_y(Alignment::Center),
                        )
                        .width(Length::Fill)
                        .padding([3, 5])
                        .style(row_style(false, i % 2 == 1))
                        .on_press(Message::SpotifyOpenPlaylist(i)),
                    );
                }

                let mut tr_col = column![
                    row![
                        text(&self.sp_snap.active_tracks_label)
                            .size(9)
                            .color(AMBER)
                            .width(Length::Fill),
                        button(text("PLAY ALL").size(9))
                            .padding([1, 5])
                            .style(keycap_style(false))
                            .on_press(Message::SpotifyQueueAllActive),
                    ]
                    .align_y(Alignment::Center)
                ]
                .spacing(2);

                if self.sp_snap.active_tracks.is_empty() {
                    tr_col = tr_col.push(
                        text("Select a playlist, click LIKED / RECENT, or search above.")
                            .size(10)
                            .color(TEXT_MUTED),
                    );
                } else {
                    for (i, tr) in self.sp_snap.active_tracks.iter().enumerate() {
                        let dur = tr
                            .duration_secs
                            .map(fmt_mmss)
                            .unwrap_or_else(|| "--:--".to_string());
                        tr_col = tr_col.push(
                            button(
                                row![
                                    text(tr.display_line()).size(10).width(Length::Fill),
                                    text(dur).size(9).color(TEXT_MUTED),
                                ]
                                .spacing(4)
                                .align_y(Alignment::Center),
                            )
                            .width(Length::Fill)
                            .padding([3, 5])
                            .style(row_style(false, i % 2 == 1))
                            .on_press(Message::SpotifyPlayTrackFromList(i)),
                        );
                    }
                }

                let split = row![
                    container(scrollable(pl_col).height(Length::Fill))
                        .width(156)
                        .height(Length::Fill)
                        .padding(4)
                        .style(lcd_well_style),
                    container(scrollable(tr_col).height(Length::Fill))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .padding(4)
                        .style(lcd_well_style),
                ]
                .spacing(5)
                .height(Length::Fill);

                let mut sp_root = column![header].spacing(5).height(Length::Fill);
                if self.sp_devices_open {
                    let mut dev_row = row![
                        text("CONNECT:").size(9).color(AMBER),
                        button(text("SYNC").size(8))
                            .padding([1, 4])
                            .style(keycap_style(false))
                            .on_press(Message::SpotifyRefreshDevices),
                    ]
                    .spacing(3)
                    .align_y(Alignment::Center);

                    if self.sp_snap.devices.is_empty() {
                        dev_row = dev_row.push(
                            text("No Connect devices reported yet.")
                                .size(9)
                                .color(TEXT_MUTED),
                        );
                    } else {
                        for dev in &self.sp_snap.devices {
                            let active = dev.is_active
                                || self.sp_snap.active_device_id.as_deref()
                                    == Some(dev.id.as_str());
                            let lbl = format!("{} ({})", dev.name, dev.device_type);
                            dev_row = dev_row.push(
                                button(text(lbl).size(8))
                                    .padding([2, 5])
                                    .style(keycap_style(active))
                                    .on_press(Message::SpotifyTransferDevice(dev.id.clone())),
                            );
                        }
                    }
                    sp_root = sp_root.push(
                        container(scrollable(dev_row).direction(
                            scrollable::Direction::Horizontal(scrollable::Scrollbar::new()),
                        ))
                        .width(Length::Fill)
                        .padding([3, 5])
                        .style(lcd_well_style),
                    );
                }

                sp_root.push(search_row).push(split).into()
            }
        }
    }

    fn view_queue_drawer(&self) -> Element<'_, Message> {
        let actions = row![
            button(text("+ FILES").size(9))
                .padding([3, 7])
                .style(keycap_style(false))
                .on_press(Message::OpenAudioFiles),
            button(text("+ FOLDER").size(9))
                .padding([3, 7])
                .style(keycap_style(false))
                .on_press(Message::OpenAudioFolder),
            space::horizontal(),
            button(text("CLEAR").size(9))
                .padding([3, 7])
                .style(keycap_style(false))
                .on_press(Message::ClearQueue),
        ]
        .spacing(5);

        let list: Element<'_, Message> = if self.queue.is_empty() {
            container(
                text("Queue is empty. Play from Spotify or add local files / drop them onto Audia.")
                    .size(10)
                    .color(TEXT_MUTED),
            )
            .padding(12)
            .width(Length::Fill)
            .into()
        } else {
            let mut rows = column![].spacing(1);
            for (idx, tr) in self.queue.iter().enumerate() {
                let is_cur = self.current_idx == Some(idx);
                let marker = if is_cur { ">" } else { " " };
                let dur = tr
                    .duration_secs
                    .map(fmt_mmss)
                    .unwrap_or_else(|| tr.provider.short_tag().to_string());
                let r = button(
                    row![
                        text(format!("{marker} {:>2}.", idx + 1))
                            .size(9)
                            .color(if is_cur { AMBER } else { TEXT_MUTED })
                            .width(30),
                        text(tr.display_line()).size(10).width(Length::Fill),
                        text(dur)
                            .size(9)
                            .color(if is_cur { AMBER } else { TEXT_MUTED }),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([3, 6])
                .style(row_style(is_cur, idx % 2 == 1))
                .on_press(Message::SelectTrack(idx));
                rows = rows.push(r);
            }
            scrollable(rows).height(Length::Fill).into()
        };

        column![actions, list].spacing(5).height(Length::Fill).into()
    }

    fn view_eq_drawer(&self) -> Element<'_, Message> {
        let mut preset_row = row![
            button(text(if self.eq.enabled { "EQ: ON" } else { "EQ: OFF" }).size(9))
                .padding([3, 8])
                .style(keycap_style(self.eq.enabled))
                .on_press(Message::ToggleEqEnabled),
            button(
                text(if self.normalize {
                    "NORM: ON"
                } else {
                    "NORM: OFF"
                })
                .size(9)
            )
            .padding([3, 7])
            .style(keycap_style(self.normalize))
            .on_press(Message::ToggleNormalize),
            space::horizontal(),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        for (i, (name, _)) in EQ_PRESETS.iter().enumerate() {
            preset_row = preset_row.push(
                button(text(*name).size(9))
                    .padding([2, 6])
                    .style(keycap_style(false))
                    .on_press(Message::ApplyEqPreset(i)),
            );
        }

        let mut sliders = row![
            column![
                text(format!("{:+.0}", self.eq.preamp_db))
                    .size(9)
                    .color(AMBER),
                vertical_slider(-12.0..=12.0, self.eq.preamp_db, Message::SetPreamp)
                    .step(0.5)
                    .style(eq_fader_style)
                    .height(132),
                text("PRE").size(9).color(TEXT_MUTED),
            ]
            .spacing(3)
            .align_x(Alignment::Center)
            .width(Length::Fill),
        ]
        .spacing(2)
        .align_y(Alignment::Center);

        for i in 0..10 {
            let db = self.eq.bands_db[i];
            sliders = sliders.push(
                column![
                    text(format!("{:+.0}", db)).size(9).color(MINT),
                    vertical_slider(-12.0..=12.0, db, move |v| Message::SetEqBand(i, v))
                        .step(0.5)
                        .style(eq_fader_style)
                        .height(132),
                    text(EQ_BAND_LABELS[i]).size(9).color(TEXT_MUTED),
                ]
                .spacing(3)
                .align_x(Alignment::Center)
                .width(Length::Fill),
            );
        }

        let bal_row = row![
            text("BALANCE").size(9).color(TEXT_MUTED),
            slider(-1.0..=1.0, self.balance, Message::SetBalance)
                .step(0.05_f32)
                .style(hw_slider_style)
                .width(130),
            text(if self.balance.abs() < 0.04 {
                "CENTER".to_string()
            } else if self.balance < 0.0 {
                format!("L {:.0}%", self.balance.abs() * 100.0)
            } else {
                format!("R {:.0}%", self.balance * 100.0)
            })
            .size(9)
            .color(TEXT_PRIMARY),
        ]
        .spacing(7)
        .align_y(Alignment::Center);

        column![preset_row, sliders, bal_row].spacing(8).into()
    }

    fn view_skins_drawer(&self) -> Element<'_, Message> {
        let top = row![
            button(text("LOAD .WSZ...").size(9))
                .padding([3, 7])
                .style(keycap_style(false))
                .on_press(Message::OpenWszSkinDialog),
            button(text(format!("SCALE: {}X", self.classic_scale)).size(9))
                .padding([3, 7])
                .style(keycap_style(self.classic_scale == 2))
                .on_press(Message::ToggleClassicScale),
            button(
                text(if self.smooth_filter {
                    "FILTER: SMOOTH"
                } else {
                    "FILTER: CRISP"
                })
                .size(9)
            )
            .padding([3, 7])
            .style(keycap_style(false))
            .on_press(Message::ToggleSmoothFilter),
            space::horizontal(),
            button(text("ENTER CLASSIC").size(9))
                .padding([3, 8])
                .style(keycap_style(true))
                .on_press(Message::ToggleMode),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        // Left pane: Local + Cached .wsz Skin Library
        let mut local_col = column![text("LOCAL SKINS").size(9).color(AMBER)].spacing(3);
        for (idx, item) in self.skins.iter().enumerate() {
            let active = idx == self.active_skin_idx;
            let tag = if item.path.is_none() {
                "built-in"
            } else if item.skin.warnings.is_empty() {
                "wsz"
            } else {
                "wsz*"
            };
            local_col = local_col.push(
                button(
                    row![
                        text(&item.skin.name).size(10).width(Length::Fill),
                        text(tag).size(9).color(TEXT_MUTED),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([3, 6])
                .style(row_style(active, idx % 2 == 1))
                .on_press(Message::SelectLoadedSkin(idx)),
            );
        }

        // Right pane: Archive.org Winamp Skin Museum 1-click browser
        let museum_search = row![
            text_input("Search Archive.org skins...", &self.museum_query)
                .on_input(Message::MuseumQueryInput)
                .on_submit(Message::MuseumSearchSubmit)
                .padding([3, 6])
                .size(10)
                .style(search_input_style)
                .width(Length::Fill),
            button(text(if self.museum_loading { "..." } else { "GO" }).size(9))
                .padding([3, 7])
                .style(keycap_style(false))
                .on_press(Message::MuseumSearchSubmit),
            button(text("TOP").size(9))
                .padding([3, 6])
                .style(keycap_style(false))
                .on_press(Message::MuseumLoadPopular),
        ]
        .spacing(3)
        .align_y(Alignment::Center);

        let mut museum_col = column![
            text("SKIN MUSEUM (ARCHIVE.ORG)").size(9).color(AMBER),
            museum_search,
        ]
        .spacing(4);

        if let Some(ref err) = self.museum_error {
            museum_col = museum_col.push(text(err).size(9).color(PEAK_RED));
        }

        if self.museum_results.is_empty() {
            museum_col = museum_col.push(
                text(if self.museum_loading {
                    "Querying Archive.org winampskins collection..."
                } else {
                    "Click TOP or search above to download & apply real community .wsz skins in 1 click."
                })
                .size(9)
                .color(TEXT_MUTED),
            );
        } else {
            let mut results_list = column![].spacing(2);
            for (idx, item) in self.museum_results.iter().enumerate() {
                let is_dl = self.museum_downloading.as_deref() == Some(item.identifier.as_str());
                let dl_btn = if is_dl {
                    button(text("...").size(9))
                        .padding([2, 6])
                        .style(keycap_style(true))
                } else {
                    button(text("GET").size(9))
                        .padding([2, 6])
                        .style(keycap_style(false))
                        .on_press(Message::MuseumDownloadSkin(idx))
                };
                results_list = results_list.push(
                    container(
                        row![
                            column![
                                text(&item.title).size(10).color(TEXT_PRIMARY),
                                text(format!("{} downloads", item.downloads))
                                    .size(8)
                                    .color(TEXT_MUTED),
                            ]
                            .width(Length::Fill),
                            dl_btn,
                        ]
                        .spacing(4)
                        .align_y(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .padding([3, 5])
                    .style(panel_style),
                );
            }
            museum_col = museum_col.push(scrollable(results_list).height(Length::Fill));
        }

        let split = row![
            container(scrollable(local_col).height(Length::Fill))
                .width(172)
                .height(Length::Fill)
                .padding(5)
                .style(lcd_well_style),
            container(museum_col)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(5)
                .style(lcd_well_style),
        ]
        .spacing(5)
        .height(Length::Fill);

        column![top, split].spacing(6).height(Length::Fill).into()
    }

    fn view_sources_drawer(&self) -> Element<'_, Message> {
        let sp_state = match &self.sp_snap.auth {
            SpotifyAuthState::Connected { username } => format!("CONNECTED ({username})"),
            SpotifyAuthState::WaitingForBrowser | SpotifyAuthState::Connecting => {
                "CONNECTING".to_string()
            }
            _ => "READY (SIGN IN)".to_string(),
        };

        let yt_state = match &self.yt_snap.auth {
            YouTubeAuthState::Connected { account_name } => format!("CONNECTED ({account_name})"),
            YouTubeAuthState::FetchingDeviceCode
            | YouTubeAuthState::WaitingForDeviceCode { .. }
            | YouTubeAuthState::Connecting => "CONNECTING".to_string(),
            _ => "ACTIVE (ANONYMOUS)".to_string(),
        };

        let rows: Vec<(&str, String, &str, bool)> = vec![
            (
                ProviderId::Local.display_name(),
                "ACTIVE".to_string(),
                "FLAC, MP3, Ogg Vorbis, AAC/M4A, ALAC, WAV, AIFF (up to 24-bit/192 kHz)",
                true,
            ),
            (
                "Spotify Premium",
                sp_state,
                "OAuth PKCE, 320k/160k/96k Vorbis, Playlists, Liked, Radio, Autoplay, Connect Devices",
                matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. }),
            ),
            (
                "YouTube & YouTube Music",
                yt_state,
                "Audio-only 256k AAC / 160k Opus, Regular YT Home Mixes, RD... mixes, YTM, Google TV OAuth",
                true,
            ),
            (
                ProviderId::Tidal.display_name(),
                "PLANNED".to_string(),
                "Hi-res lossless FLAC streaming provider slot",
                false,
            ),
            (
                ProviderId::AppleMusic.display_name(),
                "PLANNED".to_string(),
                "Apple Music streaming provider slot",
                false,
            ),
            (
                ProviderId::AmazonMusic.display_name(),
                "PLANNED".to_string(),
                "Amazon Music streaming provider slot",
                false,
            ),
        ];

        let mut col = column![].spacing(4);
        for (name, state_lbl, detail, active) in rows {
            col = col.push(
                container(
                    column![
                        row![
                            text(name).size(10).color(TEXT_PRIMARY),
                            space::horizontal(),
                            text(state_lbl)
                                .size(9)
                                .color(if active { MINT } else { AMBER }),
                        ],
                        text(detail).size(9).color(TEXT_MUTED),
                    ]
                    .spacing(2),
                )
                .width(Length::Fill)
                .padding([4, 7])
                .style(lcd_well_style),
            );
        }
        scrollable(col).height(Length::Fill).into()
    }

    fn view_classic(&self) -> Element<'_, Message> {
        let scale = self.classic_scale.max(1);
        let logical_h = self.active_skin().logical_height(&self.classic_state_cache);
        let disp_w = (WINAMP_WIDTH * scale) as f32;
        let disp_h = (logical_h * scale) as f32;
        let (bars, peaks, osc) = self.current_vis();

        let filter = if self.smooth_filter {
            iced::widget::image::FilterMethod::Linear
        } else {
            iced::widget::image::FilterMethod::Nearest
        };

        // Layer 0: Cached static Winamp Classic skin image (zero bolted-on bars).
        let skin_layer: Element<'_, Message> = iced::widget::image(self.classic_frame.clone())
            .width(disp_w)
            .height(disp_h)
            .filter_method(filter)
            .into();

        // Layer 1: Live 30fps VISCOLOR.TXT visualizer + interactive hit/drag/wheel canvas on top.
        let vis_overlay: Element<'_, Message> = canvas(ClassicViewport {
            skin: Arc::clone(self.active_skin()),
            state: self.classic_state_cache.clone(),
            scale,
            bars,
            peaks,
            osc,
        })
        .width(disp_w)
        .height(disp_h)
        .into();

        if !self.classic_menu_open {
            return stack![skin_layer, vis_overlay]
                .width(disp_w)
                .height(disp_h)
                .into();
        }

        // Compact noob-friendly floating menu overlay (fits cleanly inside 275x116 at 1x)
        let sp_menu_lbl = if matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. }) {
            "Spotify Library"
        } else {
            "Sign in to Spotify"
        };
        let menu_card = container(
            column![
                row![
                    text("AUDIA").size(9).color(AMBER),
                    text(format!(" | {}", self.active_skin().name))
                        .size(8)
                        .color(TEXT_MUTED),
                    space::horizontal(),
                    button(text("X").size(8))
                        .padding([1, 5])
                        .style(keycap_style(false))
                        .on_press(Message::CloseClassicMenu),
                ]
                .align_y(Alignment::Center),
                row![
                    button(text(sp_menu_lbl).size(9))
                        .width(Length::Fill)
                        .padding([3, 5])
                        .style(keycap_style(true))
                        .on_press(Message::QuickStartSpotify),
                    button(text("YouTube / Mixes").size(9))
                        .width(Length::Fill)
                        .padding([3, 5])
                        .style(keycap_style(false))
                        .on_press(Message::SwitchToModernTab(DrawerTab::YouTube)),
                ]
                .spacing(3),
                row![
                    button(text("Modernized Mode").size(9))
                        .width(Length::Fill)
                        .padding([3, 5])
                        .style(keycap_style(false))
                        .on_press(Message::ToggleMode),
                    button(text("Browse / Load Skins").size(9))
                        .width(Length::Fill)
                        .padding([3, 5])
                        .style(keycap_style(false))
                        .on_press(Message::SwitchToModernTab(DrawerTab::Skins)),
                ]
                .spacing(3),
                row![
                    button(text("Add Local Music").size(9))
                        .width(Length::Fill)
                        .padding([3, 5])
                        .style(keycap_style(false))
                        .on_press(Message::OpenAudioFiles),
                    button(text("Load .wsz File...").size(9))
                        .width(Length::Fill)
                        .padding([3, 5])
                        .style(keycap_style(false))
                        .on_press(Message::OpenWszSkinDialog),
                ]
                .spacing(3),
                row![
                    button(text(format!("Quality: {}", self.quality.short_label())).size(9))
                        .width(Length::Fill)
                        .padding([3, 5])
                        .style(keycap_style(false))
                        .on_press(Message::CycleQuality),
                    button(
                        text(if self.classic_scale == 1 {
                            "Scale: 1x -> 2x"
                        } else {
                            "Scale: 2x -> 1x"
                        })
                        .size(9)
                    )
                    .width(Length::Fill)
                    .padding([3, 5])
                    .style(keycap_style(self.classic_scale == 2))
                    .on_press(Message::ToggleClassicScale),
                ]
                .spacing(3),
            ]
            .spacing(3),
        )
        .width(260)
        .padding(4)
        .style(classic_menu_card_style);

        let backdrop = mouse_area(
            container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fill)
                .style(classic_backdrop_style),
        )
        .on_press(Message::CloseClassicMenu)
        .on_right_press(Message::CloseClassicMenu);

        let centered_card = container(mouse_area(menu_card).on_press(Message::Noop))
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
        UiMode::Modernized => Size::new(MODERN_WIDTH, MODERN_FULL_H),
        UiMode::Classic => {
            let scale = cli.force_scale.unwrap_or(saved.classic_scale).max(1);
            let mut lh = MAIN_HEIGHT;
            if saved.classic_show_eq {
                lh += EQ_HEIGHT;
            }
            if saved.classic_show_pl {
                lh += PL_HEIGHT;
            }
            Size::new((WINAMP_WIDTH * scale) as f32, (lh * scale) as f32)
        }
    }
}

fn main() -> iced::Result {
    let cli = parse_cli_args();
    let start_size = initial_window_size(&cli);
    if let Some(ms) = cli.exit_after_ms {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            std::process::exit(0);
        });
    }

    iced::application(AudiaApp::boot, AudiaApp::update, AudiaApp::view)
        .title("Audia")
        .theme(Theme::Dark)
        .style(AudiaApp::app_style)
        .transparent(true)
        .decorations(false)
        .resizable(false)
        .window_size(start_size)
        .subscription(AudiaApp::subscription)
        .run()
}
