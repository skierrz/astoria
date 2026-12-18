//! Backend-agnostic native application controller seam (`NativeAppController`).
//!
//! Connects real backends (audio engine, streaming service managers, skin library,
//! taskbar thumbnail buttons, persisted settings) onto Astoria's zero-framework 3-window
//! Winamp docking engine + 4th owned Popup dialog window with zero Win32 boilerplate.

#![forbid(unsafe_code)]

use std::path::PathBuf;

use astoria_wsz::{
    playlist_visible_rows_for, snap_pl_height, snap_pl_width, ClassicHit, ClassicPlTab,
    ClassicPlayState, ClassicRenderState, ClassicRepeatMode, ClassicShuffleMode, ClassicTrackRow,
    ClassicVisMode, SkinUiPalette, WinampWindowKind, WszSkin, EQ_HEIGHT, LYRICS_MAX_HEIGHT,
    LYRICS_MIN_HEIGHT, MAIN_HEIGHT, MARQUEE_HEIGHT, MARQUEE_WIDTH, MARQUEE_X, MARQUEE_Y,
    PL_MAX_HEIGHT, PL_MAX_WIDTH, PL_MIN_HEIGHT, PL_MIN_WIDTH, PL_TILE_H, SHADE_HEIGHT, VIS_HEIGHT,
    VIS_WIDTH, VIS_X, VIS_Y, WINAMP_WIDTH,
};

use crate::bitmap_ui::{
    draw_modern_eq_window, draw_modern_main_window, draw_modern_playlist_window,
    draw_text_5x7_clipped, draw_tooltip_pill, UiColors,
};
use crate::dialog::{DialogHit, DialogLayout, DialogSpec};
use crate::dock::{
    scaled_dim, DockLayout, DockWindowId, ScreenRect, DEFAULT_SCALE_PERCENT, DEFAULT_SNAP_PX,
    MAX_SCALE_PERCENT, MIN_SCALE_PERCENT,
};
use crate::native_session::{SessionHost, MARQUEE_TICK_MS, TOOLTIP_DELAY_MS, VIS_TICK_MS};
use crate::platform::{
    ControlFlow, GhostOutlineSpec, HostError, HostEvent, KeyCode, Modifiers, MouseButton,
    MoveResizeMode, PlatformHost, WindowCreateConfig,
};
use crate::scaler::{region_mask_to_rects, ScaleQuality};
use crate::surface::{rgb, BgraSurface, DirtyRect};
use crate::win32_host::{HostWakeHandle, Win32Host};

/// High-level semantic actions delivered from the native engine to a `NativeAppController`.
#[derive(Debug, Clone, PartialEq)]
pub enum EngineAction {
    // Transport & Main window controls
    Prev,
    Play,
    Pause,
    Stop,
    Next,
    Eject,
    ToggleShuffle,
    ToggleRepeat,
    ToggleVis,
    ToggleTimeMode,
    SetMono(bool),
    ClutterInfo,
    ClutterDoubleSize,
    MainMenu,
    ToggleShade,
    ToggleEq,
    ToggleEqShade,
    TogglePl,
    TogglePlShade,
    ToggleLyrics,
    ToggleLyricsShade,
    CloseLyrics,
    LyricsScroll(i32),
    LyricsLineClick(usize),
    MinimizeWindow,
    Seek(f32),
    Volume(f32),
    Balance(f32),

    // Equalizer controls
    EqToggleOn,
    EqToggleAuto,
    EqPresets,
    EqPreamp(f32),
    EqBand {
        band: usize,
        db: f32,
    },

    // Playlist, Classic nav & inline search
    PlaylistRowClick(usize),
    PlaylistRowRightClick {
        index: usize,
        screen_pos: (i32, i32),
    },
    PlaylistScroll(i32),
    PlTabSelected(ClassicPlTab),
    PlBreadcrumbBack,
    PlBreadcrumbPlayAll,
    PlSearchFocusChanged(bool),
    PlSearchChar(char),
    PlSearchBackspace,
    PlSearchPaste(String),
    PlSearchSubmitted,
    PlAdd,
    PlRem,
    PlSel,
    PlMisc,
    PlListOpts,
    WindowRightClick {
        window: DockWindowId,
        screen_pos: (i32, i32),
    },

    // Owned Popup dialog & context menu interactions
    DialogAction(String),
    DialogRightClickRow {
        id: String,
        screen_pos: (i32, i32),
    },
    DialogInputFocus(String),
    DialogInputChar {
        id: String,
        ch: char,
    },
    DialogInputBackspace(String),
    DialogInputPaste {
        id: String,
        text: String,
    },
    DialogInputSubmit {
        id: String,
        submit_id: String,
    },
    DialogScroll {
        id: Option<String>,
        delta: i32,
    },
    DialogDismissed,

    // Drag/drop, dock layout, and display preferences
    FilesDropped {
        window: DockWindowId,
        paths: Vec<PathBuf>,
    },
    DockLayoutChanged(DockLayout),
    ScaleChanged(u16),
    PlHeightChanged(u32),
    PlSizeChanged {
        width: u32,
        height: u32,
    },
    LyricsSizeChanged {
        width: u32,
        height: u32,
    },
    AlwaysOnTopChanged(bool),
    ScaleQualityChanged(ScaleQuality),
    MoveResizeModeChanged(MoveResizeMode),
    ModernModeChanged(bool),

    // OS / Taskbar / Hot-swap / Keyboard / Lifecycle
    WindowCommand(u16),
    TaskbarCreated,
    HotSwapReload,
    KeyShortcut {
        key: KeyCode,
        modifiers: Modifiers,
    },
    Quit,
}

/// Complete render snapshot supplied by a `NativeAppController` to the native UI compositor.
#[derive(Debug, Clone)]
pub struct EngineRenderSnapshot {
    pub render_state: ClassicRenderState,
    pub spectrum_bars: [f32; 19],
    pub spectrum_peaks: [f32; 19],
    pub oscilloscope: [f32; 76],
    pub is_playing: bool,
    pub window_title: String,
    pub active_popup: Option<DialogSpec>,
    pub popup_anchor: Option<ScreenRect>,
    pub dock_dirty_sync: bool,
    pub sync_dock_layout: Option<DockLayout>,
}

impl Default for EngineRenderSnapshot {
    fn default() -> Self {
        Self {
            render_state: ClassicRenderState::default(),
            spectrum_bars: [0.0; 19],
            spectrum_peaks: [0.0; 19],
            oscilloscope: [0.0; 76],
            is_playing: false,
            window_title: "Astoria".to_string(),
            active_popup: None,
            popup_anchor: None,
            dock_dirty_sync: false,
            sync_dock_layout: None,
        }
    }
}

trait ClipboardBridge {
    fn get_text(&self) -> Option<String>;
    fn set_text(&mut self, text: &str) -> bool;
}

impl<H: SessionHost> ClipboardBridge for H {
    fn get_text(&self) -> Option<String> {
        self.get_clipboard_text()
    }

    fn set_text(&mut self, text: &str) -> bool {
        self.set_clipboard_text(text)
    }
}

#[derive(Default)]
struct PendingEngineOps {
    new_skin: Option<WszSkin>,
    new_scale: Option<u16>,
    new_pl_height: Option<u32>,
    new_pl_size: Option<(u32, u32)>,
    new_lyrics_size: Option<(u32, u32)>,
    new_scale_quality: Option<ScaleQuality>,
    new_move_mode: Option<MoveResizeMode>,
    new_modern_mode: Option<bool>,
    new_eq_visible: Option<bool>,
    new_pl_visible: Option<bool>,
    new_lyrics_visible: Option<bool>,
    new_shade_mode: Option<bool>,
    new_eq_shaded: Option<bool>,
    new_pl_shaded: Option<bool>,
    new_lyrics_shaded: Option<bool>,
    new_always_on_top: Option<bool>,
    new_dock_layout: Option<DockLayout>,
    minimize_main: bool,
    repaint: [bool; 4],
    repaint_popup: bool,
}

/// Imperative host/engine context passed into `NativeAppController::on_action` and `poll_tick`.
pub struct EngineContext<'a> {
    dock: &'a DockLayout,
    scale_quality: ScaleQuality,
    move_resize_mode: MoveResizeMode,
    modern_mode: bool,
    always_on_top: bool,
    last_click_screen_pos: (i32, i32),
    skin_name: &'a str,
    monitors: &'a [ScreenRect],
    dpi_scale: f32,
    wake: &'a HostWakeHandle,
    clipboard: &'a mut dyn ClipboardBridge,
    ops: PendingEngineOps,
}

impl<'a> EngineContext<'a> {
    #[inline]
    pub fn dock_layout(&self) -> &DockLayout {
        self.dock
    }

    #[inline]
    pub fn scale_quality(&self) -> ScaleQuality {
        self.scale_quality
    }

    #[inline]
    pub fn move_resize_mode(&self) -> MoveResizeMode {
        self.move_resize_mode
    }

    #[inline]
    pub fn modern_mode(&self) -> bool {
        self.modern_mode
    }

    #[inline]
    pub fn always_on_top(&self) -> bool {
        self.always_on_top
    }

    #[inline]
    pub fn last_click_screen_pos(&self) -> (i32, i32) {
        self.last_click_screen_pos
    }

    #[inline]
    pub fn window_rect(&self, id: DockWindowId) -> ScreenRect {
        self.dock.window(id).rect
    }

    #[inline]
    pub fn active_skin_name(&self) -> &str {
        self.skin_name
    }

    #[inline]
    pub fn monitor_work_areas(&self) -> &[ScreenRect] {
        self.monitors
    }

    #[inline]
    pub fn dpi_scale(&self) -> f32 {
        self.dpi_scale
    }

    #[inline]
    pub fn wake_handle(&self) -> &HostWakeHandle {
        self.wake
    }

    /// Reads plain Unicode text from the OS clipboard.
    pub fn get_clipboard_text(&self) -> Option<String> {
        self.clipboard.get_text()
    }

    /// Writes plain Unicode text to the OS clipboard.
    pub fn set_clipboard_text(&mut self, text: &str) -> bool {
        self.clipboard.set_text(text)
    }

    /// Hot-swaps the active `.wsz` skin, re-sampling `UiColors` and updating `SetWindowRgn`.
    pub fn set_skin(&mut self, skin: WszSkin) {
        self.ops.new_skin = Some(skin);
    }

    pub fn set_scale_percent(&mut self, scale: u16) {
        self.ops.new_scale = Some(scale.clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT));
    }

    pub fn set_pl_height(&mut self, height: u32) {
        self.ops.new_pl_height = Some(height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT));
    }

    pub fn set_pl_size(&mut self, width: u32, height: u32) {
        self.ops.new_pl_size = Some((
            snap_pl_width(width),
            height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT),
        ));
    }

    pub fn set_lyrics_size(&mut self, width: u32, height: u32) {
        self.ops.new_lyrics_size = Some((
            snap_pl_width(width),
            height.clamp(LYRICS_MIN_HEIGHT, LYRICS_MAX_HEIGHT),
        ));
    }

    pub fn set_scale_quality(&mut self, quality: ScaleQuality) {
        self.ops.new_scale_quality = Some(quality);
    }

    pub fn set_move_resize_mode(&mut self, mode: MoveResizeMode) {
        self.ops.new_move_mode = Some(mode);
    }

    pub fn set_modern_mode(&mut self, modern: bool) {
        self.ops.new_modern_mode = Some(modern);
    }

    pub fn set_eq_visible(&mut self, visible: bool) {
        self.ops.new_eq_visible = Some(visible);
    }

    pub fn set_pl_visible(&mut self, visible: bool) {
        self.ops.new_pl_visible = Some(visible);
    }

    pub fn set_lyrics_visible(&mut self, visible: bool) {
        self.ops.new_lyrics_visible = Some(visible);
    }

    pub fn set_shade_mode(&mut self, shaded: bool) {
        self.ops.new_shade_mode = Some(shaded);
    }

    pub fn set_eq_shaded(&mut self, shaded: bool) {
        self.ops.new_eq_shaded = Some(shaded);
    }

    pub fn set_pl_shaded(&mut self, shaded: bool) {
        self.ops.new_pl_shaded = Some(shaded);
    }

    pub fn set_lyrics_shaded(&mut self, shaded: bool) {
        self.ops.new_lyrics_shaded = Some(shaded);
    }

    pub fn set_always_on_top(&mut self, on_top: bool) {
        self.ops.new_always_on_top = Some(on_top);
    }

    pub fn set_dock_layout(&mut self, layout: DockLayout) {
        self.ops.new_dock_layout = Some(layout);
    }

    pub fn minimize_main(&mut self) {
        self.ops.minimize_main = true;
    }

    pub fn request_repaint(&mut self, window: DockWindowId) {
        self.ops.repaint[window.index()] = true;
    }

    pub fn request_repaint_all(&mut self) {
        self.ops.repaint = [true; 4];
    }

    pub fn request_popup_repaint(&mut self) {
        self.ops.repaint_popup = true;
    }
}

/// Pure-Rust application controller seam implemented by `astoria-app` or test mocks.
pub trait NativeAppController {
    /// Invoked once right after native HWNDs are created so the app can initialize
    /// `ITaskbarList3` on `main_hwnd` and share `wake` with background worker threads.
    fn on_ready(&mut self, main_hwnd: u64, wake: HostWakeHandle);

    /// Handles one semantic `EngineAction`, returning `true` to exit the native event loop.
    fn on_action(&mut self, action: EngineAction, ctx: &mut EngineContext) -> bool;

    /// Periodic tick callback for draining background channels and updating live audio telemetry.
    fn poll_tick(&mut self, dt_ms: u32, ctx: &mut EngineContext);

    /// Returns the latest visual snapshot for the compositor and popup dialog host.
    fn snapshot(&mut self) -> &EngineRenderSnapshot;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SliderTarget {
    Volume,
    Balance,
    Seek,
    EqPreamp,
    EqBand(usize),
}

#[derive(Debug, Clone)]
enum ActiveDrag {
    MoveWindow {
        id: DockWindowId,
        start_cursor: (i32, i32),
        initial_layout: DockLayout,
        last_preview: Vec<(DockWindowId, ScreenRect)>,
    },
    ResizeScale {
        source_win: DockWindowId,
        start_cursor: (i32, i32),
        initial_layout: DockLayout,
        pending_scale: u16,
    },
    ResizePlHeight {
        start_cursor_y: i32,
        start_pl_height: u32,
        initial_layout: DockLayout,
        pending_pl_height: u32,
    },
    ResizePlCorner {
        start_cursor: (i32, i32),
        start_w: u32,
        start_h: u32,
        initial_layout: DockLayout,
        pending_w: u32,
        pending_h: u32,
    },
    ResizeLyricsCorner {
        start_cursor: (i32, i32),
        start_w: u32,
        start_h: u32,
        initial_layout: DockLayout,
        pending_w: u32,
        pending_h: u32,
    },
    SliderDrag {
        window: DockWindowId,
        target: SliderTarget,
    },
    PopupMove {
        start_cursor: (i32, i32),
        initial_rect: ScreenRect,
    },
}

#[derive(Debug, Clone, PartialEq)]
struct MainVisualKey {
    play_state: ClassicPlayState,
    elapsed_secs: u32,
    duration_secs: u32,
    time_remaining: bool,
    window_active: bool,
    pressed: Option<ClassicHit>,
    track_marquee: String,
    bitrate_kbps: u32,
    sample_rate_khz: u32,
    stereo: bool,
    volume_q: i32,
    balance_q: i32,
    shuffle: ClassicShuffleMode,
    repeat: ClassicRepeatMode,
    show_eq: bool,
    show_pl: bool,
    shade_mode: bool,
    vis_mode: ClassicVisMode,
}

#[derive(Debug, Clone, PartialEq)]
struct EqVisualKey {
    window_active: bool,
    pressed: Option<ClassicHit>,
    eq_shaded: bool,
    eq_enabled: bool,
    eq_auto: bool,
    eq_preamp_q: i32,
    eq_bands_q: [i32; 10],
}

#[derive(Debug, Clone, PartialEq)]
struct PlRowKey {
    label: String,
    duration_text: String,
    is_current: bool,
}

impl From<&ClassicTrackRow> for PlRowKey {
    fn from(r: &ClassicTrackRow) -> Self {
        Self {
            label: r.label.clone(),
            duration_text: r.duration_text.clone(),
            is_current: r.is_current,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct PlVisualKey {
    window_active: bool,
    pressed: Option<ClassicHit>,
    pl_width: u32,
    pl_height: u32,
    pl_shaded: bool,
    elapsed_secs: u32,
    duration_secs: u32,
    time_remaining: bool,
    playlist_scroll: usize,
    pl_nav_enabled: bool,
    pl_active_tab: ClassicPlTab,
    pl_breadcrumb: Option<String>,
    pl_search_text: String,
    pl_search_focused: bool,
    rows: Vec<PlRowKey>,
}

#[derive(Debug, Clone, PartialEq)]
struct LyricsVisualKey {
    window_active: bool,
    pressed: Option<ClassicHit>,
    lyrics_width: u32,
    lyrics_height: u32,
    lyrics_shaded: bool,
    lyrics_title: String,
    lyrics_lines: Vec<String>,
    lyrics_active_line: Option<usize>,
    lyrics_scroll: usize,
    lyrics_status: Option<String>,
}

/// Reusable pure-Rust runtime bridging any `SessionHost` (`Win32Host` or headless mock)
/// with a `NativeAppController`.
pub struct NativeAppDriver<C: NativeAppController> {
    pub skin: WszSkin,
    pub palette: SkinUiPalette,
    pub ui_colors: UiColors,
    pub dock: DockLayout,
    pub scale_quality: ScaleQuality,
    pub move_resize_mode: MoveResizeMode,
    pub modern_mode: bool,
    pub always_on_top: bool,
    pub controller: C,

    render_state: ClassicRenderState,
    main_surf: BgraSurface,
    eq_surf: BgraSurface,
    pl_surf: BgraSurface,
    lyrics_surf: BgraSurface,
    popup_surf: BgraSurface,
    popup_layout: Option<DialogLayout>,
    popup_rect: Option<ScreenRect>,
    popup_last_anchor: Option<ScreenRect>,
    popup_hovered_id: Option<String>,
    popup_dragged_by_user: bool,

    active_drag: Option<ActiveDrag>,
    pressed_window: Option<DockWindowId>,
    window_focus: [bool; 4],
    last_click_screen_pos: (i32, i32),
    hover_win: Option<DockWindowId>,
    hover_hit: Option<ClassicHit>,
    hover_rect: Option<ScreenRect>,
    hover_elapsed_ms: u32,
    tooltip_visible: bool,
    tooltip_window: Option<DockWindowId>,
    tooltip_rect: Option<ScreenRect>,

    is_playing: bool,
    marquee_accum_ms: u32,
    last_window_title: String,
    last_main_key: Option<MainVisualKey>,
    last_eq_key: Option<EqVisualKey>,
    last_pl_key: Option<PlVisualKey>,
    last_lyrics_key: Option<LyricsVisualKey>,
    wake_handle: HostWakeHandle,
    monitors_cache: Vec<ScreenRect>,
}

impl<C: NativeAppController> NativeAppDriver<C> {
    pub fn new(
        initial_skin: WszSkin,
        initial_dock: DockLayout,
        initial_scale_quality: ScaleQuality,
        initial_move_mode: MoveResizeMode,
        initial_modern: bool,
        controller: C,
    ) -> Self {
        let palette = initial_skin.sample_ui_palette();
        let ui_colors = if initial_modern {
            UiColors::modern()
        } else {
            UiColors::from_wsz(&palette)
        };
        let pl_w = snap_pl_width(initial_dock.pl_width);
        let pl_h = initial_dock.pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT);
        let lyr_w = snap_pl_width(initial_dock.lyrics_width);
        let lyr_h = initial_dock
            .lyrics_height
            .clamp(LYRICS_MIN_HEIGHT, LYRICS_MAX_HEIGHT);
        let mut render_state = ClassicRenderState::default();
        render_state.pl_width = pl_w;
        render_state.pl_height = pl_h;
        render_state.show_eq = initial_dock.eq.visible;
        render_state.show_pl = initial_dock.playlist.visible;
        render_state.shade_mode = initial_dock.main.shaded;
        render_state.eq_shaded = initial_dock.eq.shaded;
        render_state.pl_shaded = initial_dock.playlist.shaded;
        render_state.show_lyrics = initial_dock.lyrics.visible;
        render_state.lyrics_shaded = initial_dock.lyrics.shaded;
        render_state.lyrics_width = lyr_w;
        render_state.lyrics_height = lyr_h;

        Self {
            skin: initial_skin,
            palette,
            ui_colors,
            dock: initial_dock,
            scale_quality: initial_scale_quality,
            move_resize_mode: initial_move_mode,
            modern_mode: initial_modern,
            always_on_top: false,
            controller,
            render_state,
            main_surf: BgraSurface::new(WINAMP_WIDTH, MAIN_HEIGHT),
            eq_surf: BgraSurface::new(WINAMP_WIDTH, EQ_HEIGHT),
            pl_surf: BgraSurface::new(pl_w, pl_h),
            lyrics_surf: BgraSurface::new(lyr_w, lyr_h),
            popup_surf: BgraSurface::new(0, 0),
            popup_layout: None,
            popup_rect: None,
            popup_last_anchor: None,
            popup_hovered_id: None,
            popup_dragged_by_user: false,
            active_drag: None,
            pressed_window: None,
            window_focus: [true, false, false, false],
            last_click_screen_pos: (0, 0),
            hover_win: None,
            hover_hit: None,
            hover_rect: None,
            hover_elapsed_ms: 0,
            tooltip_visible: false,
            tooltip_window: None,
            tooltip_rect: None,
            is_playing: false,
            marquee_accum_ms: 0,
            last_window_title: String::new(),
            last_main_key: None,
            last_eq_key: None,
            last_pl_key: None,
            last_lyrics_key: None,
            wake_handle: HostWakeHandle::noop(),
            monitors_cache: Vec::new(),
        }
    }

    pub fn is_popup_visible(&self) -> bool {
        self.popup_layout.is_some()
    }

    pub fn active_popup_rect(&self) -> Option<ScreenRect> {
        self.popup_rect
    }

    /// Realizes the 3 native windows, invokes `controller.on_ready`, and paints the initial frame.
    pub fn mount<H: SessionHost>(&mut self, host: &mut H) -> Result<(), HostError> {
        self.monitors_cache = host.monitor_work_areas();
        self.dock.ensure_on_screen(&self.monitors_cache);

        let configs = [
            WindowCreateConfig {
                id: DockWindowId::Main,
                rect: self.dock.main.rect,
                visible: self.dock.main.visible,
                always_on_top: self.always_on_top,
            },
            WindowCreateConfig {
                id: DockWindowId::Eq,
                rect: self.dock.eq.rect,
                visible: self.dock.eq.visible,
                always_on_top: self.always_on_top,
            },
            WindowCreateConfig {
                id: DockWindowId::Playlist,
                rect: self.dock.playlist.rect,
                visible: self.dock.playlist.visible,
                always_on_top: self.always_on_top,
            },
            WindowCreateConfig {
                id: DockWindowId::Lyrics,
                rect: self.dock.lyrics.rect,
                visible: self.dock.lyrics.visible,
                always_on_top: self.always_on_top,
            },
        ];
        host.create_windows(&configs)?;

        let dpi = host.dpi_scale_for(DockWindowId::Main);
        if (dpi - 1.0).abs() > 0.01 {
            self.dock.apply_scale_percent(self.dock.scale_percent, dpi);
            self.dock.ensure_on_screen(&self.monitors_cache);
            self.sync_all_window_bounds(host)?;
        }

        self.wake_handle = host.wake_handle();
        self.controller.on_ready(host.main_hwnd(), self.wake_handle.clone());

        self.apply_all_regions(host)?;
        self.sync_from_snapshot(host, [true; 4], true)?;
        self.update_tick_cadence(host);
        Ok(())
    }

    /// Processes a single `HostEvent` from the OS loop, returning `ControlFlow::Exit` to quit.
    pub fn handle_event<H: SessionHost>(&mut self, host: &mut H, event: HostEvent) -> ControlFlow {
        match event {
            HostEvent::MouseDown {
                window,
                x,
                y,
                button,
                ..
            } => self.on_dock_mouse_down(host, window, x, y, button),
            HostEvent::MouseMove { window, x, y, .. } => {
                self.on_dock_mouse_move(host, window, x, y);
                ControlFlow::Continue
            }
            HostEvent::MouseUp {
                window,
                x,
                y,
                button,
                ..
            } => self.on_dock_mouse_up(host, window, x, y, button),
            HostEvent::MouseLeave { window } => {
                if self.hover_win == Some(window) {
                    self.dismiss_hover_tooltip(host);
                }
                if self.active_drag.is_none() {
                    self.clear_pressed_on(host, window);
                }
                ControlFlow::Continue
            }
            HostEvent::MouseWheel {
                window, delta_y, ..
            } => self.on_dock_mouse_wheel(host, window, delta_y),
            HostEvent::KeyDown {
                window,
                key,
                modifiers,
            } => self.on_key_down(host, Some(window), key, modifiers),
            HostEvent::Char { ch, .. } | HostEvent::CharInput(ch) => self.on_char_input(host, ch),
            HostEvent::CaptureLost { window } => {
                if self.active_drag_window() == Some(window) {
                    self.cancel_active_drag(host);
                }
                self.clear_pressed_on(host, window);
                ControlFlow::Continue
            }
            HostEvent::WindowActivated { window, active } => {
                self.window_focus[window.index()] = active;
                let any_active = self.window_focus.iter().any(|&a| a);
                if self.render_state.window_active != any_active {
                    self.render_state.window_active = any_active;
                    let _ = self.repaint_all(host);
                }
                ControlFlow::Continue
            }
            HostEvent::FocusLost { window } => {
                self.window_focus[window.index()] = false;
                if self.active_drag_window() == Some(window) {
                    self.cancel_active_drag(host);
                }
                if self.hover_win == Some(window) || self.tooltip_window == Some(window) {
                    self.dismiss_hover_tooltip(host);
                }
                self.clear_pressed_on(host, window);
                if self.render_state.pl_search_focused {
                    return self.dispatch_action(host, EngineAction::PlSearchFocusChanged(false));
                }
                ControlFlow::Continue
            }
            HostEvent::FilesDropped { window, paths } => {
                self.dispatch_action(host, EngineAction::FilesDropped { window, paths })
            }
            HostEvent::WindowClose { window } => match window {
                DockWindowId::Main => self.dispatch_action(host, EngineAction::Quit),
                DockWindowId::Eq => {
                    self.set_eq_visible(host, false);
                    self.dispatch_action(host, EngineAction::ToggleEq)
                }
                DockWindowId::Playlist => {
                    self.set_pl_visible(host, false);
                    self.dispatch_action(host, EngineAction::TogglePl)
                }
                DockWindowId::Lyrics => {
                    self.set_lyrics_visible(host, false);
                    self.dispatch_action(host, EngineAction::CloseLyrics)
                }
            },
            HostEvent::WindowCommand(cmd) => {
                self.dispatch_action(host, EngineAction::WindowCommand(cmd))
            }
            HostEvent::TaskbarCreated => self.dispatch_action(host, EngineAction::TaskbarCreated),
            HostEvent::HotSwapRequested => self.dispatch_action(host, EngineAction::HotSwapReload),
            HostEvent::DockMoved { .. } => ControlFlow::Continue,

            // Owned Popup dialog/menu events
            HostEvent::PopupMouseDown { x, y, button, .. } => {
                self.on_popup_mouse_down(host, x, y, button)
            }
            HostEvent::PopupMouseMove { x, y, .. } => {
                self.on_popup_mouse_move(host, x, y);
                ControlFlow::Continue
            }
            HostEvent::PopupMouseUp { x, y, button, .. } => {
                self.on_popup_mouse_up(host, x, y, button)
            }
            HostEvent::PopupMouseWheel { x, y, delta_y, .. } => {
                self.on_popup_mouse_wheel(host, x, y, delta_y)
            }
            HostEvent::PopupMouseLeave => {
                if self.popup_hovered_id.take().is_some() {
                    self.repaint_popup_in_place(host);
                }
                ControlFlow::Continue
            }
            HostEvent::PopupKeyDown { key, modifiers } => {
                self.on_key_down(host, None, key, modifiers)
            }
            HostEvent::PopupFocusLost => {
                if matches!(self.active_drag, Some(ActiveDrag::PopupMove { .. })) {
                    self.cancel_active_drag(host);
                }
                let is_transient = self
                    .popup_layout
                    .as_ref()
                    .map_or(false, |l| l.spec().transient);
                if is_transient {
                    self.dispatch_action(host, EngineAction::DialogDismissed)
                } else {
                    ControlFlow::Continue
                }
            }
            HostEvent::PopupCaptureLost => {
                if matches!(self.active_drag, Some(ActiveDrag::PopupMove { .. })) {
                    self.cancel_active_drag(host);
                }
                ControlFlow::Continue
            }
            HostEvent::PopupClose => self.dispatch_action(host, EngineAction::DialogDismissed),
            HostEvent::Tick { dt_ms } => self.on_tick(host, dt_ms),
        }
    }

    fn dispatch_action<H: SessionHost>(&mut self, host: &mut H, action: EngineAction) -> ControlFlow {
        self.monitors_cache = host.monitor_work_areas();
        let dpi = host.dpi_scale_for(DockWindowId::Main);
        let (quit, ops) = {
            let mut ctx = EngineContext {
                dock: &self.dock,
                scale_quality: self.scale_quality,
                move_resize_mode: self.move_resize_mode,
                modern_mode: self.modern_mode,
                always_on_top: self.always_on_top,
                last_click_screen_pos: self.last_click_screen_pos,
                skin_name: &self.skin.name,
                monitors: &self.monitors_cache,
                dpi_scale: dpi,
                wake: &self.wake_handle,
                clipboard: host,
                ops: PendingEngineOps::default(),
            };
            let q = self.controller.on_action(action, &mut ctx);
            (q, ctx.ops)
        };
        if quit {
            host.hide_popup();
            return ControlFlow::Exit;
        }
        let _ = self.apply_pending_ops(host, ops);
        self.update_tick_cadence(host);
        ControlFlow::Continue
    }

    fn on_tick<H: SessionHost>(&mut self, host: &mut H, dt_ms: u32) -> ControlFlow {
        let dt = dt_ms.max(1);

        if self.active_drag.is_some() && !host.is_primary_mouse_down() {
            let flow = self.finish_drag_on_button_release(host);
            if flow == ControlFlow::Exit {
                return ControlFlow::Exit;
            }
        }

        // 1. Static button-anchored hover tooltip (550ms delay).
        if self.active_drag.is_none() && !self.tooltip_visible {
            if let (Some(h_win), Some(h_hit), Some(h_rect)) =
                (self.hover_win, self.hover_hit, self.hover_rect)
            {
                self.hover_elapsed_ms = self.hover_elapsed_ms.saturating_add(dt);
                if self.hover_elapsed_ms >= TOOLTIP_DELAY_MS {
                    if let Some(label) = tooltip_label_for(h_hit, &self.render_state) {
                        self.reveal_tooltip(host, h_win, h_rect, label);
                    }
                }
            }
        }

        // 2. Poll controller for background audio/network/telemetry updates.
        self.monitors_cache = host.monitor_work_areas();
        let dpi = host.dpi_scale_for(DockWindowId::Main);
        let ops = {
            let mut ctx = EngineContext {
                dock: &self.dock,
                scale_quality: self.scale_quality,
                move_resize_mode: self.move_resize_mode,
                modern_mode: self.modern_mode,
                always_on_top: self.always_on_top,
                last_click_screen_pos: self.last_click_screen_pos,
                skin_name: &self.skin.name,
                monitors: &self.monitors_cache,
                dpi_scale: dpi,
                wake: &self.wake_handle,
                clipboard: host,
                ops: PendingEngineOps::default(),
            };
            self.controller.poll_tick(dt, &mut ctx);
            ctx.ops
        };
        let _ = self.apply_pending_ops(host, ops);

        // 3. Visualizer 60fps L1-cache dirty-rect fast path (24, 43, 76, 16).
        let vis_active = self.is_playing || self.has_nonzero_vis_energy();
        if vis_active && !self.render_state.shade_mode && self.dock.main.visible {
            self.present_vis_only(host);
        }

        // 4. Marquee 160ms dirty-rect fast path (111, 27, 154, 6).
        if self.marquee_needs_scroll() {
            self.marquee_accum_ms = self.marquee_accum_ms.saturating_add(dt);
            if self.marquee_accum_ms >= MARQUEE_TICK_MS {
                let steps = (self.marquee_accum_ms / MARQUEE_TICK_MS) as usize;
                self.marquee_accum_ms %= MARQUEE_TICK_MS;
                self.render_state.marquee_offset =
                    self.render_state.marquee_offset.wrapping_add(steps);
                if !self.render_state.shade_mode && self.dock.main.visible {
                    self.present_marquee_only(host);
                }
            }
        }

        self.update_tick_cadence(host);
        ControlFlow::Continue
    }

    fn apply_pending_ops<H: SessionHost>(
        &mut self,
        host: &mut H,
        ops: PendingEngineOps,
    ) -> Result<(), HostError> {
        let mut force_repaint = ops.repaint;
        let mut force_popup = ops.repaint_popup;

        if let Some(new_skin) = ops.new_skin {
            self.skin = new_skin;
            self.palette = self.skin.sample_ui_palette();
            self.modern_mode = false;
            self.ui_colors = UiColors::from_wsz(&self.palette);
            self.clear_tooltip_state();
            self.apply_all_regions(host)?;
            force_repaint = [true; 4];
            force_popup = true;
        }
        if let Some(modern) = ops.new_modern_mode {
            if self.modern_mode != modern {
                self.modern_mode = modern;
                self.ui_colors = if modern {
                    UiColors::modern()
                } else {
                    UiColors::from_wsz(&self.palette)
                };
                self.clear_tooltip_state();
                self.apply_all_regions(host)?;
                force_repaint = [true; 4];
                force_popup = true;
            }
        }
        if let Some(q) = ops.new_scale_quality {
            if self.scale_quality != q {
                self.scale_quality = q;
                force_repaint = [true; 4];
                force_popup = true;
            }
        }
        if let Some(mode) = ops.new_move_mode {
            self.move_resize_mode = mode;
        }
        if let Some(on_top) = ops.new_always_on_top {
            if self.always_on_top != on_top {
                self.always_on_top = on_top;
                host.set_always_on_top(on_top);
            }
        }
        if let Some(layout) = ops.new_dock_layout {
            self.dock = layout;
            self.dock.ensure_on_screen(&self.monitors_cache);
            self.sync_all_window_bounds(host)?;
            self.apply_all_regions(host)?;
            force_repaint = [true; 4];
        }
        if let Some(scale) = ops.new_scale {
            let dpi = host.dpi_scale_for(DockWindowId::Main);
            self.dock.apply_scale_percent(scale, dpi);
            self.dock.ensure_on_screen(&self.monitors_cache);
            self.clear_tooltip_state();
            self.sync_all_window_bounds(host)?;
            self.apply_all_regions(host)?;
            force_repaint = [true; 4];
            force_popup = true;
        }
        if let Some(pl_h) = ops.new_pl_height {
            let dpi = host.dpi_scale_for(DockWindowId::Playlist);
            self.dock.apply_pl_height(pl_h, dpi);
            self.render_state.pl_height = self.dock.pl_height;
            self.sync_all_window_bounds(host)?;
            force_repaint[DockWindowId::Playlist.index()] = true;
        }
        if let Some((pw, ph)) = ops.new_pl_size {
            let dpi = host.dpi_scale_for(DockWindowId::Playlist);
            self.dock.apply_pl_size(pw, ph, dpi);
            self.render_state.pl_width = self.dock.pl_width;
            self.render_state.pl_height = self.dock.pl_height;
            self.sync_all_window_bounds(host)?;
            force_repaint[DockWindowId::Playlist.index()] = true;
        }
        if let Some((lw, lh)) = ops.new_lyrics_size {
            let dpi = host.dpi_scale_for(DockWindowId::Lyrics);
            self.dock.apply_lyrics_size(lw, lh, dpi);
            self.render_state.lyrics_width = self.dock.lyrics_width;
            self.render_state.lyrics_height = self.dock.lyrics_height;
            self.sync_all_window_bounds(host)?;
            force_repaint[DockWindowId::Lyrics.index()] = true;
        }
        if let Some(eq_vis) = ops.new_eq_visible {
            self.set_eq_visible(host, eq_vis);
            force_repaint[DockWindowId::Main.index()] = true;
            if eq_vis {
                force_repaint[DockWindowId::Eq.index()] = true;
            }
        }
        if let Some(pl_vis) = ops.new_pl_visible {
            self.set_pl_visible(host, pl_vis);
            force_repaint[DockWindowId::Main.index()] = true;
            if pl_vis {
                force_repaint[DockWindowId::Playlist.index()] = true;
            }
        }
        if let Some(lyr_vis) = ops.new_lyrics_visible {
            self.set_lyrics_visible(host, lyr_vis);
            if lyr_vis {
                force_repaint[DockWindowId::Lyrics.index()] = true;
            }
        }
        if let Some(shaded) = ops.new_shade_mode {
            if self.dock.main.shaded != shaded {
                let dpi = host.dpi_scale_for(DockWindowId::Main);
                self.dock.set_window_shaded(DockWindowId::Main, shaded, dpi);
                self.render_state.shade_mode = shaded;
                self.clear_tooltip_state();
                self.sync_all_window_bounds(host)?;
                self.apply_region_for(host, DockWindowId::Main)?;
                force_repaint[DockWindowId::Main.index()] = true;
            }
        }
        if let Some(shaded) = ops.new_eq_shaded {
            if self.dock.eq.shaded != shaded {
                let dpi = host.dpi_scale_for(DockWindowId::Eq);
                self.dock.set_window_shaded(DockWindowId::Eq, shaded, dpi);
                self.render_state.eq_shaded = shaded;
                self.clear_tooltip_state();
                self.sync_all_window_bounds(host)?;
                self.apply_region_for(host, DockWindowId::Eq)?;
                force_repaint[DockWindowId::Eq.index()] = true;
            }
        }
        if let Some(shaded) = ops.new_pl_shaded {
            if self.dock.playlist.shaded != shaded {
                let dpi = host.dpi_scale_for(DockWindowId::Playlist);
                self.dock.set_window_shaded(DockWindowId::Playlist, shaded, dpi);
                self.render_state.pl_shaded = shaded;
                self.clear_tooltip_state();
                self.sync_all_window_bounds(host)?;
                force_repaint[DockWindowId::Playlist.index()] = true;
            }
        }
        if let Some(shaded) = ops.new_lyrics_shaded {
            if self.dock.lyrics.shaded != shaded {
                let dpi = host.dpi_scale_for(DockWindowId::Lyrics);
                self.dock.set_window_shaded(DockWindowId::Lyrics, shaded, dpi);
                self.render_state.lyrics_shaded = shaded;
                self.clear_tooltip_state();
                self.sync_all_window_bounds(host)?;
                force_repaint[DockWindowId::Lyrics.index()] = true;
            }
        }
        if ops.minimize_main {
            host.minimize_window(DockWindowId::Main);
        }

        self.sync_from_snapshot(host, force_repaint, force_popup)
    }

    fn sync_from_snapshot<H: SessionHost>(
        &mut self,
        host: &mut H,
        mut force_repaint: [bool; 4],
        force_popup: bool,
    ) -> Result<(), HostError> {
        let snap = self.controller.snapshot().clone();

        if snap.dock_dirty_sync {
            if let Some(new_dock) = snap.sync_dock_layout {
                self.dock = new_dock;
                self.dock.ensure_on_screen(&self.monitors_cache);
                self.sync_all_window_bounds(host)?;
                self.apply_all_regions(host)?;
                force_repaint = [true; 4];
            }
        }

        // Preserve engine-driven marquee_offset (unless marquee string changed), focus, pressed,
        // and authoritative dock geometry flags.
        let marquee_changed = snap.render_state.track_marquee != self.render_state.track_marquee;
        let saved_marquee_off = if marquee_changed {
            0
        } else {
            self.render_state.marquee_offset
        };
        let saved_pressed = self.render_state.pressed;
        let saved_active = self.render_state.window_active;

        self.render_state = snap.render_state;
        self.render_state.marquee_offset = saved_marquee_off;
        self.render_state.pressed = saved_pressed;
        self.render_state.window_active = saved_active;
        self.render_state.pl_width = self.dock.pl_width;
        self.render_state.pl_height = self.dock.pl_height;
        self.render_state.show_eq = self.dock.eq.visible;
        self.render_state.show_pl = self.dock.playlist.visible;
        self.render_state.shade_mode = self.dock.main.shaded;
        self.render_state.eq_shaded = self.dock.eq.shaded;
        self.render_state.pl_shaded = self.dock.playlist.shaded;
        self.render_state.show_lyrics = self.dock.lyrics.visible;
        self.render_state.lyrics_shaded = self.dock.lyrics.shaded;
        self.render_state.lyrics_width = self.dock.lyrics_width;
        self.render_state.lyrics_height = self.dock.lyrics_height;
        self.render_state.spectrum_bars = snap.spectrum_bars;
        self.render_state.spectrum_peaks = snap.spectrum_peaks;
        self.render_state.oscilloscope = snap.oscilloscope;
        self.is_playing = snap.is_playing;

        if !snap.window_title.is_empty() && snap.window_title != self.last_window_title {
            self.last_window_title = snap.window_title.clone();
            let _ = host.set_window_title(DockWindowId::Main, &self.last_window_title);
        }

        let main_key = main_visual_key(&self.render_state);
        if force_repaint[DockWindowId::Main.index()] || self.last_main_key.as_ref() != Some(&main_key)
        {
            self.last_main_key = Some(main_key);
            self.repaint_window(host, DockWindowId::Main)?;
        }

        let eq_key = eq_visual_key(&self.render_state);
        if force_repaint[DockWindowId::Eq.index()] || self.last_eq_key.as_ref() != Some(&eq_key) {
            self.last_eq_key = Some(eq_key);
            self.repaint_window(host, DockWindowId::Eq)?;
        }

        let pl_key = pl_visual_key(&self.render_state);
        if force_repaint[DockWindowId::Playlist.index()] || self.last_pl_key.as_ref() != Some(&pl_key)
        {
            self.last_pl_key = Some(pl_key);
            self.repaint_window(host, DockWindowId::Playlist)?;
        }

        let lyr_key = lyrics_visual_key(&self.render_state);
        if force_repaint[DockWindowId::Lyrics.index()]
            || self.last_lyrics_key.as_ref() != Some(&lyr_key)
        {
            self.last_lyrics_key = Some(lyr_key);
            self.repaint_window(host, DockWindowId::Lyrics)?;
        }

        self.sync_popup(host, snap.active_popup, snap.popup_anchor, force_popup)?;
        Ok(())
    }

    fn sync_popup<H: SessionHost>(
        &mut self,
        host: &mut H,
        active_popup: Option<DialogSpec>,
        popup_anchor: Option<ScreenRect>,
        force_redraw: bool,
    ) -> Result<(), HostError> {
        let Some(spec) = active_popup else {
            if self.popup_layout.is_some() {
                host.hide_popup();
                self.popup_layout = None;
                self.popup_rect = None;
                self.popup_last_anchor = None;
                self.popup_hovered_id = None;
                self.popup_dragged_by_user = false;
                // Release 1x popup scratch pixels so idle memory drops cleanly to 0 MB.
                self.popup_surf = BgraSurface::new(0, 0);
            }
            return Ok(());
        };

        let spec_changed = match self.popup_layout.as_ref() {
            Some(prev) => prev.spec() != &spec,
            None => true,
        };
        let anchor_changed = self.popup_last_anchor != popup_anchor;
        let opening = self.popup_layout.is_none();

        if !spec_changed && !anchor_changed && !force_redraw {
            return Ok(());
        }

        let layout = DialogLayout::compute(&spec);
        let dpi = host.dpi_scale_for(DockWindowId::Main);
        let phys_w = scaled_dim(layout.width(), self.dock.scale_percent, dpi);
        let phys_h = scaled_dim(layout.height(), self.dock.scale_percent, dpi);

        let next_rect = if !opening && self.popup_dragged_by_user && !anchor_changed {
            let prev = self.popup_rect.unwrap_or_default();
            clamp_rect_to_monitors(
                ScreenRect::new(prev.x, prev.y, phys_w, phys_h),
                &self.monitors_cache,
            )
        } else {
            self.popup_dragged_by_user = false;
            compute_popup_screen_rect(
                self.dock.main.rect,
                popup_anchor,
                phys_w,
                phys_h,
                &self.monitors_cache,
            )
        };

        layout.render_dialog(
            &self.skin,
            !self.modern_mode,
            &self.ui_colors,
            self.popup_hovered_id.as_deref(),
            &mut self.popup_surf,
        );

        let rect_changed = self.popup_rect != Some(next_rect);
        self.popup_layout = Some(layout);
        self.popup_rect = Some(next_rect);
        self.popup_last_anchor = popup_anchor;

        if opening || rect_changed {
            host.show_popup(next_rect, &self.popup_surf, self.scale_quality)?;
        } else {
            host.present_popup_dirty(&self.popup_surf, self.popup_surf.bounds(), self.scale_quality)?;
        }
        Ok(())
    }

    fn repaint_popup_in_place<H: SessionHost>(&mut self, host: &mut H) {
        let Some(ref layout) = self.popup_layout else {
            return;
        };
        layout.render_dialog(
            &self.skin,
            !self.modern_mode,
            &self.ui_colors,
            self.popup_hovered_id.as_deref(),
            &mut self.popup_surf,
        );
        let _ =
            host.present_popup_dirty(&self.popup_surf, self.popup_surf.bounds(), self.scale_quality);
    }

    fn popup_client_to_logical(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        let layout = self.popup_layout.as_ref()?;
        let rect = self.popup_rect?;
        let lx = ((x as f32) * (layout.width() as f32) / (rect.w.max(1) as f32)).floor() as i32;
        let ly = ((y as f32) * (layout.height() as f32) / (rect.h.max(1) as f32)).floor() as i32;
        Some((lx, ly))
    }

    fn on_popup_mouse_down<H: SessionHost>(
        &mut self,
        host: &mut H,
        x: i32,
        y: i32,
        button: MouseButton,
    ) -> ControlFlow {
        let Some((lx, ly)) = self.popup_client_to_logical(x, y) else {
            return ControlFlow::Continue;
        };
        let Some(ref layout) = self.popup_layout else {
            return ControlFlow::Continue;
        };

        if button == MouseButton::Right {
            if let Some(DialogHit::RightClickRow(id)) = layout.hit_test_right_click(lx, ly) {
                let pr = self.popup_rect.unwrap_or_default();
                let screen_pos = host
                    .cursor_screen_pos()
                    .unwrap_or((pr.x.saturating_add(x), pr.y.saturating_add(y)));
                return self.dispatch_action(
                    host,
                    EngineAction::DialogRightClickRow { id, screen_pos },
                );
            }
            return ControlFlow::Continue;
        }
        if button != MouseButton::Left {
            return ControlFlow::Continue;
        }

        let hit = layout.hit_test(lx, ly);
        match hit {
            Some(DialogHit::Close) => self.dispatch_action(host, EngineAction::DialogDismissed),
            Some(DialogHit::DragTitlebar) => {
                if let Some(pr) = self.popup_rect {
                    let screen_pt = host
                        .cursor_screen_pos()
                        .unwrap_or((pr.x.saturating_add(x), pr.y.saturating_add(y)));
                    self.active_drag = Some(ActiveDrag::PopupMove {
                        start_cursor: screen_pt,
                        initial_rect: pr,
                    });
                    host.set_popup_capture();
                }
                ControlFlow::Continue
            }
            Some(DialogHit::Action(id)) => {
                self.dispatch_action(host, EngineAction::DialogAction(id))
            }
            Some(DialogHit::FocusInput(id)) => {
                host.focus_popup();
                self.dispatch_action(host, EngineAction::DialogInputFocus(id))
            }
            Some(DialogHit::Scroll(delta)) => {
                if delta != 0 {
                    let sr_id = layout.scroll_region_at(lx, ly).map(str::to_string);
                    self.dispatch_action(host, EngineAction::DialogScroll { id: sr_id, delta })
                } else {
                    ControlFlow::Continue
                }
            }
            Some(DialogHit::RightClickRow(_)) | None => ControlFlow::Continue,
        }
    }

    fn on_popup_mouse_move<H: SessionHost>(&mut self, host: &mut H, x: i32, y: i32) {
        if let Some(ActiveDrag::PopupMove {
            start_cursor,
            initial_rect,
        }) = self.active_drag.clone()
        {
            let cur_rect = self.popup_rect.unwrap_or(initial_rect);
            let screen_pt = host
                .cursor_screen_pos()
                .unwrap_or((cur_rect.x.saturating_add(x), cur_rect.y.saturating_add(y)));
            let dx = screen_pt.0.saturating_sub(start_cursor.0);
            let dy = screen_pt.1.saturating_sub(start_cursor.1);
            let moved = clamp_rect_to_monitors(
                initial_rect.translated(dx, dy),
                &self.monitors_cache,
            );
            self.popup_rect = Some(moved);
            self.popup_dragged_by_user = true;
            let _ = host.show_popup(moved, &self.popup_surf, self.scale_quality);
            return;
        }

        let next_hover = self.popup_client_to_logical(x, y).and_then(|(lx, ly)| {
            self.popup_layout
                .as_ref()
                .and_then(|l| l.hovered_id_at(lx, ly).map(str::to_string))
        });
        if next_hover != self.popup_hovered_id {
            self.popup_hovered_id = next_hover;
            self.repaint_popup_in_place(host);
        }
    }

    fn on_popup_mouse_up<H: SessionHost>(
        &mut self,
        host: &mut H,
        _x: i32,
        _y: i32,
        button: MouseButton,
    ) -> ControlFlow {
        if button == MouseButton::Left
            && matches!(self.active_drag, Some(ActiveDrag::PopupMove { .. }))
        {
            return self.finish_drag_on_button_release(host);
        }
        ControlFlow::Continue
    }

    fn on_popup_mouse_wheel<H: SessionHost>(
        &mut self,
        host: &mut H,
        x: i32,
        y: i32,
        delta_y: f32,
    ) -> ControlFlow {
        if delta_y.abs() < f32::EPSILON {
            return ControlFlow::Continue;
        }
        let delta = if delta_y > 0.0 { -2 } else { 2 };
        let sr_id = self.popup_client_to_logical(x, y).and_then(|(lx, ly)| {
            self.popup_layout
                .as_ref()
                .and_then(|l| l.scroll_region_at(lx, ly).map(str::to_string))
        });
        self.dispatch_action(host, EngineAction::DialogScroll { id: sr_id, delta })
    }

    fn on_dock_mouse_down<H: SessionHost>(
        &mut self,
        host: &mut H,
        window: DockWindowId,
        x: i32,
        y: i32,
        button: MouseButton,
    ) -> ControlFlow {
        self.dismiss_hover_tooltip(host);

        let (lx, ly) = self.client_to_logical(window, x, y);
        let kind = dock_to_wsz_kind(window);
        let hit_opt = self
            .skin
            .hit_test_window_with_rect(kind, &self.render_state, lx, ly);
        let screen_pt = self.resolve_screen_cursor(host, window, x, y);
        self.last_click_screen_pos = screen_pt;

        if button == MouseButton::Right {
            if let Some((ClassicHit::PlaylistRow(index), _)) = hit_opt {
                return self.dispatch_action(
                    host,
                    EngineAction::PlaylistRowRightClick {
                        index,
                        screen_pos: screen_pt,
                    },
                );
            }
            return self.dispatch_action(
                host,
                EngineAction::WindowRightClick {
                    window,
                    screen_pos: screen_pt,
                },
            );
        }

        if button != MouseButton::Left {
            return ControlFlow::Continue;
        }

        let Some((hit, _)) = hit_opt else {
            if self.render_state.pl_search_focused {
                return self.dispatch_action(host, EngineAction::PlSearchFocusChanged(false));
            }
            return ControlFlow::Continue;
        };

        match hit {
            ClassicHit::DragWindow => {
                let monitors = host.monitor_work_areas();
                let preview =
                    self.dock
                        .compute_drag_positions(window, 0, 0, &monitors, DEFAULT_SNAP_PX);
                if self.move_resize_mode == MoveResizeMode::Ghost {
                    let rects: Vec<ScreenRect> = preview.iter().map(|&(_, r)| r).collect();
                    let spec = GhostOutlineSpec::new(rects, "MOVE", self.accent_rgb());
                    let _ = host.show_ghost_outline(&spec);
                }
                self.active_drag = Some(ActiveDrag::MoveWindow {
                    id: window,
                    start_cursor: screen_pt,
                    initial_layout: self.dock.clone(),
                    last_preview: preview,
                });
                host.set_capture(window);
                ControlFlow::Continue
            }
            ClassicHit::ResizeGrip => {
                let initial_scale = self.dock.scale_percent;
                if self.move_resize_mode == MoveResizeMode::Ghost {
                    let rects = visible_window_rects(&self.dock);
                    let spec =
                        GhostOutlineSpec::new(rects, format!("{initial_scale}%"), self.accent_rgb());
                    let _ = host.show_ghost_outline(&spec);
                }
                self.active_drag = Some(ActiveDrag::ResizeScale {
                    source_win: window,
                    start_cursor: screen_pt,
                    initial_layout: self.dock.clone(),
                    pending_scale: initial_scale,
                });
                host.set_capture(window);
                ControlFlow::Continue
            }
            ClassicHit::ResizePlHeight => {
                let start_h = self.dock.pl_height;
                if self.move_resize_mode == MoveResizeMode::Ghost {
                    let rects = visible_window_rects(&self.dock);
                    let rows = playlist_visible_rows_for(start_h, self.render_state.pl_nav_enabled);
                    let spec =
                        GhostOutlineSpec::new(rects, format!("{rows} ROWS"), self.accent_rgb());
                    let _ = host.show_ghost_outline(&spec);
                }
                self.active_drag = Some(ActiveDrag::ResizePlHeight {
                    start_cursor_y: screen_pt.1,
                    start_pl_height: start_h,
                    initial_layout: self.dock.clone(),
                    pending_pl_height: start_h,
                });
                host.set_capture(window);
                ControlFlow::Continue
            }
            ClassicHit::ResizePlCorner => {
                let start_w = snap_pl_width(self.dock.pl_width);
                let start_h = self.dock.pl_height;
                if self.move_resize_mode == MoveResizeMode::Ghost {
                    let rects = visible_window_rects(&self.dock);
                    let spec = GhostOutlineSpec::new(
                        rects,
                        format!("{start_w}x{start_h}"),
                        self.accent_rgb(),
                    );
                    let _ = host.show_ghost_outline(&spec);
                }
                self.active_drag = Some(ActiveDrag::ResizePlCorner {
                    start_cursor: screen_pt,
                    start_w,
                    start_h,
                    initial_layout: self.dock.clone(),
                    pending_w: start_w,
                    pending_h: start_h,
                });
                host.set_capture(window);
                ControlFlow::Continue
            }
            ClassicHit::ResizeLyricsCorner => {
                let start_w = snap_pl_width(self.dock.lyrics_width);
                let start_h = self.dock.lyrics_height;
                if self.move_resize_mode == MoveResizeMode::Ghost {
                    let rects = visible_window_rects(&self.dock);
                    let spec = GhostOutlineSpec::new(
                        rects,
                        format!("{start_w}x{start_h}"),
                        self.accent_rgb(),
                    );
                    let _ = host.show_ghost_outline(&spec);
                }
                self.active_drag = Some(ActiveDrag::ResizeLyricsCorner {
                    start_cursor: screen_pt,
                    start_w,
                    start_h,
                    initial_layout: self.dock.clone(),
                    pending_w: start_w,
                    pending_h: start_h,
                });
                host.set_capture(window);
                ControlFlow::Continue
            }
            ClassicHit::Volume(v) => {
                let clamped = v.clamp(0.0, 1.0);
                self.render_state.pressed = Some(ClassicHit::Volume(clamped));
                self.pressed_window = Some(window);
                self.active_drag = Some(ActiveDrag::SliderDrag {
                    window,
                    target: SliderTarget::Volume,
                });
                host.set_capture(window);
                self.dispatch_action(host, EngineAction::Volume(clamped))
            }
            ClassicHit::Balance(b) => {
                let clamped = b.clamp(-1.0, 1.0);
                self.render_state.pressed = Some(ClassicHit::Balance(clamped));
                self.pressed_window = Some(window);
                self.active_drag = Some(ActiveDrag::SliderDrag {
                    window,
                    target: SliderTarget::Balance,
                });
                host.set_capture(window);
                self.dispatch_action(host, EngineAction::Balance(clamped))
            }
            ClassicHit::Seek(frac) => {
                let clamped = frac.clamp(0.0, 1.0);
                self.render_state.pressed = Some(ClassicHit::Seek(clamped));
                self.pressed_window = Some(window);
                self.active_drag = Some(ActiveDrag::SliderDrag {
                    window,
                    target: SliderTarget::Seek,
                });
                host.set_capture(window);
                self.dispatch_action(host, EngineAction::Seek(clamped))
            }
            ClassicHit::EqPreamp(db) => {
                let clamped = db.clamp(-12.0, 12.0);
                self.render_state.pressed = Some(ClassicHit::EqPreamp(clamped));
                self.pressed_window = Some(window);
                self.active_drag = Some(ActiveDrag::SliderDrag {
                    window,
                    target: SliderTarget::EqPreamp,
                });
                host.set_capture(window);
                self.dispatch_action(host, EngineAction::EqPreamp(clamped))
            }
            ClassicHit::EqBand(band, db) if band < 10 => {
                let clamped = db.clamp(-12.0, 12.0);
                self.render_state.pressed = Some(ClassicHit::EqBand(band, clamped));
                self.pressed_window = Some(window);
                self.active_drag = Some(ActiveDrag::SliderDrag {
                    window,
                    target: SliderTarget::EqBand(band),
                });
                host.set_capture(window);
                self.dispatch_action(host, EngineAction::EqBand { band, db: clamped })
            }
            other => {
                self.render_state.pressed = Some(other);
                self.pressed_window = Some(window);
                let _ = self.repaint_window(host, window);
                ControlFlow::Continue
            }
        }
    }

    fn on_dock_mouse_move<H: SessionHost>(
        &mut self,
        host: &mut H,
        window: DockWindowId,
        x: i32,
        y: i32,
    ) {
        if let Some(drag) = self.active_drag.clone() {
            let screen_pt = self.resolve_screen_cursor(host, window, x, y);
        self.last_click_screen_pos = screen_pt;
            match drag {
                ActiveDrag::MoveWindow {
                    id,
                    start_cursor,
                    initial_layout,
                    last_preview,
                } => {
                    let raw_dx = screen_pt.0.saturating_sub(start_cursor.0);
                    let raw_dy = screen_pt.1.saturating_sub(start_cursor.1);
                    let monitors = host.monitor_work_areas();
                    let moved = initial_layout.compute_drag_positions(
                        id,
                        raw_dx,
                        raw_dy,
                        &monitors,
                        DEFAULT_SNAP_PX,
                    );
                    if self.move_resize_mode == MoveResizeMode::Ghost {
                        if moved != last_preview {
                            let rects: Vec<ScreenRect> = moved.iter().map(|&(_, r)| r).collect();
                            let primary = moved
                                .first()
                                .map(|&(_, r)| r)
                                .unwrap_or_else(|| self.dock.window(id).rect);
                            let label = format!("{}, {}", primary.x, primary.y);
                            let spec = GhostOutlineSpec::new(rects, label, self.accent_rgb());
                            let _ = host.show_ghost_outline(&spec);
                        }
                    } else {
                        self.dock.apply_positions(&moved);
                        let mut updates: Vec<(DockWindowId, ScreenRect, bool)> =
                            Vec::with_capacity(moved.len());
                        for &(wid, rect) in &moved {
                            updates.push((wid, rect, self.dock.window(wid).visible));
                        }
                        let _ = host.defer_move_resize(&updates);
                    }
                    self.active_drag = Some(ActiveDrag::MoveWindow {
                        id,
                        start_cursor,
                        initial_layout,
                        last_preview: moved,
                    });
                }
                ActiveDrag::ResizeScale {
                    source_win,
                    start_cursor,
                    initial_layout,
                    pending_scale,
                } => {
                    let dpi = host.dpi_scale_for(DockWindowId::Main);
                    let base_w = (WINAMP_WIDTH as f32) * dpi;
                    let base_h = (self.logical_height_for(source_win) as f32) * dpi;
                    let start_r = initial_layout.window(source_win).rect;
                    let dx = (screen_pt.0 - start_cursor.0) as f32;
                    let dy = (screen_pt.1 - start_cursor.1) as f32;
                    let rx = (start_r.w as f32 + dx) / base_w.max(1.0);
                    let ry = (start_r.h as f32 + dy) / base_h.max(1.0);
                    let ratio = if dx.abs() >= dy.abs() { rx } else { ry };
                    let new_scale = (ratio * 100.0)
                        .round()
                        .clamp(MIN_SCALE_PERCENT as f32, MAX_SCALE_PERCENT as f32)
                        as u16;

                    if new_scale != pending_scale {
                        if self.move_resize_mode == MoveResizeMode::Ghost {
                            let mut preview = initial_layout.clone();
                            preview.apply_scale_percent(new_scale, dpi);
                            let rects = visible_window_rects(&preview);
                            let spec = GhostOutlineSpec::new(
                                rects,
                                format!("{new_scale}%"),
                                self.accent_rgb(),
                            );
                            let _ = host.show_ghost_outline(&spec);
                        } else {
                            let mut next = initial_layout.clone();
                            next.apply_scale_percent(new_scale, dpi);
                            self.dock = next;
                            let _ = self.sync_all_window_bounds(host);
                            let _ = self.apply_all_regions(host);
                            let _ = self.repaint_all(host);
                        }
                    }

                    self.active_drag = Some(ActiveDrag::ResizeScale {
                        source_win,
                        start_cursor,
                        initial_layout,
                        pending_scale: new_scale,
                    });
                }
                ActiveDrag::ResizePlHeight {
                    start_cursor_y,
                    start_pl_height,
                    initial_layout,
                    pending_pl_height,
                } => {
                    let dpi = host.dpi_scale_for(DockWindowId::Playlist);
                    let px_per_logical =
                        ((self.dock.scale_percent as f32) / 100.0) * dpi.clamp(0.5, 4.0);
                    let delta_logical =
                        ((screen_pt.1 - start_cursor_y) as f32 / px_per_logical.max(0.25)).round()
                            as i32;
                    let new_h = (start_pl_height as i32 + delta_logical)
                        .clamp(PL_MIN_HEIGHT as i32, PL_MAX_HEIGHT as i32)
                        as u32;

                    if new_h != pending_pl_height {
                        if self.move_resize_mode == MoveResizeMode::Ghost {
                            let mut preview = initial_layout.clone();
                            preview.apply_pl_height(new_h, dpi);
                            let rects = visible_window_rects(&preview);
                            let rows =
                                playlist_visible_rows_for(new_h, self.render_state.pl_nav_enabled);
                            let spec = GhostOutlineSpec::new(
                                rects,
                                format!("{rows} ROWS"),
                                self.accent_rgb(),
                            );
                            let _ = host.show_ghost_outline(&spec);
                        } else {
                            let mut next = initial_layout.clone();
                            next.apply_pl_height(new_h, dpi);
                            self.dock = next;
                            self.render_state.pl_height = new_h;
                            let _ = self.sync_all_window_bounds(host);
                            let _ = self.repaint_window(host, DockWindowId::Playlist);
                        }
                    }

                    self.active_drag = Some(ActiveDrag::ResizePlHeight {
                        start_cursor_y,
                        start_pl_height,
                        initial_layout,
                        pending_pl_height: new_h,
                    });
                }
                ActiveDrag::ResizePlCorner {
                    start_cursor,
                    start_w,
                    start_h,
                    initial_layout,
                    pending_w,
                    pending_h,
                } => {
                    let dpi = host.dpi_scale_for(DockWindowId::Playlist);
                    let px_per_log =
                        ((self.dock.scale_percent as f32) / 100.0) * dpi.clamp(0.5, 4.0);
                    let dx_log = ((screen_pt.0 - start_cursor.0) as f32 / px_per_log.max(0.25))
                        .round() as i32;
                    let dy_log = ((screen_pt.1 - start_cursor.1) as f32 / px_per_log.max(0.25))
                        .round() as i32;
                    let new_w = snap_pl_width(
                        (start_w as i32 + dx_log).clamp(PL_MIN_WIDTH as i32, PL_MAX_WIDTH as i32)
                            as u32,
                    );
                    let new_h = snap_pl_height(
                        (start_h as i32 + dy_log).clamp(PL_MIN_HEIGHT as i32, PL_MAX_HEIGHT as i32)
                            as u32,
                    );
                    if new_w != pending_w || new_h != pending_h {
                        if self.move_resize_mode == MoveResizeMode::Ghost {
                            let mut preview = initial_layout.clone();
                            preview.apply_pl_size(new_w, new_h, dpi);
                            let rects = visible_window_rects(&preview);
                            let spec = GhostOutlineSpec::new(
                                rects,
                                format!("{new_w}x{new_h}"),
                                self.accent_rgb(),
                            );
                            let _ = host.show_ghost_outline(&spec);
                        } else {
                            let mut next = initial_layout.clone();
                            next.apply_pl_size(new_w, new_h, dpi);
                            self.dock = next;
                            self.render_state.pl_width = new_w;
                            self.render_state.pl_height = new_h;
                            let _ = self.sync_all_window_bounds(host);
                            let _ = self.repaint_window(host, DockWindowId::Playlist);
                        }
                    }
                    self.active_drag = Some(ActiveDrag::ResizePlCorner {
                        start_cursor,
                        start_w,
                        start_h,
                        initial_layout,
                        pending_w: new_w,
                        pending_h: new_h,
                    });
                }
                ActiveDrag::ResizeLyricsCorner {
                    start_cursor,
                    start_w,
                    start_h,
                    initial_layout,
                    pending_w,
                    pending_h,
                } => {
                    let dpi = host.dpi_scale_for(DockWindowId::Lyrics);
                    let px_per_log =
                        ((self.dock.scale_percent as f32) / 100.0) * dpi.clamp(0.5, 4.0);
                    let dx_log = ((screen_pt.0 - start_cursor.0) as f32 / px_per_log.max(0.25))
                        .round() as i32;
                    let dy_log = ((screen_pt.1 - start_cursor.1) as f32 / px_per_log.max(0.25))
                        .round() as i32;
                    let new_w = snap_pl_width(
                        (start_w as i32 + dx_log).clamp(PL_MIN_WIDTH as i32, PL_MAX_WIDTH as i32)
                            as u32,
                    );
                    let raw_h = (start_h as i32 + dy_log)
                        .clamp(LYRICS_MIN_HEIGHT as i32, LYRICS_MAX_HEIGHT as i32)
                        as u32;
                    let extra_h = raw_h - LYRICS_MIN_HEIGHT;
                    let new_h = (LYRICS_MIN_HEIGHT + ((extra_h + PL_TILE_H / 2) / PL_TILE_H) * PL_TILE_H)
                        .min(LYRICS_MAX_HEIGHT);
                    if new_w != pending_w || new_h != pending_h {
                        if self.move_resize_mode == MoveResizeMode::Ghost {
                            let mut preview = initial_layout.clone();
                            preview.apply_lyrics_size(new_w, new_h, dpi);
                            let rects = visible_window_rects(&preview);
                            let spec = GhostOutlineSpec::new(
                                rects,
                                format!("{new_w}x{new_h}"),
                                self.accent_rgb(),
                            );
                            let _ = host.show_ghost_outline(&spec);
                        } else {
                            let mut next = initial_layout.clone();
                            next.apply_lyrics_size(new_w, new_h, dpi);
                            self.dock = next;
                            self.render_state.lyrics_width = new_w;
                            self.render_state.lyrics_height = new_h;
                            let _ = self.sync_all_window_bounds(host);
                            let _ = self.repaint_window(host, DockWindowId::Lyrics);
                        }
                    }
                    self.active_drag = Some(ActiveDrag::ResizeLyricsCorner {
                        start_cursor,
                        start_w,
                        start_h,
                        initial_layout,
                        pending_w: new_w,
                        pending_h: new_h,
                    });
                }
                ActiveDrag::SliderDrag {
                    window: s_win,
                    target,
                } => {
                    let (lx, ly) = self.client_to_logical(s_win, x, y);
                    let action = match target {
                        SliderTarget::Volume => {
                            let v = ((lx - 107.0) / 68.0).clamp(0.0, 1.0);
                            self.render_state.pressed = Some(ClassicHit::Volume(v));
                            EngineAction::Volume(v)
                        }
                        SliderTarget::Balance => {
                            let b = (((lx - 177.0) / 38.0).clamp(0.0, 1.0) * 2.0) - 1.0;
                            self.render_state.pressed = Some(ClassicHit::Balance(b));
                            EngineAction::Balance(b)
                        }
                        SliderTarget::Seek => {
                            let frac = ((lx - 16.0) / 248.0).clamp(0.0, 1.0);
                            self.render_state.pressed = Some(ClassicHit::Seek(frac));
                            EngineAction::Seek(frac)
                        }
                        SliderTarget::EqPreamp => {
                            let db = (1.0 - ((ly - 38.0) / 63.0).clamp(0.0, 1.0)) * 24.0 - 12.0;
                            self.render_state.pressed = Some(ClassicHit::EqPreamp(db));
                            EngineAction::EqPreamp(db)
                        }
                        SliderTarget::EqBand(band) => {
                            let db = (1.0 - ((ly - 38.0) / 63.0).clamp(0.0, 1.0)) * 24.0 - 12.0;
                            self.render_state.pressed = Some(ClassicHit::EqBand(band, db));
                            EngineAction::EqBand { band, db }
                        }
                    };
                    let _ = self.dispatch_action(host, action);
                }
                ActiveDrag::PopupMove { .. } => {}
            }
            return;
        }

        // Hover tracking for 550ms static button-anchored tooltips.
        let (lx, ly) = self.client_to_logical(window, x, y);
        let hit_res = self
            .skin
            .hit_test_window_with_rect(dock_to_wsz_kind(window), &self.render_state, lx, ly);

        let next_hover = hit_res.and_then(|(hit, (rx, ry, rw, rh))| {
            tooltip_label_for(hit, &self.render_state)?;
            let rect = ScreenRect::new(
                rx.round() as i32,
                ry.round() as i32,
                rw.round().max(1.0) as i32,
                rh.round().max(1.0) as i32,
            );
            Some((hit, rect))
        });

        let same_target = match (self.hover_win, self.hover_hit, next_hover) {
            (Some(pw), Some(ph), Some((nh, _))) => pw == window && same_tooltip_kind(ph, nh),
            (None, None, None) => true,
            _ => false,
        };

        if !same_target {
            self.dismiss_hover_tooltip(host);
            if let Some((hit, rect)) = next_hover {
                self.hover_win = Some(window);
                self.hover_hit = Some(hit);
                self.hover_rect = Some(rect);
                self.hover_elapsed_ms = 0;
            }
            self.update_tick_cadence(host);
        }
    }

    fn on_dock_mouse_up<H: SessionHost>(
        &mut self,
        host: &mut H,
        window: DockWindowId,
        x: i32,
        y: i32,
        button: MouseButton,
    ) -> ControlFlow {
        if button != MouseButton::Left {
            return ControlFlow::Continue;
        }

        if self.active_drag.is_some() {
            return self.finish_drag_on_button_release(host);
        }

        let pressed = self.render_state.pressed.take();
        let pressed_win = self.pressed_window.take();
        if pressed.is_some() {
            let _ = self.repaint_window(host, pressed_win.unwrap_or(window));
        }

        if let (Some(p_hit), Some(p_win)) = (pressed, pressed_win) {
            if p_win == window {
                let (lx, ly) = self.client_to_logical(window, x, y);
                if let Some(hit) = self.skin.hit_test_window(
                    dock_to_wsz_kind(window),
                    &self.render_state,
                    lx,
                    ly,
                ) {
                    if same_tooltip_kind(p_hit, hit) {
                        return self.execute_classic_click(host, hit);
                    }
                }
            }
        }
        ControlFlow::Continue
    }

    fn execute_classic_click<H: SessionHost>(&mut self, host: &mut H, hit: ClassicHit) -> ControlFlow {
        let action = match hit {
            ClassicHit::CloseWindow => EngineAction::Quit,
            ClassicHit::MinimizeWindow => {
                host.minimize_window(DockWindowId::Main);
                EngineAction::MinimizeWindow
            }
            ClassicHit::ToggleShade => {
                let next_shade = !self.dock.main.shaded;
                let dpi = host.dpi_scale_for(DockWindowId::Main);
                self.dock
                    .set_window_shaded(DockWindowId::Main, next_shade, dpi);
                self.render_state.shade_mode = next_shade;
                self.clear_tooltip_state();
                let _ = self.sync_all_window_bounds(host);
                let _ = self.apply_region_for(host, DockWindowId::Main);
                let _ = self.repaint_window(host, DockWindowId::Main);
                let flow = self.dispatch_action(host, EngineAction::DockLayoutChanged(self.dock.clone()));
                if flow == ControlFlow::Exit {
                    return ControlFlow::Exit;
                }
                EngineAction::ToggleShade
            }
            ClassicHit::ToggleEq => {
                let next = !self.dock.eq.visible;
                self.set_eq_visible(host, next);
                let flow = self.dispatch_action(host, EngineAction::DockLayoutChanged(self.dock.clone()));
                if flow == ControlFlow::Exit {
                    return ControlFlow::Exit;
                }
                EngineAction::ToggleEq
            }
            ClassicHit::ToggleEqShade => {
                let next_shade = !self.dock.eq.shaded;
                let dpi = host.dpi_scale_for(DockWindowId::Eq);
                self.dock.set_window_shaded(DockWindowId::Eq, next_shade, dpi);
                self.render_state.eq_shaded = next_shade;
                self.clear_tooltip_state();
                let _ = self.sync_all_window_bounds(host);
                let _ = self.apply_region_for(host, DockWindowId::Eq);
                let _ = self.repaint_window(host, DockWindowId::Eq);
                let flow = self.dispatch_action(host, EngineAction::DockLayoutChanged(self.dock.clone()));
                if flow == ControlFlow::Exit {
                    return ControlFlow::Exit;
                }
                EngineAction::ToggleEqShade
            }
            ClassicHit::TogglePl => {
                let next = !self.dock.playlist.visible;
                self.set_pl_visible(host, next);
                let flow = self.dispatch_action(host, EngineAction::DockLayoutChanged(self.dock.clone()));
                if flow == ControlFlow::Exit {
                    return ControlFlow::Exit;
                }
                EngineAction::TogglePl
            }
            ClassicHit::TogglePlShade => {
                let next_shade = !self.dock.playlist.shaded;
                let dpi = host.dpi_scale_for(DockWindowId::Playlist);
                self.dock
                    .set_window_shaded(DockWindowId::Playlist, next_shade, dpi);
                self.render_state.pl_shaded = next_shade;
                self.clear_tooltip_state();
                let _ = self.sync_all_window_bounds(host);
                let _ = self.repaint_window(host, DockWindowId::Playlist);
                let flow = self.dispatch_action(host, EngineAction::DockLayoutChanged(self.dock.clone()));
                if flow == ControlFlow::Exit {
                    return ControlFlow::Exit;
                }
                EngineAction::TogglePlShade
            }
            ClassicHit::ToggleLyrics => {
                let next = !self.dock.lyrics.visible;
                self.set_lyrics_visible(host, next);
                let flow = self.dispatch_action(host, EngineAction::DockLayoutChanged(self.dock.clone()));
                if flow == ControlFlow::Exit {
                    return ControlFlow::Exit;
                }
                EngineAction::ToggleLyrics
            }
            ClassicHit::ToggleLyricsShade => {
                let next_shade = !self.dock.lyrics.shaded;
                let dpi = host.dpi_scale_for(DockWindowId::Lyrics);
                self.dock
                    .set_window_shaded(DockWindowId::Lyrics, next_shade, dpi);
                self.render_state.lyrics_shaded = next_shade;
                self.clear_tooltip_state();
                let _ = self.sync_all_window_bounds(host);
                let _ = self.repaint_window(host, DockWindowId::Lyrics);
                let flow = self.dispatch_action(host, EngineAction::DockLayoutChanged(self.dock.clone()));
                if flow == ControlFlow::Exit {
                    return ControlFlow::Exit;
                }
                EngineAction::ToggleLyricsShade
            }
            ClassicHit::CloseLyrics => {
                self.set_lyrics_visible(host, false);
                let flow = self.dispatch_action(host, EngineAction::DockLayoutChanged(self.dock.clone()));
                if flow == ControlFlow::Exit {
                    return ControlFlow::Exit;
                }
                EngineAction::CloseLyrics
            }
            ClassicHit::LyricsLine(idx) => EngineAction::LyricsLineClick(idx),
            ClassicHit::LyricsScroll(delta) => EngineAction::LyricsScroll(delta),
            ClassicHit::Prev => EngineAction::Prev,
            ClassicHit::Play => EngineAction::Play,
            ClassicHit::Pause => EngineAction::Pause,
            ClassicHit::Stop => EngineAction::Stop,
            ClassicHit::Next => EngineAction::Next,
            ClassicHit::Eject => EngineAction::Eject,
            ClassicHit::Shuffle => EngineAction::ToggleShuffle,
            ClassicHit::Repeat => EngineAction::ToggleRepeat,
            ClassicHit::ToggleVis => EngineAction::ToggleVis,
            ClassicHit::ToggleTimeMode => EngineAction::ToggleTimeMode,
            ClassicHit::SetMono(m) => EngineAction::SetMono(m),
            ClassicHit::ClutterInfo => EngineAction::ClutterInfo,
            ClassicHit::ClutterDoubleSize => {
                let target = if self.dock.scale_percent == 200 {
                    100
                } else {
                    200
                };
                self.apply_scale_and_notify(host, target);
                EngineAction::ClutterDoubleSize
            }
            ClassicHit::MainMenu => EngineAction::MainMenu,
            ClassicHit::EqToggleOn => EngineAction::EqToggleOn,
            ClassicHit::EqToggleAuto => EngineAction::EqToggleAuto,
            ClassicHit::EqPresets => EngineAction::EqPresets,
            ClassicHit::PlaylistRow(idx) => EngineAction::PlaylistRowClick(idx),
            ClassicHit::PlaylistScroll(delta) => EngineAction::PlaylistScroll(delta),
            ClassicHit::PlTab(tab) => EngineAction::PlTabSelected(tab),
            ClassicHit::PlBreadcrumbBack => EngineAction::PlBreadcrumbBack,
            ClassicHit::PlBreadcrumbPlayAll => EngineAction::PlBreadcrumbPlayAll,
            ClassicHit::PlSearchBox => EngineAction::PlSearchFocusChanged(true),
            ClassicHit::PlSearchSubmit => EngineAction::PlSearchSubmitted,
            ClassicHit::PlAdd => EngineAction::PlAdd,
            ClassicHit::PlRem => EngineAction::PlRem,
            ClassicHit::PlSel => EngineAction::PlSel,
            ClassicHit::PlMisc => EngineAction::PlMisc,
            ClassicHit::PlListOpts => EngineAction::PlListOpts,
            _ => return ControlFlow::Continue,
        };
        self.dispatch_action(host, action)
    }

    fn on_dock_mouse_wheel<H: SessionHost>(
        &mut self,
        host: &mut H,
        window: DockWindowId,
        delta_y: f32,
    ) -> ControlFlow {
        if delta_y.abs() < f32::EPSILON {
            return ControlFlow::Continue;
        }
        let action = match window {
            DockWindowId::Playlist => {
                let lines = if delta_y > 0.0 { -2 } else { 2 };
                EngineAction::PlaylistScroll(lines)
            }
            DockWindowId::Main => {
                let step = if delta_y > 0.0 { 0.05 } else { -0.05 };
                EngineAction::Volume((self.render_state.volume + step).clamp(0.0, 1.0))
            }
            DockWindowId::Eq => {
                let step = if delta_y > 0.0 { 1.0 } else { -1.0 };
                EngineAction::EqPreamp((self.render_state.eq_preamp_db + step).clamp(-12.0, 12.0))
            }
            DockWindowId::Lyrics => {
                let lines = if delta_y > 0.0 { -2 } else { 2 };
                EngineAction::LyricsScroll(lines)
            }
        };
        self.dispatch_action(host, action)
    }

    fn on_key_down<H: SessionHost>(
        &mut self,
        host: &mut H,
        _dock_window: Option<DockWindowId>,
        key: KeyCode,
        modifiers: Modifiers,
    ) -> ControlFlow {
        if key == KeyCode::Escape {
            if self.active_drag.is_some() {
                self.cancel_active_drag(host);
                return ControlFlow::Continue;
            }
            if self.popup_layout.is_some() {
                return self.dispatch_action(host, EngineAction::DialogDismissed);
            }
            if self.render_state.pl_search_focused {
                return self.dispatch_action(host, EngineAction::PlSearchFocusChanged(false));
            }
        }

        // Focused TextInput inside active Popup takes priority for editing keys & Ctrl+V paste.
        if let Some((input_id, submit_id)) = self
            .popup_layout
            .as_ref()
            .and_then(|l| l.focused_input())
            .map(|(a, b)| (a.to_string(), b.to_string()))
        {
            if modifiers.ctrl && !modifiers.alt && key == KeyCode::Char('v') {
                if let Some(text) = host.get_clipboard_text() {
                    return self.dispatch_action(
                        host,
                        EngineAction::DialogInputPaste { id: input_id, text },
                    );
                }
                return ControlFlow::Continue;
            }
            match key {
                KeyCode::Backspace => {
                    return self.dispatch_action(host, EngineAction::DialogInputBackspace(input_id));
                }
                KeyCode::Enter => {
                    return self.dispatch_action(
                        host,
                        EngineAction::DialogInputSubmit {
                            id: input_id,
                            submit_id,
                        },
                    );
                }
                _ => return ControlFlow::Continue,
            }
        }

        // Playlist inline search box editing & Ctrl+V paste.
        if self.render_state.pl_search_focused {
            if modifiers.ctrl && !modifiers.alt && key == KeyCode::Char('v') {
                if let Some(text) = host.get_clipboard_text() {
                    return self.dispatch_action(host, EngineAction::PlSearchPaste(text));
                }
                return ControlFlow::Continue;
            }
            match key {
                KeyCode::Backspace => {
                    return self.dispatch_action(host, EngineAction::PlSearchBackspace);
                }
                KeyCode::Enter => {
                    return self.dispatch_action(host, EngineAction::PlSearchSubmitted);
                }
                _ => return ControlFlow::Continue,
            }
        }

        // Global Ctrl scale shortcuts
        if modifiers.ctrl && !modifiers.alt {
            match key {
                KeyCode::Char('=') | KeyCode::Char('+') => {
                    let next = self
                        .dock
                        .scale_percent
                        .saturating_add(25)
                        .min(MAX_SCALE_PERCENT);
                    self.apply_scale_and_notify(host, next);
                    return ControlFlow::Continue;
                }
                KeyCode::Char('-') => {
                    let next = self
                        .dock
                        .scale_percent
                        .saturating_sub(25)
                        .max(MIN_SCALE_PERCENT);
                    self.apply_scale_and_notify(host, next);
                    return ControlFlow::Continue;
                }
                KeyCode::Char('0') => {
                    self.apply_scale_and_notify(host, DEFAULT_SCALE_PERCENT);
                    return ControlFlow::Continue;
                }
                KeyCode::Char('d') => {
                    let target = if self.dock.scale_percent == 200 {
                        100
                    } else {
                        200
                    };
                    self.apply_scale_and_notify(host, target);
                    return ControlFlow::Continue;
                }
                _ => {}
            }
        }

        // Engine display toggles when no text input or popup is focused
        if !modifiers.ctrl && !modifiers.alt && self.popup_layout.is_none() {
            match key {
                KeyCode::Char('g') if self.active_drag.is_none() => {
                    self.move_resize_mode = match self.move_resize_mode {
                        MoveResizeMode::Ghost => MoveResizeMode::FastLive,
                        MoveResizeMode::FastLive => MoveResizeMode::Ghost,
                    };
                    return self.dispatch_action(
                        host,
                        EngineAction::MoveResizeModeChanged(self.move_resize_mode),
                    );
                }
                KeyCode::Char('f') => {
                    self.scale_quality = match self.scale_quality {
                        ScaleQuality::Smooth => ScaleQuality::Crisp,
                        ScaleQuality::Crisp => ScaleQuality::Smooth,
                    };
                    let _ = self.present_all_existing_surfaces(host);
                    return self.dispatch_action(
                        host,
                        EngineAction::ScaleQualityChanged(self.scale_quality),
                    );
                }
                _ => {}
            }
        }

        self.dispatch_action(host, EngineAction::KeyShortcut { key, modifiers })
    }

    fn on_char_input<H: SessionHost>(&mut self, host: &mut H, ch: char) -> ControlFlow {
        if ch.is_control() {
            return ControlFlow::Continue;
        }
        if let Some((input_id, _)) = self
            .popup_layout
            .as_ref()
            .and_then(|l| l.focused_input())
            .map(|(a, b)| (a.to_string(), b.to_string()))
        {
            return self.dispatch_action(host, EngineAction::DialogInputChar { id: input_id, ch });
        }
        if self.render_state.pl_search_focused {
            return self.dispatch_action(host, EngineAction::PlSearchChar(ch));
        }
        ControlFlow::Continue
    }

    fn finish_drag_on_button_release<H: SessionHost>(&mut self, host: &mut H) -> ControlFlow {
        let Some(drag) = self.active_drag.take() else {
            return ControlFlow::Continue;
        };
        host.release_capture();
        let _ = host.hide_ghost_outline();

        match drag {
            ActiveDrag::MoveWindow { last_preview, .. } => {
                if self.move_resize_mode == MoveResizeMode::Ghost {
                    self.dock.apply_positions(&last_preview);
                    let mut updates: Vec<(DockWindowId, ScreenRect, bool)> =
                        Vec::with_capacity(last_preview.len());
                    for &(wid, rect) in &last_preview {
                        updates.push((wid, rect, self.dock.window(wid).visible));
                    }
                    let _ = host.defer_move_resize(&updates);
                }
                self.dispatch_action(host, EngineAction::DockLayoutChanged(self.dock.clone()))
            }
            ActiveDrag::ResizeScale {
                initial_layout,
                pending_scale,
                ..
            } => {
                if self.move_resize_mode == MoveResizeMode::Ghost {
                    let dpi = host.dpi_scale_for(DockWindowId::Main);
                    let mut next = initial_layout;
                    next.apply_scale_percent(pending_scale, dpi);
                    self.dock = next;
                    self.clear_tooltip_state();
                    let _ = self.sync_all_window_bounds(host);
                    let _ = self.apply_all_regions(host);
                    let _ = self.repaint_all(host);
                }
                let flow = self.dispatch_action(host, EngineAction::ScaleChanged(self.dock.scale_percent));
                if flow == ControlFlow::Exit {
                    return ControlFlow::Exit;
                }
                self.dispatch_action(host, EngineAction::DockLayoutChanged(self.dock.clone()))
            }
            ActiveDrag::ResizePlHeight {
                initial_layout,
                pending_pl_height,
                ..
            } => {
                if self.move_resize_mode == MoveResizeMode::Ghost {
                    let dpi = host.dpi_scale_for(DockWindowId::Playlist);
                    let mut next = initial_layout;
                    next.apply_pl_height(pending_pl_height, dpi);
                    self.dock = next;
                    self.render_state.pl_height = pending_pl_height;
                    let _ = self.sync_all_window_bounds(host);
                    let _ = self.repaint_window(host, DockWindowId::Playlist);
                }
                let flow =
                    self.dispatch_action(host, EngineAction::PlHeightChanged(self.dock.pl_height));
                if flow == ControlFlow::Exit {
                    return ControlFlow::Exit;
                }
                self.dispatch_action(host, EngineAction::DockLayoutChanged(self.dock.clone()))
            }
            ActiveDrag::ResizePlCorner {
                initial_layout,
                pending_w,
                pending_h,
                ..
            } => {
                if self.move_resize_mode == MoveResizeMode::Ghost {
                    let dpi = host.dpi_scale_for(DockWindowId::Playlist);
                    let mut next = initial_layout;
                    next.apply_pl_size(pending_w, pending_h, dpi);
                    self.dock = next;
                    self.render_state.pl_width = pending_w;
                    self.render_state.pl_height = pending_h;
                    let _ = self.sync_all_window_bounds(host);
                    let _ = self.repaint_window(host, DockWindowId::Playlist);
                }
                let flow = self.dispatch_action(
                    host,
                    EngineAction::PlSizeChanged {
                        width: self.dock.pl_width,
                        height: self.dock.pl_height,
                    },
                );
                if flow == ControlFlow::Exit {
                    return ControlFlow::Exit;
                }
                self.dispatch_action(host, EngineAction::DockLayoutChanged(self.dock.clone()))
            }
            ActiveDrag::ResizeLyricsCorner {
                initial_layout,
                pending_w,
                pending_h,
                ..
            } => {
                if self.move_resize_mode == MoveResizeMode::Ghost {
                    let dpi = host.dpi_scale_for(DockWindowId::Lyrics);
                    let mut next = initial_layout;
                    next.apply_lyrics_size(pending_w, pending_h, dpi);
                    self.dock = next;
                    self.render_state.lyrics_width = pending_w;
                    self.render_state.lyrics_height = pending_h;
                    let _ = self.sync_all_window_bounds(host);
                    let _ = self.repaint_window(host, DockWindowId::Lyrics);
                }
                let flow = self.dispatch_action(
                    host,
                    EngineAction::LyricsSizeChanged {
                        width: self.dock.lyrics_width,
                        height: self.dock.lyrics_height,
                    },
                );
                if flow == ControlFlow::Exit {
                    return ControlFlow::Exit;
                }
                self.dispatch_action(host, EngineAction::DockLayoutChanged(self.dock.clone()))
            }
            ActiveDrag::SliderDrag { window, .. } => {
                self.render_state.pressed = None;
                self.pressed_window = None;
                let _ = self.repaint_window(host, window);
                ControlFlow::Continue
            }
            ActiveDrag::PopupMove { .. } => ControlFlow::Continue,
        }
    }

    fn cancel_active_drag<H: SessionHost>(&mut self, host: &mut H) {
        let Some(drag) = self.active_drag.take() else {
            return;
        };
        host.release_capture();
        let _ = host.hide_ghost_outline();

        match drag {
            ActiveDrag::MoveWindow { initial_layout, .. } => {
                if self.move_resize_mode == MoveResizeMode::FastLive {
                    self.dock = initial_layout;
                    let _ = self.sync_all_window_bounds(host);
                }
            }
            ActiveDrag::ResizeScale { initial_layout, .. } => {
                if self.move_resize_mode == MoveResizeMode::FastLive {
                    self.dock = initial_layout;
                    let _ = self.sync_all_window_bounds(host);
                    let _ = self.apply_all_regions(host);
                    let _ = self.repaint_all(host);
                }
            }
            ActiveDrag::ResizePlHeight {
                initial_layout,
                start_pl_height,
                ..
            } => {
                if self.move_resize_mode == MoveResizeMode::FastLive {
                    self.dock = initial_layout;
                    self.render_state.pl_height = start_pl_height;
                    let _ = self.sync_all_window_bounds(host);
                    let _ = self.repaint_window(host, DockWindowId::Playlist);
                }
            }
            ActiveDrag::ResizePlCorner {
                initial_layout,
                start_w,
                start_h,
                ..
            } => {
                if self.move_resize_mode == MoveResizeMode::FastLive {
                    self.dock = initial_layout;
                    self.render_state.pl_width = start_w;
                    self.render_state.pl_height = start_h;
                    let _ = self.sync_all_window_bounds(host);
                    let _ = self.repaint_window(host, DockWindowId::Playlist);
                }
            }
            ActiveDrag::ResizeLyricsCorner {
                initial_layout,
                start_w,
                start_h,
                ..
            } => {
                if self.move_resize_mode == MoveResizeMode::FastLive {
                    self.dock = initial_layout;
                    self.render_state.lyrics_width = start_w;
                    self.render_state.lyrics_height = start_h;
                    let _ = self.sync_all_window_bounds(host);
                    let _ = self.repaint_window(host, DockWindowId::Lyrics);
                }
            }
            ActiveDrag::SliderDrag { window, .. } => {
                self.render_state.pressed = None;
                self.pressed_window = None;
                let _ = self.repaint_window(host, window);
            }
            ActiveDrag::PopupMove { initial_rect, .. } => {
                self.popup_rect = Some(initial_rect);
                let _ = host.show_popup(initial_rect, &self.popup_surf, self.scale_quality);
            }
        }
    }

    fn apply_scale_and_notify<H: SessionHost>(&mut self, host: &mut H, new_scale: u16) {
        let clamped = new_scale.clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT);
        let dpi = host.dpi_scale_for(DockWindowId::Main);
        self.dock.apply_scale_percent(clamped, dpi);
        let monitors = host.monitor_work_areas();
        self.dock.ensure_on_screen(&monitors);
        self.clear_tooltip_state();
        let _ = self.sync_all_window_bounds(host);
        let _ = self.apply_all_regions(host);
        let _ = self.repaint_all(host);
        let _ = self.dispatch_action(host, EngineAction::ScaleChanged(clamped));
        let _ = self.dispatch_action(host, EngineAction::DockLayoutChanged(self.dock.clone()));
    }

    fn set_eq_visible<H: SessionHost>(&mut self, host: &mut H, visible: bool) {
        if !visible
            && (self.hover_win == Some(DockWindowId::Eq)
                || self.tooltip_window == Some(DockWindowId::Eq))
        {
            self.clear_tooltip_state();
        }
        self.dock.eq.visible = visible;
        self.render_state.show_eq = visible;
        let _ = self.sync_all_window_bounds(host);
        if visible {
            let _ = self.apply_region_for(host, DockWindowId::Eq);
            let _ = self.repaint_window(host, DockWindowId::Eq);
        }
        let _ = self.repaint_window(host, DockWindowId::Main);
    }

    fn set_pl_visible<H: SessionHost>(&mut self, host: &mut H, visible: bool) {
        if !visible
            && (self.hover_win == Some(DockWindowId::Playlist)
                || self.tooltip_window == Some(DockWindowId::Playlist))
        {
            self.clear_tooltip_state();
        }
        self.dock.playlist.visible = visible;
        self.render_state.show_pl = visible;
        let _ = self.sync_all_window_bounds(host);
        if visible {
            let _ = self.repaint_window(host, DockWindowId::Playlist);
        }
        let _ = self.repaint_window(host, DockWindowId::Main);
    }

    fn set_lyrics_visible<H: SessionHost>(&mut self, host: &mut H, visible: bool) {
        if !visible
            && (self.hover_win == Some(DockWindowId::Lyrics)
                || self.tooltip_window == Some(DockWindowId::Lyrics))
        {
            self.clear_tooltip_state();
        }
        self.dock.lyrics.visible = visible;
        self.render_state.show_lyrics = visible;
        if visible {
            self.dock.ensure_on_screen(&self.monitors_cache);
        }
        let _ = self.sync_all_window_bounds(host);
        if visible {
            let _ = self.repaint_window(host, DockWindowId::Lyrics);
        }
    }

    fn active_drag_window(&self) -> Option<DockWindowId> {
        match self.active_drag {
            Some(ActiveDrag::MoveWindow { id, .. }) => Some(id),
            Some(ActiveDrag::ResizeScale { source_win, .. }) => Some(source_win),
            Some(ActiveDrag::ResizePlHeight { .. }) | Some(ActiveDrag::ResizePlCorner { .. }) => {
                Some(DockWindowId::Playlist)
            }
            Some(ActiveDrag::ResizeLyricsCorner { .. }) => Some(DockWindowId::Lyrics),
            Some(ActiveDrag::SliderDrag { window, .. }) => Some(window),
            Some(ActiveDrag::PopupMove { .. }) | None => None,
        }
    }

    fn clear_pressed_on<H: SessionHost>(&mut self, host: &mut H, window: DockWindowId) {
        if self.render_state.pressed.is_some() && self.pressed_window == Some(window) {
            self.render_state.pressed = None;
            self.pressed_window = None;
            let _ = self.repaint_window(host, window);
        }
    }

    fn update_tick_cadence<H: SessionHost>(&self, host: &mut H) {
        let vis_running = self.is_playing || self.has_nonzero_vis_energy();
        let waiting_tooltip =
            self.active_drag.is_none() && self.hover_hit.is_some() && !self.tooltip_visible;
        let ms = if vis_running || waiting_tooltip {
            VIS_TICK_MS
        } else if self.marquee_needs_scroll() {
            MARQUEE_TICK_MS
        } else {
            u32::MAX
        };
        host.set_tick_interval_ms(ms);
    }

    fn marquee_needs_scroll(&self) -> bool {
        self.render_state.track_marquee.chars().count() * 5 > MARQUEE_WIDTH as usize
    }

    fn has_nonzero_vis_energy(&self) -> bool {
        self.render_state
            .spectrum_bars
            .iter()
            .chain(self.render_state.spectrum_peaks.iter())
            .any(|&v| v > 0.005)
    }

    fn present_vis_only<H: SessionHost>(&mut self, host: &mut H) {
        if self.main_surf.width < WINAMP_WIDTH || self.main_surf.height < MAIN_HEIGHT {
            return;
        }
        let dirty = DirtyRect::new(VIS_X, VIS_Y, VIS_WIDTH, VIS_HEIGHT);
        if self.modern_mode {
            draw_modern_vis_in_place(&mut self.main_surf, &self.render_state, &self.ui_colors);
        } else {
            self.skin.blit_vis_bgra(
                self.render_state.vis_mode,
                &self.render_state.spectrum_bars,
                &self.render_state.spectrum_peaks,
                &self.render_state.oscilloscope,
                &mut self.main_surf.pixels,
                WINAMP_WIDTH as usize,
                VIS_X as usize,
                VIS_Y as usize,
            );
        }
        self.reapply_tooltip_if_overlapping(DockWindowId::Main, dirty);
        let _ = host.present_surface(DockWindowId::Main, &self.main_surf, dirty, self.scale_quality);
    }

    fn present_marquee_only<H: SessionHost>(&mut self, host: &mut H) {
        if self.main_surf.width < WINAMP_WIDTH || self.main_surf.height < MAIN_HEIGHT {
            return;
        }
        let dirty = if self.modern_mode {
            draw_modern_marquee_in_place(&mut self.main_surf, &self.render_state, &self.ui_colors);
            DirtyRect::new(111, 26, 153, 8)
        } else {
            self.skin.blit_marquee_bgra(
                &self.render_state.track_marquee,
                self.render_state.marquee_offset,
                &mut self.main_surf.pixels,
                WINAMP_WIDTH as usize,
                MARQUEE_X as usize,
                MARQUEE_Y as usize,
            );
            DirtyRect::new(MARQUEE_X, MARQUEE_Y, MARQUEE_WIDTH, MARQUEE_HEIGHT)
        };
        self.reapply_tooltip_if_overlapping(DockWindowId::Main, dirty);
        let _ = host.present_surface(DockWindowId::Main, &self.main_surf, dirty, self.scale_quality);
    }

    fn reapply_tooltip_if_overlapping(&mut self, window: DockWindowId, dirty: DirtyRect) {
        if !self.tooltip_visible || self.tooltip_window != Some(window) {
            return;
        }
        let Some(tr) = self.tooltip_rect else {
            return;
        };
        let tr_dirty = DirtyRect::new(
            tr.x.max(0) as u32,
            tr.y.max(0) as u32,
            tr.w.max(0) as u32,
            tr.h.max(0) as u32,
        );
        if tr_dirty.intersect(dirty).is_empty() {
            return;
        }
        if let (Some(hit), Some(anchor)) = (self.hover_hit, self.hover_rect) {
            if let Some(label) = tooltip_label_for(hit, &self.render_state) {
                let colors = self.ui_colors;
                let surf = self.surface_mut(window);
                let _ = draw_tooltip_pill(surf, anchor, label, &colors);
            }
        }
    }

    fn logical_width_for(&self, id: DockWindowId) -> u32 {
        match id {
            DockWindowId::Main | DockWindowId::Eq => WINAMP_WIDTH,
            DockWindowId::Playlist => snap_pl_width(self.dock.pl_width),
            DockWindowId::Lyrics => snap_pl_width(self.dock.lyrics_width),
        }
    }

    fn logical_height_for(&self, id: DockWindowId) -> u32 {
        match id {
            DockWindowId::Main => {
                if self.render_state.shade_mode {
                    SHADE_HEIGHT
                } else {
                    MAIN_HEIGHT
                }
            }
            DockWindowId::Eq => {
                if self.render_state.eq_shaded {
                    SHADE_HEIGHT
                } else {
                    EQ_HEIGHT
                }
            }
            DockWindowId::Playlist => {
                if self.render_state.pl_shaded {
                    SHADE_HEIGHT
                } else {
                    self.dock.pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT)
                }
            }
            DockWindowId::Lyrics => {
                if self.render_state.lyrics_shaded {
                    SHADE_HEIGHT
                } else {
                    self.dock
                        .lyrics_height
                        .clamp(LYRICS_MIN_HEIGHT, LYRICS_MAX_HEIGHT)
                }
            }
        }
    }

    fn client_to_logical(&self, id: DockWindowId, x: i32, y: i32) -> (f32, f32) {
        let rect = self.dock.window(id).rect;
        let log_w = self.logical_width_for(id) as f32;
        let log_h = self.logical_height_for(id) as f32;
        let lx = (x as f32) * log_w / (rect.w.max(1) as f32);
        let ly = (y as f32) * log_h / (rect.h.max(1) as f32);
        (lx, ly)
    }

    fn resolve_screen_cursor<H: SessionHost>(
        &self,
        host: &H,
        window: DockWindowId,
        client_x: i32,
        client_y: i32,
    ) -> (i32, i32) {
        if let Some(pt) = host.cursor_screen_pos() {
            pt
        } else {
            let r = self.dock.window(window).rect;
            (r.x.saturating_add(client_x), r.y.saturating_add(client_y))
        }
    }

    fn accent_rgb(&self) -> [u8; 3] {
        if self.modern_mode {
            GhostOutlineSpec::DEFAULT_ACCENT_RGB
        } else {
            [
                self.palette.accent[0],
                self.palette.accent[1],
                self.palette.accent[2],
            ]
        }
    }

    fn sync_all_window_bounds<H: SessionHost>(&self, host: &mut H) -> Result<(), HostError> {
        let updates = [
            (DockWindowId::Main, self.dock.main.rect, self.dock.main.visible),
            (DockWindowId::Eq, self.dock.eq.rect, self.dock.eq.visible),
            (
                DockWindowId::Playlist,
                self.dock.playlist.rect,
                self.dock.playlist.visible,
            ),
            (
                DockWindowId::Lyrics,
                self.dock.lyrics.rect,
                self.dock.lyrics.visible,
            ),
        ];
        host.defer_move_resize(&updates)
    }

    fn apply_all_regions<H: SessionHost>(&self, host: &mut H) -> Result<(), HostError> {
        self.apply_region_for(host, DockWindowId::Main)?;
        self.apply_region_for(host, DockWindowId::Eq)?;
        self.apply_region_for(host, DockWindowId::Playlist)?;
        self.apply_region_for(host, DockWindowId::Lyrics)?;
        Ok(())
    }

    fn apply_region_for<H: SessionHost>(
        &self,
        host: &mut H,
        window: DockWindowId,
    ) -> Result<(), HostError> {
        if self.modern_mode {
            return host.set_window_region(window, None);
        }
        let kind = dock_to_wsz_kind(window);
        let shaded = match window {
            DockWindowId::Main => self.render_state.shade_mode,
            DockWindowId::Eq => self.render_state.eq_shaded,
            DockWindowId::Playlist => self.render_state.pl_shaded,
            DockWindowId::Lyrics => self.render_state.lyrics_shaded,
        };
        if let Some((mask, mw, mh)) = self.skin.region_mask_for(kind, shaded) {
            let r = self.dock.window(window).rect;
            let rects = region_mask_to_rects(mask, mw, mh, r.w.max(1) as u32, r.h.max(1) as u32);
            host.set_window_region(window, Some(&rects))
        } else {
            host.set_window_region(window, None)
        }
    }

    fn repaint_all<H: SessionHost>(&mut self, host: &mut H) -> Result<(), HostError> {
        for id in DockWindowId::ALL {
            if self.dock.window(id).visible {
                self.repaint_window(host, id)?;
            }
        }
        Ok(())
    }

    fn present_all_existing_surfaces<H: SessionHost>(&mut self, host: &mut H) -> Result<(), HostError> {
        for id in DockWindowId::ALL {
            if self.dock.window(id).visible {
                let bounds = self.surface(id).bounds();
                host.present_surface(id, self.surface(id), bounds, self.scale_quality)?;
            }
        }
        Ok(())
    }

    fn repaint_window<H: SessionHost>(
        &mut self,
        host: &mut H,
        window: DockWindowId,
    ) -> Result<(), HostError> {
        if !self.dock.window(window).visible {
            return Ok(());
        }
        let target_h = self.logical_height_for(window);
        match window {
            DockWindowId::Main => {
                if self.main_surf.width != WINAMP_WIDTH || self.main_surf.height != target_h {
                    self.main_surf.resize_clear(WINAMP_WIDTH, target_h);
                }
                if self.modern_mode {
                    draw_modern_main_window(&mut self.main_surf, &self.render_state);
                } else {
                    let img = self.skin.render_main_window(&self.render_state);
                    WszSkin::blit_rgba_to_bgra(
                        &img,
                        &mut self.main_surf.pixels,
                        WINAMP_WIDTH as usize,
                    );
                    self.main_surf.mark_all_dirty();
                }
                self.stamp_visible_tooltip_on(DockWindowId::Main);
                let dirty = self
                    .main_surf
                    .take_dirty()
                    .unwrap_or_else(|| self.main_surf.bounds());
                host.present_surface(DockWindowId::Main, &self.main_surf, dirty, self.scale_quality)
            }
            DockWindowId::Eq => {
                if self.eq_surf.width != WINAMP_WIDTH || self.eq_surf.height != target_h {
                    self.eq_surf.resize_clear(WINAMP_WIDTH, target_h);
                }
                if self.modern_mode {
                    draw_modern_eq_window(&mut self.eq_surf, &self.render_state);
                } else {
                    let img = self.skin.render_eq_window(&self.render_state);
                    WszSkin::blit_rgba_to_bgra(
                        &img,
                        &mut self.eq_surf.pixels,
                        WINAMP_WIDTH as usize,
                    );
                    self.eq_surf.mark_all_dirty();
                }
                self.stamp_visible_tooltip_on(DockWindowId::Eq);
                let dirty = self
                    .eq_surf
                    .take_dirty()
                    .unwrap_or_else(|| self.eq_surf.bounds());
                host.present_surface(DockWindowId::Eq, &self.eq_surf, dirty, self.scale_quality)
            }
            DockWindowId::Playlist => {
                let target_w = self.logical_width_for(DockWindowId::Playlist);
                if self.pl_surf.width != target_w || self.pl_surf.height != target_h {
                    self.pl_surf.resize_clear(target_w, target_h);
                }
                if self.modern_mode {
                    draw_modern_playlist_window(&mut self.pl_surf, &self.render_state);
                } else {
                    let img = self.skin.render_playlist_window(&self.render_state);
                    WszSkin::blit_rgba_to_bgra(
                        &img,
                        &mut self.pl_surf.pixels,
                        target_w as usize,
                    );
                    self.pl_surf.mark_all_dirty();
                }
                self.stamp_visible_tooltip_on(DockWindowId::Playlist);
                let dirty = self
                    .pl_surf
                    .take_dirty()
                    .unwrap_or_else(|| self.pl_surf.bounds());
                host.present_surface(
                    DockWindowId::Playlist,
                    &self.pl_surf,
                    dirty,
                    self.scale_quality,
                )
            }
            DockWindowId::Lyrics => {
                let target_w = self.logical_width_for(DockWindowId::Lyrics);
                if self.lyrics_surf.width != target_w || self.lyrics_surf.height != target_h {
                    self.lyrics_surf.resize_clear(target_w, target_h);
                }
                let img = self.skin.render_lyrics_window(&self.render_state);
                WszSkin::blit_rgba_to_bgra(
                    &img,
                    &mut self.lyrics_surf.pixels,
                    target_w as usize,
                );
                self.lyrics_surf.mark_all_dirty();
                self.stamp_visible_tooltip_on(DockWindowId::Lyrics);
                let dirty = self
                    .lyrics_surf
                    .take_dirty()
                    .unwrap_or_else(|| self.lyrics_surf.bounds());
                host.present_surface(
                    DockWindowId::Lyrics,
                    &self.lyrics_surf,
                    dirty,
                    self.scale_quality,
                )
            }
        }
    }

    fn stamp_visible_tooltip_on(&mut self, window: DockWindowId) {
        if !self.tooltip_visible || self.tooltip_window != Some(window) {
            return;
        }
        if let (Some(hit), Some(anchor)) = (self.hover_hit, self.hover_rect) {
            if let Some(label) = tooltip_label_for(hit, &self.render_state) {
                let colors = self.ui_colors;
                let pill = {
                    let surf = self.surface_mut(window);
                    draw_tooltip_pill(surf, anchor, label, &colors)
                };
                if !pill.is_empty() {
                    self.tooltip_rect = Some(pill);
                }
            }
        }
    }

    fn reveal_tooltip<H: SessionHost>(
        &mut self,
        host: &mut H,
        window: DockWindowId,
        anchor: ScreenRect,
        label: &str,
    ) {
        if !self.dock.window(window).visible {
            return;
        }
        let colors = self.ui_colors;
        let pill = {
            let surf = self.surface_mut(window);
            let _ = surf.take_dirty();
            draw_tooltip_pill(surf, anchor, label, &colors)
        };
        if !pill.is_empty() {
            let dirty = DirtyRect::new(
                pill.x.max(0) as u32,
                pill.y.max(0) as u32,
                pill.w.max(0) as u32,
                pill.h.max(0) as u32,
            );
            let _ = host.present_surface(window, self.surface(window), dirty, self.scale_quality);
            self.tooltip_visible = true;
            self.tooltip_window = Some(window);
            self.tooltip_rect = Some(pill);
        }
    }

    fn dismiss_hover_tooltip<H: SessionHost>(&mut self, host: &mut H) {
        let was_vis = self.tooltip_visible;
        let prev_win = self.tooltip_window;
        self.clear_tooltip_state();
        if was_vis {
            if let Some(win) = prev_win {
                let _ = self.repaint_window(host, win);
            }
        }
    }

    fn clear_tooltip_state(&mut self) {
        self.hover_win = None;
        self.hover_hit = None;
        self.hover_rect = None;
        self.hover_elapsed_ms = 0;
        self.tooltip_visible = false;
        self.tooltip_window = None;
        self.tooltip_rect = None;
    }

    fn surface(&self, id: DockWindowId) -> &BgraSurface {
        match id {
            DockWindowId::Main => &self.main_surf,
            DockWindowId::Eq => &self.eq_surf,
            DockWindowId::Playlist => &self.pl_surf,
            DockWindowId::Lyrics => &self.lyrics_surf,
        }
    }

    fn surface_mut(&mut self, id: DockWindowId) -> &mut BgraSurface {
        match id {
            DockWindowId::Main => &mut self.main_surf,
            DockWindowId::Eq => &mut self.eq_surf,
            DockWindowId::Playlist => &mut self.pl_surf,
            DockWindowId::Lyrics => &mut self.lyrics_surf,
        }
    }
}

/// Runs a complete native Astoria desktop application using `Win32Host` + `NativeAppDriver`.
pub fn run_native_app<C: NativeAppController>(
    initial_skin: WszSkin,
    initial_dock: DockLayout,
    initial_scale_quality: ScaleQuality,
    initial_move_mode: MoveResizeMode,
    initial_modern: bool,
    controller: C,
) -> Result<(), HostError> {
    let mut host = Win32Host::new();
    host.set_default_scale_quality(initial_scale_quality);
    let mut driver = NativeAppDriver::new(
        initial_skin,
        initial_dock,
        initial_scale_quality,
        initial_move_mode,
        initial_modern,
        controller,
    );
    driver.mount(&mut host)?;
    host.run_event_loop(|h, ev| driver.handle_event(h, ev))
}

fn clamp_rect_to_monitors(rect: ScreenRect, monitors: &[ScreenRect]) -> ScreenRect {
    if monitors.is_empty() {
        return rect;
    }
    let cx = rect.x as i64 + (rect.w as i64) / 2;
    let cy = rect.y as i64 + (rect.h as i64) / 2;
    let target = monitors
        .iter()
        .copied()
        .filter(|m| !m.is_empty())
        .min_by_key(|m| {
            let mx = cx.clamp(m.x as i64, m.right() as i64);
            let my = cy.clamp(m.y as i64, m.bottom() as i64);
            let dx = cx - mx;
            let dy = cy - my;
            dx * dx + dy * dy
        })
        .unwrap_or(monitors[0]);

    let x = if rect.w <= target.w {
        rect.x.clamp(target.x, target.right() - rect.w)
    } else {
        target.x
    };
    let y = if rect.h <= target.h {
        rect.y.clamp(target.y, target.bottom() - rect.h)
    } else {
        target.y
    };
    ScreenRect::new(x, y, rect.w, rect.h)
}

fn compute_popup_screen_rect(
    main_rect: ScreenRect,
    anchor: Option<ScreenRect>,
    w: i32,
    h: i32,
    monitors: &[ScreenRect],
) -> ScreenRect {
    let desired = match anchor {
        Some(a) if a.w <= 0 && a.h <= 0 => ScreenRect::new(a.x, a.y, w, h),
        Some(a) => ScreenRect::new(a.x, a.bottom() + 2, w, h),
        None => ScreenRect::new(main_rect.right() + 4, main_rect.y, w, h),
    };
    clamp_rect_to_monitors(desired, monitors)
}

fn main_visual_key(s: &ClassicRenderState) -> MainVisualKey {
    MainVisualKey {
        play_state: s.play_state,
        elapsed_secs: s.elapsed_secs,
        duration_secs: s.duration_secs,
        time_remaining: s.time_remaining,
        window_active: s.window_active,
        pressed: s.pressed,
        track_marquee: s.track_marquee.clone(),
        bitrate_kbps: s.bitrate_kbps,
        sample_rate_khz: s.sample_rate_khz,
        stereo: s.stereo,
        volume_q: (s.volume * 1000.0).round() as i32,
        balance_q: (s.balance * 1000.0).round() as i32,
        shuffle: s.shuffle,
        repeat: s.repeat,
        show_eq: s.show_eq,
        show_pl: s.show_pl,
        shade_mode: s.shade_mode,
        vis_mode: s.vis_mode,
    }
}

fn eq_visual_key(s: &ClassicRenderState) -> EqVisualKey {
    let mut bands = [0i32; 10];
    for (dst, &src) in bands.iter_mut().zip(s.eq_bands_db.iter()) {
        *dst = (src * 100.0).round() as i32;
    }
    EqVisualKey {
        window_active: s.window_active,
        pressed: s.pressed,
        eq_shaded: s.eq_shaded,
        eq_enabled: s.eq_enabled,
        eq_auto: s.eq_auto,
        eq_preamp_q: (s.eq_preamp_db * 100.0).round() as i32,
        eq_bands_q: bands,
    }
}

fn pl_visual_key(s: &ClassicRenderState) -> PlVisualKey {
    PlVisualKey {
        window_active: s.window_active,
        pressed: s.pressed,
        pl_width: s.pl_width,
        pl_height: s.pl_height,
        pl_shaded: s.pl_shaded,
        elapsed_secs: s.elapsed_secs,
        duration_secs: s.duration_secs,
        time_remaining: s.time_remaining,
        playlist_scroll: s.playlist_scroll,
        pl_nav_enabled: s.pl_nav_enabled,
        pl_active_tab: s.pl_active_tab,
        pl_breadcrumb: s.pl_breadcrumb.clone(),
        pl_search_text: s.pl_search_text.clone(),
        pl_search_focused: s.pl_search_focused,
        rows: s.playlist_rows.iter().map(PlRowKey::from).collect(),
    }
}

fn lyrics_visual_key(s: &ClassicRenderState) -> LyricsVisualKey {
    LyricsVisualKey {
        window_active: s.window_active,
        pressed: s.pressed,
        lyrics_width: s.lyrics_width,
        lyrics_height: s.lyrics_height,
        lyrics_shaded: s.lyrics_shaded,
        lyrics_title: s.lyrics_title.clone(),
        lyrics_lines: s.lyrics_lines.clone(),
        lyrics_active_line: s.lyrics_active_line,
        lyrics_scroll: s.lyrics_scroll,
        lyrics_status: s.lyrics_status.clone(),
    }
}

fn dock_to_wsz_kind(id: DockWindowId) -> WinampWindowKind {
    match id {
        DockWindowId::Main => WinampWindowKind::Main,
        DockWindowId::Eq => WinampWindowKind::Eq,
        DockWindowId::Playlist => WinampWindowKind::Playlist,
        DockWindowId::Lyrics => WinampWindowKind::Lyrics,
    }
}

fn visible_window_rects(dock: &DockLayout) -> Vec<ScreenRect> {
    let mut rects = Vec::with_capacity(4);
    for id in DockWindowId::ALL {
        let st = dock.window(id);
        if st.visible {
            rects.push(st.rect);
        }
    }
    rects
}

fn same_tooltip_kind(a: ClassicHit, b: ClassicHit) -> bool {
    use ClassicHit::*;
    match (a, b) {
        (Volume(_), Volume(_))
        | (Balance(_), Balance(_))
        | (Seek(_), Seek(_))
        | (EqPreamp(_), EqPreamp(_))
        | (PlaylistScroll(_), PlaylistScroll(_)) => true,
        (EqBand(i, _), EqBand(j, _)) => i == j,
        _ => a == b,
    }
}

fn tooltip_label_for(hit: ClassicHit, st: &ClassicRenderState) -> Option<&'static str> {
    match hit {
        ClassicHit::Prev => Some("PREVIOUS"),
        ClassicHit::Play => Some("PLAY (SPACE)"),
        ClassicHit::Pause => Some("PAUSE (SPACE)"),
        ClassicHit::Stop => Some("STOP"),
        ClassicHit::Next => Some("NEXT"),
        ClassicHit::Eject => Some("OPEN / PLAY MENU"),
        ClassicHit::Shuffle => Some(match st.shuffle {
            ClassicShuffleMode::Off => "SHUFFLE: OFF",
            ClassicShuffleMode::On => "SHUFFLE: ON",
            ClassicShuffleMode::Smart => "SMART SHUFFLE",
        }),
        ClassicHit::Repeat => Some(match st.repeat {
            ClassicRepeatMode::Off => "REPEAT: OFF",
            ClassicRepeatMode::All => "REPEAT: ALL",
            ClassicRepeatMode::One => "REPEAT: ONE",
        }),
        ClassicHit::ToggleEq => Some("EQUALIZER"),
        ClassicHit::ToggleEqShade => Some("EQ WINDOWSHADE"),
        ClassicHit::TogglePl => Some("PLAYLIST"),
        ClassicHit::TogglePlShade => Some("PL WINDOWSHADE"),
        ClassicHit::ToggleLyrics => Some("LYRICS (ALT+L)"),
        ClassicHit::ToggleLyricsShade => Some("LYRICS SHADE"),
        ClassicHit::CloseLyrics => Some("CLOSE LYRICS"),
        ClassicHit::ToggleVis => Some("VISUALIZER"),
        ClassicHit::ToggleTimeMode => Some("ELAPSED / REMAINING"),
        ClassicHit::SetMono(true) => Some("MONO"),
        ClassicHit::SetMono(false) => Some("STEREO"),
        ClassicHit::ClutterInfo => Some("LYRICS / INFO"),
        ClassicHit::ClutterDoubleSize => Some("DOUBLE SIZE (CTRL+D)"),
        ClassicHit::MainMenu => Some("ASTORIA MENU"),
        ClassicHit::MinimizeWindow => Some("MINIMIZE"),
        ClassicHit::ToggleShade => Some("WINDOWSHADE"),
        ClassicHit::CloseWindow => Some("EXIT ASTORIA"),
        ClassicHit::Seek(_) => Some("SEEK"),
        ClassicHit::Volume(_) => Some("VOLUME (SCROLL)"),
        ClassicHit::Balance(_) => Some("BALANCE"),
        ClassicHit::EqToggleOn => Some("EQ ON / OFF"),
        ClassicHit::EqToggleAuto => Some("SPOTIFY AUTOPLAY"),
        ClassicHit::EqPresets => Some("CYCLE EQ PRESET"),
        ClassicHit::EqPreamp(_) => Some("PREAMP"),
        ClassicHit::EqBand(_, _) => Some("EQ BAND"),
        ClassicHit::PlAdd => Some("ADD MENU"),
        ClassicHit::PlRem => Some("REMOVE MENU"),
        ClassicHit::PlSel => Some("SORT / VIEW MENU"),
        ClassicHit::PlMisc => Some("SPOTIFY / MISC MENU"),
        ClassicHit::PlListOpts => Some("OPTIONS MENU"),
        ClassicHit::ResizeGrip => Some("DRAG TO SCALE"),
        ClassicHit::ResizePlHeight => Some("DRAG HEIGHT"),
        ClassicHit::ResizePlCorner => Some("RESIZE PLAYLIST"),
        ClassicHit::ResizeLyricsCorner => Some("RESIZE LYRICS"),
        _ => None,
    }
}

fn draw_modern_vis_in_place(surf: &mut BgraSurface, state: &ClassicRenderState, colors: &UiColors) {
    let vx = VIS_X as i32;
    let vy = VIS_Y as i32;
    let vw = VIS_WIDTH as i32;
    let vh = VIS_HEIGHT as i32;
    surf.fill_rect(vx, vy, vw, vh, colors.well_bg);
    let grid = rgb(0x14, 0x18, 0x1B);
    for gy in (vy..vy + vh).step_by(2) {
        for gx in (vx..vx + vw).step_by(2) {
            surf.set_pixel(gx as u32, gy as u32, grid);
        }
    }
    match state.vis_mode {
        ClassicVisMode::Spectrum => {
            for i in 0..19 {
                let bx = vx + (i as i32) * 4;
                let level = state.spectrum_bars[i].clamp(0.0, 1.0);
                let bh = (level * (vh as f32)).round() as i32;
                for dy in 0..bh {
                    let py = vy + vh - 1 - dy;
                    let col = if dy >= 13 {
                        colors.peak_red
                    } else if dy >= 9 {
                        colors.accent
                    } else {
                        colors.accent_alt
                    };
                    surf.fill_rect(bx, py, 3, 1, col);
                }
                let pk = state.spectrum_peaks[i].clamp(0.0, 1.0);
                let py = vy + vh - 1 - (pk * ((vh - 1) as f32)).round() as i32;
                surf.fill_rect(bx, py, 3, 1, colors.accent);
            }
        }
        ClassicVisMode::Oscilloscope => {
            let mut prev_y = vy + vh / 2;
            for (i, &s) in state.oscilloscope.iter().enumerate() {
                let y = (vy + (((1.0 - s.clamp(-1.0, 1.0)) * 0.5) * ((vh - 1) as f32)).round()
                    as i32)
                    .clamp(vy, vy + vh - 1);
                let y0 = y.min(prev_y);
                let y1 = y.max(prev_y);
                for py in y0..=y1 {
                    surf.set_pixel((vx + i as i32) as u32, py as u32, colors.accent_alt);
                }
                prev_y = y;
            }
        }
    }
}

fn draw_modern_marquee_in_place(
    surf: &mut BgraSurface,
    state: &ClassicRenderState,
    colors: &UiColors,
) {
    surf.fill_rect(111, 26, 153, 8, colors.well_bg);
    let title = if state.track_marquee.is_empty() {
        "ASTORIA PRECISION DECK"
    } else {
        state.track_marquee.as_str()
    };
    let char_count = title.chars().count();
    if char_count <= 25 {
        draw_text_5x7_clipped(surf, 111, 26, 264, title, colors.accent, 1);
    } else {
        let char_off = (state.marquee_offset / 6) % (char_count + 4);
        let start_byte = title
            .char_indices()
            .nth(char_off.min(char_count))
            .map_or(title.len(), |(b, _)| b);
        draw_text_5x7_clipped(surf, 111, 26, 264, &title[start_byte..], colors.accent, 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialog::{DialogButton, DialogItem};

    struct MockControllerHost {
        monitors: Vec<ScreenRect>,
        clipboard: Option<String>,
        popup_visible: bool,
        popup_rect: Option<ScreenRect>,
        popup_shows: usize,
        popup_hides: usize,
        popup_dirty_presents: usize,
        dock_presents: Vec<(DockWindowId, DirtyRect)>,
        last_title: String,
        tick_ms: u32,
    }

    impl MockControllerHost {
        fn new() -> Self {
            Self {
                monitors: vec![ScreenRect::new(0, 0, 1920, 1080)],
                clipboard: Some("sk-test-api-key".to_string()),
                popup_visible: false,
                popup_rect: None,
                popup_shows: 0,
                popup_hides: 0,
                popup_dirty_presents: 0,
                dock_presents: Vec::new(),
                last_title: String::new(),
                tick_ms: 16,
            }
        }
    }

    impl SessionHost for MockControllerHost {
        fn create_windows(&mut self, _configs: &[WindowCreateConfig]) -> Result<(), HostError> {
            Ok(())
        }
        fn present_surface(
            &mut self,
            window: DockWindowId,
            _surface: &BgraSurface,
            dirty: DirtyRect,
            _quality: ScaleQuality,
        ) -> Result<(), HostError> {
            self.dock_presents.push((window, dirty));
            Ok(())
        }
        fn set_window_region(
            &mut self,
            _window: DockWindowId,
            _rects: Option<&[ScreenRect]>,
        ) -> Result<(), HostError> {
            Ok(())
        }
        fn defer_move_resize(
            &mut self,
            _updates: &[(DockWindowId, ScreenRect, bool)],
        ) -> Result<(), HostError> {
            Ok(())
        }
        fn show_ghost_outline(&mut self, _spec: &GhostOutlineSpec) -> Result<(), HostError> {
            Ok(())
        }
        fn hide_ghost_outline(&mut self) -> Result<(), HostError> {
            Ok(())
        }
        fn monitor_work_areas(&self) -> Vec<ScreenRect> {
            self.monitors.clone()
        }
        fn dpi_scale_for(&self, _window: DockWindowId) -> f32 {
            1.0
        }
        fn is_primary_mouse_down(&self) -> bool {
            false
        }
        fn cursor_screen_pos(&self) -> Option<(i32, i32)> {
            None
        }
        fn set_capture(&mut self, _window: DockWindowId) {}
        fn release_capture(&mut self) {}
        fn minimize_window(&mut self, _window: DockWindowId) {}
        fn set_window_title(&mut self, _window: DockWindowId, title: &str) -> Result<(), HostError> {
            self.last_title = title.to_string();
            Ok(())
        }
        fn set_tick_interval_ms(&mut self, ms: u32) {
            self.tick_ms = ms;
        }
        fn main_hwnd(&self) -> u64 {
            0x1234
        }
        fn show_popup(
            &mut self,
            rect: ScreenRect,
            _surface: &BgraSurface,
            _quality: ScaleQuality,
        ) -> Result<(), HostError> {
            self.popup_visible = true;
            self.popup_rect = Some(rect);
            self.popup_shows += 1;
            Ok(())
        }
        fn present_popup_dirty(
            &mut self,
            _surface: &BgraSurface,
            _dirty: DirtyRect,
            _quality: ScaleQuality,
        ) -> Result<(), HostError> {
            self.popup_dirty_presents += 1;
            Ok(())
        }
        fn hide_popup(&mut self) {
            self.popup_visible = false;
            self.popup_rect = None;
            self.popup_hides += 1;
        }
        fn get_clipboard_text(&self) -> Option<String> {
            self.clipboard.clone()
        }
        fn set_clipboard_text(&mut self, text: &str) -> bool {
            self.clipboard = Some(text.to_string());
            true
        }
    }

    struct MockApp {
        ready_hwnd: u64,
        actions: Vec<EngineAction>,
        ticks: u32,
        input_value: String,
        snap: EngineRenderSnapshot,
    }

    impl MockApp {
        fn new() -> Self {
            let mut snap = EngineRenderSnapshot::default();
            snap.window_title = "Astoria - Mock".to_string();
            Self {
                ready_hwnd: 0,
                actions: Vec::new(),
                ticks: 0,
                input_value: String::new(),
                snap,
            }
        }

        fn open_key_dialog(&mut self) {
            self.snap.active_popup = Some(DialogSpec::new("API KEY", 220, 80, true).with_items(
                vec![
                    DialogItem::TextInput {
                        id: "key_in".to_string(),
                        placeholder: "PASTE KEY".to_string(),
                        value: self.input_value.clone(),
                        focused: true,
                        masked: true,
                        submit_id: "save".to_string(),
                        submit_label: "SAVE".to_string(),
                    },
                    DialogItem::ButtonRow(vec![DialogButton::new("copy_link", "COPY")]),
                ],
            ));
        }
    }

    impl NativeAppController for MockApp {
        fn on_ready(&mut self, main_hwnd: u64, _wake: HostWakeHandle) {
            self.ready_hwnd = main_hwnd;
        }

        fn on_action(&mut self, action: EngineAction, ctx: &mut EngineContext) -> bool {
            self.actions.push(action.clone());
            match action {
                EngineAction::MainMenu => {
                    self.open_key_dialog();
                }
                EngineAction::DialogInputChar { ch, .. } => {
                    self.input_value.push(ch);
                    self.open_key_dialog();
                }
                EngineAction::DialogInputPaste { text, .. } => {
                    self.input_value.push_str(&text);
                    self.open_key_dialog();
                }
                EngineAction::DialogAction(ref id) if id == "copy_link" => {
                    ctx.set_clipboard_text("https://astoria.example/track/1");
                }
                EngineAction::DialogDismissed => {
                    self.snap.active_popup = None;
                }
                EngineAction::Play => {
                    self.snap.is_playing = true;
                    self.snap.render_state.play_state = ClassicPlayState::Playing;
                    self.snap.spectrum_bars = [0.6; 19];
                }
                EngineAction::Quit => return true,
                _ => {}
            }
            false
        }

        fn poll_tick(&mut self, _dt_ms: u32, _ctx: &mut EngineContext) {
            self.ticks += 1;
        }

        fn snapshot(&mut self) -> &EngineRenderSnapshot {
            &self.snap
        }
    }

    #[test]
    fn controller_seam_drives_popup_clipboard_taskbar_commands_and_vis_dirty_rect() {
        let mut host = MockControllerHost::new();
        let dock = DockLayout::default_stacked(100, 100, 100, 145, 1.0);
        let mut driver = NativeAppDriver::new(
            WszSkin::default_clean_room(),
            dock,
            ScaleQuality::Smooth,
            MoveResizeMode::Ghost,
            false,
            MockApp::new(),
        );

        driver.mount(&mut host).expect("mount");
        assert_eq!(driver.controller.ready_hwnd, 0x1234);
        assert_eq!(host.last_title, "Astoria - Mock");
        assert!(!host.popup_visible);

        // 1. Taskbar WM_COMMAND and TaskbarCreated forward cleanly as EngineActions.
        assert_eq!(
            driver.handle_event(&mut host, HostEvent::TaskbarCreated),
            ControlFlow::Continue
        );
        assert_eq!(
            driver.handle_event(&mut host, HostEvent::WindowCommand(1002)),
            ControlFlow::Continue
        );
        assert!(driver.controller.actions.contains(&EngineAction::TaskbarCreated));
        assert!(driver
            .controller
            .actions
            .contains(&EngineAction::WindowCommand(1002)));

        // 2. Clicking Main Menu button (x=10, y=6) opens transient Popup dialog.
        driver.handle_event(
            &mut host,
            HostEvent::MouseDown {
                window: DockWindowId::Main,
                x: 10,
                y: 6,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        driver.handle_event(
            &mut host,
            HostEvent::MouseUp {
                window: DockWindowId::Main,
                x: 10,
                y: 6,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert!(host.popup_visible);
        assert!(driver.is_popup_visible());
        assert_eq!(host.popup_shows, 1);

        // 3. Typing via CharInput and Ctrl+V paste flow directly into focused Popup TextInput!
        driver.handle_event(&mut host, HostEvent::CharInput('X'));
        driver.handle_event(
            &mut host,
            HostEvent::PopupKeyDown {
                key: KeyCode::Char('v'),
                modifiers: Modifiers {
                    ctrl: true,
                    ..Modifiers::default()
                },
            },
        );
        assert_eq!(driver.controller.input_value, "Xsk-test-api-key");

        // 4. FocusLost on a transient popup dismisses it and calls hide_popup() immediately!
        driver.handle_event(&mut host, HostEvent::PopupFocusLost);
        assert!(!host.popup_visible);
        assert!(!driver.is_popup_visible());
        assert_eq!(host.popup_hides, 1);

        // 5. Clicking Play + firing 16ms tick presents ONLY the 76x16 vis dirty rect!
        driver.handle_event(
            &mut host,
            HostEvent::MouseDown {
                window: DockWindowId::Main,
                x: 48,
                y: 96,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        driver.handle_event(
            &mut host,
            HostEvent::MouseUp {
                window: DockWindowId::Main,
                x: 48,
                y: 96,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        host.dock_presents.clear();
        driver.handle_event(&mut host, HostEvent::Tick { dt_ms: 16 });
        assert_eq!(driver.controller.ticks, 1);
        assert_eq!(
            host.dock_presents,
            vec![(DockWindowId::Main, DirtyRect::new(VIS_X, VIS_Y, VIS_WIDTH, VIS_HEIGHT))]
        );

        // 6. WindowClose on Main returns ControlFlow::Exit cleanly.
        assert_eq!(
            driver.handle_event(
                &mut host,
                HostEvent::WindowClose {
                    window: DockWindowId::Main,
                },
            ),
            ControlFlow::Exit
        );
    }

    #[test]
    fn controller_seam_handles_popup_drag_scroll_right_click_and_context_mutations() {
        struct ContextApp {
            actions: Vec<EngineAction>,
            snap: EngineRenderSnapshot,
        }
        impl NativeAppController for ContextApp {
            fn on_ready(&mut self, _main_hwnd: u64, _wake: HostWakeHandle) {}
            fn on_action(&mut self, action: EngineAction, ctx: &mut EngineContext) -> bool {
                self.actions.push(action.clone());
                if let EngineAction::DialogAction(ref id) = action {
                    if id == "go_modern" {
                        ctx.set_modern_mode(true);
                        ctx.set_scale_percent(150);
                    }
                }
                false
            }
            fn poll_tick(&mut self, _dt_ms: u32, _ctx: &mut EngineContext) {}
            fn snapshot(&mut self) -> &EngineRenderSnapshot {
                &self.snap
            }
        }

        let mut snap = EngineRenderSnapshot::default();
        snap.render_state.playlist_rows = vec![ClassicTrackRow {
            label: "1. Track One".to_string(),
            duration_text: "3:00".to_string(),
            is_current: true,
        }];
        snap.active_popup = Some(
            DialogSpec::new("OPTIONS", 240, 120, false).with_items(vec![
                DialogItem::ButtonRow(vec![DialogButton::new("go_modern", "MODERN")]),
                DialogItem::ScrollRegion {
                    id: "list".to_string(),
                    height: 60,
                    scroll_offset: 0,
                    rows: (0..8)
                        .map(|i| DialogItem::MenuRow {
                            id: format!("item:{i}"),
                            label: format!("Item {i}"),
                            right_label: String::new(),
                            active: false,
                            accent: false,
                            right_actions: Vec::new(),
                        })
                        .collect(),
                },
            ]),
        );

        let mut host = MockControllerHost::new();
        let dock = DockLayout::default_stacked(100, 100, 100, 145, 1.0);
        let mut driver = NativeAppDriver::new(
            WszSkin::default_clean_room(),
            dock,
            ScaleQuality::Smooth,
            MoveResizeMode::Ghost,
            false,
            ContextApp {
                actions: Vec::new(),
                snap,
            },
        );
        driver.mount(&mut host).expect("mount");
        assert!(driver.is_popup_visible());
        let orig_rect = driver.active_popup_rect().expect("popup rect");

        // Drag popup titlebar by (+40, +25)
        driver.handle_event(
            &mut host,
            HostEvent::PopupMouseDown {
                x: 40,
                y: 6,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        driver.handle_event(
            &mut host,
            HostEvent::PopupMouseMove {
                x: 80,
                y: 31,
                modifiers: Modifiers::default(),
            },
        );
        driver.handle_event(
            &mut host,
            HostEvent::PopupMouseUp {
                x: 80,
                y: 31,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(driver.active_popup_rect(), Some(orig_rect.translated(40, 25)));

        // Non-transient popup ignores PopupFocusLost
        driver.handle_event(&mut host, HostEvent::PopupFocusLost);
        assert!(driver.is_popup_visible());

        // Mouse wheel over scroll region emits DialogScroll with region id "list"
        driver.handle_event(
            &mut host,
            HostEvent::PopupMouseWheel {
                x: 50,
                y: 55,
                delta_x: 0.0,
                delta_y: -1.0,
                modifiers: Modifiers::default(),
            },
        );
        assert!(driver.controller.actions.contains(&EngineAction::DialogScroll {
            id: Some("list".to_string()),
            delta: 2,
        }));

        // Right-click a dialog row emits DialogRightClickRow
        driver.handle_event(
            &mut host,
            HostEvent::PopupMouseDown {
                x: 40,
                y: 44,
                button: MouseButton::Right,
                modifiers: Modifiers::default(),
            },
        );
        assert!(driver.controller.actions.iter().any(|a| matches!(
            a,
            EngineAction::DialogRightClickRow { id, .. } if id == "item:0"
        )));

        // Clicking [MODERN] triggers ctx.set_modern_mode(true) + ctx.set_scale_percent(150)
        driver.handle_event(
            &mut host,
            HostEvent::PopupMouseDown {
                x: 40,
                y: 24,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert!(driver.modern_mode);
        assert_eq!(driver.dock.scale_percent, 150);
    }
}
