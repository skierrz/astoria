#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
//! Astoria - Lightweight, frameless, cross-platform desktop audio instrument in pure Rust.
//!
//! Features:
//! - Zero console popup on Windows; frameless, non-resizable, desktop-DPI scaled window
//! - Authentic Classic Winamp (`.wsz`) default launch + Winamp-proportioned (`275px` wide)
//!   Modernized Winamp stacked shell (`Main 116 + EQ 116 + Playlist/Bay 116 = 348px`)
//! - Granular UI and skin scaling (`50%..=300%` in 1% increments) + Crisp (Nearest) / Smooth
//!   (Linear) texture filtering in Opts and native macOS top menu bar (`View -> Scale`)
//! - Native Spotify Premium (`spclient` + OAuth PKCE), YouTube / YouTube Music, and local audio
//! - Shared 10-band biquad EQ and live 2048-pt FFT spectrum/oscilloscope across all sources

mod mac_menu;
mod settings;
mod skin_museum;
mod theme;
mod widgets;
mod win_resize_ghost;
mod win_taskbar;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use astoria_audio::{
    AudioEngine, AudioSnapshot, EqSettings, MediaCommand, MediaTrackMeta, OsMediaControls,
    PlayState, EQ_BAND_LABELS,
};
use astoria_providers::{
    is_supported_audio_path, is_wsz_path, scan_local_folder, track_from_local_path, ProviderId,
    QualityTier, Track, TrackSource,
};
use astoria_spotify::{
    SoloistStatus, SpotifyAuthState, SpotifyManager, SpotifyShutdownHandle, SpotifySnapshot,
};
use astoria_wsz::{
    playlist_visible_rows_for, ClassicHit, ClassicPlTab, ClassicPlayState, ClassicRenderState,
    ClassicRepeatMode, ClassicShuffleMode, ClassicTrackRow, ClassicVisMode, SkinUiPalette,
    WszSkin, DIALOG_TITLE_HEIGHT, EQ_HEIGHT, MAIN_HEIGHT, MARQUEE_HEIGHT, MARQUEE_WIDTH, MARQUEE_X,
    MARQUEE_Y, PL_HEIGHT, PL_MAX_HEIGHT, PL_MIN_HEIGHT, WINAMP_WIDTH,
};
use astoria_youtube::{YouTubeAuthState, YouTubeManager, YouTubeSnapshot};
use iced::futures::SinkExt;
use iced::keyboard::{self, key::Named, Key};
use iced::mouse;
use iced::widget::{
    button, canvas, column, container, mouse_area, row, scrollable, slider, space, stack, text,
    text_input, tooltip, vertical_slider,
};
use iced::{window, Alignment, Color, Element, Event, Length, Size, Subscription, Task, Theme};

use mac_menu::{MacMenuCommand, MacMenuState};
use settings::{
    cache_skin_file, discover_cached_skins, AppSettings, ResizeDragMode, UiMode,
    DEFAULT_SCALE_PERCENT, MAX_SCALE_PERCENT, MIN_SCALE_PERCENT, SCALE_PRESETS,
};
use skin_museum::{default_base_skin_path, MuseumSkinEntry};
use theme::{
    chassis_style, classic_backdrop_style, classic_card_frame_style, classic_menu_card_style,
    classic_tooltip_style, eq_fader_style, hairline_style_themed, hw_slider_style,
    hw_slider_style_themed, keycap_mint_style, keycap_mint_style_themed, keycap_style,
    keycap_style_themed, keycap_tone_style, keycap_tone_style_themed, lcd_well_style,
    lcd_well_style_themed, panel_style, row_style, row_style_themed, scrollable_style_themed,
    search_input_style_themed, tab_style, transparent_style, KeycapTone, UiPalette, AMBER,
    CHASSIS_BG, MINT, TEXT_MUTED, TEXT_PRIMARY,
};
use widgets::{
    classic_tooltip_label, modern_resize_bar, same_hover_rect, same_hover_target,
    visualizer_canvas, ClassicViewport, ClassicVisCanvas,
};
use win_taskbar::{WinTaskbarCommand, WinTaskbarState};

const MODERN_WIDTH: f32 = WINAMP_WIDTH as f32;
const MODERN_SHADE_H: f32 = 22.0;
const MODERN_MAIN_H: f32 = MAIN_HEIGHT as f32;
const MODERN_EQ_H: f32 = EQ_HEIGHT as f32;
const MODERN_TABS_H: f32 = 20.0;
const MODERN_GRIP_H: f32 = 6.0;
const MODERN_PANEL_MIN_H: f32 = 232.0;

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
    win_taskbar_rx: Option<tokio::sync::mpsc::UnboundedReceiver<WinTaskbarCommand>>,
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
                res = async {
                    match bridge.mac_menu_rx.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => std::future::pending().await,
                    }
                } => {
                    match res {
                        Some(cmd) => {
                            let _ = output.send(Message::MacMenu(cmd)).await;
                        }
                        None => {
                            bridge.mac_menu_rx = None;
                        }
                    }
                }
                res = async {
                    match bridge.win_taskbar_rx.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => std::future::pending().await,
                    }
                } => {
                    match res {
                        Some(cmd) => {
                            let _ = output.send(Message::WinTaskbar(cmd)).await;
                        }
                        None => {
                            bridge.win_taskbar_rx = None;
                        }
                    }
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
pub enum PlaylistDisplayMode {
    LiveQueue,
    TrackList,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModernPlMenu {
    None,
    Add,
    Rem,
    Sel,
    Misc,
    TrackInfo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassicOverlay {
    None,
    Menu,
    Spotify,
    YouTube,
    Skins,
    Opts,
    PlAdd,
    PlRem,
    PlSel,
    PlMisc,
    AddToPlaylist,
    TrackInfo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveBackend {
    Local,
    Spotify,
    YouTube,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpotifyPanelView {
    Playlists,
    Liked,
    Recent,
    Dj,
    Engine,
    Devices,
    Tracks,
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
pub struct TrackContextTarget {
    pub uri: Option<String>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playlist_id: Option<String>,
    pub queue_index: Option<usize>,
    pub active_track_index: Option<usize>,
    pub live_queue_index: Option<usize>,
    pub is_spotify: bool,
    pub is_liked: bool,
}

#[derive(Debug, Clone)]
pub enum Message {
    Noop,
    Tick,
    SyncProviders,
    MacMenu(MacMenuCommand),
    WinTaskbar(WinTaskbarCommand),
    ClassicHoverTarget(Option<(ClassicHit, [f32; 4])>),
    FlushDirtySettings,
    WindowRawId(u64),
    DragWindow,
    MinimizeWindow,
    CloseWindow,
    HotSwapReload,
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
    SetResizeDragMode(ResizeDragMode),
    SetResizeDragging(bool),
    EndResizeDrag,
    SetScalePercent(u16),
    DragScalePercent(u16),
    AdjustScalePercent(i16),
    ToggleDoubleSize,
    SetPlHeight(u32),
    DragPlHeight(u32),
    ToggleTimeMode,
    SetClassicOverlay(ClassicOverlay),
    ToggleClassicMenu,
    CloseClassicOverlay,
    SetModernPlMenu(ModernPlMenu),
    SetPlaylistDisplayMode(PlaylistDisplayMode),
    SelectLiveQueueRow(usize),
    JumpToPlayingTrack,
    PlayPause,
    PlayOnly,
    PauseOnly,
    Stop,
    PrevTrack,
    NextTrack,
    SelectTrack(usize),
    Seek(f64),
    SetVolume(f32),
    AdjustVolume(f32),
    SetBalance(f32),
    SetMono(bool),
    ToggleMono,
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
    ClassicSelectPlTab(ClassicPlTab),
    ClassicUnfocusSearch,
    ClassicRightClickRow(usize),
    OpenTrackContextMenu(TrackContextTarget),
    CloseTrackContextMenu,
    ContextMenuPlayNow,
    ContextMenuAddToQueue,
    ContextMenuToggleLike,
    ContextMenuAddToPlaylist,
    ContextMenuRemoveFromPlaylist,
    ContextMenuSongRadio,
    ContextMenuGoToArtist,
    ContextMenuGoToAlbum,
    ContextMenuCopyLink,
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
    SpotifyAddToQueue(String),
    SpotifyToggleLikeCurrent,
    SpotifyUnlikeCurrent,
    SpotifyToggleLikeTrack(String),
    SpotifyOpenAddToPlaylist { uri: String, label: String },
    SpotifyOpenAddCurrentToPlaylist,
    SpotifyAddTrackToPlaylist {
        playlist_id: String,
        playlist_name: String,
        track_uri: String,
    },
    SpotifyRemoveCurrentFromActivePlaylist,
    SpotifyCloseAddToPlaylist,
    SpotifyStartRadio,
    SpotifyStartDj,
    SpotifyDjSwitchVibe,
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

struct CachedDialogFrame {
    skin_gen: u64,
    title: String,
    width: u32,
    height: u32,
    handle: iced::widget::image::Handle,
}

#[derive(Debug, Clone, Copy)]
struct WindowMoveDrag {
    win_x: i32,
    win_y: i32,
    orig_w: i32,
    orig_h: i32,
    start_cx: i32,
    start_cy: i32,
    last_x: i32,
    last_y: i32,
    use_ghost: bool,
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

struct AstoriaApp {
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
    modern_pl_menu: ModernPlMenu,
    playlist_display_mode: PlaylistDisplayMode,
    add_to_playlist_target: Option<(String, String)>,
    track_context_menu: Option<TrackContextTarget>,
    smooth_filter: bool,
    resize_drag_mode: ResizeDragMode,
    is_resize_dragging: bool,
    time_remaining: bool,
    window_active: bool,

    quality: QualityTier,
    volume: f32,
    balance: f32,
    mono: bool,
    normalize: bool,
    shuffle: bool,
    smart_shuffle: bool,
    repeat: bool,
    repeat_track: bool,
    autoplay: bool,
    eq: EqSettings,
    eq_preset_idx: usize,
    vis_mode: ClassicVisMode,

    queue: Vec<Track>,
    current_idx: Option<usize>,
    status_line: String,
    marquee_pixel_offset: usize,
    last_marquee_text: String,
    last_marquee_advance: Instant,
    last_classic_clock_sec: u32,

    skins: Vec<LoadedSkin>,
    active_skin_idx: usize,
    classic_palette: SkinUiPalette,
    skin_gen: u64,
    dialog_frame_cache: Mutex<Vec<CachedDialogFrame>>,
    skins_view: SkinsPanelView,
    prefer_builtin_skin: bool,
    user_overrode_skin: bool,
    show_eq: bool,
    show_pl: bool,
    pl_height: u32,
    classic_playlist_scroll: usize,
    classic_pl_tab: ClassicPlTab,
    classic_pl_drilled: bool,
    classic_pl_search_focused: bool,
    classic_pressed: Option<ClassicHit>,
    classic_frame: iced::widget::image::Handle,
    classic_marquee_frame: iced::widget::image::Handle,
    classic_state_cache: ClassicRenderState,
    classic_hover_hit: Option<(ClassicHit, [f32; 4])>,
    classic_hover_since: Option<Instant>,
    classic_tooltip_visible: bool,
    window_raw_id: u64,
    active_window_move: Option<WindowMoveDrag>,

    // Archive.org Skin Museum state
    museum_query: String,
    museum_results: Vec<MuseumSkinEntry>,
    museum_loading: bool,
    museum_downloading: Option<String>,
    museum_error: Option<String>,

    // Persistence & lifecycle guards
    persist_enabled: bool,
    settings_dirty: bool,
    settings_dirty_since: Option<Instant>,
    modern_cursor_y: Option<f32>,
    keep_soloist_on_drop: bool,
}

impl Drop for AstoriaApp {
    fn drop(&mut self) {
        self.shutdown_cleanly();
    }
}

impl AstoriaApp {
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
            win_taskbar_rx: win_taskbar::take_receiver(),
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
        let pl_height = saved.pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT);
        let mut status_line =
            "Ready. Click Spotify / YouTube in playlist or LIST OPTS.".to_string();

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
        audio.set_external_vis_volume(saved.volume);
        audio.set_balance(saved.balance);
        audio.set_mono(saved.mono);
        audio.set_normalize(saved.normalize);
        audio.set_eq(eq);
        spotify.set_autoplay(saved.autoplay);
        spotify.set_shuffle_mode(saved.shuffle || saved.smart_shuffle, saved.smart_shuffle);
        spotify.set_repeat(saved.repeat && !saved.repeat_track, saved.repeat_track);
        youtube.set_quality(saved.quality);

        let initial_sp_snap = spotify.snapshot();
        let initial_yt_snap = youtube.snapshot();
        let initial_classic_palette = skins[active_skin_idx].skin.sample_ui_palette();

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
            modern_pl_menu: ModernPlMenu::None,
            playlist_display_mode: PlaylistDisplayMode::LiveQueue,
            add_to_playlist_target: None,
            track_context_menu: None,
            smooth_filter,
            resize_drag_mode: saved.resize_drag_mode,
            is_resize_dragging: false,
            time_remaining: saved.time_remaining,
            window_active: true,
            quality: saved.quality,
            volume: saved.volume,
            balance: saved.balance,
            mono: saved.mono,
            normalize: saved.normalize,
            shuffle: saved.shuffle || saved.smart_shuffle,
            smart_shuffle: saved.smart_shuffle,
            repeat: saved.repeat || saved.repeat_track,
            repeat_track: saved.repeat_track,
            autoplay: saved.autoplay,
            eq,
            eq_preset_idx: 0,
            vis_mode: ClassicVisMode::Spectrum,
            queue: Vec::new(),
            current_idx: None,
            status_line,
            marquee_pixel_offset: 0,
            last_marquee_text: String::new(),
            last_marquee_advance: Instant::now(),
            last_classic_clock_sec: u32::MAX,
            skins,
            active_skin_idx,
            classic_palette: initial_classic_palette,
            skin_gen: 1,
            dialog_frame_cache: Mutex::new(Vec::new()),
            skins_view: SkinsPanelView::Local,
            prefer_builtin_skin,
            user_overrode_skin,
            show_eq: saved.classic_show_eq,
            show_pl: saved.classic_show_pl,
            pl_height,
            classic_playlist_scroll: 0,
            classic_pl_tab: ClassicPlTab::Queue,
            classic_pl_drilled: false,
            classic_pl_search_focused: false,
            classic_pressed: None,
            classic_frame: iced::widget::image::Handle::from_rgba(1, 1, vec![0, 0, 0, 0]),
            classic_marquee_frame: iced::widget::image::Handle::from_rgba(1, 1, vec![0, 0, 0, 0]),
            classic_state_cache: ClassicRenderState::default(),
            classic_hover_hit: None,
            classic_hover_since: None,
            classic_tooltip_visible: false,
            window_raw_id: 0,
            active_window_move: None,
            museum_query: String::new(),
            museum_results: Vec::new(),
            museum_loading: false,
            museum_downloading: None,
            museum_error: None,
            persist_enabled,
            settings_dirty: false,
            settings_dirty_since: None,
            modern_cursor_y: None,
            keep_soloist_on_drop: false,
        };

        if !cli.audio_files.is_empty() {
            for p in cli.audio_files {
                app.queue.push(track_from_local_path(p));
            }
            app.drawer_tab = DrawerTab::Deck;
            app.play_track_at(0, true);
        }

        app.rebuild_classic_static_frame();
        app.rebuild_classic_marquee_frame();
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

    fn shutdown_cleanly(&mut self) {
        if self.settings_dirty {
            self.persist_settings_now();
        }
        win_resize_ghost::shutdown();
        self.audio.set_external_vis_pid(None);
        win_taskbar::detach();
        if self.keep_soloist_on_drop {
            self.spotify.shutdown_keep_soloist();
        } else {
            self.spotify.shutdown();
        }
    }

    fn title(&self) -> String {
        match self.active_backend {
            ActiveBackend::Spotify => {
                if let Some(ref np) = self.sp_snap.now_playing {
                    if !np.title.is_empty() {
                        return if np.artist.is_empty() {
                            np.title.clone()
                        } else {
                            format!("{} - {}", np.artist, np.title)
                        };
                    }
                }
            }
            ActiveBackend::YouTube => {
                if let Some(ref np) = self.yt_snap.now_playing {
                    if !np.title.is_empty() {
                        return if np.artist.is_empty() {
                            np.title.clone()
                        } else {
                            format!("{} - {}", np.artist, np.title)
                        };
                    }
                }
            }
            ActiveBackend::Local => {}
        }
        if let Some(t) = self.current_idx.and_then(|i| self.queue.get(i)) {
            if !t.title.is_empty() {
                return if t.artist.is_empty() {
                    t.title.clone()
                } else {
                    format!("{} - {}", t.artist, t.title)
                };
            }
        }
        "Astoria".to_string()
    }

    fn scale_factor(&self) -> f32 {
        (self.scale_percent.clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT) as f32) / 100.0
    }

    fn classic_shuffle_mode(&self) -> ClassicShuffleMode {
        if self.smart_shuffle {
            ClassicShuffleMode::Smart
        } else if self.shuffle {
            ClassicShuffleMode::On
        } else {
            ClassicShuffleMode::Off
        }
    }

    fn classic_repeat_mode(&self) -> ClassicRepeatMode {
        if self.repeat_track {
            ClassicRepeatMode::One
        } else if self.repeat {
            ClassicRepeatMode::All
        } else {
            ClassicRepeatMode::Off
        }
    }

    fn current_spotify_track_uri(&self) -> Option<String> {
        if self.active_backend == ActiveBackend::Spotify {
            if let Some(ref np) = self.sp_snap.now_playing {
                if np.uri.starts_with("spotify:track:") {
                    return Some(np.uri.clone());
                }
            }
        }
        if let Some(t) = self.current_idx.and_then(|i| self.queue.get(i)) {
            if let TrackSource::RemoteUri {
                provider: ProviderId::Spotify,
                uri,
            } = &t.source
            {
                if uri.starts_with("spotify:track:") {
                    return Some(uri.clone());
                }
            }
        }
        None
    }

    fn current_spotify_track_label(&self) -> String {
        if self.active_backend == ActiveBackend::Spotify {
            if let Some(ref np) = self.sp_snap.now_playing {
                return if np.artist.is_empty() {
                    np.title.clone()
                } else {
                    format!("{} - {}", np.artist, np.title)
                };
            }
        }
        if let Some(t) = self.current_idx.and_then(|i| self.queue.get(i)) {
            return t.display_line();
        }
        "Current Track".to_string()
    }

    fn current_is_liked(&self) -> bool {
        self.current_spotify_track_uri()
            .as_deref()
            .map(|u| self.sp_snap.liked_uris.contains(u))
            .unwrap_or(false)
    }

    fn current_win_taskbar_state(&self) -> WinTaskbarState {
        let sp_uri = self.current_spotify_track_uri();
        let like_enabled =
            matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. }) && sp_uri.is_some();
        let is_liked = sp_uri
            .as_deref()
            .map(|u| self.sp_snap.liked_uris.contains(u))
            .unwrap_or(false);
        WinTaskbarState {
            is_playing: self.current_play_state() == PlayState::Playing,
            is_liked,
            like_enabled,
        }
    }

    fn sync_win_taskbar(&self) {
        win_taskbar::sync_state(self.current_win_taskbar_state());
    }

    fn sync_external_vis_pid(&self) {
        let target_pid = if self.active_backend == ActiveBackend::Spotify
            && self.sp_snap.play_state == PlayState::Playing
        {
            self.sp_snap.soloist_pid
        } else {
            None
        };
        self.audio.set_external_vis_volume(self.volume);
        self.audio.set_external_vis_pid(target_pid);
    }

    fn mac_menu_state(&self) -> MacMenuState {
        MacMenuState {
            is_classic: self.ui_mode == UiMode::Classic,
            scale_percent: self.scale_percent,
            smooth_filter: self.smooth_filter,
            show_eq: self.show_eq,
            show_pl: self.show_pl,
            shade_mode: self.shade_mode,
            shuffle: self.shuffle || self.smart_shuffle,
            repeat: self.repeat || self.repeat_track,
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
            resize_drag_mode: self.resize_drag_mode,
            classic_show_eq: self.show_eq,
            classic_show_pl: self.show_pl,
            pl_height: self.pl_height,
            time_remaining: self.time_remaining,
            volume: self.volume,
            balance: self.balance,
            mono: self.mono,
            normalize: self.normalize,
            eq_enabled: self.eq.enabled,
            eq_preamp_db: self.eq.preamp_db,
            eq_bands_db: self.eq.bands_db,
            quality: self.quality,
            shuffle: self.shuffle,
            smart_shuffle: self.smart_shuffle,
            repeat: self.repeat,
            repeat_track: self.repeat_track,
            autoplay: self.autoplay,
        }
    }

    fn persist_settings_now(&mut self) {
        if !self.persist_enabled {
            return;
        }
        let _ = self.current_settings().save();
        self.settings_dirty = false;
        self.settings_dirty_since = None;
    }

    fn mark_settings_dirty(&mut self) {
        if !self.persist_enabled {
            return;
        }
        self.settings_dirty = true;
        self.settings_dirty_since = Some(Instant::now());
    }

    /// Returns the unscaled 1x base logical window size. `iced_winit` multiplies this by
    /// `window.scale_factor() * self.scale_factor()` so both modes scale smoothly at any %.
    fn desired_window_size(&self) -> Size {
        let pl_h = self.pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT) as f32;
        match self.ui_mode {
            UiMode::Modernized => {
                let h = if self.shade_mode {
                    MODERN_SHADE_H
                } else if self.drawer_tab != DrawerTab::Deck {
                    MODERN_MAIN_H + MODERN_TABS_H + pl_h.max(MODERN_PANEL_MIN_H) + MODERN_GRIP_H
                } else {
                    let mut total = MODERN_MAIN_H + MODERN_TABS_H + MODERN_GRIP_H;
                    if self.show_eq {
                        total += MODERN_EQ_H;
                    }
                    if self.show_pl {
                        total += pl_h;
                    }
                    total
                };
                Size::new(MODERN_WIDTH, h)
            }
            UiMode::Classic => {
                let mut lh = self.active_skin().logical_height(&self.classic_state_cache);
                let min_overlay_h = match self.classic_overlay {
                    ClassicOverlay::None => 0,
                    ClassicOverlay::Menu
                    | ClassicOverlay::PlAdd
                    | ClassicOverlay::PlRem
                    | ClassicOverlay::PlSel
                    | ClassicOverlay::PlMisc => 212,
                    ClassicOverlay::TrackInfo | ClassicOverlay::AddToPlaylist => 236,
                    ClassicOverlay::Spotify
                    | ClassicOverlay::YouTube
                    | ClassicOverlay::Skins
                    | ClassicOverlay::Opts => 276,
                };
                if lh < min_overlay_h {
                    lh = min_overlay_h;
                }
                if self.track_context_menu.is_some() && lh < 258 {
                    lh = 258;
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

    fn refresh_classic_palette(&mut self) {
        self.classic_palette = self.active_skin().sample_ui_palette();
        self.skin_gen = self.skin_gen.wrapping_add(1);
        if let Ok(mut cache) = self.dialog_frame_cache.lock() {
            cache.clear();
        }
    }

    fn active_palette(&self) -> UiPalette {
        match self.ui_mode {
            UiMode::Classic => UiPalette::from_wsz(self.classic_palette),
            UiMode::Modernized => UiPalette::modern(),
        }
    }

    fn active_ghost_accent_rgb(&self) -> [u8; 3] {
        match self.ui_mode {
            UiMode::Classic => [
                self.classic_palette.accent[0],
                self.classic_palette.accent[1],
                self.classic_palette.accent[2],
            ],
            UiMode::Modernized => win_resize_ghost::DEFAULT_AMBER_RGB,
        }
    }

    fn effective_classic_filter(&self) -> iced::widget::image::FilterMethod {
        if self.smooth_filter && !self.is_resize_dragging {
            iced::widget::image::FilterMethod::Linear
        } else {
            iced::widget::image::FilterMethod::Nearest
        }
    }

    fn cancel_active_window_move(&mut self) {
        if self.active_window_move.take().is_some() {
            win_resize_ghost::hide();
        }
    }

    fn finish_active_window_move(&mut self) {
        if let Some(m) = self.active_window_move.take() {
            if m.use_ghost {
                win_resize_ghost::hide();
                if (m.last_x, m.last_y) != (m.win_x, m.win_y) {
                    win_resize_ghost::set_window_pos(self.window_raw_id, m.last_x, m.last_y);
                }
            }
        }
    }

    fn editable_active_playlist_id(&self) -> Option<String> {
        let pl_id = self.sp_snap.active_playlist_id.as_ref()?;
        let editable = self
            .sp_snap
            .playlists
            .iter()
            .find(|p| p.id == *pl_id)
            .map(|p| p.can_edit)
            .unwrap_or(true);
        if editable {
            Some(pl_id.clone())
        } else {
            None
        }
    }

    fn clear_classic_hover(&mut self) {
        self.classic_hover_hit = None;
        self.classic_hover_since = None;
        self.classic_tooltip_visible = false;
    }

    fn cached_classic_dialog_frame(
        &self,
        width: u32,
        height: u32,
        title: &str,
    ) -> iced::widget::image::Handle {
        if let Ok(mut cache) = self.dialog_frame_cache.lock() {
            if let Some(entry) = cache.iter().find(|c| {
                c.skin_gen == self.skin_gen
                    && c.width == width
                    && c.height == height
                    && c.title == title
            }) {
                return entry.handle.clone();
            }
            let img = self.active_skin().render_dialog_frame(width, height, title);
            let handle = iced::widget::image::Handle::from_rgba(img.width, img.height, img.pixels);
            if cache.len() >= 4 {
                cache.remove(0);
            }
            cache.push(CachedDialogFrame {
                skin_gen: self.skin_gen,
                title: title.to_string(),
                width,
                height,
                handle: handle.clone(),
            });
            return handle;
        }
        let img = self.active_skin().render_dialog_frame(width, height, title);
        iced::widget::image::Handle::from_rgba(img.width, img.height, img.pixels)
    }

    fn wrap_classic_dialog<'a>(
        &self,
        width: u32,
        height: u32,
        title: &str,
        on_close: Message,
        body: Element<'a, Message>,
    ) -> Element<'a, Message> {
        let frame_handle = self.cached_classic_dialog_frame(width, height, title);
        let bg: Element<'_, Message> = iced::widget::image(frame_handle)
            .width(width as f32)
            .height(height as f32)
            .filter_method(self.effective_classic_filter())
            .into();

        let content = container(body)
            .padding(iced::Padding {
                top: (DIALOG_TITLE_HEIGHT + 3) as f32,
                right: 5.0,
                bottom: 5.0,
                left: 5.0,
            })
            .width(width as f32)
            .height(height as f32);

        let close_hotspot = container(
            mouse_area(
                container(space::horizontal())
                    .width(12.0)
                    .height(DIALOG_TITLE_HEIGHT as f32),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(on_close),
        )
        .width(width as f32)
        .height(height as f32)
        .align_x(Alignment::End)
        .align_y(Alignment::Start);

        stack![bg, content, close_hotspot]
            .width(width as f32)
            .height(height as f32)
            .into()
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
            "Click Spotify / YT or LIST OPTS".to_string(),
            "ASTORIA - CLICK PLAYLIST FOR SPOTIFY / YT OR LIST OPTS".to_string(),
        )
    }

    fn showing_live_spotify_queue(&self) -> bool {
        self.playlist_display_mode == PlaylistDisplayMode::LiveQueue
            && self.active_backend == ActiveBackend::Spotify
            && (self.sp_snap.now_playing.is_some() || !self.sp_snap.queue_upcoming.is_empty())
            && (!self.sp_snap.queue_upcoming.is_empty() || self.queue.is_empty())
    }

    fn live_spotify_queue_rows(&self) -> Vec<(String, String, bool, Option<String>)> {
        let mut out = Vec::new();
        if let Some(ref np) = self.sp_snap.now_playing {
            let label = if np.artist.is_empty() {
                np.title.clone()
            } else {
                format!("{} - {}", np.artist, np.title)
            };
            let dur = if np.duration_secs > 0.0 {
                fmt_mmss(np.duration_secs as u32)
            } else {
                "--:--".to_string()
            };
            out.push((label, dur, true, Some(np.uri.clone())));
        }
        for (i, tr) in self.sp_snap.queue_upcoming.iter().enumerate() {
            let src = self
                .sp_snap
                .queue_upcoming_sources
                .get(i)
                .map(String::as_str)
                .unwrap_or("context");
            let prefix = match src {
                "queue" => "[Q] ",
                "autoplay" => "[A] ",
                _ => "",
            };
            let label = format!("{prefix}{}", tr.display_line());
            let dur = tr
                .duration_secs
                .map(fmt_mmss)
                .unwrap_or_else(|| "--:--".to_string());
            let uri = match &tr.source {
                TrackSource::RemoteUri { uri, .. } => Some(uri.clone()),
                _ => None,
            };
            out.push((label, dur, false, uri));
        }
        out
    }

    fn active_playlist_row_count(&self) -> usize {
        if self.showing_live_spotify_queue() {
            let cur = usize::from(self.sp_snap.now_playing.is_some());
            cur + self.sp_snap.queue_upcoming.len()
        } else {
            self.queue.len()
        }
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
        let vis_rows = playlist_visible_rows_for(self.pl_height, true);
        self.current_idx = Some(idx);
        if idx < self.classic_playlist_scroll {
            self.classic_playlist_scroll = idx;
        } else if idx >= self.classic_playlist_scroll + vis_rows {
            self.classic_playlist_scroll = idx.saturating_sub(vis_rows.saturating_sub(1));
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
        self.sync_external_vis_pid();
        self.sync_win_taskbar();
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
                self.refresh_classic_palette();
                self.rebuild_classic_static_frame();
                self.rebuild_classic_marquee_frame();
                self.persist_settings_now();
                self.sync_mac_menu();
            }
            Err(e) => {
                self.status_line = format!("Failed to load .wsz skin: {e}");
            }
        }
    }

    fn classic_spotify_track_rows(&self, empty_fallback: &str) -> Vec<ClassicTrackRow> {
        let cur_uri = self.current_spotify_track_uri();
        if self.sp_snap.active_tracks.is_empty() {
            let msg = self
                .sp_snap
                .busy_message
                .as_deref()
                .unwrap_or(empty_fallback)
                .to_ascii_uppercase();
            let tag = if self.sp_snap.busy_message.is_some() {
                "..."
            } else {
                "0"
            };
            return vec![ClassicTrackRow {
                label: msg,
                duration_text: tag.to_string(),
                is_current: false,
            }];
        }
        self.sp_snap
            .active_tracks
            .iter()
            .map(|tr| {
                let is_cur = cur_uri.as_deref().is_some_and(|u| match &tr.source {
                    TrackSource::RemoteUri {
                        provider: ProviderId::Spotify,
                        uri,
                    } => uri == u,
                    _ => false,
                });
                ClassicTrackRow {
                    label: tr.display_line().to_ascii_uppercase(),
                    duration_text: tr
                        .duration_secs
                        .map(fmt_mmss)
                        .unwrap_or_else(|| "--:--".to_string()),
                    is_current: is_cur,
                }
            })
            .collect()
    }

    fn classic_playlist_rows(&self) -> Vec<ClassicTrackRow> {
        let sp_connected = matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. });

        if sp_connected && self.classic_pl_drilled {
            return self.classic_spotify_track_rows("NO TRACKS FOUND");
        }

        match self.classic_pl_tab {
            ClassicPlTab::Queue => {
                if self.showing_live_spotify_queue() {
                    self.live_spotify_queue_rows()
                        .into_iter()
                        .map(|(label, duration_text, is_current, _)| ClassicTrackRow {
                            label: if is_current {
                                format!("> {}", label.to_ascii_uppercase())
                            } else {
                                label.to_ascii_uppercase()
                            },
                            duration_text,
                            is_current,
                        })
                        .collect()
                } else if self.queue.is_empty() {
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
                }
            }
            ClassicPlTab::Playlists => {
                if !sp_connected {
                    return vec![ClassicTrackRow {
                        label: "SIGN IN TO SPOTIFY".to_string(),
                        duration_text: "GO".to_string(),
                        is_current: false,
                    }];
                }
                if self.sp_snap.playlists.is_empty() {
                    let msg = self
                        .sp_snap
                        .busy_message
                        .as_deref()
                        .unwrap_or("CLICK TO SYNC PLAYLISTS")
                        .to_ascii_uppercase();
                    return vec![ClassicTrackRow {
                        label: msg,
                        duration_text: "SYNC".to_string(),
                        is_current: false,
                    }];
                }
                self.sp_snap
                    .playlists
                    .iter()
                    .map(|pl| ClassicTrackRow {
                        label: pl.name.to_ascii_uppercase(),
                        duration_text: format!("{}", pl.track_count),
                        is_current: self.sp_snap.active_playlist_id.as_deref()
                            == Some(pl.id.as_str()),
                    })
                    .collect()
            }
            ClassicPlTab::Liked => {
                if !sp_connected {
                    return vec![ClassicTrackRow {
                        label: "SIGN IN TO SPOTIFY".to_string(),
                        duration_text: "GO".to_string(),
                        is_current: false,
                    }];
                }
                if self.sp_snap.active_tracks_label != "Liked Songs" {
                    let msg = self
                        .sp_snap
                        .busy_message
                        .as_deref()
                        .unwrap_or("LOADING LIKED SONGS...")
                        .to_ascii_uppercase();
                    return vec![ClassicTrackRow {
                        label: msg,
                        duration_text: "...".to_string(),
                        is_current: false,
                    }];
                }
                self.classic_spotify_track_rows("NO LIKED SONGS LOADED")
            }
            ClassicPlTab::Recent => {
                if !sp_connected {
                    return vec![ClassicTrackRow {
                        label: "SIGN IN TO SPOTIFY".to_string(),
                        duration_text: "GO".to_string(),
                        is_current: false,
                    }];
                }
                if self.sp_snap.active_tracks_label != "Recently Played" {
                    let msg = self
                        .sp_snap
                        .busy_message
                        .as_deref()
                        .unwrap_or("LOADING RECENTLY PLAYED...")
                        .to_ascii_uppercase();
                    return vec![ClassicTrackRow {
                        label: msg,
                        duration_text: "...".to_string(),
                        is_current: false,
                    }];
                }
                self.classic_spotify_track_rows("NO RECENT TRACKS LOADED")
            }
            ClassicPlTab::Dj => {
                if !sp_connected {
                    return vec![ClassicTrackRow {
                        label: "SIGN IN TO SPOTIFY FOR AI DJ".to_string(),
                        duration_text: "GO".to_string(),
                        is_current: false,
                    }];
                }
                let mut rows = Vec::with_capacity(3 + self.sp_snap.queue_upcoming.len());
                rows.push(ClassicTrackRow {
                    label: if self.sp_snap.is_dj_active {
                        "> DJ X ACTIVE (PLAYING)".to_string()
                    } else {
                        "> START SPOTIFY AI DJ".to_string()
                    },
                    duration_text: if self.sp_snap.is_dj_active {
                        "LIVE".to_string()
                    } else {
                        "GO".to_string()
                    },
                    is_current: self.sp_snap.is_dj_active,
                });
                rows.push(ClassicTrackRow {
                    label: ">> SWITCH DJ VIBE / NEXT SET".to_string(),
                    duration_text: "NEXT".to_string(),
                    is_current: false,
                });
                if let Some(ref busy) = self.sp_snap.busy_message {
                    rows.push(ClassicTrackRow {
                        label: busy.to_ascii_uppercase(),
                        duration_text: "!".to_string(),
                        is_current: false,
                    });
                }
                for tr in &self.sp_snap.queue_upcoming {
                    rows.push(ClassicTrackRow {
                        label: tr.display_line().to_ascii_uppercase(),
                        duration_text: tr
                            .duration_secs
                            .map(fmt_mmss)
                            .unwrap_or_else(|| "--:--".to_string()),
                        is_current: false,
                    });
                }
                rows
            }
            ClassicPlTab::Devices => {
                let mut rows = Vec::with_capacity(2 + self.sp_snap.devices.len());
                let soloist_ready = self.sp_snap.soloist_status == SoloistStatus::Ready;
                rows.push(ClassicTrackRow {
                    label: if soloist_ready {
                        "SOLOIST: READY (FLAC 24-BIT)".to_string()
                    } else {
                        "SETUP SOLOIST LOSSLESS ->".to_string()
                    },
                    duration_text: if soloist_ready {
                        "ENG*".to_string()
                    } else {
                        "ENG".to_string()
                    },
                    is_current: soloist_ready && self.sp_snap.soloist_is_active,
                });
                if !sp_connected {
                    rows.push(ClassicTrackRow {
                        label: "SIGN IN TO SPOTIFY".to_string(),
                        duration_text: "GO".to_string(),
                        is_current: false,
                    });
                } else if self.sp_snap.devices.is_empty() {
                    rows.push(ClassicTrackRow {
                        label: "REFRESH CONNECT DEVICES".to_string(),
                        duration_text: "SYNC".to_string(),
                        is_current: false,
                    });
                } else {
                    for dev in &self.sp_snap.devices {
                        let active = dev.is_active
                            || self.sp_snap.active_device_id.as_deref() == Some(dev.id.as_str());
                        rows.push(ClassicTrackRow {
                            label: if active {
                                format!("* {}", dev.name.to_ascii_uppercase())
                            } else {
                                dev.name.to_ascii_uppercase()
                            },
                            duration_text: truncate_ascii(&dev.device_type.to_ascii_uppercase(), 6),
                            is_current: active,
                        });
                    }
                }
                rows
            }
        }
    }

    fn classic_active_row_count(&self) -> usize {
        if self.ui_mode == UiMode::Classic {
            self.classic_state_cache.playlist_rows.len()
        } else {
            self.active_playlist_row_count()
        }
    }

    fn build_track_context_from_track(
        &self,
        tr: &Track,
        playlist_id: Option<String>,
        queue_index: Option<usize>,
        active_track_index: Option<usize>,
        live_queue_index: Option<usize>,
    ) -> TrackContextTarget {
        let sp_uri = match &tr.source {
            TrackSource::RemoteUri {
                provider: ProviderId::Spotify,
                uri,
            } => Some(uri.clone()),
            _ => None,
        };
        let is_spotify = sp_uri.is_some();
        let is_liked = sp_uri
            .as_deref()
            .is_some_and(|u| self.sp_snap.liked_uris.contains(u));
        TrackContextTarget {
            uri: sp_uri,
            title: tr.title.clone(),
            artist: tr.artist.clone(),
            album: tr.album.clone(),
            playlist_id,
            queue_index,
            active_track_index,
            live_queue_index,
            is_spotify,
            is_liked,
        }
    }

    fn build_classic_row_context(&self, row_idx: usize) -> Option<TrackContextTarget> {
        let sp_connected = matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. });
        if sp_connected && self.classic_pl_drilled {
            let tr = self.sp_snap.active_tracks.get(row_idx)?;
            return Some(self.build_track_context_from_track(
                tr,
                self.editable_active_playlist_id(),
                None,
                Some(row_idx),
                None,
            ));
        }
        match self.classic_pl_tab {
            ClassicPlTab::Queue => {
                if self.showing_live_spotify_queue() {
                    if let Some(ref np) = self.sp_snap.now_playing {
                        if row_idx == 0 {
                            let is_liked = self.sp_snap.liked_uris.contains(&np.uri);
                            return Some(TrackContextTarget {
                                uri: Some(np.uri.clone()),
                                title: np.title.clone(),
                                artist: np.artist.clone(),
                                album: np.album.clone(),
                                playlist_id: None,
                                queue_index: None,
                                active_track_index: None,
                                live_queue_index: Some(0),
                                is_spotify: np.uri.starts_with("spotify:"),
                                is_liked,
                            });
                        }
                        let up = self.sp_snap.queue_upcoming.get(row_idx - 1)?;
                        return Some(self.build_track_context_from_track(
                            up,
                            None,
                            None,
                            None,
                            Some(row_idx),
                        ));
                    }
                    let up = self.sp_snap.queue_upcoming.get(row_idx)?;
                    Some(self.build_track_context_from_track(
                        up,
                        None,
                        None,
                        None,
                        Some(row_idx),
                    ))
                } else if !self.queue.is_empty() {
                    let tr = self.queue.get(row_idx)?;
                    Some(self.build_track_context_from_track(
                        tr,
                        None,
                        Some(row_idx),
                        None,
                        None,
                    ))
                } else {
                    None
                }
            }
            ClassicPlTab::Liked => {
                if !sp_connected || self.sp_snap.active_tracks_label != "Liked Songs" {
                    return None;
                }
                let tr = self.sp_snap.active_tracks.get(row_idx)?;
                Some(self.build_track_context_from_track(
                    tr,
                    None,
                    None,
                    Some(row_idx),
                    None,
                ))
            }
            ClassicPlTab::Recent => {
                if !sp_connected || self.sp_snap.active_tracks_label != "Recently Played" {
                    return None;
                }
                let tr = self.sp_snap.active_tracks.get(row_idx)?;
                Some(self.build_track_context_from_track(
                    tr,
                    None,
                    None,
                    Some(row_idx),
                    None,
                ))
            }
            ClassicPlTab::Dj => {
                if !sp_connected {
                    return None;
                }
                let up_start = 2 + usize::from(self.sp_snap.busy_message.is_some());
                if row_idx < up_start {
                    return None;
                }
                let up_idx = row_idx - up_start;
                let tr = self.sp_snap.queue_upcoming.get(up_idx)?;
                let live_idx = up_idx + usize::from(self.sp_snap.now_playing.is_some());
                Some(self.build_track_context_from_track(
                    tr,
                    None,
                    None,
                    None,
                    Some(live_idx),
                ))
            }
            ClassicPlTab::Playlists | ClassicPlTab::Devices => None,
        }
    }

    fn search_spotify_in_current_mode(&mut self, query: String) -> Task<Message> {
        let trimmed = query.trim().to_string();
        if trimmed.is_empty() {
            return Task::none();
        }
        if !matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. }) {
            return self.update(Message::QuickStartSpotify);
        }
        self.sp_search_query = trimmed.clone();
        self.spotify.search(trimmed.clone());
        self.status_line = format!("Searching Spotify: {trimmed}...");
        match self.ui_mode {
            UiMode::Classic if self.classic_overlay == ClassicOverlay::None => {
                self.classic_pl_drilled = true;
                self.classic_playlist_scroll = 0;
                self.classic_pl_search_focused = false;
                self.rebuild_classic_static_frame();
                self.sync_window_size()
            }
            UiMode::Classic => {
                self.sp_view = SpotifyPanelView::Tracks;
                self.classic_overlay = ClassicOverlay::Spotify;
                self.sync_window_size()
            }
            UiMode::Modernized => {
                self.sp_view = SpotifyPanelView::Tracks;
                self.drawer_tab = DrawerTab::Spotify;
                self.sync_window_size()
            }
        }
    }

    fn play_classic_spotify_active_track(&mut self, idx: usize) -> Task<Message> {
        let tracks = self.sp_snap.active_tracks.clone();
        if idx >= tracks.len() {
            return Task::none();
        }
        if self.sp_snap.audio_key_blocked
            || matches!(
                self.sp_snap.soloist_status,
                SoloistStatus::NeedsPairing | SoloistStatus::BuildExpired
            )
        {
            self.sp_view = SpotifyPanelView::Engine;
            self.classic_overlay = ClassicOverlay::Spotify;
            return self.sync_window_size();
        }
        self.queue = tracks;
        self.playlist_display_mode = PlaylistDisplayMode::TrackList;
        self.play_track_at(idx, true);
        Task::none()
    }

    fn submit_classic_inline_search(&mut self) -> Task<Message> {
        self.classic_pl_search_focused = false;
        if !matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. }) {
            return self.update(Message::QuickStartSpotify);
        }
        let q = self.sp_search_query.trim().to_string();
        if !q.is_empty() {
            self.spotify.search(q.clone());
            self.classic_pl_drilled = true;
            self.classic_playlist_scroll = 0;
            self.status_line = format!("Searching Spotify: {q}...");
        }
        self.rebuild_classic_static_frame();
        Task::none()
    }

    fn build_classic_state(&self) -> ClassicRenderState {
        let (_, _, marquee) = self.current_display_meta();
        let (_, bitrate_kbps, khz, _channels) = self.current_telemetry();
        let pl_h = self.pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT);
        let vis_rows = playlist_visible_rows_for(pl_h, true);

        let rows = self.classic_playlist_rows();

        let max_scroll = rows.len().saturating_sub(vis_rows);
        let scroll = self.classic_playlist_scroll.min(max_scroll);

        let elapsed = self.current_elapsed_secs() as u32;
        let duration = self.current_duration_secs() as u32;
        let breadcrumb = if self.classic_pl_drilled {
            let lbl = self.sp_snap.active_tracks_label.trim();
            Some(if lbl.is_empty() {
                "TRACKS".to_string()
            } else {
                lbl.to_string()
            })
        } else {
            None
        };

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
            marquee_offset: self.marquee_pixel_offset,
            bitrate_kbps,
            sample_rate_khz: khz.round() as u32,
            stereo: !self.mono,
            volume: self.volume,
            balance: self.balance,
            shuffle: self.classic_shuffle_mode(),
            repeat: self.classic_repeat_mode(),
            show_eq: self.show_eq,
            show_pl: self.show_pl,
            pl_height: pl_h,
            shade_mode: self.shade_mode,
            eq_enabled: self.eq.enabled,
            eq_auto: self.autoplay,
            eq_preamp_db: self.eq.preamp_db,
            eq_bands_db: self.eq.bands_db,
            vis_mode: self.vis_mode,
            spectrum_bars: [0.0; 19],
            spectrum_peaks: [0.0; 19],
            oscilloscope: [0.0; 76],
            playlist_rows: rows,
            playlist_scroll: scroll,
            pl_nav_enabled: true,
            pl_active_tab: self.classic_pl_tab,
            pl_breadcrumb: breadcrumb,
            pl_search_text: self.sp_search_query.clone(),
            pl_search_focused: self.classic_pl_search_focused,
        }
    }

    fn marquee_scrolls(&self) -> bool {
        self.classic_state_cache.track_marquee.chars().count() * 5 > MARQUEE_WIDTH as usize
    }

    fn rebuild_classic_marquee_frame(&mut self) {
        let img = self.active_skin().render_marquee_strip(
            &self.classic_state_cache.track_marquee,
            self.marquee_pixel_offset,
        );
        self.classic_marquee_frame =
            iced::widget::image::Handle::from_rgba(img.width, img.height, img.pixels);
        self.last_marquee_text = self.classic_state_cache.track_marquee.clone();
    }

    fn rebuild_classic_static_frame(&mut self) {
        let st = self.build_classic_state();
        self.last_classic_clock_sec = st.elapsed_secs;
        let text_changed = st.track_marquee != self.last_marquee_text;
        // Render static frame WITHOUT the marquee strip (154x6 marquee renders separately
        // at ~160ms only when text overflows 154px, cutting Classic CPU dramatically).
        let img = self.active_skin().render_static_frame_without_marquee(&st);
        self.classic_frame =
            iced::widget::image::Handle::from_rgba(img.width, img.height, img.pixels);
        self.classic_state_cache = st;
        if text_changed {
            self.marquee_pixel_offset = 0;
            self.last_marquee_advance = Instant::now();
            self.rebuild_classic_marquee_frame();
        }
    }

    fn pull_provider_snapshots(&mut self) -> bool {
        let prev_active_backend = self.active_backend;
        let prev_sp_auth = self.sp_snap.auth.clone();
        let prev_sp_play_state = self.sp_snap.play_state;
        let prev_sp_uri = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone());
        let prev_sp_pl_len = self.sp_snap.playlists.len();
        let prev_sp_active_pl_id = self.sp_snap.active_playlist_id.clone();
        let prev_sp_active_label = self.sp_snap.active_tracks_label.clone();
        let prev_sp_active_len = self.sp_snap.active_tracks.len();
        let prev_sp_active_first = self.sp_snap.active_tracks.first().map(|t| t.id.clone());
        let prev_sp_is_dj = self.sp_snap.is_dj_active;
        let prev_sp_dev_len = self.sp_snap.devices.len();
        let prev_sp_active_dev = self.sp_snap.active_device_id.clone();
        let prev_sp_busy = self.sp_snap.busy_message.clone();
        let prev_sp_soloist = self.sp_snap.soloist_status.clone();
        let prev_sp_soloist_pid = self.sp_snap.soloist_pid;
        let prev_sp_codec = self.sp_snap.codec.clone();
        let prev_sp_blocked = self.sp_snap.audio_key_blocked;
        let prev_sp_shuffle = self.sp_snap.shuffle;
        let prev_sp_smart_shuffle = self.sp_snap.smart_shuffle;
        let prev_sp_repeat_ctx = self.sp_snap.repeat_context;
        let prev_sp_repeat_trk = self.sp_snap.repeat_track;
        let prev_sp_autoplay = self.sp_snap.autoplay_enabled;
        let prev_sp_queue_sig: Vec<String> = self
            .sp_snap
            .queue_upcoming
            .iter()
            .take(12)
            .map(|t| t.id.clone())
            .collect();
        let prev_sp_liked_len = self.sp_snap.liked_uris.len();
        let prev_sp_cur_liked = prev_sp_uri
            .as_deref()
            .map(|u| self.sp_snap.liked_uris.contains(u))
            .unwrap_or(false);
        let prev_yt_auth = self.yt_snap.auth.clone();
        let prev_yt_play_state = self.yt_snap.play_state;
        let prev_yt_uri = self.yt_snap.now_playing.as_ref().map(|n| n.uri.clone());
        let prev_yt_count = self.yt_snap.active_tracks.len();

        self.local_snap = self.audio.snapshot();
        self.sp_snap = self.spotify.snapshot();
        self.yt_snap = self.youtube.snapshot();

        // Auto-switch active backend if playback starts via Spotify Connect or YouTube URL,
        // or when hot-swapping into an existing paused Spotify Soloist session.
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
        } else if self.active_backend == ActiveBackend::Local
            && self.queue.is_empty()
            && self.sp_snap.now_playing.is_some()
        {
            self.active_backend = ActiveBackend::Spotify;
            self.rebuild_classic_static_frame();
        }

        // Mirror remote Spotify / Soloist 3-state shuffle and repeat changes
        let mut mode_mirrored = false;
        if self.active_backend == ActiveBackend::Spotify || self.sp_snap.soloist_is_active {
            if prev_sp_shuffle != self.sp_snap.shuffle
                || prev_sp_smart_shuffle != self.sp_snap.smart_shuffle
            {
                self.smart_shuffle = self.sp_snap.smart_shuffle;
                self.shuffle = self.sp_snap.shuffle || self.sp_snap.smart_shuffle;
                mode_mirrored = true;
            }
            if prev_sp_repeat_ctx != self.sp_snap.repeat_context
                || prev_sp_repeat_trk != self.sp_snap.repeat_track
            {
                self.repeat_track = self.sp_snap.repeat_track;
                self.repeat = self.sp_snap.repeat_context || self.sp_snap.repeat_track;
                mode_mirrored = true;
            }
            if prev_sp_autoplay != self.sp_snap.autoplay_enabled {
                self.autoplay = self.sp_snap.autoplay_enabled;
                mode_mirrored = true;
            }
            if mode_mirrored {
                self.sync_mac_menu();
            }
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
                self.audio.set_external_vis_volume(self.volume);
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
                self.advance_on_track_end();
            }
        }

        if self.sp_snap.track_finished_seq != self.last_sp_finished_seq {
            self.last_sp_finished_seq = self.sp_snap.track_finished_seq;
            if self.active_backend == ActiveBackend::Spotify && !self.queue.is_empty() {
                self.advance_on_track_end();
            }
        }

        if self.yt_snap.track_finished_seq != self.last_yt_finished_seq {
            self.last_yt_finished_seq = self.yt_snap.track_finished_seq;
            if self.active_backend == ActiveBackend::YouTube && !self.queue.is_empty() {
                self.advance_on_track_end();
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

        // Sync live Windows WASAPI Process Loopback visualizer PID + Windows Taskbar toolbar state
        self.sync_external_vis_pid();
        self.sync_win_taskbar();

        let new_sp_uri = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone());
        let new_yt_uri = self.yt_snap.now_playing.as_ref().map(|n| n.uri.clone());
        let new_sp_queue_sig: Vec<String> = self
            .sp_snap
            .queue_upcoming
            .iter()
            .take(12)
            .map(|t| t.id.clone())
            .collect();
        let new_sp_cur_liked = new_sp_uri
            .as_deref()
            .map(|u| self.sp_snap.liked_uris.contains(u))
            .unwrap_or(false);

        let new_sp_active_first = self.sp_snap.active_tracks.first().map(|t| t.id.clone());
        let classic_nav_busy_changed = (self.classic_pl_tab != ClassicPlTab::Queue
            || self.classic_pl_drilled)
            && prev_sp_busy != self.sp_snap.busy_message;

        mode_mirrored
            || prev_active_backend != self.active_backend
            || prev_sp_auth != self.sp_snap.auth
            || prev_sp_play_state != self.sp_snap.play_state
            || prev_yt_auth != self.yt_snap.auth
            || prev_yt_play_state != self.yt_snap.play_state
            || prev_sp_uri != new_sp_uri
            || prev_yt_uri != new_yt_uri
            || prev_sp_pl_len != self.sp_snap.playlists.len()
            || prev_sp_active_pl_id != self.sp_snap.active_playlist_id
            || prev_sp_active_label != self.sp_snap.active_tracks_label
            || prev_sp_active_len != self.sp_snap.active_tracks.len()
            || prev_sp_active_first != new_sp_active_first
            || prev_sp_is_dj != self.sp_snap.is_dj_active
            || prev_sp_dev_len != self.sp_snap.devices.len()
            || prev_sp_active_dev != self.sp_snap.active_device_id
            || classic_nav_busy_changed
            || prev_sp_soloist != self.sp_snap.soloist_status
            || prev_sp_soloist_pid != self.sp_snap.soloist_pid
            || prev_sp_codec != self.sp_snap.codec
            || prev_sp_blocked != self.sp_snap.audio_key_blocked
            || prev_sp_queue_sig != new_sp_queue_sig
            || prev_sp_liked_len != self.sp_snap.liked_uris.len()
            || prev_sp_cur_liked != new_sp_cur_liked
    }

    fn advance_on_track_end(&mut self) {
        if self.repeat_track {
            if let Some(i) = self.current_idx {
                self.play_track_at(i, true);
                return;
            }
        }
        self.advance_next();
    }

    fn advance_next(&mut self) {
        if self.active_backend == ActiveBackend::Spotify
            && (self.showing_live_spotify_queue() || self.queue.is_empty())
        {
            self.spotify.next_connect();
            return;
        }
        if self.queue.is_empty() {
            return;
        }
        let next = if (self.shuffle || self.smart_shuffle) && self.queue.len() > 1 {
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
        if self.active_backend == ActiveBackend::Spotify
            && (self.showing_live_spotify_queue() || self.queue.is_empty())
        {
            self.spotify.prev_connect();
            return;
        }
        if self.queue.is_empty() {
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
        if !matches!(hit, ClassicHit::PlSearchBox | ClassicHit::PlSearchSubmit) {
            self.classic_pl_search_focused = false;
        }
        match hit {
            ClassicHit::DragWindow => self.update(Message::DragWindow),
            ClassicHit::MinimizeWindow => self.update(Message::MinimizeWindow),
            ClassicHit::CloseWindow => self.update(Message::CloseWindow),
            ClassicHit::Prev => {
                self.advance_prev();
                Task::none()
            }
            ClassicHit::Play => self.update(Message::PlayOnly),
            ClassicHit::Pause => self.update(Message::PauseOnly),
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
            ClassicHit::SetMono(mono) => self.update(Message::SetMono(mono)),
            ClassicHit::ClutterInfo => {
                self.update(Message::SetClassicOverlay(ClassicOverlay::TrackInfo))
            }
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
            ClassicHit::EqToggleAuto => self.update(Message::ToggleAutoplay),
            ClassicHit::EqPresets => self.update(Message::CycleEqPreset),
            ClassicHit::EqPreamp(db) => self.update(Message::SetPreamp(db)),
            ClassicHit::EqBand(band, db) => self.update(Message::SetEqBand(band, db)),
            ClassicHit::PlaylistRow(idx) => {
                let sp_connected = matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. });
                if sp_connected && self.classic_pl_drilled {
                    return self.play_classic_spotify_active_track(idx);
                }
                match self.classic_pl_tab {
                    ClassicPlTab::Queue => {
                        if self.showing_live_spotify_queue() {
                            self.update(Message::SelectLiveQueueRow(idx))
                        } else if self.queue.is_empty() {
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
                    ClassicPlTab::Playlists => {
                        if !sp_connected {
                            return self.update(Message::QuickStartSpotify);
                        }
                        if self.sp_snap.playlists.is_empty() {
                            self.spotify.refresh_playlists();
                            return Task::none();
                        }
                        if let Some(pl) = self.sp_snap.playlists.get(idx).cloned() {
                            self.spotify.load_playlist_tracks(pl.id, pl.name);
                            self.classic_pl_drilled = true;
                            self.classic_playlist_scroll = 0;
                        }
                        Task::none()
                    }
                    ClassicPlTab::Liked => {
                        if !sp_connected {
                            return self.update(Message::QuickStartSpotify);
                        }
                        if self.sp_snap.active_tracks_label != "Liked Songs" {
                            return Task::none();
                        }
                        self.play_classic_spotify_active_track(idx)
                    }
                    ClassicPlTab::Recent => {
                        if !sp_connected {
                            return self.update(Message::QuickStartSpotify);
                        }
                        if self.sp_snap.active_tracks_label != "Recently Played" {
                            return Task::none();
                        }
                        self.play_classic_spotify_active_track(idx)
                    }
                    ClassicPlTab::Dj => {
                        if !sp_connected {
                            return self.update(Message::QuickStartSpotify);
                        }
                        let up_start = 2 + usize::from(self.sp_snap.busy_message.is_some());
                        match idx {
                            0 => self.update(Message::SpotifyStartDj),
                            1 => self.update(Message::SpotifyDjSwitchVibe),
                            other if other >= up_start => {
                                let up_idx = other - up_start;
                                if up_idx == 0 {
                                    self.spotify.next_connect();
                                    self.status_line = "Skipping to next DJ track...".to_string();
                                } else if let Some(tr) = self.sp_snap.queue_upcoming.get(up_idx) {
                                    if let TrackSource::RemoteUri { uri, .. } = &tr.source {
                                        let label = tr.display_line();
                                        self.active_backend = ActiveBackend::Spotify;
                                        self.spotify.play_uri(uri.clone());
                                        self.status_line = format!("Spotify: {label}");
                                    }
                                }
                                Task::none()
                            }
                            _ => Task::none(),
                        }
                    }
                    ClassicPlTab::Devices => {
                        if idx == 0 {
                            self.sp_view = SpotifyPanelView::Engine;
                            return self.update(Message::SetClassicOverlay(ClassicOverlay::Spotify));
                        }
                        if !sp_connected {
                            return self.update(Message::QuickStartSpotify);
                        }
                        if let Some(dev) = self.sp_snap.devices.get(idx - 1) {
                            let id = dev.id.clone();
                            return self.update(Message::SpotifyTransferDevice(id));
                        }
                        self.spotify.load_devices();
                        Task::none()
                    }
                }
            }
            ClassicHit::PlaylistScroll(delta) => self.update(Message::ClassicPlaylistScroll(delta)),
            ClassicHit::PlTab(tab) => self.update(Message::ClassicSelectPlTab(tab)),
            ClassicHit::PlBreadcrumbBack => {
                self.classic_pl_drilled = false;
                self.classic_playlist_scroll = 0;
                Task::none()
            }
            ClassicHit::PlBreadcrumbPlayAll => {
                if !matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. }) {
                    return Task::none();
                }
                if self.sp_snap.active_tracks.is_empty() && self.sp_snap.active_playlist_id.is_none()
                {
                    return Task::none();
                }
                if let Some(pl_id) = self.sp_snap.active_playlist_id.clone() {
                    if self.sp_snap.soloist_status == SoloistStatus::Ready {
                        let ctx_uri = if pl_id.starts_with("spotify:") {
                            pl_id
                        } else {
                            format!("spotify:playlist:{pl_id}")
                        };
                        self.audio.stop();
                        self.youtube.stop();
                        self.active_backend = ActiveBackend::Spotify;
                        self.playlist_display_mode = PlaylistDisplayMode::LiveQueue;
                        self.status_line = format!(
                            "Spotify: playing {}",
                            self.sp_snap.active_tracks_label
                        );
                        self.spotify.play_context_uri(ctx_uri);
                        return Task::none();
                    }
                }
                self.update(Message::SpotifyQueueAllActive)
            }
            ClassicHit::PlSearchBox => {
                self.classic_pl_search_focused = true;
                Task::none()
            }
            ClassicHit::PlSearchSubmit => self.submit_classic_inline_search(),
            ClassicHit::PlAdd => self.update(Message::SetClassicOverlay(ClassicOverlay::PlAdd)),
            ClassicHit::PlRem => self.update(Message::SetClassicOverlay(ClassicOverlay::PlRem)),
            ClassicHit::PlSel => self.update(Message::SetClassicOverlay(ClassicOverlay::PlSel)),
            ClassicHit::PlMisc => self.update(Message::SetClassicOverlay(ClassicOverlay::PlMisc)),
            ClassicHit::PlListOpts => {
                self.update(Message::SetClassicOverlay(ClassicOverlay::Opts))
            }
            ClassicHit::ResizePlHeight | ClassicHit::ResizeGrip => Task::none(),
        }
    }

    fn update(&mut self, msg: Message) -> Task<Message> {
        match msg {
            Message::Noop => {}
            Message::WindowRawId(raw_id) => {
                self.window_raw_id = raw_id;
                #[cfg(target_os = "windows")]
                {
                    let _ = self.media_controls.attach_hwnd(raw_id as isize);
                }
                win_taskbar::attach(raw_id, self.current_win_taskbar_state());
                mac_menu::install(self.mac_menu_state());
                self.sync_os_media_controls();
            }
            Message::WinTaskbar(cmd) => match cmd {
                WinTaskbarCommand::ToggleLike => {
                    return self.update(Message::SpotifyToggleLikeCurrent);
                }
                WinTaskbarCommand::Prev => return self.update(Message::PrevTrack),
                WinTaskbarCommand::PlayPause => return self.update(Message::PlayPause),
                WinTaskbarCommand::Next => return self.update(Message::NextTrack),
            },
            Message::ClassicHoverTarget(hit) => {
                if self.ui_mode != UiMode::Classic
                    || self.classic_overlay != ClassicOverlay::None
                    || self.track_context_menu.is_some()
                    || self.active_window_move.is_some()
                    || self.is_resize_dragging
                {
                    self.clear_classic_hover();
                } else {
                    match hit {
                        Some((h, rect)) => {
                            let same = self
                                .classic_hover_hit
                                .is_some_and(|(ph, pr)| {
                                    same_hover_target(ph, h) && same_hover_rect(pr, rect)
                                });
                            if !same {
                                self.classic_hover_hit = Some((h, rect));
                                self.classic_hover_since = Some(Instant::now());
                                self.classic_tooltip_visible = false;
                            }
                        }
                        None => self.clear_classic_hover(),
                    }
                }
            }
            Message::FlushDirtySettings => {
                if self.settings_dirty {
                    self.persist_settings_now();
                }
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
            Message::DragWindow => {
                self.clear_classic_hover();
                if self.classic_pl_search_focused {
                    self.classic_pl_search_focused = false;
                    if self.ui_mode == UiMode::Classic {
                        self.rebuild_classic_static_frame();
                    }
                }
                if !win_resize_ghost::is_left_button_down() {
                    return Task::none();
                }
                if let (Some((win_x, win_y, orig_w, orig_h)), Some((start_cx, start_cy))) = (
                    win_resize_ghost::get_window_rect(self.window_raw_id),
                    win_resize_ghost::get_cursor_pos(),
                ) {
                    let use_ghost = self.resize_drag_mode == ResizeDragMode::GhostOutline;
                    if use_ghost {
                        let accent = self.active_ghost_accent_rgb();
                        win_resize_ghost::update_outline(
                            win_x, win_y, orig_w, orig_h, "MOVE", accent,
                        );
                    }
                    self.active_window_move = Some(WindowMoveDrag {
                        win_x,
                        win_y,
                        orig_w,
                        orig_h,
                        start_cx,
                        start_cy,
                        last_x: win_x,
                        last_y: win_y,
                        use_ghost,
                    });
                    return Task::none();
                }
                return window::latest().and_then(window::drag);
            }
            Message::MinimizeWindow => {
                self.clear_classic_hover();
                self.cancel_active_window_move();
                return window::latest().and_then(|id| window::minimize(id, true));
            }
            Message::CloseWindow => {
                self.clear_classic_hover();
                self.cancel_active_window_move();
                self.shutdown_cleanly();
                return window::latest()
                    .and_then(window::close)
                    .chain(iced::exit());
            }
            Message::HotSwapReload => {
                self.clear_classic_hover();
                self.cancel_active_window_move();
                let Some(exe) = resolve_hotswap_exe_path() else {
                    self.status_line = "Hot-swap failed: could not locate executable.".to_string();
                    return Task::none();
                };
                self.persist_settings_now();
                match std::process::Command::new(&exe).spawn() {
                    Ok(_) => {
                        self.keep_soloist_on_drop = true;
                        self.audio.set_external_vis_pid(None);
                        win_resize_ghost::shutdown();
                        win_taskbar::detach();
                        self.spotify.shutdown_keep_soloist();
                        std::process::exit(0);
                    }
                    Err(e) => {
                        self.status_line = format!("Hot-swap spawn failed: {e}");
                    }
                }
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

                self.sync_os_media_controls();

                // 350ms debounced settings auto-flush so slider/scale/playlist-height drags stick
                if self.settings_dirty
                    && self
                        .settings_dirty_since
                        .is_some_and(|t| t.elapsed() >= Duration::from_millis(350))
                {
                    self.persist_settings_now();
                }

                // Finish any window move immediately if the primary button was released outside capture
                if self.active_window_move.is_some() && !win_resize_ghost::is_left_button_down() {
                    self.finish_active_window_move();
                }

                // Show static button-anchored Classic tooltip once the 550ms hover delay elapses
                if self.classic_hover_hit.is_some()
                    && !self.classic_tooltip_visible
                    && self
                        .classic_hover_since
                        .is_some_and(|t| t.elapsed() >= Duration::from_millis(550))
                {
                    self.classic_tooltip_visible = true;
                }

                if self.ui_mode == UiMode::Classic {
                    let cur_sec = self.current_elapsed_secs() as u32;
                    if visual_changed || cur_sec != self.last_classic_clock_sec {
                        self.rebuild_classic_static_frame();
                    }
                    // Real Winamp 2.91 always scrolls the 154x6 marquee whenever text > 154px (even stopped/paused).
                    if !self.shade_mode
                        && self.marquee_scrolls()
                        && self.last_marquee_advance.elapsed() >= Duration::from_millis(150)
                    {
                        self.marquee_pixel_offset = self.marquee_pixel_offset.wrapping_add(2);
                        self.last_marquee_advance = Instant::now();
                        self.rebuild_classic_marquee_frame();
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
                self.classic_pl_search_focused = false;
                self.add_to_playlist_target = None;
                self.track_context_menu = None;
                self.is_resize_dragging = false;
                self.clear_classic_hover();
                self.cancel_active_window_move();
                win_resize_ghost::hide();
                self.modern_cursor_y = None;
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
                self.persist_settings_now();
                self.sync_mac_menu();
                return self.sync_window_size();
            }
            Message::OpenOptions => {
                self.shade_mode = false;
                self.classic_pl_search_focused = false;
                self.track_context_menu = None;
                self.is_resize_dragging = false;
                self.clear_classic_hover();
                self.cancel_active_window_move();
                win_resize_ghost::hide();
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
                self.classic_pl_search_focused = false;
                self.track_context_menu = None;
                self.is_resize_dragging = false;
                self.clear_classic_hover();
                self.cancel_active_window_move();
                win_resize_ghost::hide();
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
                self.classic_pl_search_focused = false;
                self.track_context_menu = None;
                self.is_resize_dragging = false;
                self.clear_classic_hover();
                self.cancel_active_window_move();
                win_resize_ghost::hide();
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
                            self.refresh_classic_palette();
                            self.rebuild_classic_static_frame();
                            self.rebuild_classic_marquee_frame();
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
            Message::SetResizeDragMode(mode) => {
                if self.resize_drag_mode == mode {
                    return Task::none();
                }
                self.resize_drag_mode = mode;
                self.cancel_active_window_move();
                win_resize_ghost::hide();
                self.status_line = match mode {
                    ResizeDragMode::LiveFastPreview => {
                        "Move & resize mode: Fast Live".to_string()
                    }
                    ResizeDragMode::GhostOutline => {
                        "Move & resize mode: Ghost Outline".to_string()
                    }
                };
                self.persist_settings_now();
            }
            Message::SetResizeDragging(dragging) => {
                self.is_resize_dragging = dragging;
                if dragging {
                    self.clear_classic_hover();
                }
                if dragging && self.classic_pl_search_focused {
                    self.classic_pl_search_focused = false;
                    if self.ui_mode == UiMode::Classic {
                        self.rebuild_classic_static_frame();
                    }
                }
            }
            Message::EndResizeDrag => {
                let was_dragging = self.is_resize_dragging;
                self.is_resize_dragging = false;
                self.classic_pressed = None;
                if self.settings_dirty {
                    self.persist_settings_now();
                }
                if was_dragging && self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::SetScalePercent(pct) => {
                let clamped = pct.clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT);
                self.is_resize_dragging = false;
                if self.scale_percent == clamped {
                    return Task::none();
                }
                self.scale_percent = clamped;
                self.status_line = format!("Scale: {}%", self.scale_percent);
                self.persist_settings_now();
                self.sync_mac_menu();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
                return self.sync_window_size();
            }
            Message::DragScalePercent(pct) => {
                let clamped = pct.clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT);
                if self.scale_percent == clamped {
                    return Task::none();
                }
                self.scale_percent = clamped;
                self.status_line = format!("Scale: {}%", self.scale_percent);
                self.mark_settings_dirty();
                self.sync_mac_menu();
                // Skip classic_frame rebuild during scale drag: the cached bitmap is native 1x
                // and iced's scale_factor resizes it directly without re-rasterizing the skin.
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
            Message::SetPlHeight(h) => {
                let clamped = h.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT);
                self.is_resize_dragging = false;
                if self.pl_height == clamped {
                    return Task::none();
                }
                self.pl_height = clamped;
                let vis_rows = playlist_visible_rows_for(self.pl_height, true);
                let max_scroll = self.classic_active_row_count().saturating_sub(vis_rows);
                self.classic_playlist_scroll = self.classic_playlist_scroll.min(max_scroll);
                self.status_line = format!(
                    "Playlist height: {}px ({} rows)",
                    self.pl_height, vis_rows
                );
                self.persist_settings_now();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
                return self.sync_window_size();
            }
            Message::DragPlHeight(h) => {
                let clamped = h.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT);
                if self.pl_height == clamped {
                    return Task::none();
                }
                self.pl_height = clamped;
                let vis_rows = playlist_visible_rows_for(self.pl_height, true);
                let max_scroll = self.classic_active_row_count().saturating_sub(vis_rows);
                self.classic_playlist_scroll = self.classic_playlist_scroll.min(max_scroll);
                self.status_line = format!(
                    "Playlist height: {}px ({} rows)",
                    self.pl_height, vis_rows
                );
                self.mark_settings_dirty();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
                return self.sync_window_size();
            }
            Message::SetModernPlMenu(menu) => {
                self.modern_pl_menu = if self.modern_pl_menu == menu {
                    ModernPlMenu::None
                } else {
                    menu
                };
            }
            Message::SetPlaylistDisplayMode(mode) => {
                self.playlist_display_mode = mode;
                self.classic_pl_tab = ClassicPlTab::Queue;
                self.classic_pl_drilled = false;
                self.classic_playlist_scroll = 0;
                self.classic_overlay = ClassicOverlay::None;
                self.modern_pl_menu = ModernPlMenu::None;
                if mode == PlaylistDisplayMode::LiveQueue {
                    self.spotify.refresh_queue();
                    self.status_line = "Playlist view: Live Spotify Queue".to_string();
                } else {
                    self.status_line = "Playlist view: Track List".to_string();
                }
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                    return self.sync_window_size();
                }
            }
            Message::SelectLiveQueueRow(row_idx) => {
                if self.sp_snap.now_playing.is_some() {
                    if row_idx == 0 {
                        if self.sp_snap.play_state != PlayState::Playing {
                            return self.update(Message::PlayPause);
                        }
                    } else if row_idx == 1 {
                        self.spotify.next_connect();
                        self.status_line = "Advancing to next Spotify queue track...".to_string();
                    } else if let Some(tr) = self.sp_snap.queue_upcoming.get(row_idx - 1) {
                        if let TrackSource::RemoteUri { uri, .. } = &tr.source {
                            let label = tr.display_line();
                            self.active_backend = ActiveBackend::Spotify;
                            self.spotify.play_uri(uri.clone());
                            self.status_line = format!("Spotify: {label}");
                        }
                    }
                } else if let Some(tr) = self.sp_snap.queue_upcoming.get(row_idx) {
                    if let TrackSource::RemoteUri { uri, .. } = &tr.source {
                        let label = tr.display_line();
                        self.active_backend = ActiveBackend::Spotify;
                        self.spotify.play_uri(uri.clone());
                        self.status_line = format!("Spotify: {label}");
                    }
                }
            }
            Message::JumpToPlayingTrack => {
                self.classic_overlay = ClassicOverlay::None;
                self.modern_pl_menu = ModernPlMenu::None;
                self.classic_pl_tab = ClassicPlTab::Queue;
                self.classic_pl_drilled = false;
                let vis_rows = playlist_visible_rows_for(self.pl_height, true);
                if self.showing_live_spotify_queue() {
                    self.classic_playlist_scroll = 0;
                } else if let Some(idx) = self.current_idx {
                    let max_scroll = self.queue.len().saturating_sub(vis_rows);
                    self.classic_playlist_scroll = idx.min(max_scroll);
                }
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
            Message::SetClassicOverlay(ov) => {
                self.classic_overlay = ov;
                self.classic_pressed = None;
                self.classic_pl_search_focused = false;
                self.track_context_menu = None;
                self.is_resize_dragging = false;
                self.clear_classic_hover();
                self.cancel_active_window_move();
                win_resize_ghost::hide();
                if ov == ClassicOverlay::YouTube {
                    self.ensure_youtube_loaded();
                }
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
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
                self.classic_pl_search_focused = false;
                self.track_context_menu = None;
                self.is_resize_dragging = false;
                self.clear_classic_hover();
                self.cancel_active_window_move();
                win_resize_ghost::hide();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                    return self.sync_window_size();
                }
            }
            Message::CloseClassicOverlay => {
                if self.classic_overlay != ClassicOverlay::None {
                    self.classic_overlay = ClassicOverlay::None;
                    self.add_to_playlist_target = None;
                    if self.settings_dirty {
                        self.persist_settings_now();
                    }
                    if self.ui_mode == UiMode::Classic {
                        self.rebuild_classic_static_frame();
                        return self.sync_window_size();
                    }
                }
            }
            Message::PlayOnly => {
                if self.current_play_state() != PlayState::Playing {
                    return self.update(Message::PlayPause);
                }
            }
            Message::PauseOnly => {
                if matches!(
                    self.current_play_state(),
                    PlayState::Playing | PlayState::Paused
                ) {
                    return self.update(Message::PlayPause);
                }
            }
            Message::PlayPause => {
                match self.active_backend {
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
                            if self.sp_snap.now_playing.is_some() {
                                self.spotify.play();
                                self.sp_snap.play_state = PlayState::Playing;
                                self.sp_snap.position_secs = 0.0;
                                self.rebuild_classic_static_frame();
                            } else if let Some(i) = self.current_idx {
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
                }
                self.sync_external_vis_pid();
                self.sync_win_taskbar();
                self.sync_os_media_controls();
            }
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
                self.sync_external_vis_pid();
                self.sync_win_taskbar();
                self.sync_os_media_controls();
                self.rebuild_classic_static_frame();
            }
            Message::PrevTrack => self.advance_prev(),
            Message::NextTrack => {
                self.advance_next();
                if self.classic_overlay == ClassicOverlay::PlRem {
                    self.classic_overlay = ClassicOverlay::None;
                    if self.ui_mode == UiMode::Classic {
                        return self.sync_window_size();
                    }
                }
            }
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
                self.audio.set_external_vis_volume(self.volume);
                self.spotify.set_volume(self.volume);
                self.mark_settings_dirty();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::AdjustVolume(delta) => {
                let next = (self.volume + delta).clamp(0.0, 1.0);
                self.status_line = format!("Volume: {}%", (next * 100.0).round() as u32);
                return self.update(Message::SetVolume(next));
            }
            Message::SetBalance(b) => {
                self.balance = b.clamp(-1.0, 1.0);
                self.audio.set_balance(self.balance);
                self.mark_settings_dirty();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::SetMono(mono) => {
                self.mono = mono;
                self.audio.set_mono(mono);
                if self.active_backend == ActiveBackend::Spotify && self.sp_snap.soloist_is_active {
                    self.status_line = if mono {
                        "Mono DSP ON (applies to Local/YouTube; Soloist uses direct OS audio)"
                            .to_string()
                    } else {
                        "Stereo output".to_string()
                    };
                } else {
                    self.status_line = if mono {
                        "Output mode: MONO".to_string()
                    } else {
                        "Output mode: STEREO".to_string()
                    };
                }
                self.persist_settings_now();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::ToggleMono => {
                let next = !self.mono;
                return self.update(Message::SetMono(next));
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
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::ToggleShuffle => {
                match self.classic_shuffle_mode() {
                    ClassicShuffleMode::Off => {
                        self.shuffle = true;
                        self.smart_shuffle = false;
                        self.spotify.set_shuffle_mode(true, false);
                        self.status_line = "Shuffle: ON".to_string();
                    }
                    ClassicShuffleMode::On => {
                        self.shuffle = true;
                        self.smart_shuffle = true;
                        self.autoplay = true;
                        self.spotify.set_shuffle_mode(true, true);
                        self.status_line = "Shuffle: SMART (Recommendations)".to_string();
                    }
                    ClassicShuffleMode::Smart => {
                        self.shuffle = false;
                        self.smart_shuffle = false;
                        self.spotify.set_shuffle_mode(false, false);
                        self.status_line = "Shuffle: OFF".to_string();
                    }
                }
                self.persist_settings_now();
                self.sync_mac_menu();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::ToggleRepeat => {
                match self.classic_repeat_mode() {
                    ClassicRepeatMode::Off => {
                        self.repeat = true;
                        self.repeat_track = false;
                        self.spotify.set_repeat(true, false);
                        self.status_line = "Repeat: ALL".to_string();
                    }
                    ClassicRepeatMode::All => {
                        self.repeat = true;
                        self.repeat_track = true;
                        self.spotify.set_repeat(false, true);
                        self.status_line = "Repeat: ONE (Track)".to_string();
                    }
                    ClassicRepeatMode::One => {
                        self.repeat = false;
                        self.repeat_track = false;
                        self.spotify.set_repeat(false, false);
                        self.status_line = "Repeat: OFF".to_string();
                    }
                }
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
                self.classic_overlay = ClassicOverlay::None;
                self.modern_pl_menu = ModernPlMenu::None;
                self.sync_external_vis_pid();
                self.sync_win_taskbar();
                self.sync_os_media_controls();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                    return self.sync_window_size();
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
                    self.refresh_classic_palette();
                    self.rebuild_classic_static_frame();
                    self.rebuild_classic_marquee_frame();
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
                if !self.show_pl {
                    self.classic_pl_search_focused = false;
                    self.track_context_menu = None;
                }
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
                self.clear_classic_hover();
                self.classic_pressed = hit;
                if hit.is_some_and(|h| !matches!(h, ClassicHit::PlSearchBox | ClassicHit::PlSearchSubmit))
                {
                    self.classic_pl_search_focused = false;
                }
                if hit.is_none() && self.settings_dirty {
                    self.persist_settings_now();
                }
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::ClassicDrag(hit) => {
                self.clear_classic_hover();
                self.classic_pressed = Some(hit);
                return self.handle_classic_action(hit);
            }
            Message::ClassicRelease(hit) => {
                self.clear_classic_hover();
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
                let vis_rows = playlist_visible_rows_for(self.pl_height, true);
                let max_scroll = self.classic_active_row_count().saturating_sub(vis_rows);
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
            Message::ClassicSelectPlTab(tab) => {
                let had_overlay = self.classic_overlay != ClassicOverlay::None;
                self.classic_pl_tab = tab;
                self.classic_pl_drilled = false;
                self.classic_pl_search_focused = false;
                self.classic_playlist_scroll = 0;
                self.classic_overlay = ClassicOverlay::None;
                let sp_connected = matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. });
                if sp_connected {
                    match tab {
                        ClassicPlTab::Queue => self.spotify.refresh_queue(),
                        ClassicPlTab::Playlists => {
                            if self.sp_snap.playlists.is_empty() {
                                self.spotify.refresh_playlists();
                            }
                        }
                        ClassicPlTab::Liked => self.spotify.load_liked_songs(),
                        ClassicPlTab::Recent => self.spotify.load_recently_played(),
                        ClassicPlTab::Dj => self.spotify.refresh_queue(),
                        ClassicPlTab::Devices => self.spotify.load_devices(),
                    }
                }
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                    if had_overlay {
                        return self.sync_window_size();
                    }
                }
            }
            Message::ClassicUnfocusSearch => {
                self.clear_classic_hover();
                if self.classic_pl_search_focused {
                    self.classic_pl_search_focused = false;
                    if self.ui_mode == UiMode::Classic {
                        self.rebuild_classic_static_frame();
                    }
                }
            }
            Message::ClassicRightClickRow(row_idx) => {
                self.clear_classic_hover();
                self.classic_pl_search_focused = false;
                self.classic_pressed = None;
                if let Some(target) = self.build_classic_row_context(row_idx) {
                    return self.update(Message::OpenTrackContextMenu(target));
                }
            }
            Message::OpenTrackContextMenu(target) => {
                self.clear_classic_hover();
                self.classic_pl_search_focused = false;
                self.classic_pressed = None;
                self.is_resize_dragging = false;
                self.cancel_active_window_move();
                win_resize_ghost::hide();
                self.track_context_menu = Some(target);
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                    return self.sync_window_size();
                }
            }
            Message::CloseTrackContextMenu => {
                if self.track_context_menu.take().is_some() && self.ui_mode == UiMode::Classic {
                    return self.sync_window_size();
                }
            }
            Message::ContextMenuPlayNow => {
                if let Some(target) = self.track_context_menu.take() {
                    if let Some(q_idx) = target.queue_index {
                        self.play_track_at(q_idx, true);
                    } else if let Some(a_idx) = target.active_track_index {
                        let task = if self.ui_mode == UiMode::Classic
                            && self.classic_overlay == ClassicOverlay::None
                        {
                            self.play_classic_spotify_active_track(a_idx)
                        } else {
                            self.update(Message::SpotifyPlayTrackFromList(a_idx))
                        };
                        if self.ui_mode == UiMode::Classic {
                            return Task::batch([task, self.sync_window_size()]);
                        }
                        return task;
                    } else if let Some(l_idx) = target.live_queue_index {
                        let task = self.update(Message::SelectLiveQueueRow(l_idx));
                        if self.ui_mode == UiMode::Classic {
                            return Task::batch([task, self.sync_window_size()]);
                        }
                        return task;
                    } else if let Some(uri) = target.uri {
                        self.audio.stop();
                        self.youtube.stop();
                        self.active_backend = ActiveBackend::Spotify;
                        self.spotify.play_uri(uri);
                        self.status_line = format!("Spotify: {}", target.title);
                    }
                    if self.ui_mode == UiMode::Classic {
                        self.rebuild_classic_static_frame();
                        return self.sync_window_size();
                    }
                }
            }
            Message::ContextMenuAddToQueue => {
                if let Some(target) = self.track_context_menu.take() {
                    if let Some(uri) = target.uri {
                        self.spotify.add_to_queue(uri);
                        self.status_line = format!("Queued: {}", target.title);
                    }
                    if self.ui_mode == UiMode::Classic {
                        return self.sync_window_size();
                    }
                }
            }
            Message::ContextMenuToggleLike => {
                if let Some(target) = self.track_context_menu.take() {
                    if let Some(uri) = target.uri {
                        let _ = self.update(Message::SpotifyToggleLikeTrack(uri));
                    }
                    if self.ui_mode == UiMode::Classic {
                        return self.sync_window_size();
                    }
                }
            }
            Message::ContextMenuAddToPlaylist => {
                if let Some(target) = self.track_context_menu.take() {
                    if let Some(uri) = target.uri {
                        let label = if target.artist.is_empty() {
                            target.title
                        } else {
                            format!("{} - {}", target.artist, target.title)
                        };
                        return self.update(Message::SpotifyOpenAddToPlaylist { uri, label });
                    }
                    if self.ui_mode == UiMode::Classic {
                        return self.sync_window_size();
                    }
                }
            }
            Message::ContextMenuRemoveFromPlaylist => {
                if let Some(target) = self.track_context_menu.take() {
                    if let (Some(pl_id), Some(uri)) = (target.playlist_id, target.uri) {
                        self.spotify.remove_track_from_playlist(pl_id, uri);
                        self.status_line = format!("Removing {} from playlist...", target.title);
                    }
                    if self.ui_mode == UiMode::Classic {
                        return self.sync_window_size();
                    }
                }
            }
            Message::ContextMenuSongRadio => {
                if let Some(target) = self.track_context_menu.take() {
                    if let Some(uri) = target.uri {
                        self.spotify.start_track_radio(uri, target.title.clone());
                        self.status_line = format!("Starting Radio: {}...", target.title);
                        match self.ui_mode {
                            UiMode::Classic if self.classic_overlay == ClassicOverlay::None => {
                                self.classic_pl_drilled = true;
                                self.classic_playlist_scroll = 0;
                                self.rebuild_classic_static_frame();
                                return self.sync_window_size();
                            }
                            UiMode::Classic => {
                                self.sp_view = SpotifyPanelView::Tracks;
                                self.classic_overlay = ClassicOverlay::Spotify;
                                return self.sync_window_size();
                            }
                            UiMode::Modernized => {
                                self.sp_view = SpotifyPanelView::Tracks;
                                self.drawer_tab = DrawerTab::Spotify;
                                return self.sync_window_size();
                            }
                        }
                    }
                    if self.ui_mode == UiMode::Classic {
                        return self.sync_window_size();
                    }
                }
            }
            Message::ContextMenuGoToArtist => {
                if let Some(target) = self.track_context_menu.take() {
                    if !target.artist.trim().is_empty() {
                        return self.search_spotify_in_current_mode(target.artist);
                    }
                    if self.ui_mode == UiMode::Classic {
                        return self.sync_window_size();
                    }
                }
            }
            Message::ContextMenuGoToAlbum => {
                if let Some(target) = self.track_context_menu.take() {
                    if !target.album.trim().is_empty() {
                        return self.search_spotify_in_current_mode(target.album);
                    }
                    if self.ui_mode == UiMode::Classic {
                        return self.sync_window_size();
                    }
                }
            }
            Message::ContextMenuCopyLink => {
                if let Some(target) = self.track_context_menu.take() {
                    let link = target.uri.as_deref().and_then(spotify_track_web_url);
                    let mut tasks = Vec::new();
                    if let Some(url) = link {
                        self.status_line = format!("Copied link: {url}");
                        tasks.push(iced::clipboard::write::<Message>(url));
                    } else {
                        self.status_line = "No shareable Spotify link for this track.".to_string();
                    }
                    if self.ui_mode == UiMode::Classic {
                        tasks.push(self.sync_window_size());
                    }
                    return Task::batch(tasks);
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
                self.add_to_playlist_target = None;
                self.track_context_menu = None;
                self.classic_pl_drilled = false;
                self.classic_pl_search_focused = false;
                self.classic_playlist_scroll = 0;
                self.spotify.sign_out();
                self.sp_snap.play_state = PlayState::Stopped;
                self.sp_snap.soloist_pid = None;
                self.sync_external_vis_pid();
                self.sync_win_taskbar();
                self.status_line = "Signed out of Spotify.".to_string();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::SpotifySelectView(view) => {
                self.sp_view = view;
                self.add_to_playlist_target = None;
                self.modern_pl_menu = ModernPlMenu::None;
                self.classic_pl_search_focused = false;
                self.track_context_menu = None;
                match view {
                    SpotifyPanelView::Devices => self.spotify.load_devices(),
                    SpotifyPanelView::Playlists => {
                        if self.sp_snap.playlists.is_empty() {
                            self.spotify.refresh_playlists();
                        }
                    }
                    SpotifyPanelView::Liked => self.spotify.load_liked_songs(),
                    SpotifyPanelView::Recent => self.spotify.load_recently_played(),
                    SpotifyPanelView::Dj => self.spotify.refresh_queue(),
                    SpotifyPanelView::Engine | SpotifyPanelView::Tracks => {}
                }
                match self.ui_mode {
                    UiMode::Classic if self.classic_overlay != ClassicOverlay::Spotify => {
                        self.classic_overlay = ClassicOverlay::Spotify;
                        self.rebuild_classic_static_frame();
                        return self.sync_window_size();
                    }
                    UiMode::Modernized if self.drawer_tab != DrawerTab::Spotify => {
                        self.drawer_tab = DrawerTab::Spotify;
                        return self.sync_window_size();
                    }
                    _ => {}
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
                self.sp_view = SpotifyPanelView::Liked;
                self.add_to_playlist_target = None;
                self.modern_pl_menu = ModernPlMenu::None;
                self.classic_pl_search_focused = false;
                self.track_context_menu = None;
                self.spotify.load_liked_songs();
                match self.ui_mode {
                    UiMode::Classic if self.classic_overlay != ClassicOverlay::Spotify => {
                        self.classic_overlay = ClassicOverlay::Spotify;
                        self.rebuild_classic_static_frame();
                        return self.sync_window_size();
                    }
                    UiMode::Modernized if self.drawer_tab != DrawerTab::Spotify => {
                        self.drawer_tab = DrawerTab::Spotify;
                        return self.sync_window_size();
                    }
                    _ => {}
                }
            }
            Message::SpotifyLoadRecent => {
                self.sp_view = SpotifyPanelView::Recent;
                self.add_to_playlist_target = None;
                self.modern_pl_menu = ModernPlMenu::None;
                self.classic_pl_search_focused = false;
                self.track_context_menu = None;
                self.spotify.load_recently_played();
                match self.ui_mode {
                    UiMode::Classic if self.classic_overlay != ClassicOverlay::Spotify => {
                        self.classic_overlay = ClassicOverlay::Spotify;
                        self.rebuild_classic_static_frame();
                        return self.sync_window_size();
                    }
                    UiMode::Modernized if self.drawer_tab != DrawerTab::Spotify => {
                        self.drawer_tab = DrawerTab::Spotify;
                        return self.sync_window_size();
                    }
                    _ => {}
                }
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
                        if self.ui_mode == UiMode::Classic
                            && self.classic_overlay != ClassicOverlay::Spotify
                        {
                            self.classic_overlay = ClassicOverlay::Spotify;
                            return self.sync_window_size();
                        }
                        if self.ui_mode == UiMode::Modernized
                            && self.drawer_tab != DrawerTab::Spotify
                        {
                            self.drawer_tab = DrawerTab::Spotify;
                            return self.sync_window_size();
                        }
                        return Task::none();
                    }
                    self.queue = tracks;
                    self.playlist_display_mode = PlaylistDisplayMode::TrackList;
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
                        if self.ui_mode == UiMode::Classic
                            && self.classic_overlay != ClassicOverlay::Spotify
                        {
                            self.classic_overlay = ClassicOverlay::Spotify;
                            return self.sync_window_size();
                        }
                        if self.ui_mode == UiMode::Modernized
                            && self.drawer_tab != DrawerTab::Spotify
                        {
                            self.drawer_tab = DrawerTab::Spotify;
                            return self.sync_window_size();
                        }
                        return Task::none();
                    }
                    self.queue = tracks;
                    self.playlist_display_mode = PlaylistDisplayMode::TrackList;
                    self.classic_overlay = ClassicOverlay::None;
                    self.play_track_at(0, true);
                    if self.ui_mode == UiMode::Classic {
                        return self.sync_window_size();
                    }
                }
            }
            Message::SpotifyAddToQueue(uri) => {
                self.spotify.add_to_queue(uri);
                self.status_line = "Added track to Spotify queue.".to_string();
            }
            Message::SpotifyToggleLikeCurrent => {
                if let Some(uri) = self.current_spotify_track_uri() {
                    let was_liked = self.sp_snap.liked_uris.contains(&uri);
                    if was_liked {
                        self.spotify.remove_saved_track(uri.clone());
                        self.sp_snap.liked_uris.remove(&uri);
                        self.status_line = "Removed from Liked Songs.".to_string();
                    } else {
                        self.spotify.save_track(uri.clone());
                        self.sp_snap.liked_uris.insert(uri);
                        self.status_line = "Saved to Liked Songs.".to_string();
                    }
                    self.sync_win_taskbar();
                } else {
                    self.status_line = "Play a Spotify track to save to Liked Songs.".to_string();
                }
            }
            Message::SpotifyUnlikeCurrent => {
                if let Some(uri) = self.current_spotify_track_uri() {
                    self.spotify.remove_saved_track(uri.clone());
                    self.sp_snap.liked_uris.remove(&uri);
                    self.status_line = "Removed from Liked Songs.".to_string();
                    self.sync_win_taskbar();
                }
                self.classic_overlay = ClassicOverlay::None;
                self.modern_pl_menu = ModernPlMenu::None;
                if self.ui_mode == UiMode::Classic {
                    return self.sync_window_size();
                }
            }
            Message::SpotifyToggleLikeTrack(uri) => {
                let was_liked = self.sp_snap.liked_uris.contains(&uri);
                if was_liked {
                    self.spotify.remove_saved_track(uri.clone());
                    self.sp_snap.liked_uris.remove(&uri);
                    self.status_line = "Removed from Liked Songs.".to_string();
                } else {
                    self.spotify.save_track(uri.clone());
                    self.sp_snap.liked_uris.insert(uri);
                    self.status_line = "Saved to Liked Songs.".to_string();
                }
                self.sync_win_taskbar();
            }
            Message::SpotifyOpenAddToPlaylist { uri, label } => {
                self.add_to_playlist_target = Some((uri, label));
                self.classic_pl_search_focused = false;
                self.track_context_menu = None;
                if self.sp_snap.playlists.is_empty() {
                    self.spotify.refresh_playlists();
                }
                self.modern_pl_menu = ModernPlMenu::None;
                match self.ui_mode {
                    UiMode::Classic => {
                        self.classic_overlay = ClassicOverlay::AddToPlaylist;
                        self.rebuild_classic_static_frame();
                        return self.sync_window_size();
                    }
                    UiMode::Modernized => {
                        self.drawer_tab = DrawerTab::Spotify;
                        return self.sync_window_size();
                    }
                }
            }
            Message::SpotifyOpenAddCurrentToPlaylist => {
                if let Some(uri) = self.current_spotify_track_uri() {
                    let label = self.current_spotify_track_label();
                    return self.update(Message::SpotifyOpenAddToPlaylist { uri, label });
                } else {
                    self.status_line = "Play a Spotify track first to add to a playlist.".to_string();
                }
            }
            Message::SpotifyAddTrackToPlaylist {
                playlist_id,
                playlist_name,
                track_uri,
            } => {
                self.spotify.add_track_to_playlist(playlist_id, track_uri);
                self.add_to_playlist_target = None;
                self.status_line = format!("Added track to {playlist_name}");
                if self.ui_mode == UiMode::Classic
                    && self.classic_overlay == ClassicOverlay::AddToPlaylist
                {
                    self.classic_overlay = ClassicOverlay::None;
                    return self.sync_window_size();
                }
            }
            Message::SpotifyRemoveCurrentFromActivePlaylist => {
                if let (Some(pl_id), Some(uri)) = (
                    self.sp_snap.active_playlist_id.clone(),
                    self.current_spotify_track_uri(),
                ) {
                    self.spotify.remove_track_from_playlist(pl_id, uri);
                    self.status_line = "Removing current track from active playlist...".to_string();
                } else {
                    self.status_line = "No active Spotify playlist track selected.".to_string();
                }
                self.classic_overlay = ClassicOverlay::None;
                self.modern_pl_menu = ModernPlMenu::None;
                if self.ui_mode == UiMode::Classic {
                    return self.sync_window_size();
                }
            }
            Message::SpotifyCloseAddToPlaylist => {
                self.add_to_playlist_target = None;
                if self.ui_mode == UiMode::Classic
                    && self.classic_overlay == ClassicOverlay::AddToPlaylist
                {
                    self.classic_overlay = ClassicOverlay::None;
                    return self.sync_window_size();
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
                    self.add_to_playlist_target = None;
                    self.modern_pl_menu = ModernPlMenu::None;
                    self.classic_pl_search_focused = false;
                    self.track_context_menu = None;
                    self.spotify.start_track_radio(uri, title);
                    match self.ui_mode {
                        UiMode::Classic if self.classic_overlay != ClassicOverlay::Spotify => {
                            self.classic_overlay = ClassicOverlay::Spotify;
                            self.rebuild_classic_static_frame();
                            return self.sync_window_size();
                        }
                        UiMode::Modernized if self.drawer_tab != DrawerTab::Spotify => {
                            self.drawer_tab = DrawerTab::Spotify;
                            return self.sync_window_size();
                        }
                        _ => {}
                    }
                } else {
                    self.status_line = "Play a Spotify track first to start Radio.".to_string();
                }
            }
            Message::SpotifyStartDj => {
                if !matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. }) {
                    return self.update(Message::QuickStartSpotify);
                }
                let had_overlay = self.classic_overlay != ClassicOverlay::None;
                self.audio.stop();
                self.youtube.stop();
                self.active_backend = ActiveBackend::Spotify;
                self.playlist_display_mode = PlaylistDisplayMode::LiveQueue;
                self.modern_pl_menu = ModernPlMenu::None;
                self.classic_pl_tab = ClassicPlTab::Dj;
                self.classic_pl_drilled = false;
                if self.classic_overlay == ClassicOverlay::PlMisc {
                    self.classic_overlay = ClassicOverlay::None;
                }
                self.spotify.start_dj();
                self.status_line = "Starting Spotify AI DJ (DJ X)...".to_string();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                    if had_overlay && self.classic_overlay == ClassicOverlay::None {
                        return self.sync_window_size();
                    }
                }
            }
            Message::SpotifyDjSwitchVibe => {
                if !matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. }) {
                    return self.update(Message::QuickStartSpotify);
                }
                self.active_backend = ActiveBackend::Spotify;
                self.spotify.dj_switch_vibe();
                self.status_line = "Switching Spotify AI DJ vibe / next set...".to_string();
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
                self.sp_snap.soloist_pid = None;
                self.sync_external_vis_pid();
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
                    self.sync_external_vis_pid();
                    self.sync_win_taskbar();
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
                    self.sync_external_vis_pid();
                    self.sync_win_taskbar();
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
                Event::Window(window::Event::CloseRequested) => {
                    return self.update(Message::CloseWindow);
                }
                Event::Window(window::Event::Focused) => {
                    self.window_active = true;
                    if self.ui_mode == UiMode::Classic {
                        self.rebuild_classic_static_frame();
                    }
                }
                Event::Window(window::Event::Unfocused) => {
                    self.window_active = false;
                    self.classic_pressed = None;
                    self.classic_pl_search_focused = false;
                    self.is_resize_dragging = false;
                    self.clear_classic_hover();
                    self.cancel_active_window_move();
                    win_resize_ghost::hide();
                    if self.ui_mode == UiMode::Classic {
                        self.rebuild_classic_static_frame();
                    }
                }
                Event::Mouse(mouse::Event::CursorMoved { position }) => {
                    self.modern_cursor_y = Some(position.y);
                    if let Some(mut m) = self.active_window_move {
                        if !win_resize_ghost::is_left_button_down() {
                            self.finish_active_window_move();
                        } else if let Some((cx, cy)) = win_resize_ghost::get_cursor_pos() {
                            let new_x = m.win_x + (cx - m.start_cx);
                            let new_y = m.win_y + (cy - m.start_cy);
                            if new_x != m.last_x || new_y != m.last_y {
                                m.last_x = new_x;
                                m.last_y = new_y;
                                self.active_window_move = Some(m);
                                if m.use_ghost {
                                    let accent = self.active_ghost_accent_rgb();
                                    let label = format!("{new_x}, {new_y}");
                                    win_resize_ghost::update_outline(
                                        new_x, new_y, m.orig_w, m.orig_h, &label, accent,
                                    );
                                } else {
                                    win_resize_ghost::set_window_pos(
                                        self.window_raw_id,
                                        new_x,
                                        new_y,
                                    );
                                }
                            }
                        }
                    }
                }
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                    self.finish_active_window_move();
                }
                Event::Mouse(mouse::Event::CursorLeft) => {
                    self.modern_cursor_y = None;
                }
                Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                    let over_modern_main = self.shade_mode
                        || self.modern_cursor_y.is_some_and(|y| y <= MODERN_MAIN_H);
                    if self.ui_mode == UiMode::Modernized
                        && status == iced::event::Status::Ignored
                        && over_modern_main
                    {
                        let dir = match delta {
                            mouse::ScrollDelta::Lines { y, .. } => {
                                if y > 0.0 {
                                    1
                                } else if y < 0.0 {
                                    -1
                                } else {
                                    0
                                }
                            }
                            mouse::ScrollDelta::Pixels { y, .. } => {
                                if y > 4.0 {
                                    1
                                } else if y < -4.0 {
                                    -1
                                } else {
                                    0
                                }
                            }
                        };
                        if dir != 0 {
                            return self.update(Message::AdjustVolume(dir as f32 * 0.05));
                        }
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
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key,
                    modifiers,
                    text,
                    ..
                }) => {
                    let cmd = modifiers.control() || modifiers.command();
                    if cmd && modifiers.shift() {
                        if let Key::Character(ref c) = key {
                            if c.eq_ignore_ascii_case("c") {
                                return self.update(Message::ToggleMode);
                            }
                            if c.eq_ignore_ascii_case("r") {
                                return self.update(Message::HotSwapReload);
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
                            if c.eq_ignore_ascii_case("f")
                                && self.ui_mode == UiMode::Classic
                                && self.classic_overlay == ClassicOverlay::None
                                && self.track_context_menu.is_none()
                                && !self.shade_mode
                                && self.show_pl
                            {
                                self.classic_pl_search_focused = true;
                                self.rebuild_classic_static_frame();
                                return Task::none();
                            }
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
                    // Classic inline bottom search bar keyboard capture (never triggers Space Play/Pause).
                    if self.ui_mode == UiMode::Classic
                        && self.classic_overlay == ClassicOverlay::None
                        && self.track_context_menu.is_none()
                        && !self.shade_mode
                        && self.show_pl
                        && self.classic_pl_search_focused
                    {
                        match &key {
                            Key::Named(Named::Escape) => {
                                self.classic_pl_search_focused = false;
                                self.rebuild_classic_static_frame();
                            }
                            Key::Named(Named::Enter) => {
                                return self.submit_classic_inline_search();
                            }
                            Key::Named(Named::Backspace) => {
                                if cmd {
                                    self.sp_search_query.clear();
                                } else {
                                    self.sp_search_query.pop();
                                }
                                self.rebuild_classic_static_frame();
                            }
                            Key::Named(Named::Space) => {
                                if !cmd && !modifiers.alt() && self.sp_search_query.len() < 80 {
                                    self.sp_search_query.push(' ');
                                    self.rebuild_classic_static_frame();
                                }
                            }
                            Key::Character(s) if !cmd && !modifiers.alt() => {
                                let src = text.as_deref().unwrap_or(s.as_str());
                                let mut changed = false;
                                for ch in src.chars() {
                                    if !ch.is_control() && self.sp_search_query.len() < 80 {
                                        self.sp_search_query.push(ch);
                                        changed = true;
                                    }
                                }
                                if changed {
                                    self.rebuild_classic_static_frame();
                                }
                            }
                            _ => {}
                        }
                        return Task::none();
                    }
                    if matches!(key, Key::Named(Named::Escape)) {
                        if self.active_window_move.is_some() {
                            self.cancel_active_window_move();
                            return Task::none();
                        }
                        if self.track_context_menu.is_some() {
                            return self.update(Message::CloseTrackContextMenu);
                        }
                        if self.classic_overlay != ClassicOverlay::None {
                            return self.update(Message::CloseClassicOverlay);
                        }
                    }
                    if status == iced::event::Status::Ignored && !cmd && !modifiers.alt() {
                        if let Key::Character(ref c) = key {
                            if c == "/"
                                && self.ui_mode == UiMode::Classic
                                && self.classic_overlay == ClassicOverlay::None
                                && self.track_context_menu.is_none()
                                && !self.shade_mode
                                && self.show_pl
                            {
                                self.classic_pl_search_focused = true;
                                self.rebuild_classic_static_frame();
                                return Task::none();
                            }
                        }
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
        // Keep the base event listener alive across window moves so iced never drops a queued
        // ButtonReleased(Left) by swapping subscription recipes mid-click.
        let events = if self.ui_mode == UiMode::Modernized {
            iced::event::listen_with(modern_event_filter)
        } else {
            iced::event::listen_with(classic_event_filter)
        };

        let reactive = Subscription::run(reactive_event_stream);
        let mut subs = vec![events, reactive];
        if self.ui_mode == UiMode::Classic && self.active_window_move.is_some() {
            subs.push(iced::event::listen_with(window_move_cursor_filter));
        }

        let playing = self.current_play_state() == PlayState::Playing;
        let classic_marquee_scrolling =
            self.ui_mode == UiMode::Classic && !self.shade_mode && self.marquee_scrolls();
        let media_keys_watch = self.media_controls.is_active()
            && (!self.queue.is_empty()
                || self.yt_snap.now_playing.is_some()
                || self.sp_snap.now_playing.is_some());

        let waiting_for_classic_tooltip = self.ui_mode == UiMode::Classic
            && self.classic_overlay == ClassicOverlay::None
            && self.track_context_menu.is_none()
            && self.active_window_move.is_none()
            && !self.is_resize_dragging
            && self.classic_hover_hit.is_some()
            && !self.classic_tooltip_visible;

        if playing {
            subs.push(iced::time::every(Duration::from_millis(33)).map(|_| Message::Tick));
        } else if waiting_for_classic_tooltip {
            subs.push(iced::time::every(Duration::from_millis(100)).map(|_| Message::Tick));
        } else if self.settings_dirty {
            subs.push(iced::time::every(Duration::from_millis(120)).map(|_| Message::Tick));
        } else if classic_marquee_scrolling {
            subs.push(iced::time::every(Duration::from_millis(160)).map(|_| Message::Tick));
        } else if media_keys_watch {
            subs.push(iced::time::every(Duration::from_millis(500)).map(|_| Message::Tick));
        }
        Subscription::batch(subs)
    }

    fn view(&self) -> Element<'_, Message> {
        let base: Element<'_, Message> = match self.ui_mode {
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
        };

        if let Some(ref target) = self.track_context_menu {
            let backdrop = mouse_area(
                container(space::horizontal())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .style(classic_backdrop_style),
            )
            .on_press(Message::CloseTrackContextMenu)
            .on_right_press(Message::CloseTrackContextMenu);

            let card = self.view_track_context_menu(target);
            let centered = container(
                mouse_area(card)
                    .on_press(Message::Noop)
                    .on_right_press(Message::Noop),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center);

            return stack![base, backdrop, centered]
                .width(Length::Fill)
                .height(Length::Fill)
                .into();
        }

        base
    }

    fn view_track_context_menu<'a>(&self, target: &'a TrackContextTarget) -> Element<'a, Message> {
        let pal = self.active_palette();
        let sp_connected = matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. });
        let is_liked = target
            .uri
            .as_deref()
            .map(|u| self.sp_snap.liked_uris.contains(u))
            .unwrap_or(target.is_liked);
        let has_spotify_uri = target.is_spotify && target.uri.is_some();
        let has_share_link = target
            .uri
            .as_deref()
            .and_then(spotify_track_web_url)
            .is_some();

        let title_str = if target.title.trim().is_empty() {
            "Selected Track".to_string()
        } else {
            truncate_ascii(&target.title, 28)
        };
        let mut hdr_text = column![text(title_str).size(8).color(pal.chassis_text)].spacing(1);
        if !target.artist.trim().is_empty() {
            hdr_text = hdr_text.push(
                text(truncate_ascii(&target.artist, 30))
                    .size(7)
                    .color(pal.chassis_text_muted),
            );
        }

        let mut btn_count = 1u32; // Play Now
        let mut col = column![].spacing(2);
        if self.ui_mode == UiMode::Classic {
            col = col.push(hdr_text);
        } else {
            let header = row![
                hdr_text.width(Length::Fill),
                button(text("X").size(7))
                    .padding([1, 4])
                    .style(keycap_style_themed(pal, false))
                    .on_press(Message::CloseTrackContextMenu),
            ]
            .spacing(4)
            .align_y(Alignment::Center);
            col = col.push(header);
        }

        col = col.push(
            button(text("Play Now").size(8))
                .width(Length::Fill)
                .padding([3, 6])
                .style(keycap_style_themed(pal, true))
                .on_press(Message::ContextMenuPlayNow),
        );

        if has_spotify_uri && sp_connected {
            btn_count += 3;
            col = col
                .push(
                    button(text("Add to Queue (+Q)").size(8))
                        .width(Length::Fill)
                        .padding([3, 6])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::ContextMenuAddToQueue),
                )
                .push(
                    button(
                        text(if is_liked {
                            "Remove from Liked Songs"
                        } else {
                            "Add to Liked Songs"
                        })
                        .size(8),
                    )
                    .width(Length::Fill)
                    .padding([3, 6])
                    .style(keycap_mint_style_themed(pal, is_liked))
                    .on_press(Message::ContextMenuToggleLike),
                )
                .push(
                    button(text("Add to Playlist...").size(8))
                        .width(Length::Fill)
                        .padding([3, 6])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::ContextMenuAddToPlaylist),
                );

            if target.playlist_id.is_some() {
                btn_count += 1;
                col = col.push(
                    button(text("Remove from This Playlist").size(8))
                        .width(Length::Fill)
                        .padding([3, 6])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::ContextMenuRemoveFromPlaylist),
                );
            }
        }

        let show_artist_hdr = !target.artist.trim().is_empty();
        let can_go_artist = sp_connected && show_artist_hdr;
        let can_go_album = sp_connected && !target.album.trim().is_empty();
        let has_secondary =
            (has_spotify_uri && sp_connected) || can_go_artist || can_go_album || has_share_link;

        if has_secondary {
            col = col.push(
                container(space::horizontal())
                    .width(Length::Fill)
                    .height(1)
                    .style(hairline_style_themed(pal)),
            );
            if has_spotify_uri && sp_connected {
                btn_count += 1;
                col = col.push(
                    button(text("Go to Song Radio").size(8))
                        .width(Length::Fill)
                        .padding([3, 6])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::ContextMenuSongRadio),
                );
            }
            if can_go_artist {
                btn_count += 1;
                col = col.push(
                    button(text("Go to Artist").size(8))
                        .width(Length::Fill)
                        .padding([3, 6])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::ContextMenuGoToArtist),
                );
            }
            if can_go_album {
                btn_count += 1;
                col = col.push(
                    button(text("Go to Album").size(8))
                        .width(Length::Fill)
                        .padding([3, 6])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::ContextMenuGoToAlbum),
                );
            }
            if has_share_link {
                btn_count += 1;
                col = col.push(
                    button(text("Copy Track Link").size(8))
                        .width(Length::Fill)
                        .padding([3, 6])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::ContextMenuCopyLink),
                );
            }
        }

        if self.ui_mode == UiMode::Classic {
            let hdr_h = if show_artist_hdr { 22 } else { 12 };
            let sep_h = if has_secondary { 5 } else { 0 };
            let card_h = (DIALOG_TITLE_HEIGHT + 12 + hdr_h + sep_h + btn_count * 20).clamp(80, 250);
            return self.wrap_classic_dialog(
                236,
                card_h,
                "TRACK MENU",
                Message::CloseTrackContextMenu,
                col.into(),
            );
        }

        let menu_card = container(col)
            .width(228)
            .padding(5)
            .style(classic_menu_card_style);

        container(menu_card)
            .padding(1)
            .style(classic_card_frame_style)
            .into()
    }

    // ---------- Modernized Winamp (1-to-1 Classic Winamp Spatial Parity) ----------

    fn with_tooltip_themed<'a>(
        pal: UiPalette,
        content: impl Into<Element<'a, Message>>,
        tip: &'static str,
    ) -> Element<'a, Message> {
        if pal.is_classic_wsz {
            tooltip(
                content,
                container(text(tip).size(8.5).color(pal.well_current)).padding([2, 6]),
                tooltip::Position::Top,
            )
            .delay(Duration::from_millis(550))
            .gap(5)
            .padding(1)
            .snap_within_viewport(true)
            .style(classic_tooltip_style(pal))
            .into()
        } else {
            tooltip(
                content,
                container(text(tip).size(8.5).color(TEXT_PRIMARY)).padding([2, 5]),
                tooltip::Position::Top,
            )
            .delay(Duration::from_millis(550))
            .gap(5)
            .padding(1)
            .snap_within_viewport(true)
            .style(panel_style)
            .into()
        }
    }

    fn with_tooltip<'a>(
        content: impl Into<Element<'a, Message>>,
        tip: &'static str,
    ) -> Element<'a, Message> {
        Self::with_tooltip_themed(UiPalette::modern(), content, tip)
    }

    /// Slim embedded vertical scrollable that reserves native layout spacing when scrolling
    /// without permanently padding short lists or floating over right-edge action buttons.
    fn slim_scrollable_themed<'a>(
        pal: UiPalette,
        content: impl Into<Element<'a, Message>>,
    ) -> Element<'a, Message> {
        scrollable(container(content).width(Length::Fill))
            .direction(scrollable::Direction::Vertical(
                scrollable::Scrollbar::new()
                    .width(5)
                    .scroller_width(5)
                    .margin(1)
                    .spacing(4),
            ))
            .style(scrollable_style_themed(pal))
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn slim_scrollable<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
        Self::slim_scrollable_themed(UiPalette::modern(), content)
    }

    fn view_modernized(&self) -> Element<'_, Message> {
        let (track_title, _track_sub, _) = self.current_display_meta();
        let (_codec, bitrate, khz, _channels) = self.current_telemetry();
        let (bars, peaks, osc) = self.current_vis();
        let elapsed = self.current_elapsed_secs();
        let duration = self.current_duration_secs();
        let play_state = self.current_play_state();
        let playing = play_state == PlayState::Playing;
        let paused = play_state == PlayState::Paused;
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

        // Exact 275 x 116 Modernized Main Deck matching Classic Winamp's spatial blueprint:
        // 14px titlebar (Menu left, "ASTORIA" center, WSZ/Min/Shade/Close right)
        let title_drag = mouse_area(
            row![
                space::horizontal(),
                text("ASTORIA").size(9).color(AMBER),
                space::horizontal(),
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .on_press(Message::DragWindow);

        let title_bar = container(
            row![
                Self::with_tooltip(
                    button(text("O").size(7))
                        .padding([0, 4])
                        .style(keycap_style(self.drawer_tab == DrawerTab::Opts))
                        .on_press(Message::OpenOptions),
                    "Options & Menu",
                ),
                title_drag,
                Self::with_tooltip(
                    button(text("WSZ").size(7))
                        .padding([0, 3])
                        .style(keycap_style(false))
                        .on_press(Message::ToggleMode),
                    "Switch to Classic .wsz Skin",
                ),
                Self::with_tooltip(
                    button(text("_").size(7))
                        .padding([0, 3])
                        .style(keycap_style(false))
                        .on_press(Message::MinimizeWindow),
                    "Minimize",
                ),
                Self::with_tooltip(
                    button(text("^").size(7))
                        .padding([0, 3])
                        .style(keycap_style(false))
                        .on_press(Message::ToggleShade),
                    "Window Shade",
                ),
                Self::with_tooltip(
                    button(text("X").size(7))
                        .padding([0, 3])
                        .style(keycap_style(false))
                        .on_press(Message::CloseWindow),
                    "Close Astoria",
                ),
            ]
            .spacing(2)
            .align_y(Alignment::Center),
        )
        .height(14)
        .width(Length::Fill);

        // Left LCD well: play/pause LED + MM:SS clock + live 76x16 visualizer
        let (state_tag, state_col) = match play_state {
            PlayState::Playing => ("PLAY", MINT),
            PlayState::Paused => ("PAUS", AMBER),
            PlayState::Stopped => ("STOP", TEXT_MUTED),
        };
        let clock_btn = mouse_area(text(clock_str).size(12).color(AMBER))
            .on_press(Message::ToggleTimeMode);

        let lcd_well = container(
            column![
                row![
                    text(state_tag).size(7).color(state_col),
                    space::horizontal(),
                    clock_btn,
                ]
                .align_y(Alignment::Center),
                visualizer_canvas(bars, peaks, osc, self.vis_mode, 76.0, 16.0),
            ]
            .spacing(2),
        )
        .padding([2, 4])
        .width(86)
        .style(lcd_well_style);

        // Right LCD: track readout + kbps/kHz + clickable MONO / STEREO badges
        let marquee_box = container(
            text(truncate_ascii(&track_title, 25))
                .size(8)
                .color(MINT),
        )
        .padding([2, 4])
        .width(Length::Fill)
        .style(lcd_well_style);

        let telemetry_row = row![
            text(format!("{bitrate:>3}k {:.0}kHz", khz))
                .size(7)
                .color(TEXT_MUTED)
                .width(Length::Fill),
            Self::with_tooltip(
                button(text("MONO").size(6))
                    .padding([1, 3])
                    .style(keycap_mint_style(self.mono))
                    .on_press(Message::SetMono(true)),
                "Mono Output (Local/YouTube DSP)",
            ),
            Self::with_tooltip(
                button(text("STEREO").size(6))
                    .padding([1, 3])
                    .style(keycap_mint_style(!self.mono))
                    .on_press(Message::SetMono(false)),
                "Stereo Output",
            ),
        ]
        .spacing(2)
        .align_y(Alignment::Center);

        // Controls row: Volume slider + Balance slider + EQ/PL toggles
        let mix_row = row![
            slider(0.0..=1.0, self.volume, Message::SetVolume)
                .step(0.01_f32)
                .style(hw_slider_style)
                .width(62),
            slider(-1.0..=1.0, self.balance, Message::SetBalance)
                .step(0.05_f32)
                .style(hw_slider_style)
                .width(34),
            space::horizontal(),
            Self::with_tooltip(
                button(text("EQ").size(7))
                    .padding([1, 4])
                    .style(keycap_style(
                        self.drawer_tab == DrawerTab::Deck && self.show_eq
                    ))
                    .on_press(Message::ToggleShowEq),
                "Toggle Equalizer",
            ),
            Self::with_tooltip(
                button(text("PL").size(7))
                    .padding([1, 4])
                    .style(keycap_style(
                        self.drawer_tab == DrawerTab::Deck && self.show_pl
                    ))
                    .on_press(Message::ToggleShowPl),
                "Toggle Playlist",
            ),
        ]
        .spacing(2)
        .align_y(Alignment::Center);

        let right_deck = column![marquee_box, telemetry_row, mix_row]
            .spacing(2)
            .width(Length::Fill);

        let seek_max = duration.max(1.0);
        let seek_slider = slider(0.0..=seek_max, elapsed.min(seek_max), Message::Seek)
            .step(0.5)
            .style(hw_slider_style)
            .width(Length::Fill);

        // 3-state Shuffle LED (Off / On=Mint / Smart=Amber)
        let shuf_mode = self.classic_shuffle_mode();
        let (shuf_lbl, shuf_tip) = match shuf_mode {
            ClassicShuffleMode::Off => ("SHF", "Shuffle: Off (Click for On)"),
            ClassicShuffleMode::On => ("SHF", "Shuffle: On (Click for Smart)"),
            ClassicShuffleMode::Smart => ("SMT", "Smart Shuffle (Click for Off)"),
        };
        let shuf_btn = button(text(shuf_lbl).size(7))
            .padding([1, 4])
            .style(keycap_tone_style(match shuf_mode {
                ClassicShuffleMode::Off => KeycapTone::Off,
                ClassicShuffleMode::On => KeycapTone::Mint,
                ClassicShuffleMode::Smart => KeycapTone::Amber,
            }))
            .on_press(Message::ToggleShuffle);

        // 3-state Repeat LED (Off / All=Mint / One=Amber)
        let rep_mode = self.classic_repeat_mode();
        let (rep_lbl, rep_tip) = match rep_mode {
            ClassicRepeatMode::Off => ("REP", "Repeat: Off (Click for All)"),
            ClassicRepeatMode::All => ("REP", "Repeat: All (Click for One)"),
            ClassicRepeatMode::One => ("RP1", "Repeat: One (Click for Off)"),
        };
        let rep_btn = button(text(rep_lbl).size(7))
            .padding([1, 4])
            .style(keycap_tone_style(match rep_mode {
                ClassicRepeatMode::Off => KeycapTone::Off,
                ClassicRepeatMode::All => KeycapTone::Mint,
                ClassicRepeatMode::One => KeycapTone::Amber,
            }))
            .on_press(Message::ToggleRepeat);

        // Like button (pure ASCII `<3` when liked, `+` when unliked)
        let has_sp_track = matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. })
            && self.current_spotify_track_uri().is_some();
        let cur_liked = self.current_is_liked();
        let like_lbl = if cur_liked { "<3" } else { "+" };
        let like_tip = if !has_sp_track {
            "Play a Spotify track to save"
        } else if cur_liked {
            "Remove from Liked Songs"
        } else {
            "Save to Liked Songs"
        };
        let mut like_btn = button(text(like_lbl).size(7))
            .padding([1, 4])
            .style(keycap_mint_style(cur_liked));
        if has_sp_track {
            like_btn = like_btn.on_press(Message::SpotifyToggleLikeCurrent);
        }

        // Bottom transport row matching Classic: |< > || [] >| ^ + SHF + REP + Like
        let transport_row = row![
            button(text("|<").size(7))
                .padding([1, 4])
                .style(keycap_style(false))
                .on_press(Message::PrevTrack),
            button(text(">").size(7))
                .padding([1, 5])
                .style(keycap_mint_style(playing))
                .on_press(Message::PlayOnly),
            button(text("||").size(7))
                .padding([1, 4])
                .style(keycap_style(paused))
                .on_press(Message::PauseOnly),
            button(text("[]").size(7))
                .padding([1, 4])
                .style(keycap_style(false))
                .on_press(Message::Stop),
            button(text(">|").size(7))
                .padding([1, 4])
                .style(keycap_style(false))
                .on_press(Message::NextTrack),
            button(text("^").size(7))
                .padding([1, 4])
                .style(keycap_style(false))
                .on_press(Message::OpenAudioFiles),
            space::horizontal(),
            Self::with_tooltip(shuf_btn, shuf_tip),
            Self::with_tooltip(rep_btn, rep_tip),
            Self::with_tooltip(like_btn, like_tip),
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
            .spacing(2),
        )
        .padding([3, 4])
        .width(Length::Fill)
        .height(MODERN_MAIN_H)
        .style(panel_style);

        let tab_bar = container(
            row![
                button(text("PL").size(8).align_x(Alignment::Center).width(Length::Fill))
                    .width(Length::Fill)
                    .padding([2, 2])
                    .style(tab_style(self.drawer_tab == DrawerTab::Deck))
                    .on_press(Message::SelectDrawerTab(DrawerTab::Deck)),
                button(text("SP").size(8).align_x(Alignment::Center).width(Length::Fill))
                    .width(Length::Fill)
                    .padding([2, 2])
                    .style(tab_style(self.drawer_tab == DrawerTab::Spotify))
                    .on_press(Message::SelectDrawerTab(DrawerTab::Spotify)),
                button(text("YT").size(8).align_x(Alignment::Center).width(Length::Fill))
                    .width(Length::Fill)
                    .padding([2, 2])
                    .style(tab_style(self.drawer_tab == DrawerTab::YouTube))
                    .on_press(Message::SelectDrawerTab(DrawerTab::YouTube)),
                button(text("SKIN").size(8).align_x(Alignment::Center).width(Length::Fill))
                    .width(Length::Fill)
                    .padding([2, 2])
                    .style(tab_style(self.drawer_tab == DrawerTab::Skins))
                    .on_press(Message::SelectDrawerTab(DrawerTab::Skins)),
                button(text("OPTS").size(8).align_x(Alignment::Center).width(Length::Fill))
                    .width(Length::Fill)
                    .padding([2, 2])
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

        let can_stretch_pl = self.show_pl || self.drawer_tab != DrawerTab::Deck;
        let (eff_pl_h, min_pl_h) = if self.drawer_tab == DrawerTab::Deck {
            (
                self.pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT),
                PL_MIN_HEIGHT,
            )
        } else {
            let panel_min = MODERN_PANEL_MIN_H as u32;
            (
                self.pl_height.max(panel_min).min(PL_MAX_HEIGHT),
                panel_min,
            )
        };
        let win_h = self.desired_window_size().height;
        root = root.push(modern_resize_bar(
            self.scale_percent,
            eff_pl_h,
            min_pl_h,
            can_stretch_pl,
            win_h,
            self.window_raw_id,
            self.resize_drag_mode,
        ));

        root.into()
    }

    fn view_modern_eq_module(&self) -> Element<'_, Message> {
        let preset_name = EQ_PRESETS
            .get(self.eq_preset_idx)
            .map(|(n, _)| *n)
            .unwrap_or("FLAT");

        // Exact 14px EQ titlebar
        let eq_title = container(
            row![
                space::horizontal(),
                text("EQUALIZER").size(8).color(AMBER),
                space::horizontal(),
                button(text("X").size(7))
                    .padding([0, 3])
                    .style(keycap_style(false))
                    .on_press(Message::ToggleShowEq),
            ]
            .align_y(Alignment::Center),
        )
        .height(14)
        .width(Length::Fill);

        // ON + AUTO (Spotify Autoplay) + PRESETS row matching Classic EQMAIN.BMP
        let top = row![
            Self::with_tooltip(
                button(text(if self.eq.enabled { "ON" } else { "OFF" }).size(7))
                    .padding([1, 4])
                    .style(keycap_mint_style(self.eq.enabled))
                    .on_press(Message::ToggleEqEnabled),
                "Toggle 10-Band EQ",
            ),
            Self::with_tooltip(
                button(text("AUTO").size(7))
                    .padding([1, 4])
                    .style(keycap_style(self.autoplay))
                    .on_press(Message::ToggleAutoplay),
                "Toggle Spotify Autoplay",
            ),
            space::horizontal(),
            Self::with_tooltip(
                button(text(format!("PRESETS:{preset_name}")).size(7))
                    .padding([1, 5])
                    .style(keycap_style(false))
                    .on_press(Message::CycleEqPreset),
                "Cycle EQ Preset",
            ),
        ]
        .spacing(3)
        .align_y(Alignment::Center);

        let mut sliders = row![
            column![
                vertical_slider(-12.0..=12.0, self.eq.preamp_db, Message::SetPreamp)
                    .step(0.5)
                    .style(eq_fader_style)
                    .height(54),
                text("PRE").size(6).color(AMBER),
            ]
            .spacing(2)
            .align_x(Alignment::Center)
            .width(Length::Fill),
        ]
        .spacing(1)
        .align_y(Alignment::Center);

        const SHORT_BANDS: [&str; 10] = ["60", "170", "310", "600", "1K", "3K", "6K", "12K", "14K", "16K"];
        for i in 0..10 {
            let db = self.eq.bands_db[i];
            let _ = EQ_BAND_LABELS[i];
            sliders = sliders.push(
                column![
                    vertical_slider(-12.0..=12.0, db, move |v| Message::SetEqBand(i, v))
                        .step(0.5)
                        .style(eq_fader_style)
                        .height(54),
                    text(SHORT_BANDS[i]).size(6).color(TEXT_MUTED),
                ]
                .spacing(2)
                .align_x(Alignment::Center)
                .width(Length::Fill),
            );
        }

        container(column![eq_title, top, sliders].spacing(2))
            .padding([3, 4])
            .width(Length::Fill)
            .height(MODERN_EQ_H)
            .style(panel_style)
            .into()
    }

    fn view_modern_queue_module(&self) -> Element<'_, Message> {
        let live_mode = self.showing_live_spotify_queue();
        let header_title = if live_mode {
            format!("LIVE QUEUE ({})", self.active_playlist_row_count())
        } else {
            format!("PLAYLIST ({})", self.queue.len())
        };

        let header = row![
            text(header_title).size(8).color(AMBER),
            space::horizontal(),
            button(text(if live_mode { "LIVE" } else { "LIST" }).size(7))
                .padding([1, 4])
                .style(keycap_mint_style(live_mode))
                .on_press(Message::SetPlaylistDisplayMode(if live_mode {
                    PlaylistDisplayMode::TrackList
                } else {
                    PlaylistDisplayMode::LiveQueue
                })),
            button(text("X").size(7))
                .padding([1, 3])
                .style(keycap_style(false))
                .on_press(Message::ToggleShowPl),
        ]
        .spacing(2)
        .align_y(Alignment::Center);

        let list: Element<'_, Message> = if live_mode {
            let mut rows = column![].spacing(1);
            let has_np = self.sp_snap.now_playing.is_some();
            for (idx, (label, dur, is_cur, uri_opt)) in
                self.live_spotify_queue_rows().into_iter().enumerate()
            {
                let ctx_target = if has_np && idx == 0 {
                    self.sp_snap.now_playing.as_ref().map(|np| TrackContextTarget {
                        uri: Some(np.uri.clone()),
                        title: np.title.clone(),
                        artist: np.artist.clone(),
                        album: np.album.clone(),
                        playlist_id: None,
                        queue_index: None,
                        active_track_index: None,
                        live_queue_index: Some(0),
                        is_spotify: np.uri.starts_with("spotify:"),
                        is_liked: self.sp_snap.liked_uris.contains(&np.uri),
                    })
                } else {
                    let up_idx = idx.saturating_sub(usize::from(has_np));
                    self.sp_snap.queue_upcoming.get(up_idx).map(|tr| {
                        self.build_track_context_from_track(tr, None, None, None, Some(idx))
                    })
                };
                let _ = uri_opt;
                let row_btn = button(
                    row![
                        text(format!("{}.", idx + 1))
                            .size(8)
                            .color(if is_cur { AMBER } else { TEXT_MUTED })
                            .width(18),
                        text(truncate_ascii(&label, 28))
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
                .on_press(Message::SelectLiveQueueRow(idx));

                let item: Element<'_, Message> = if let Some(target) = ctx_target {
                    mouse_area(row_btn)
                        .on_right_press(Message::OpenTrackContextMenu(target))
                        .into()
                } else {
                    row_btn.into()
                };
                rows = rows.push(item);
            }
            Self::slim_scrollable(rows)
        } else if self.queue.is_empty() {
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
                let target =
                    self.build_track_context_from_track(tr, None, Some(idx), None, None);
                let row_btn = button(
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
                .on_press(Message::SelectTrack(idx));
                rows = rows.push(
                    mouse_area(row_btn)
                        .on_right_press(Message::OpenTrackContextMenu(target)),
                );
            }
            Self::slim_scrollable(rows)
        };

        let bottom_bar = row![
            Self::with_tooltip(
                button(text("ADD").size(7))
                    .padding([1, 4])
                    .style(keycap_style(self.modern_pl_menu == ModernPlMenu::Add))
                    .on_press(Message::SetModernPlMenu(ModernPlMenu::Add)),
                "Add Music / Like / Playlist",
            ),
            Self::with_tooltip(
                button(text("REM").size(7))
                    .padding([1, 4])
                    .style(keycap_style(self.modern_pl_menu == ModernPlMenu::Rem))
                    .on_press(Message::SetModernPlMenu(ModernPlMenu::Rem)),
                "Remove / Unlike / Clear",
            ),
            Self::with_tooltip(
                button(text("SEL").size(7))
                    .padding([1, 4])
                    .style(keycap_style(self.modern_pl_menu == ModernPlMenu::Sel))
                    .on_press(Message::SetModernPlMenu(ModernPlMenu::Sel)),
                "Select Queue / View",
            ),
            Self::with_tooltip(
                button(text("MISC").size(7))
                    .padding([1, 4])
                    .style(keycap_style(self.modern_pl_menu == ModernPlMenu::Misc))
                    .on_press(Message::SetModernPlMenu(ModernPlMenu::Misc)),
                "Radio / Devices / Info",
            ),
            space::horizontal(),
            Self::with_tooltip(
                button(text("LIST OPTS").size(7))
                    .padding([1, 4])
                    .style(keycap_style(false))
                    .on_press(Message::SelectDrawerTab(DrawerTab::Opts)),
                "Options & Scale",
            ),
        ]
        .spacing(2)
        .align_y(Alignment::Center);

        let mut col = column![header].spacing(2);

        if self.modern_pl_menu != ModernPlMenu::None {
            let popup: Element<'_, Message> = match self.modern_pl_menu {
                ModernPlMenu::Add => row![
                    button(text("FILES").size(7))
                        .padding([1, 4])
                        .style(keycap_style(false))
                        .on_press(Message::OpenAudioFiles),
                    button(text("DIR").size(7))
                        .padding([1, 4])
                        .style(keycap_style(false))
                        .on_press(Message::OpenAudioFolder),
                    button(text(if self.current_is_liked() { "UNLIKE" } else { "LIKE" }).size(7))
                        .padding([1, 4])
                        .style(keycap_mint_style(self.current_is_liked()))
                        .on_press(Message::SpotifyToggleLikeCurrent),
                    button(text("+PL").size(7))
                        .padding([1, 4])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifyOpenAddCurrentToPlaylist),
                    button(text("SP").size(7))
                        .padding([1, 4])
                        .style(keycap_style(false))
                        .on_press(Message::QuickStartSpotify),
                ]
                .spacing(2)
                .into(),
                ModernPlMenu::Rem => {
                    let mut r = row![].spacing(2);
                    if self.current_is_liked() {
                        r = r.push(
                            button(text("UNLIKE").size(7))
                                .padding([1, 4])
                                .style(keycap_style(false))
                                .on_press(Message::SpotifyUnlikeCurrent),
                        );
                    }
                    if self.editable_active_playlist_id().is_some()
                        && self.current_spotify_track_uri().is_some()
                    {
                        r = r.push(
                            button(text("REM PL").size(7))
                                .padding([1, 4])
                                .style(keycap_style(false))
                                .on_press(Message::SpotifyRemoveCurrentFromActivePlaylist),
                        );
                    }
                    r = r
                        .push(
                            button(text("SKIP").size(7))
                                .padding([1, 4])
                                .style(keycap_style(false))
                                .on_press(Message::NextTrack),
                        )
                        .push(
                            button(text("CLR").size(7))
                                .padding([1, 4])
                                .style(keycap_style(false))
                                .on_press(Message::ClearQueue),
                        );
                    r.into()
                }
                ModernPlMenu::Sel => row![
                    button(text("LIVE Q").size(7))
                        .padding([1, 4])
                        .style(keycap_style(
                            self.playlist_display_mode == PlaylistDisplayMode::LiveQueue
                        ))
                        .on_press(Message::SetPlaylistDisplayMode(
                            PlaylistDisplayMode::LiveQueue
                        )),
                    button(text("TRACKS").size(7))
                        .padding([1, 4])
                        .style(keycap_style(
                            self.playlist_display_mode == PlaylistDisplayMode::TrackList
                        ))
                        .on_press(Message::SetPlaylistDisplayMode(
                            PlaylistDisplayMode::TrackList
                        )),
                    button(text("LIKED").size(7))
                        .padding([1, 4])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifyLoadLiked),
                    button(text("REC").size(7))
                        .padding([1, 4])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifyLoadRecent),
                ]
                .spacing(2)
                .into(),
                ModernPlMenu::Misc => row![
                    button(text("DJ").size(7))
                        .padding([1, 4])
                        .style(keycap_mint_style(self.sp_snap.is_dj_active))
                        .on_press(Message::SpotifyStartDj),
                    button(text("RADIO").size(7))
                        .padding([1, 4])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifyStartRadio),
                    button(text("DEV").size(7))
                        .padding([1, 4])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifySelectView(SpotifyPanelView::Devices)),
                    button(text("ENG").size(7))
                        .padding([1, 4])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifySelectView(SpotifyPanelView::Engine)),
                    button(text("INFO").size(7))
                        .padding([1, 4])
                        .style(keycap_style(false))
                        .on_press(Message::SetModernPlMenu(ModernPlMenu::TrackInfo)),
                ]
                .spacing(2)
                .into(),
                ModernPlMenu::TrackInfo => self.view_track_info_panel(),
                ModernPlMenu::None => space::horizontal().into(),
            };
            col = col.push(
                container(popup)
                    .width(Length::Fill)
                    .padding([2, 3])
                    .style(lcd_well_style),
            );
        }

        col = col
            .push(
                container(list)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(2)
                    .style(lcd_well_style),
            )
            .push(bottom_bar);

        container(col)
            .padding([3, 4])
            .width(Length::Fill)
            .height(self.pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT) as f32)
            .style(panel_style)
            .into()
    }

    fn view_add_to_playlist_picker(&self) -> Element<'_, Message> {
        let pal = self.active_palette();
        let (target_uri, target_label) = self
            .add_to_playlist_target
            .as_ref()
            .cloned()
            .unwrap_or_else(|| (String::new(), "No track selected".to_string()));

        let hdr = row![
            text("ADD TO PLAYLIST")
                .size(8)
                .color(pal.accent)
                .width(Length::Fill),
            button(text("SYNC").size(7))
                .padding([1, 4])
                .style(keycap_style_themed(pal, false))
                .on_press(Message::SpotifyRefreshPlaylists),
            button(text("BACK").size(7))
                .padding([1, 4])
                .style(keycap_style_themed(pal, false))
                .on_press(Message::SpotifyCloseAddToPlaylist),
        ]
        .spacing(2)
        .align_y(Alignment::Center);

        let mut list = column![
            text(truncate_ascii(&target_label, 34))
                .size(8)
                .color(pal.well_current),
        ]
        .spacing(2);

        let editable: Vec<_> = self
            .sp_snap
            .playlists
            .iter()
            .filter(|pl| pl.can_edit)
            .collect();

        if editable.is_empty() {
            list = list.push(
                text("No editable Spotify playlists loaded. Click SYNC to refresh.")
                    .size(8)
                    .color(pal.well_text_muted),
            );
        } else {
            for (i, pl) in editable.into_iter().enumerate() {
                list = list.push(
                    button(
                        row![
                            text(truncate_ascii(&pl.name, 26))
                                .size(8)
                                .width(Length::Fill),
                            text(format!("{}", pl.track_count))
                                .size(7)
                                .color(pal.well_text_muted),
                        ]
                        .spacing(3)
                        .align_y(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .padding([3, 5])
                    .style(row_style_themed(pal, false, i % 2 == 1))
                    .on_press(Message::SpotifyAddTrackToPlaylist {
                        playlist_id: pl.id.clone(),
                        playlist_name: pl.name.clone(),
                        track_uri: target_uri.clone(),
                    }),
                );
            }
        }

        column![
            hdr,
            container(Self::slim_scrollable_themed(pal, list))
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(3)
                .style(lcd_well_style_themed(pal)),
        ]
        .spacing(3)
        .height(Length::Fill)
        .into()
    }

    fn view_track_info_panel(&self) -> Element<'_, Message> {
        let pal = self.active_palette();
        let (codec, bitrate, khz, _ch) = self.current_telemetry();
        let (title, artist, album, device, uri) = match self.active_backend {
            ActiveBackend::Spotify => {
                if let Some(ref np) = self.sp_snap.now_playing {
                    (
                        np.title.clone(),
                        np.artist.clone(),
                        np.album.clone(),
                        self.sp_snap
                            .active_device_name
                            .clone()
                            .unwrap_or_else(|| "Spotify".to_string()),
                        np.uri.clone(),
                    )
                } else {
                    (
                        "No track".to_string(),
                        "-".to_string(),
                        "-".to_string(),
                        "Spotify".to_string(),
                        "-".to_string(),
                    )
                }
            }
            ActiveBackend::YouTube => {
                if let Some(ref np) = self.yt_snap.now_playing {
                    (
                        np.title.clone(),
                        np.artist.clone(),
                        np.provider.display_name().to_string(),
                        "YouTube Audio".to_string(),
                        np.uri.clone(),
                    )
                } else {
                    (
                        "No track".to_string(),
                        "-".to_string(),
                        "-".to_string(),
                        "YouTube".to_string(),
                        "-".to_string(),
                    )
                }
            }
            ActiveBackend::Local => {
                if let Some(t) = self.current_idx.and_then(|i| self.queue.get(i)) {
                    let uri_str = match &t.source {
                        TrackSource::LocalPath(p) => p.display().to_string(),
                        TrackSource::RemoteUri { uri, .. } => uri.clone(),
                    };
                    (
                        t.title.clone(),
                        t.artist.clone(),
                        t.album.clone(),
                        "Local Audio".to_string(),
                        uri_str,
                    )
                } else {
                    (
                        "No track loaded".to_string(),
                        "-".to_string(),
                        "-".to_string(),
                        "Local Audio".to_string(),
                        "-".to_string(),
                    )
                }
            }
        };

        let sp_uri = self.current_spotify_track_uri();
        let liked_str = if sp_uri.is_some() {
            if self.current_is_liked() {
                "LIKED (YES)"
            } else {
                "NOT LIKED"
            }
        } else {
            "N/A"
        };

        let mut col = column![
            text("TRACK INFO / DETAILS").size(8).color(pal.well_current),
            text(format!("Title: {}", truncate_ascii(&title, 34)))
                .size(8)
                .color(pal.well_text),
            text(format!("Artist: {}", truncate_ascii(&artist, 33)))
                .size(8)
                .color(pal.well_text),
            text(format!("Album: {}", truncate_ascii(&album, 34)))
                .size(8)
                .color(pal.well_text_muted),
            text(format!(
                "Audio: {} {} kbps | {:.1} kHz | {}",
                codec,
                bitrate,
                khz,
                if self.mono { "MONO" } else { "STEREO" }
            ))
            .size(8)
            .color(pal.accent_alt),
            text(format!("Device: {}", truncate_ascii(&device, 32)))
                .size(8)
                .color(pal.well_text_muted),
            text(format!("URI: {}", truncate_ascii(&uri, 36)))
                .size(7)
                .color(pal.well_text_muted),
            text(format!("Liked: {liked_str}"))
                .size(8)
                .color(if self.current_is_liked() {
                    pal.accent_alt
                } else {
                    pal.well_text_muted
                }),
        ]
        .spacing(2);

        if sp_uri.is_some() {
            col = col.push(
                row![
                    button(
                        text(if self.current_is_liked() {
                            "REMOVE LIKE"
                        } else {
                            "SAVE TO LIKED"
                        })
                        .size(7)
                    )
                    .width(Length::Fill)
                    .padding([3, 4])
                    .style(keycap_mint_style_themed(pal, self.current_is_liked()))
                    .on_press(Message::SpotifyToggleLikeCurrent),
                    button(text("+ PLAYLIST").size(7))
                        .width(Length::Fill)
                        .padding([3, 4])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::SpotifyOpenAddCurrentToPlaylist),
                ]
                .spacing(3),
            );
        }

        Self::slim_scrollable_themed(pal, col)
    }

    // ---------- Compact 260px Shared Panels (Used in BOTH Modernized & Classic Overlays) ----------

    fn view_spotify_panel(&self) -> Element<'_, Message> {
        let pal = self.active_palette();
        match &self.sp_snap.auth {
            SpotifyAuthState::SignedOut | SpotifyAuthState::Error(_) => {
                let msg_el: Element<'_, Message> =
                    if let SpotifyAuthState::Error(e) = &self.sp_snap.auth {
                        text(e).size(9).color(pal.peak_red).into()
                    } else {
                        text("Sign in with Spotify Premium via browser OAuth PKCE (stays in your active Winamp skin).")
                            .size(9)
                            .color(pal.chassis_text_muted)
                            .into()
                    };

                column![
                    text("SPOTIFY PREMIUM (SOLOIST LOSSLESS FLAC)")
                        .size(9)
                        .color(pal.accent),
                    msg_el,
                    text("Browse your Spotify library natively and play 24-bit/44.1 kHz Lossless FLAC via official Spotify Soloist.")
                        .size(8)
                        .color(pal.chassis_text_muted),
                    button(text("SIGN IN WITH SPOTIFY").size(9))
                        .width(Length::Fill)
                        .padding([5, 8])
                        .style(keycap_style_themed(pal, true))
                        .on_press(Message::SpotifySignIn),
                ]
                .spacing(6)
                .into()
            }
            SpotifyAuthState::WaitingForBrowser | SpotifyAuthState::Connecting => column![
                text("CONNECTING SPOTIFY...").size(9).color(pal.accent),
                text(
                    self.sp_snap
                        .busy_message
                        .as_deref()
                        .unwrap_or("Finish signing in inside your browser window.")
                )
                .size(8)
                .color(pal.chassis_text_muted),
                button(text("CANCEL SIGN-IN").size(8))
                    .padding([4, 8])
                    .style(keycap_style_themed(pal, false))
                    .on_press(Message::SpotifyCancelSignIn),
            ]
            .spacing(6)
            .into(),
            SpotifyAuthState::Connected { username } => {
                if self.add_to_playlist_target.is_some() && self.ui_mode == UiMode::Modernized {
                    return self.view_add_to_playlist_picker();
                }
                let rate_tag = if self.sp_snap.soloist_status == SoloistStatus::Ready {
                    format!("{} {}k", self.sp_snap.codec, self.sp_snap.bitrate_kbps)
                } else {
                    format!("{}k", self.sp_snap.bitrate_kbps)
                };
                let top = row![
                    text(format!("{} | {}", truncate_ascii(username, 11), rate_tag))
                        .size(8)
                        .color(pal.accent_alt)
                        .width(Length::Fill),
                    button(text(if self.autoplay { "AUTO" } else { "AUTO-" }).size(7))
                        .padding([1, 4])
                        .style(keycap_style_themed(pal, self.autoplay))
                        .on_press(Message::ToggleAutoplay),
                    button(text("RADIO").size(7))
                        .padding([1, 4])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::SpotifyStartRadio),
                    button(text("OUT").size(7))
                        .padding([1, 4])
                        .style(keycap_style_themed(pal, false))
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

                // Strict single-active-tab navigation: PL(N) | LIKE | REC | DJ | ENG* | DEV.
                // When drilled into a playlist, search, or radio (`SpotifyPanelView::Tracks`),
                // ZERO top tabs highlight; only the `< BACK` breadcrumb header inside the body highlights.
                let sub_tabs = row![
                    button(text(format!("PL({})", self.sp_snap.playlists.len())).size(7))
                        .width(Length::Fill)
                        .padding([2, 2])
                        .style(keycap_style_themed(
                            pal,
                            self.sp_view == SpotifyPanelView::Playlists
                        ))
                        .on_press(Message::SpotifySelectView(SpotifyPanelView::Playlists)),
                    button(text("LIKE").size(7))
                        .width(Length::Fill)
                        .padding([2, 2])
                        .style(keycap_style_themed(
                            pal,
                            self.sp_view == SpotifyPanelView::Liked
                        ))
                        .on_press(Message::SpotifyLoadLiked),
                    button(text("REC").size(7))
                        .width(Length::Fill)
                        .padding([2, 2])
                        .style(keycap_style_themed(
                            pal,
                            self.sp_view == SpotifyPanelView::Recent
                        ))
                        .on_press(Message::SpotifyLoadRecent),
                    button(text("DJ").size(7))
                        .width(Length::Fill)
                        .padding([2, 2])
                        .style(keycap_style_themed(
                            pal,
                            self.sp_view == SpotifyPanelView::Dj
                        ))
                        .on_press(Message::SpotifySelectView(SpotifyPanelView::Dj)),
                    button(text(eng_label).size(7))
                        .width(Length::Fill)
                        .padding([2, 2])
                        .style(keycap_style_themed(
                            pal,
                            self.sp_view == SpotifyPanelView::Engine
                        ))
                        .on_press(Message::SpotifySelectView(SpotifyPanelView::Engine)),
                    button(text("DEV").size(7))
                        .width(Length::Fill)
                        .padding([2, 2])
                        .style(keycap_style_themed(
                            pal,
                            self.sp_view == SpotifyPanelView::Devices
                        ))
                        .on_press(Message::SpotifySelectView(SpotifyPanelView::Devices)),
                ]
                .spacing(2);

                let search_row = row![
                    text_input("Search Spotify tracks...", &self.sp_search_query)
                        .on_input(Message::SpotifySearchInput)
                        .on_submit(Message::SpotifySearchSubmit)
                        .padding([3, 5])
                        .size(9)
                        .style(search_input_style_themed(pal))
                        .width(Length::Fill),
                    button(text("GO").size(8))
                        .padding([3, 6])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::SpotifySearchSubmit),
                ]
                .spacing(3)
                .align_y(Alignment::Center);

                let body: Element<'_, Message> = match self.sp_view {
                    SpotifyPanelView::Playlists => {
                        let hdr = row![
                            text("YOUR PLAYLISTS")
                                .size(8)
                                .color(pal.well_current)
                                .width(Length::Fill),
                            button(text("SYNC").size(7))
                                .padding([1, 4])
                                .style(keycap_style_themed(pal, false))
                                .on_press(Message::SpotifyRefreshPlaylists),
                        ]
                        .align_y(Alignment::Center);

                        let mut col = column![].spacing(1);
                        if self.sp_snap.playlists.is_empty() {
                            col = col.push(
                                text(
                                    self.sp_snap
                                        .busy_message
                                        .as_deref()
                                        .unwrap_or("Click SYNC to load your Spotify playlists."),
                                )
                                .size(8)
                                .color(pal.well_text_muted),
                            );
                        } else {
                            for (i, pl) in self.sp_snap.playlists.iter().enumerate() {
                                col = col.push(
                                    button(
                                        row![
                                            text(truncate_ascii(&pl.name, 26))
                                                .size(9)
                                                .width(Length::Fill),
                                            text(format!("{}", pl.track_count))
                                                .size(8)
                                                .color(pal.well_text_muted),
                                        ]
                                        .spacing(3)
                                        .align_y(Alignment::Center),
                                    )
                                    .width(Length::Fill)
                                    .padding([2, 4])
                                    .style(row_style_themed(pal, false, i % 2 == 1))
                                    .on_press(Message::SpotifyOpenPlaylist(i)),
                                );
                            }
                        }
                        column![hdr, Self::slim_scrollable_themed(pal, col)]
                            .spacing(3)
                            .height(Length::Fill)
                            .into()
                    }
                    SpotifyPanelView::Liked | SpotifyPanelView::Recent | SpotifyPanelView::Tracks => {
                        let waiting_tab_load = (self.sp_view == SpotifyPanelView::Liked
                            && self.sp_snap.active_tracks_label != "Liked Songs")
                            || (self.sp_view == SpotifyPanelView::Recent
                                && self.sp_snap.active_tracks_label != "Recently Played");
                        let can_play_all =
                            !waiting_tab_load && !self.sp_snap.active_tracks.is_empty();

                        let mut play_all_btn = button(text("PLAY ALL").size(7))
                            .padding([1, 4])
                            .style(keycap_style_themed(
                                pal,
                                can_play_all && self.sp_view != SpotifyPanelView::Tracks,
                            ));
                        if can_play_all {
                            play_all_btn = play_all_btn.on_press(Message::SpotifyQueueAllActive);
                        }

                        let hdr: Element<'_, Message> = match self.sp_view {
                            SpotifyPanelView::Tracks => row![
                                button(text("< BACK").size(7))
                                    .padding([1, 4])
                                    .style(keycap_style_themed(pal, true))
                                    .on_press(Message::SpotifySelectView(
                                        SpotifyPanelView::Playlists,
                                    )),
                                text(truncate_ascii(&self.sp_snap.active_tracks_label, 16))
                                    .size(8)
                                    .color(pal.well_current)
                                    .width(Length::Fill),
                                play_all_btn,
                            ]
                            .spacing(3)
                            .align_y(Alignment::Center)
                            .into(),
                            SpotifyPanelView::Liked => row![
                                text("LIKED SONGS")
                                    .size(8)
                                    .color(pal.well_current)
                                    .width(Length::Fill),
                                button(text("SYNC").size(7))
                                    .padding([1, 4])
                                    .style(keycap_style_themed(pal, false))
                                    .on_press(Message::SpotifyLoadLiked),
                                play_all_btn,
                            ]
                            .spacing(2)
                            .align_y(Alignment::Center)
                            .into(),
                            SpotifyPanelView::Recent => row![
                                text("RECENTLY PLAYED")
                                    .size(8)
                                    .color(pal.well_current)
                                    .width(Length::Fill),
                                button(text("SYNC").size(7))
                                    .padding([1, 4])
                                    .style(keycap_style_themed(pal, false))
                                    .on_press(Message::SpotifyLoadRecent),
                                play_all_btn,
                            ]
                            .spacing(2)
                            .align_y(Alignment::Center)
                            .into(),
                            _ => space::horizontal().into(),
                        };

                        let mut col = column![].spacing(1);
                        if let Some(ref busy) = self.sp_snap.busy_message {
                            col = col.push(text(busy).size(8).color(pal.well_current));
                        }
                        if waiting_tab_load {
                            let wait_msg = if self.sp_view == SpotifyPanelView::Liked {
                                "Loading Liked Songs..."
                            } else {
                                "Loading Recently Played..."
                            };
                            col = col.push(text(wait_msg).size(8).color(pal.well_text_muted));
                        } else if self.sp_snap.active_tracks.is_empty() {
                            col = col.push(
                                text("Pick a playlist, click LIKE / REC, or search above.")
                                    .size(8)
                                    .color(pal.well_text_muted),
                            );
                        } else {
                            let active_pl_id = if self.sp_view == SpotifyPanelView::Tracks {
                                self.editable_active_playlist_id()
                            } else {
                                None
                            };
                            for (i, tr) in self.sp_snap.active_tracks.iter().enumerate() {
                                let dur = tr
                                    .duration_secs
                                    .map(fmt_mmss)
                                    .unwrap_or_else(|| "--:--".to_string());
                                let sp_uri = match &tr.source {
                                    TrackSource::RemoteUri {
                                        provider: ProviderId::Spotify,
                                        uri,
                                    } if uri.starts_with("spotify:track:") => Some(uri.clone()),
                                    _ => None,
                                };
                                let ctx_target = self.build_track_context_from_track(
                                    tr,
                                    active_pl_id.clone(),
                                    None,
                                    Some(i),
                                    None,
                                );
                                let play_btn = mouse_area(
                                    button(
                                        row![
                                            text(truncate_ascii(&tr.display_line(), 18))
                                                .size(8)
                                                .width(Length::Fill),
                                            text(dur).size(7).color(pal.well_text_muted),
                                        ]
                                        .spacing(2)
                                        .align_y(Alignment::Center),
                                    )
                                    .width(Length::Fill)
                                    .padding([2, 3])
                                    .style(row_style_themed(pal, false, i % 2 == 1))
                                    .on_press(Message::SpotifyPlayTrackFromList(i)),
                                )
                                .on_right_press(Message::OpenTrackContextMenu(ctx_target));

                                let mut tr_row = row![play_btn]
                                    .spacing(2)
                                    .align_y(Alignment::Center);

                                if let Some(uri) = sp_uri {
                                    let is_liked = self.sp_snap.liked_uris.contains(&uri);
                                    tr_row = tr_row
                                        .push(Self::with_tooltip_themed(
                                            pal,
                                            button(text("+Q").size(6))
                                                .padding([2, 3])
                                                .style(keycap_style_themed(pal, false))
                                                .on_press(Message::SpotifyAddToQueue(uri.clone())),
                                            "Add to Spotify Queue",
                                        ))
                                        .push(Self::with_tooltip_themed(
                                            pal,
                                            button(text(if is_liked { "<3" } else { "+" }).size(6))
                                                .padding([2, 3])
                                                .style(keycap_mint_style_themed(pal, is_liked))
                                                .on_press(Message::SpotifyToggleLikeTrack(
                                                    uri.clone(),
                                                )),
                                            if is_liked {
                                                "Remove from Liked Songs"
                                            } else {
                                                "Save to Liked Songs"
                                            },
                                        ))
                                        .push(Self::with_tooltip_themed(
                                            pal,
                                            button(text("+PL").size(6))
                                                .padding([2, 3])
                                                .style(keycap_style_themed(pal, false))
                                                .on_press(Message::SpotifyOpenAddToPlaylist {
                                                    uri,
                                                    label: tr.display_line(),
                                                }),
                                            "Add Track to Playlist",
                                        ));
                                }
                                col = col.push(tr_row);
                            }
                        }
                        column![hdr, Self::slim_scrollable_themed(pal, col)]
                            .spacing(3)
                            .height(Length::Fill)
                            .into()
                    }
                    SpotifyPanelView::Dj => {
                        let (dj_status, dj_col) = if self.sp_snap.is_dj_active {
                            ("DJ X: ACTIVE (PLAYING)", pal.accent_alt)
                        } else {
                            ("DJ X: READY", pal.well_text_muted)
                        };
                        let start_btn = button(
                            text(if self.sp_snap.is_dj_active {
                                "DJ X ACTIVE"
                            } else {
                                "START AI DJ"
                            })
                            .size(7)
                            .align_x(Alignment::Center)
                            .width(Length::Fill),
                        )
                        .width(Length::Fill)
                        .padding([3, 4])
                        .style(if self.sp_snap.is_dj_active {
                            keycap_tone_style_themed(pal, KeycapTone::Mint)
                        } else {
                            keycap_tone_style_themed(pal, KeycapTone::Amber)
                        })
                        .on_press(Message::SpotifyStartDj);

                        let action_row = row![
                            start_btn,
                            button(
                                text("SWITCH VIBE")
                                    .size(7)
                                    .align_x(Alignment::Center)
                                    .width(Length::Fill)
                            )
                            .width(Length::Fill)
                            .padding([3, 4])
                            .style(keycap_style_themed(pal, self.sp_snap.is_dj_active))
                            .on_press(Message::SpotifyDjSwitchVibe),
                        ]
                        .spacing(3);

                        let hdr = column![
                            row![
                                text("SPOTIFY AI DJ")
                                    .size(8)
                                    .color(pal.well_current)
                                    .width(Length::Fill),
                                text(dj_status).size(7).color(dj_col),
                            ]
                            .align_y(Alignment::Center),
                            action_row,
                            text("UPCOMING DJ QUEUE").size(7).color(pal.well_current),
                        ]
                        .spacing(3);

                        let mut col = column![].spacing(1);
                        if let Some(ref busy) = self.sp_snap.busy_message {
                            col = col.push(text(busy).size(8).color(pal.well_current));
                        }
                        if self.sp_snap.queue_upcoming.is_empty() {
                            col = col.push(
                                text("Click START AI DJ to launch personalized DJ X sets via Soloist or Connect.")
                                    .size(8)
                                    .color(pal.well_text_muted),
                            );
                        } else {
                            let row_offset = usize::from(self.sp_snap.now_playing.is_some());
                            for (i, tr) in self.sp_snap.queue_upcoming.iter().enumerate() {
                                let dur = tr
                                    .duration_secs
                                    .map(fmt_mmss)
                                    .unwrap_or_else(|| "--:--".to_string());
                                let target = self.build_track_context_from_track(
                                    tr,
                                    None,
                                    None,
                                    None,
                                    Some(i + row_offset),
                                );
                                let row_btn = button(
                                    row![
                                        text(format!("{}.", i + 1))
                                            .size(7)
                                            .color(pal.well_text_muted)
                                            .width(16),
                                        text(truncate_ascii(&tr.display_line(), 22))
                                            .size(8)
                                            .width(Length::Fill),
                                        text(dur).size(7).color(pal.well_text_muted),
                                    ]
                                    .spacing(2)
                                    .align_y(Alignment::Center),
                                )
                                .width(Length::Fill)
                                .padding([2, 4])
                                .style(row_style_themed(pal, false, i % 2 == 1))
                                .on_press(Message::SelectLiveQueueRow(i + row_offset));
                                col = col.push(
                                    mouse_area(row_btn)
                                        .on_right_press(Message::OpenTrackContextMenu(target)),
                                );
                            }
                        }
                        column![hdr, Self::slim_scrollable_themed(pal, col)]
                            .spacing(3)
                            .height(Length::Fill)
                            .into()
                    }
                    SpotifyPanelView::Devices => {
                        let hdr = row![
                            text("CONNECT DEVICES")
                                .size(8)
                                .color(pal.well_current)
                                .width(Length::Fill),
                            button(text("SYNC").size(7))
                                .padding([1, 4])
                                .style(keycap_style_themed(pal, false))
                                .on_press(Message::SpotifyRefreshDevices),
                        ]
                        .align_y(Alignment::Center);

                        let mut col = column![].spacing(2);
                        if self.sp_snap.devices.is_empty() {
                            col = col.push(
                                text("No active Connect devices found yet. Click SYNC or start Spotify on another device.")
                                    .size(8)
                                    .color(pal.well_text_muted),
                            );
                        } else {
                            for dev in &self.sp_snap.devices {
                                let active = dev.is_active
                                    || self.sp_snap.active_device_id.as_deref()
                                        == Some(dev.id.as_str());
                                col = col.push(
                                    button(
                                        row![
                                            text(truncate_ascii(&dev.name, 20))
                                                .size(9)
                                                .width(Length::Fill),
                                            text(&dev.device_type)
                                                .size(7)
                                                .color(if active {
                                                    pal.selected_text
                                                } else {
                                                    pal.well_text_muted
                                                }),
                                        ]
                                        .spacing(3)
                                        .align_y(Alignment::Center),
                                    )
                                    .width(Length::Fill)
                                    .padding([3, 5])
                                    .style(keycap_style_themed(pal, active))
                                    .on_press(Message::SpotifyTransferDevice(dev.id.clone())),
                                );
                            }
                        }
                        column![hdr, Self::slim_scrollable_themed(pal, col)]
                            .spacing(3)
                            .height(Length::Fill)
                            .into()
                    }
                    SpotifyPanelView::Engine => {
                        let (status_txt, status_col) = match &self.sp_snap.soloist_status {
                            SoloistStatus::Ready => (
                                format!(
                                    "READY ({} {}k)",
                                    self.sp_snap.codec, self.sp_snap.bitrate_kbps
                                ),
                                pal.accent_alt,
                            ),
                            SoloistStatus::NeedsPairing => {
                                ("PAIR 'ASTORIA' IN SPOTIFY APP".to_string(), pal.well_current)
                            }
                            SoloistStatus::Starting => {
                                ("STARTING ENGINE...".to_string(), pal.well_current)
                            }
                            SoloistStatus::Downloading => {
                                ("DOWNLOADING BINARY...".to_string(), pal.well_current)
                            }
                            SoloistStatus::BuildExpired => {
                                ("BUILD EXPIRED (CLICK DOWNLOAD)".to_string(), pal.peak_red)
                            }
                            SoloistStatus::Error(e) => {
                                (format!("ERR: {}", truncate_ascii(e, 34)), pal.peak_red)
                            }
                            SoloistStatus::Stopped => ("STOPPED".to_string(), pal.well_text_muted),
                            SoloistStatus::NotConfigured => {
                                ("NOT CONFIGURED".to_string(), pal.well_text_muted)
                            }
                        };

                        let bin_lbl = if self.sp_snap.soloist_binary_installed {
                            ("1. BINARY: INSTALLED", pal.accent_alt)
                        } else {
                            ("1. BINARY: MISSING", pal.well_text_muted)
                        };
                        let key_lbl = if self.sp_snap.soloist_has_api_key {
                            ("2. API KEY: SAVED", pal.accent_alt)
                        } else {
                            ("2. API KEY: REQUIRED", pal.well_text_muted)
                        };

                        let dl_busy =
                            self.sp_snap.soloist_status == SoloistStatus::Downloading;
                        let mut dl_btn = button(
                            text(if dl_busy { "GETTING..." } else { "DOWNLOAD" }).size(7),
                        )
                        .padding([2, 5])
                        .style(keycap_style_themed(
                            pal,
                            !self.sp_snap.soloist_binary_installed && !dl_busy,
                        ));
                        if self.sp_snap.soloist_supported_platform && !dl_busy {
                            dl_btn = dl_btn.on_press(Message::SpotifySoloistDownload);
                        }

                        let bin_row = row![
                            text(bin_lbl.0).size(8).color(bin_lbl.1).width(Length::Fill),
                            dl_btn,
                            button(text("BROWSE").size(7))
                                .padding([2, 4])
                                .style(keycap_style_themed(pal, false))
                                .on_press(Message::SpotifySoloistBrowseBinary),
                        ]
                        .spacing(2)
                        .align_y(Alignment::Center);

                        let mut key_hdr = row![
                            text(key_lbl.0).size(8).color(key_lbl.1).width(Length::Fill),
                            button(text("GET KEY").size(7))
                                .padding([2, 4])
                                .style(keycap_style_themed(pal, false))
                                .on_press(Message::SpotifySoloistOpenDocs),
                        ]
                        .spacing(2)
                        .align_y(Alignment::Center);
                        if self.sp_snap.soloist_has_api_key {
                            key_hdr = key_hdr.push(
                                button(text("CLR").size(7))
                                    .padding([2, 4])
                                    .style(keycap_style_themed(pal, false))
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
                                .style(search_input_style_themed(pal))
                                .width(Length::Fill),
                            button(text("SAVE").size(7))
                                .padding([2, 5])
                                .style(keycap_style_themed(
                                    pal,
                                    !self.sp_soloist_key_input.trim().is_empty(),
                                ))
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
                            .style(keycap_style_themed(
                                pal,
                                self.sp_snap.soloist_binary_installed
                                    && self.sp_snap.soloist_has_api_key
                                    && !is_running,
                            ))
                            .on_press(Message::SpotifySoloistStart),
                            button(text("STOP").size(7))
                                .width(Length::Fill)
                                .padding([2, 4])
                                .style(keycap_style_themed(pal, false))
                                .on_press(Message::SpotifySoloistStop),
                        ]
                        .spacing(3);

                        let hint_el: Element<'_, Message> = match &self.sp_snap.soloist_status {
                            SoloistStatus::NeedsPairing => text(
                                "Open Spotify app (desktop/phone) -> Devices -> select 'Astoria' once to pair.",
                            )
                            .size(8)
                            .color(pal.well_current)
                            .into(),
                            SoloistStatus::Ready => text(
                                "Official 24-bit/44.1 kHz Lossless FLAC active. Pick any track to play.",
                            )
                            .size(8)
                            .color(pal.accent_alt)
                            .into(),
                            _ if self.sp_snap.audio_key_blocked => text(
                                "Spotify blocked legacy playback on this account. Download Soloist + paste your personal API key.",
                            )
                            .size(8)
                            .color(pal.well_current)
                            .into(),
                            _ => text(
                                "Official headless Spotify engine (Lossless FLAC). Free key at developer.spotify.com.",
                            )
                            .size(8)
                            .color(pal.well_text_muted)
                            .into(),
                        };

                        let col = column![
                            text("OFFICIAL SPOTIFY SOLOIST (FLAC)")
                                .size(8)
                                .color(pal.well_current),
                            text(format!("STATUS: {status_txt}"))
                                .size(8)
                                .color(status_col),
                            bin_row,
                            key_hdr,
                            key_input_row,
                            ctrl_row,
                            hint_el,
                        ]
                        .spacing(4);

                        Self::slim_scrollable_themed(pal, col)
                    }
                };

                let mut panel_col = column![top, sub_tabs].spacing(3);
                if self.sp_view != SpotifyPanelView::Engine {
                    panel_col = panel_col.push(search_row);
                    if self.sp_snap.soloist_status == SoloistStatus::NeedsPairing {
                        panel_col = panel_col.push(
                            row![
                                text("PAIR 'ASTORIA' IN SPOTIFY APP")
                                    .size(7)
                                    .color(pal.accent)
                                    .width(Length::Fill),
                                button(text("ENG").size(7))
                                    .padding([1, 4])
                                    .style(keycap_style_themed(pal, true))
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
                                    .color(pal.peak_red)
                                    .width(Length::Fill),
                                button(text("UPDATE").size(7))
                                    .padding([1, 4])
                                    .style(keycap_style_themed(pal, true))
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
                                    .color(pal.accent)
                                    .width(Length::Fill),
                                button(text("SETUP").size(7))
                                    .padding([1, 4])
                                    .style(keycap_style_themed(pal, true))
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
                            .style(lcd_well_style_themed(pal)),
                    )
                    .height(Length::Fill)
                    .into()
            }
        }
    }

    fn view_youtube_panel(&self) -> Element<'_, Message> {
        let pal = self.active_palette();
        let auth_row: Element<'_, Message> = match &self.yt_snap.auth {
            YouTubeAuthState::SignedOut => row![
                text("YT ANONYMOUS")
                    .size(8)
                    .color(pal.chassis_text_muted)
                    .width(Length::Fill),
                button(text("GOOGLE SIGN IN").size(7))
                    .padding([1, 5])
                    .style(keycap_style_themed(pal, true))
                    .on_press(Message::YouTubeSignIn),
            ]
            .spacing(3)
            .align_y(Alignment::Center)
            .into(),
            YouTubeAuthState::FetchingDeviceCode | YouTubeAuthState::Connecting => row![
                text("GOOGLE AUTH...")
                    .size(8)
                    .color(pal.accent)
                    .width(Length::Fill),
                button(text("CANCEL").size(7))
                    .padding([1, 5])
                    .style(keycap_style_themed(pal, false))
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
                    .color(pal.accent)
                    .width(Length::Fill),
                button(text("X").size(7))
                    .padding([1, 4])
                    .style(keycap_style_themed(pal, false))
                    .on_press(Message::YouTubeCancelSignIn),
            ]
            .spacing(2)
            .align_y(Alignment::Center)
            .into(),
            YouTubeAuthState::Connected { account_name } => row![
                text(format!("YT: {}", truncate_ascii(account_name, 18)))
                    .size(8)
                    .color(pal.accent_alt)
                    .width(Length::Fill),
                button(text("OUT").size(7))
                    .padding([1, 5])
                    .style(keycap_style_themed(pal, false))
                    .on_press(Message::YouTubeSignOut),
            ]
            .spacing(3)
            .align_y(Alignment::Center)
            .into(),
            YouTubeAuthState::Error(err) => row![
                text(truncate_ascii(err, 28))
                    .size(7)
                    .color(pal.peak_red)
                    .width(Length::Fill),
                button(text("RETRY").size(7))
                    .padding([1, 5])
                    .style(keycap_style_themed(pal, true))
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
                .style(keycap_style_themed(
                    pal,
                    self.yt_view == YouTubePanelView::Mixes
                ))
                .on_press(Message::YouTubeSelectView(YouTubePanelView::Mixes)),
            button(text("YTM").size(8))
                .width(Length::Fill)
                .padding([2, 3])
                .style(keycap_style_themed(
                    pal,
                    self.yt_view == YouTubePanelView::Music
                ))
                .on_press(Message::YouTubeSelectView(YouTubePanelView::Music)),
            button(text("LIB").size(8))
                .width(Length::Fill)
                .padding([2, 3])
                .style(keycap_style_themed(
                    pal,
                    self.yt_view == YouTubePanelView::Library
                ))
                .on_press(Message::YouTubeSelectView(YouTubePanelView::Library)),
            button(text("TRACKS").size(8))
                .width(Length::Fill)
                .padding([2, 3])
                .style(keycap_style_themed(
                    pal,
                    self.yt_view == YouTubePanelView::Tracks
                ))
                .on_press(Message::YouTubeSelectView(YouTubePanelView::Tracks)),
        ]
        .spacing(2);

        let search_row = row![
            text_input("Search YT/YTM or paste URL...", &self.yt_query)
                .on_input(Message::YouTubeQueryInput)
                .on_submit(Message::YouTubeSearchOrUrlSubmit)
                .padding([3, 5])
                .size(9)
                .style(search_input_style_themed(pal))
                .width(Length::Fill),
            button(text("GO").size(8))
                .padding([3, 5])
                .style(keycap_style_themed(pal, false))
                .on_press(Message::YouTubeSearchOrUrlSubmit),
            button(text("URL").size(8))
                .padding([3, 5])
                .style(keycap_style_themed(pal, true))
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
                let hdr = row![
                    text(title)
                        .size(8)
                        .color(pal.well_current)
                        .width(Length::Fill),
                    button(text("SYNC").size(7))
                        .padding([1, 4])
                        .style(keycap_style_themed(pal, false))
                        .on_press(refresh_msg),
                ]
                .align_y(Alignment::Center);
                let mut col = column![].spacing(1);
                if self.yt_view == YouTubePanelView::Library {
                    col = col.push(
                        button(text("Liked Videos (LL)").size(9))
                            .width(Length::Fill)
                            .padding([2, 4])
                            .style(row_style_themed(pal, false, false))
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
                        .color(pal.well_text_muted),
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
                                        pal.accent_alt
                                    } else {
                                        pal.well_text_muted
                                    }),
                                ]
                                .spacing(3)
                                .align_y(Alignment::Center),
                            )
                            .width(Length::Fill)
                            .padding([2, 4])
                            .style(row_style_themed(pal, false, i % 2 == 1))
                            .on_press(Message::YouTubeOpenMix(i)),
                        );
                    }
                }
                column![hdr, Self::slim_scrollable_themed(pal, col)]
                    .spacing(3)
                    .height(Length::Fill)
                    .into()
            }
            YouTubePanelView::Tracks => {
                let mut hdr = row![
                    text(truncate_ascii(&self.yt_snap.active_tracks_label, 19))
                        .size(8)
                        .color(pal.well_current)
                        .width(Length::Fill),
                    button(text("MIX").size(7))
                        .padding([1, 4])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::YouTubeStartVideoMix),
                ]
                .spacing(2)
                .align_y(Alignment::Center);
                if self.yt_snap.active_mix_continuation.is_some() {
                    hdr = hdr.push(
                        button(text("+MORE").size(7))
                            .padding([1, 4])
                            .style(keycap_style_themed(pal, false))
                            .on_press(Message::YouTubeLoadMoreMix),
                    );
                }
                hdr = hdr.push(
                    button(text("PLAY").size(7))
                        .padding([1, 4])
                        .style(keycap_style_themed(pal, true))
                        .on_press(Message::YouTubeQueueAllActive),
                );

                let mut col = column![].spacing(1);
                if let Some(ref busy) = self.yt_snap.busy_message {
                    col = col.push(text(busy).size(8).color(pal.well_current));
                }
                if self.yt_snap.active_tracks.is_empty() {
                    col = col.push(
                        text("Pick a Mix, search, or paste any YouTube / YTM URL above.")
                            .size(8)
                            .color(pal.well_text_muted),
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
                                    text(dur).size(8).color(pal.well_text_muted),
                                ]
                                .spacing(3)
                                .align_y(Alignment::Center),
                            )
                            .width(Length::Fill)
                            .padding([2, 4])
                            .style(row_style_themed(pal, false, i % 2 == 1))
                            .on_press(Message::YouTubePlayTrackFromList(i)),
                        );
                    }
                }
                column![hdr, Self::slim_scrollable_themed(pal, col)]
                    .spacing(3)
                    .height(Length::Fill)
                    .into()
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
                .style(lcd_well_style_themed(pal)),
        ]
        .spacing(3)
        .height(Length::Fill)
        .into()
    }

    fn view_skins_panel(&self) -> Element<'_, Message> {
        let pal = self.active_palette();
        let top = row![
            button(text("LOCAL").size(8))
                .width(Length::Fill)
                .padding([2, 4])
                .style(keycap_style_themed(
                    pal,
                    self.skins_view == SkinsPanelView::Local
                ))
                .on_press(Message::SelectSkinsView(SkinsPanelView::Local)),
            button(text("MUSEUM").size(8))
                .width(Length::Fill)
                .padding([2, 4])
                .style(keycap_style_themed(
                    pal,
                    self.skins_view == SkinsPanelView::Museum
                ))
                .on_press(Message::SelectSkinsView(SkinsPanelView::Museum)),
            button(text("LOAD .WSZ").size(8))
                .padding([2, 5])
                .style(keycap_style_themed(pal, false))
                .on_press(Message::OpenWszSkinDialog),
        ]
        .spacing(2)
        .align_y(Alignment::Center);

        let body: Element<'_, Message> = match self.skins_view {
            SkinsPanelView::Local => {
                let mut col =
                    column![text("INSTALLED .WSZ SKINS").size(8).color(pal.well_current)]
                        .spacing(2);
                for (idx, item) in self.skins.iter().enumerate() {
                    let active = idx == self.active_skin_idx;
                    let tag = if item.path.is_none() { "built-in" } else { "wsz" };
                    col = col.push(
                        button(
                            row![
                                text(truncate_ascii(&item.skin.name, 26))
                                    .size(9)
                                    .width(Length::Fill),
                                text(tag).size(7).color(if active {
                                    pal.selected_text
                                } else {
                                    pal.well_text_muted
                                }),
                            ]
                            .spacing(3)
                            .align_y(Alignment::Center),
                        )
                        .width(Length::Fill)
                        .padding([3, 5])
                        .style(row_style_themed(pal, active, idx % 2 == 1))
                        .on_press(Message::SelectLoadedSkin(idx)),
                    );
                }
                Self::slim_scrollable_themed(pal, col)
            }
            SkinsPanelView::Museum => {
                let search = row![
                    text_input("Archive.org skins...", &self.museum_query)
                        .on_input(Message::MuseumQueryInput)
                        .on_submit(Message::MuseumSearchSubmit)
                        .padding([3, 5])
                        .size(9)
                        .style(search_input_style_themed(pal))
                        .width(Length::Fill),
                    button(text(if self.museum_loading { ".." } else { "GO" }).size(8))
                        .padding([3, 5])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::MuseumSearchSubmit),
                    button(text("TOP").size(8))
                        .padding([3, 5])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::MuseumLoadPopular),
                ]
                .spacing(2);

                let mut list = column![].spacing(2);
                if let Some(ref err) = self.museum_error {
                    list = list.push(text(err).size(8).color(pal.peak_red));
                }
                if self.museum_results.is_empty() {
                    list = list.push(
                        text(if self.museum_loading {
                            "Searching Archive.org winampskins..."
                        } else {
                            "Click TOP or search to install real community .wsz skins in 1 click."
                        })
                        .size(8)
                        .color(pal.well_text_muted),
                    );
                } else {
                    for (idx, item) in self.museum_results.iter().enumerate() {
                        let is_dl =
                            self.museum_downloading.as_deref() == Some(item.identifier.as_str());
                        let dl_btn = if is_dl {
                            button(text("..").size(8))
                                .padding([2, 5])
                                .style(keycap_style_themed(pal, true))
                        } else {
                            button(text("GET").size(8))
                                .padding([2, 5])
                                .style(keycap_style_themed(pal, false))
                                .on_press(Message::MuseumDownloadSkin(idx))
                        };
                        list = list.push(
                            row![
                                text(truncate_ascii(&item.title, 25))
                                    .size(9)
                                    .color(pal.well_text)
                                    .width(Length::Fill),
                                dl_btn,
                            ]
                            .spacing(3)
                            .align_y(Alignment::Center),
                        );
                    }
                }
                column![search, Self::slim_scrollable_themed(pal, list)]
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
                .style(lcd_well_style_themed(pal)),
        ]
        .spacing(3)
        .height(Length::Fill)
        .into()
    }

    /// Granular Options panel (Scaling % 50..300 in 1% increments, Texture Filtering Crisp/Smooth,
    /// Move & Resize mode, Audio Quality, Normalization, Autoplay, Module & Mode toggles).
    fn view_opts_panel(&self) -> Element<'_, Message> {
        let pal = self.active_palette();
        let base_sz = self.desired_window_size();
        let scaled_w = (base_sz.width * self.scale_factor()).round() as u32;
        let scaled_h = (base_sz.height * self.scale_factor()).round() as u32;

        let scale_header = row![
            text("SCALE").size(8).color(pal.well_current),
            space::horizontal(),
            text(format!("{}% ({scaled_w}x{scaled_h})", self.scale_percent))
                .size(8)
                .color(pal.accent_alt),
            button(text("100%").size(7))
                .padding([1, 4])
                .style(keycap_style_themed(pal, self.scale_percent == 100))
                .on_press(Message::SetScalePercent(100)),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let scale_slider = slider(
            MIN_SCALE_PERCENT..=MAX_SCALE_PERCENT,
            self.scale_percent,
            Message::DragScalePercent,
        )
        .step(1u16)
        .style(hw_slider_style_themed(pal))
        .width(Length::Fill);

        let pl_h_header = row![
            text("PLAYLIST HEIGHT").size(8).color(pal.well_current),
            space::horizontal(),
            text(format!(
                "{}px ({} rows)",
                self.pl_height,
                playlist_visible_rows_for(self.pl_height, true)
            ))
            .size(8)
            .color(pal.accent_alt),
            button(text("145px").size(7))
                .padding([1, 4])
                .style(keycap_style_themed(pal, self.pl_height == PL_HEIGHT))
                .on_press(Message::SetPlHeight(PL_HEIGHT)),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let pl_h_slider = slider(
            PL_MIN_HEIGHT..=PL_MAX_HEIGHT,
            self.pl_height,
            Message::DragPlHeight,
        )
        .step(1u32)
        .style(hw_slider_style_themed(pal))
        .width(Length::Fill);

        let fine_steps = row![
            button(text("-10").size(7).align_x(Alignment::Center).width(Length::Fill))
                .width(Length::Fill)
                .padding([2, 2])
                .style(keycap_style_themed(pal, false))
                .on_press(Message::AdjustScalePercent(-10)),
            button(text("-5").size(7).align_x(Alignment::Center).width(Length::Fill))
                .width(Length::Fill)
                .padding([2, 2])
                .style(keycap_style_themed(pal, false))
                .on_press(Message::AdjustScalePercent(-5)),
            button(text("-1").size(7).align_x(Alignment::Center).width(Length::Fill))
                .width(Length::Fill)
                .padding([2, 2])
                .style(keycap_style_themed(pal, false))
                .on_press(Message::AdjustScalePercent(-1)),
            button(text("+1").size(7).align_x(Alignment::Center).width(Length::Fill))
                .width(Length::Fill)
                .padding([2, 2])
                .style(keycap_style_themed(pal, false))
                .on_press(Message::AdjustScalePercent(1)),
            button(text("+5").size(7).align_x(Alignment::Center).width(Length::Fill))
                .width(Length::Fill)
                .padding([2, 2])
                .style(keycap_style_themed(pal, false))
                .on_press(Message::AdjustScalePercent(5)),
            button(text("+10").size(7).align_x(Alignment::Center).width(Length::Fill))
                .width(Length::Fill)
                .padding([2, 2])
                .style(keycap_style_themed(pal, false))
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
            .style(keycap_style_themed(pal, self.scale_percent == pct))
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
            .style(keycap_style_themed(pal, !self.smooth_filter))
            .on_press(Message::SetSmoothFilter(false)),
            button(
                text("SMOOTH (LINEAR)")
                    .size(8)
                    .align_x(Alignment::Center)
                    .width(Length::Fill)
            )
            .width(Length::Fill)
            .padding([3, 4])
            .style(keycap_style_themed(pal, self.smooth_filter))
            .on_press(Message::SetSmoothFilter(true)),
        ]
        .spacing(3);

        let resize_drag_row = row![
            button(
                text("GHOST")
                    .size(8)
                    .align_x(Alignment::Center)
                    .width(Length::Fill)
            )
            .width(Length::Fill)
            .padding([3, 4])
            .style(keycap_style_themed(
                pal,
                self.resize_drag_mode == ResizeDragMode::GhostOutline
            ))
            .on_press(Message::SetResizeDragMode(ResizeDragMode::GhostOutline)),
            button(
                text("FAST LIVE")
                    .size(8)
                    .align_x(Alignment::Center)
                    .width(Length::Fill)
            )
            .width(Length::Fill)
            .padding([3, 4])
            .style(keycap_style_themed(
                pal,
                self.resize_drag_mode == ResizeDragMode::LiveFastPreview
            ))
            .on_press(Message::SetResizeDragMode(ResizeDragMode::LiveFastPreview)),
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
                .style(keycap_style_themed(pal, self.quality == tier))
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
            .padding([2, 2])
            .style(keycap_style_themed(pal, self.normalize))
            .on_press(Message::ToggleNormalize),
            button(
                text(if self.autoplay { "AUTO: ON" } else { "AUTO: OFF" })
                    .size(7)
                    .align_x(Alignment::Center)
                    .width(Length::Fill)
            )
            .width(Length::Fill)
            .padding([2, 2])
            .style(keycap_style_themed(pal, self.autoplay))
            .on_press(Message::ToggleAutoplay),
            button(
                text(if self.mono { "MONO" } else { "STEREO" })
                    .size(7)
                    .align_x(Alignment::Center)
                    .width(Length::Fill)
            )
            .width(Length::Fill)
            .padding([2, 2])
            .style(keycap_mint_style_themed(pal, self.mono))
            .on_press(Message::ToggleMono),
            button(
                text(if self.time_remaining {
                    "REM"
                } else {
                    "ELAP"
                })
                .size(7)
                .align_x(Alignment::Center)
                .width(Length::Fill)
            )
            .width(Length::Fill)
            .padding([2, 2])
            .style(keycap_style_themed(pal, self.time_remaining))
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
            .style(keycap_style_themed(pal, self.ui_mode == UiMode::Classic))
            .on_press(Message::SetMode(UiMode::Classic)),
            button(
                text("MODERNIZED")
                    .size(8)
                    .align_x(Alignment::Center)
                    .width(Length::Fill)
            )
            .width(Length::Fill)
            .padding([3, 4])
            .style(keycap_style_themed(pal, self.ui_mode == UiMode::Modernized))
            .on_press(Message::SetMode(UiMode::Modernized)),
        ]
        .spacing(3);

        Self::slim_scrollable_themed(
            pal,
            column![
                container(
                    column![scale_header, scale_slider, fine_steps, presets_row1, presets_row2]
                        .spacing(3)
                )
                .padding(4)
                .width(Length::Fill)
                .style(lcd_well_style_themed(pal)),
                container(column![pl_h_header, pl_h_slider].spacing(3))
                    .padding(4)
                    .width(Length::Fill)
                    .style(lcd_well_style_themed(pal)),
                container(
                    column![
                        text("TEXTURE FILTERING (SCALING)")
                            .size(8)
                            .color(pal.well_current),
                        filter_row,
                    ]
                    .spacing(3)
                )
                .padding(4)
                .width(Length::Fill)
                .style(lcd_well_style_themed(pal)),
                container(
                    column![
                        text("MOVE & RESIZE").size(8).color(pal.well_current),
                        resize_drag_row,
                    ]
                    .spacing(3)
                )
                .padding(4)
                .width(Length::Fill)
                .style(lcd_well_style_themed(pal)),
                container(
                    column![
                        text("AUDIO QUALITY & PLAYBACK")
                            .size(8)
                            .color(pal.well_current),
                        quality_row,
                        audio_flags,
                    ]
                    .spacing(3)
                )
                .padding(4)
                .width(Length::Fill)
                .style(lcd_well_style_themed(pal)),
                container(
                    column![
                        row![
                            text("PLAYER MODE")
                                .size(8)
                                .color(pal.well_current)
                                .width(Length::Fill),
                            Self::with_tooltip_themed(
                                pal,
                                button(text("RELOAD GUI").size(7))
                                    .padding([1, 5])
                                    .style(keycap_style_themed(pal, false))
                                    .on_press(Message::HotSwapReload),
                                "Reload Astoria GUI without stopping Spotify Soloist audio (Ctrl+Shift+R)",
                            ),
                        ]
                        .spacing(3)
                        .align_y(Alignment::Center),
                        mode_row,
                    ]
                    .spacing(3)
                )
                .padding(4)
                .width(Length::Fill)
                .style(lcd_well_style_themed(pal)),
            ]
            .spacing(4),
        )
    }

    // ---------- Authentic Classic Winamp `.wsz` Mode ----------

    fn view_classic(&self) -> Element<'_, Message> {
        let logical_h = self.active_skin().logical_height(&self.classic_state_cache);
        let disp_w = WINAMP_WIDTH as f32;
        let disp_h = logical_h as f32;
        let filter = self.effective_classic_filter();
        let pal = UiPalette::from_wsz(self.classic_palette);

        // Layer 0: Cached native 1x Winamp Classic skin image (without marquee) scaled by
        // iced `scale_factor` using the user-selected Crisp (Nearest) or Smooth (Linear) filter.
        let skin_layer: Element<'_, Message> = iced::widget::image(self.classic_frame.clone())
            .width(disp_w)
            .height(disp_h)
            .filter_method(filter)
            .into();

        // Layer 1 (when not shaded): Fast 154x6 marquee strip layered at exact (111, 27).
        let marquee_layer: Option<Element<'_, Message>> = if !self.shade_mode {
            Some(
                container(
                    iced::widget::image(self.classic_marquee_frame.clone())
                        .width(MARQUEE_WIDTH as f32)
                        .height(MARQUEE_HEIGHT as f32)
                        .filter_method(filter),
                )
                .padding(iced::Padding {
                    top: MARQUEE_Y as f32,
                    left: MARQUEE_X as f32,
                    right: 0.0,
                    bottom: 0.0,
                })
                .width(disp_w)
                .height(disp_h)
                .into(),
            )
        } else {
            None
        };

        // Layer 2 (when not shaded): Isolated 76x16 live VISCOLOR.TXT visualizer canvas at (24, 43)
        // so 30fps playback only damages 76x16 pixels (~85x less pixel redraw than full-window).
        let vis_layer: Option<Element<'_, Message>> = if !self.shade_mode {
            let (bars, peaks, osc) = self.current_vis();
            Some(
                container(
                    canvas(ClassicVisCanvas {
                        vis_colors: self.active_skin().vis_colors.colors,
                        mode: self.vis_mode,
                        bars,
                        peaks,
                        osc,
                    })
                    .width(76.0)
                    .height(16.0),
                )
                .padding(iced::Padding {
                    top: 43.0,
                    left: 24.0,
                    right: 0.0,
                    bottom: 0.0,
                })
                .width(disp_w)
                .height(disp_h)
                .into(),
            )
        } else {
            None
        };

        // Layer 3: Interactive hit/drag/wheel & hover target reporting canvas (always empty geometry).
        let viewport_overlay: Element<'_, Message> = canvas(ClassicViewport {
            skin: Arc::clone(self.active_skin()),
            palette: self.classic_palette,
            state: self.classic_state_cache.clone(),
            scale_percent: self.scale_percent,
            window_raw_id: self.window_raw_id,
            resize_drag_mode: self.resize_drag_mode,
            is_window_moving: self.active_window_move.is_some(),
        })
        .width(disp_w)
        .height(disp_h)
        .into();

        if self.classic_overlay == ClassicOverlay::None {
            let tooltip_layer: Option<Element<'_, Message>> = if self.classic_tooltip_visible
                && self.track_context_menu.is_none()
                && self.active_window_move.is_none()
                && !self.is_resize_dragging
            {
                self.classic_hover_hit.and_then(|(hit, [rx, ry, rw, rh])| {
                    let label = classic_tooltip_label(hit, &self.classic_state_cache)?;
                    let placement = compute_classic_tooltip_placement(
                        rx,
                        ry,
                        rw,
                        rh,
                        disp_w,
                        disp_h,
                        self.shade_mode,
                    );
                    let pill = container(
                        text(label)
                            .size(if placement.compact_shade { 8.0 } else { 8.5 })
                            .color(pal.well_current)
                            .wrapping(iced::widget::text::Wrapping::None),
                    )
                    .padding(if placement.compact_shade {
                        [1, 5]
                    } else {
                        [2, 6]
                    })
                    .style(classic_tooltip_style(pal));

                    let positioned: Element<'_, Message> = match placement.align {
                        ClassicTooltipAlign::Start { left, right } => container(pill)
                            .width(disp_w)
                            .height(disp_h)
                            .padding(iced::Padding {
                                top: placement.top,
                                right,
                                bottom: 0.0,
                                left,
                            })
                            .align_x(Alignment::Start)
                            .align_y(Alignment::Start)
                            .into(),
                        ClassicTooltipAlign::End { left, right } => container(pill)
                            .width(disp_w)
                            .height(disp_h)
                            .padding(iced::Padding {
                                top: placement.top,
                                right,
                                bottom: 0.0,
                                left,
                            })
                            .align_x(Alignment::End)
                            .align_y(Alignment::Start)
                            .into(),
                        ClassicTooltipAlign::CenterBox { left, width } => container(
                            container(pill).width(width).align_x(Alignment::Center),
                        )
                        .width(disp_w)
                        .height(disp_h)
                        .padding(iced::Padding {
                            top: placement.top,
                            right: 0.0,
                            bottom: 0.0,
                            left,
                        })
                        .align_x(Alignment::Start)
                        .align_y(Alignment::Start)
                        .into(),
                    };
                    Some(positioned)
                })
            } else {
                None
            };

            let mut layers = stack![skin_layer];
            if let Some(ml) = marquee_layer {
                layers = layers.push(ml);
            }
            if let Some(vl) = vis_layer {
                layers = layers.push(vl);
            }
            layers = layers.push(viewport_overlay);
            if let Some(tl) = tooltip_layer {
                layers = layers.push(tl);
            }
            return layers.width(disp_w).height(disp_h).into();
        }

        // Authentic 1x pixel-art Classic dialog card (uses skin's own TITLEBAR.BMP [X] to close!)
        let nav_bar = row![
            button(text("MENU").size(7).align_x(Alignment::Center).width(Length::Fill))
                .width(Length::Fill)
                .padding([2, 3])
                .style(keycap_style_themed(
                    pal,
                    self.classic_overlay == ClassicOverlay::Menu
                ))
                .on_press(Message::SetClassicOverlay(ClassicOverlay::Menu)),
            button(text("SP").size(7).align_x(Alignment::Center).width(Length::Fill))
                .width(Length::Fill)
                .padding([2, 3])
                .style(keycap_style_themed(
                    pal,
                    self.classic_overlay == ClassicOverlay::Spotify
                ))
                .on_press(Message::SetClassicOverlay(ClassicOverlay::Spotify)),
            button(text("YT").size(7).align_x(Alignment::Center).width(Length::Fill))
                .width(Length::Fill)
                .padding([2, 3])
                .style(keycap_style_themed(
                    pal,
                    self.classic_overlay == ClassicOverlay::YouTube
                ))
                .on_press(Message::SetClassicOverlay(ClassicOverlay::YouTube)),
            button(text("SKIN").size(7).align_x(Alignment::Center).width(Length::Fill))
                .width(Length::Fill)
                .padding([2, 3])
                .style(keycap_style_themed(
                    pal,
                    self.classic_overlay == ClassicOverlay::Skins
                ))
                .on_press(Message::SetClassicOverlay(ClassicOverlay::Skins)),
            button(text("OPTS").size(7).align_x(Alignment::Center).width(Length::Fill))
                .width(Length::Fill)
                .padding([2, 3])
                .style(keycap_style_themed(
                    pal,
                    self.classic_overlay == ClassicOverlay::Opts
                ))
                .on_press(Message::SetClassicOverlay(ClassicOverlay::Opts)),
        ]
        .spacing(2)
        .align_y(Alignment::Center);

        let sp_menu_lbl = if matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. }) {
            "Spotify Library"
        } else {
            "Sign in to Spotify"
        };

        let cur_sp_track = self.current_spotify_track_uri().is_some();
        let cur_liked = self.current_is_liked();

        let card_body: Element<'_, Message> = match self.classic_overlay {
            ClassicOverlay::Menu => column![
                row![
                    button(text(sp_menu_lbl).size(8))
                        .width(Length::Fill)
                        .padding([4, 5])
                        .style(keycap_style_themed(pal, true))
                        .on_press(Message::QuickStartSpotify),
                    button(text("YouTube / Mixes").size(8))
                        .width(Length::Fill)
                        .padding([4, 5])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::SetClassicOverlay(ClassicOverlay::YouTube)),
                ]
                .spacing(3),
                row![
                    button(text("Add Local Music").size(8))
                        .width(Length::Fill)
                        .padding([4, 5])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::OpenAudioFiles),
                    button(text("Browse / Load Skins").size(8))
                        .width(Length::Fill)
                        .padding([4, 5])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::SetClassicOverlay(ClassicOverlay::Skins)),
                ]
                .spacing(3),
                row![
                    button(text(format!("Opts / Scale ({}%)", self.scale_percent)).size(8))
                        .width(Length::Fill)
                        .padding([4, 5])
                        .style(keycap_style_themed(pal, false))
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
                    .style(keycap_style_themed(pal, self.smooth_filter))
                    .on_press(Message::ToggleSmoothFilter),
                ]
                .spacing(3),
                row![
                    button(text(format!("Quality: {}", self.quality.short_label())).size(8))
                        .width(Length::Fill)
                        .padding([4, 5])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::CycleQuality),
                    button(text("Modernized Mode").size(8))
                        .width(Length::Fill)
                        .padding([4, 5])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::SetMode(UiMode::Modernized)),
                ]
                .spacing(3),
            ]
            .spacing(3)
            .into(),
            ClassicOverlay::PlAdd => {
                let like_btn_lbl = if cur_liked {
                    "Remove Liked Song (<3)"
                } else {
                    "Save to Liked Songs (+)"
                };
                let mut like_btn = button(text(like_btn_lbl).size(8))
                    .width(Length::Fill)
                    .padding([4, 6])
                    .style(keycap_mint_style_themed(pal, cur_liked));
                if cur_sp_track {
                    like_btn = like_btn.on_press(Message::SpotifyToggleLikeCurrent);
                }
                let mut add_pl_btn = button(text("Add Current Track to Playlist...").size(8))
                    .width(Length::Fill)
                    .padding([4, 6])
                    .style(keycap_style_themed(pal, false));
                if cur_sp_track {
                    add_pl_btn = add_pl_btn.on_press(Message::SpotifyOpenAddCurrentToPlaylist);
                }
                column![
                    button(text("Browse Spotify Library / Search").size(8))
                        .width(Length::Fill)
                        .padding([4, 6])
                        .style(keycap_style_themed(pal, true))
                        .on_press(Message::QuickStartSpotify),
                    like_btn,
                    add_pl_btn,
                    button(text("Add Local Audio Files...").size(8))
                        .width(Length::Fill)
                        .padding([4, 6])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::OpenAudioFiles),
                    button(text("Add Local Folder...").size(8))
                        .width(Length::Fill)
                        .padding([4, 6])
                        .style(keycap_style_themed(pal, false))
                        .on_press(Message::OpenAudioFolder),
                ]
                .spacing(3)
                .into()
            }
            ClassicOverlay::PlRem => {
                let mut col = column![].spacing(3);
                if cur_liked {
                    col = col.push(
                        button(text("Unlike Current Track").size(8))
                            .width(Length::Fill)
                            .padding([4, 6])
                            .style(keycap_style_themed(pal, true))
                            .on_press(Message::SpotifyUnlikeCurrent),
                    );
                }
                if self.editable_active_playlist_id().is_some() && cur_sp_track {
                    col = col.push(
                        button(text("Remove from Active Playlist").size(8))
                            .width(Length::Fill)
                            .padding([4, 6])
                            .style(keycap_style_themed(pal, false))
                            .on_press(Message::SpotifyRemoveCurrentFromActivePlaylist),
                    );
                }
                col = col
                    .push(
                        button(text("Skip to Next Track").size(8))
                            .width(Length::Fill)
                            .padding([4, 6])
                            .style(keycap_style_themed(pal, false))
                            .on_press(Message::NextTrack),
                    )
                    .push(
                        button(text("Clear Local Queue").size(8))
                            .width(Length::Fill)
                            .padding([4, 6])
                            .style(keycap_style_themed(pal, false))
                            .on_press(Message::ClearQueue),
                    );
                col.into()
            }
            ClassicOverlay::PlSel => column![
                button(text("Show Live Spotify Queue").size(8))
                    .width(Length::Fill)
                    .padding([4, 6])
                    .style(keycap_mint_style_themed(
                        pal,
                        self.classic_pl_tab == ClassicPlTab::Queue
                            && !self.classic_pl_drilled
                            && self.playlist_display_mode == PlaylistDisplayMode::LiveQueue,
                    ))
                    .on_press(Message::SetPlaylistDisplayMode(
                        PlaylistDisplayMode::LiveQueue
                    )),
                button(text("Show Current Track List").size(8))
                    .width(Length::Fill)
                    .padding([4, 6])
                    .style(keycap_style_themed(
                        pal,
                        self.classic_pl_tab == ClassicPlTab::Queue
                            && !self.classic_pl_drilled
                            && self.playlist_display_mode == PlaylistDisplayMode::TrackList,
                    ))
                    .on_press(Message::SetPlaylistDisplayMode(
                        PlaylistDisplayMode::TrackList
                    )),
                button(text("Playlists Tab (PL)").size(8))
                    .width(Length::Fill)
                    .padding([4, 6])
                    .style(keycap_style_themed(
                        pal,
                        self.classic_pl_tab == ClassicPlTab::Playlists && !self.classic_pl_drilled,
                    ))
                    .on_press(Message::ClassicSelectPlTab(ClassicPlTab::Playlists)),
                button(text("Liked Songs Tab (LIKE)").size(8))
                    .width(Length::Fill)
                    .padding([4, 6])
                    .style(keycap_style_themed(
                        pal,
                        self.classic_pl_tab == ClassicPlTab::Liked && !self.classic_pl_drilled,
                    ))
                    .on_press(Message::ClassicSelectPlTab(ClassicPlTab::Liked)),
                button(text("Recently Played Tab (REC)").size(8))
                    .width(Length::Fill)
                    .padding([4, 6])
                    .style(keycap_style_themed(
                        pal,
                        self.classic_pl_tab == ClassicPlTab::Recent && !self.classic_pl_drilled,
                    ))
                    .on_press(Message::ClassicSelectPlTab(ClassicPlTab::Recent)),
                button(text("Jump to Playing Track").size(8))
                    .width(Length::Fill)
                    .padding([4, 6])
                    .style(keycap_style_themed(pal, false))
                    .on_press(Message::JumpToPlayingTrack),
            ]
            .spacing(3)
            .into(),
            ClassicOverlay::PlMisc => column![
                button(
                    text(if self.sp_snap.is_dj_active {
                        "Spotify AI DJ (Active - Restart)"
                    } else {
                        "Start Spotify AI DJ"
                    })
                    .size(8)
                )
                .width(Length::Fill)
                .padding([4, 6])
                .style(keycap_mint_style_themed(pal, self.sp_snap.is_dj_active))
                .on_press(Message::SpotifyStartDj),
                button(text("Start Spotify Track Radio").size(8))
                    .width(Length::Fill)
                    .padding([4, 6])
                    .style(keycap_style_themed(pal, true))
                    .on_press(Message::SpotifyStartRadio),
                button(text("Spotify Connect Devices").size(8))
                    .width(Length::Fill)
                    .padding([4, 6])
                    .style(keycap_style_themed(pal, false))
                    .on_press(Message::SpotifySelectView(SpotifyPanelView::Devices)),
                button(text("Soloist Lossless Engine (ENG)").size(8))
                    .width(Length::Fill)
                    .padding([4, 6])
                    .style(keycap_style_themed(pal, false))
                    .on_press(Message::SpotifySelectView(SpotifyPanelView::Engine)),
                button(text("Track Info / Details").size(8))
                    .width(Length::Fill)
                    .padding([4, 6])
                    .style(keycap_style_themed(pal, false))
                    .on_press(Message::SetClassicOverlay(ClassicOverlay::TrackInfo)),
            ]
            .spacing(3)
            .into(),
            ClassicOverlay::AddToPlaylist => self.view_add_to_playlist_picker(),
            ClassicOverlay::TrackInfo => container(self.view_track_info_panel())
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(4)
                .style(lcd_well_style_themed(pal))
                .into(),
            ClassicOverlay::Spotify => self.view_spotify_panel(),
            ClassicOverlay::YouTube => self.view_youtube_panel(),
            ClassicOverlay::Skins => self.view_skins_panel(),
            ClassicOverlay::Opts => self.view_opts_panel(),
            ClassicOverlay::None => space::horizontal().into(),
        };

        let (dialog_title, card_h): (&str, u32) = match self.classic_overlay {
            ClassicOverlay::Menu => ("ASTORIA MENU", 150),
            ClassicOverlay::PlAdd => ("PLAYLIST ADD", 174),
            ClassicOverlay::PlRem => ("PLAYLIST REMOVE", 150),
            ClassicOverlay::PlSel => ("PLAYLIST VIEW", 198),
            ClassicOverlay::PlMisc => ("PLAYLIST MISC", 174),
            ClassicOverlay::TrackInfo => ("TRACK INFO", 224),
            ClassicOverlay::AddToPlaylist => ("ADD TO PLAYLIST", 224),
            ClassicOverlay::Spotify => ("SPOTIFY", 264),
            ClassicOverlay::YouTube => ("YOUTUBE", 264),
            ClassicOverlay::Skins => ("WINAMP SKINS", 264),
            ClassicOverlay::Opts => ("ASTORIA OPTIONS", 264),
            ClassicOverlay::None => ("ASTORIA", 150),
        };

        let framed_card = self.wrap_classic_dialog(
            264,
            card_h,
            dialog_title,
            Message::CloseClassicOverlay,
            column![nav_bar, card_body]
                .spacing(4)
                .height(Length::Fill)
                .into(),
        );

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

        let mut layers = stack![skin_layer];
        if let Some(ml) = marquee_layer {
            layers = layers.push(ml);
        }
        if let Some(vl) = vis_layer {
            layers = layers.push(vl);
        }
        layers
            .push(viewport_overlay)
            .push(backdrop)
            .push(centered_card)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ClassicTooltipAlign {
    Start { left: f32, right: f32 },
    CenterBox { left: f32, width: f32 },
    End { left: f32, right: f32 },
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ClassicTooltipPlacement {
    top: f32,
    align: ClassicTooltipAlign,
    compact_shade: bool,
}

fn compute_classic_tooltip_placement(
    rx: f32,
    ry: f32,
    rw: f32,
    rh: f32,
    disp_w: f32,
    disp_h: f32,
    shade_mode: bool,
) -> ClassicTooltipPlacement {
    let cx = rx + rw * 0.5;
    if shade_mode || disp_h < 24.0 {
        let align = if cx < disp_w * 0.5 {
            ClassicTooltipAlign::End {
                left: 18.0,
                right: 4.0,
            }
        } else {
            ClassicTooltipAlign::Start {
                left: 18.0,
                right: 4.0,
            }
        };
        return ClassicTooltipPlacement {
            top: 0.0,
            align,
            compact_shade: true,
        };
    }

    let top = if ry < 22.0 {
        (ry + rh + 4.0).min((disp_h - 18.0).max(2.0)).round()
    } else {
        (ry - 18.0).max(2.0).round()
    };

    let align = if cx < 72.0 {
        ClassicTooltipAlign::Start {
            left: rx.clamp(3.0, (disp_w - 155.0).max(3.0)).round(),
            right: 3.0,
        }
    } else if cx > disp_w - 72.0 {
        ClassicTooltipAlign::End {
            left: 3.0,
            right: (disp_w - (rx + rw))
                .clamp(3.0, (disp_w - 155.0).max(3.0))
                .round(),
        }
    } else {
        let half = (cx - 3.0).min((disp_w - 3.0) - cx).max(1.0);
        let left = (cx - half).round().max(3.0);
        let width = (half * 2.0).round().min((disp_w - 3.0 - left).max(1.0));
        ClassicTooltipAlign::CenterBox { left, width }
    };

    ClassicTooltipPlacement {
        top,
        align,
        compact_shade: false,
    }
}

fn classic_event_filter(
    event: Event,
    status: iced::event::Status,
    _id: window::Id,
) -> Option<Message> {
    match &event {
        Event::Window(
            window::Event::CloseRequested
            | window::Event::Focused
            | window::Event::Unfocused
            | window::Event::FileDropped(_),
        )
        | Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
            Some(Message::AppEvent(event, status))
        }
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
    }
}

fn modern_event_filter(
    event: Event,
    status: iced::event::Status,
    id: window::Id,
) -> Option<Message> {
    match &event {
        Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::CursorLeft) => {
            Some(Message::AppEvent(event, status))
        }
        Event::Mouse(mouse::Event::WheelScrolled { .. }) => {
            if status == iced::event::Status::Ignored {
                Some(Message::AppEvent(event, status))
            } else {
                None
            }
        }
        _ => classic_event_filter(event, status, id),
    }
}

fn window_move_cursor_filter(
    event: Event,
    status: iced::event::Status,
    _id: window::Id,
) -> Option<Message> {
    match &event {
        Event::Mouse(mouse::Event::CursorMoved { .. }) => Some(Message::AppEvent(event, status)),
        _ => None,
    }
}

fn resolve_hotswap_exe_path_from(current_exe: &std::path::Path) -> PathBuf {
    if let Some(dir) = current_exe.parent() {
        let is_exe = current_exe
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
        let preferred = if cfg!(target_os = "windows") || is_exe {
            dir.join("astoria.exe")
        } else {
            dir.join("astoria")
        };
        if preferred.is_file() {
            return preferred;
        }
    }
    current_exe.to_path_buf()
}

fn resolve_hotswap_exe_path() -> Option<PathBuf> {
    let current = std::env::current_exe().ok()?;
    Some(resolve_hotswap_exe_path_from(&current))
}

fn spotify_track_web_url(uri: &str) -> Option<String> {
    let trimmed = uri.trim();
    let id = trimmed.strip_prefix("spotify:track:")?;
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    Some(format!("https://open.spotify.com/track/{id}"))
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
    let pl_h = saved.pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT);
    let mode = if cli.skin_path.is_some() {
        cli.force_mode.unwrap_or(UiMode::Classic)
    } else {
        cli.force_mode.unwrap_or(saved.ui_mode)
    };
    match mode {
        UiMode::Modernized => {
            let mut h = MODERN_MAIN_H + MODERN_TABS_H + MODERN_GRIP_H;
            if saved.classic_show_eq {
                h += MODERN_EQ_H;
            }
            if saved.classic_show_pl {
                h += pl_h as f32;
            }
            Size::new(MODERN_WIDTH, h)
        }
        UiMode::Classic => {
            let mut lh = MAIN_HEIGHT;
            if saved.classic_show_eq {
                lh += EQ_HEIGHT;
            }
            if saved.classic_show_pl {
                lh += pl_h;
            }
            Size::new(WINAMP_WIDTH as f32, lh as f32)
        }
    }
}

fn main() -> iced::Result {
    settings::migrate_legacy_data_dirs();
    let cli = parse_cli_args();
    let start_size = initial_window_size(&cli);
    if let Some(ms) = cli.exit_after_ms {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            win_taskbar::detach();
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

    iced::application(AstoriaApp::boot, AstoriaApp::update, AstoriaApp::view)
        .title(AstoriaApp::title)
        .theme(Theme::Dark)
        .style(AstoriaApp::app_style)
        .scale_factor(AstoriaApp::scale_factor)
        .transparent(true)
        .decorations(false)
        .resizable(false)
        .exit_on_close_request(false)
        .window_size(start_size)
        .subscription(AstoriaApp::subscription)
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "{prefix}_{}_{}",
                std::process::id(),
                n
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn resolve_hotswap_exe_prefers_sibling_astoria_exe_when_present() {
        let tmp = TempDirGuard::new("astoria_hotswap_test");
        let prev_exe = tmp.0.join("astoria.prev.exe");
        let fresh_exe = tmp.0.join("astoria.exe");
        fs::write(&prev_exe, b"old").expect("write prev");

        // Without sibling astoria.exe, falls back to current executable path
        assert_eq!(resolve_hotswap_exe_path_from(&prev_exe), prev_exe);

        // With sibling astoria.exe present, prefers astoria.exe for live hot-swap
        fs::write(&fresh_exe, b"new").expect("write fresh");
        assert_eq!(resolve_hotswap_exe_path_from(&prev_exe), fresh_exe);
    }

    #[test]
    fn spotify_track_web_url_converts_valid_track_uris_only() {
        assert_eq!(
            spotify_track_web_url("spotify:track:4cOdK2wGLETKBW3PvgPWqT").as_deref(),
            Some("https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT")
        );
        assert_eq!(spotify_track_web_url("spotify:playlist:123"), None);
        assert_eq!(spotify_track_web_url("spotify:track:"), None);
        assert_eq!(spotify_track_web_url("spotify:track:bad/id"), None);
    }

    #[test]
    fn classic_tooltip_placement_anchors_inside_bounds_and_flips_top_row() {
        let skin = WszSkin::default_clean_room();
        let st = ClassicRenderState {
            show_eq: true,
            show_pl: true,
            pl_height: PL_HEIGHT,
            pl_nav_enabled: true,
            ..ClassicRenderState::default()
        };
        let disp_w = WINAMP_WIDTH as f32;
        let disp_h = skin.logical_height(&st) as f32;

        // Top-bar control (ry < 22) must flip below the titlebar
        let (rx, ry, rw, rh) = skin.hit_rect(&st, ClassicHit::CloseWindow).expect("close rect");
        let close_p = compute_classic_tooltip_placement(rx, ry, rw, rh, disp_w, disp_h, false);
        assert!(close_p.top >= ry + rh, "top-bar tooltip must flip below button");
        assert!(matches!(close_p.align, ClassicTooltipAlign::End { .. }));

        // Center transport control must sit statically above button in a symmetric CenterBox
        let (rx, ry, rw, rh) = skin.hit_rect(&st, ClassicHit::Eject).expect("eject rect");
        let eject_p = compute_classic_tooltip_placement(rx, ry, rw, rh, disp_w, disp_h, false);
        assert!(eject_p.top < ry, "transport tooltip must sit above button");
        match eject_p.align {
            ClassicTooltipAlign::CenterBox { left, width } => {
                assert!(left >= 3.0 && left + width <= disp_w - 3.0);
                assert!(width >= 138.0);
            }
            other => panic!("expected CenterBox for Eject, got {other:?}"),
        }

        // Left-edge button must anchor left without clipping
        let (rx, ry, rw, rh) = skin.hit_rect(&st, ClassicHit::Prev).expect("prev rect");
        let prev_p = compute_classic_tooltip_placement(rx, ry, rw, rh, disp_w, disp_h, false);
        assert!(prev_p.top < ry);
        assert!(matches!(prev_p.align, ClassicTooltipAlign::Start { left, .. } if left >= 3.0));

        // Duplicate control (PL mini-transport Play) must anchor directly above PL bottom bar
        let pl_mini_y = (MAIN_HEIGHT + EQ_HEIGHT + PL_HEIGHT - 16) as f32;
        let (mini_hit, (mx, my, mw, mh)) = skin
            .hit_test_with_rect(&st, 146.0, pl_mini_y)
            .expect("PL mini Play rect");
        assert_eq!(mini_hit, ClassicHit::Play);
        assert!(my > (MAIN_HEIGHT + EQ_HEIGHT) as f32);
        let mini_p = compute_classic_tooltip_placement(mx, my, mw, mh, disp_w, disp_h, false);
        assert!(
            mini_p.top > (MAIN_HEIGHT + EQ_HEIGHT) as f32 && mini_p.top < my,
            "PL mini Play tooltip must anchor directly above PL bottom bar, not Main window"
        );

        // Shade mode must use compact opposite-side placement within 14px bar
        let shade_st = ClassicRenderState {
            shade_mode: true,
            ..ClassicRenderState::default()
        };
        let (rx, ry, rw, rh) = skin
            .hit_rect(&shade_st, ClassicHit::Play)
            .expect("shade play rect");
        let shade_p = compute_classic_tooltip_placement(rx, ry, rw, rh, disp_w, 14.0, true);
        assert!(shade_p.compact_shade);
        assert_eq!(shade_p.top, 0.0);
    }
}
