//! Interactive 3-window Winamp 2.91 magnetic docking session (`NativeWinampSession`).
//!
//! Pure, `#![forbid(unsafe_code)]` controller driving `Main`, `Eq`, and `Playlist` windows
//! across any `SessionHost` backend (`Win32Host` in production, headless mocks in unit tests):
//! - Authentic Winamp 2.91 magnetic docking (`Main` moves transitively docked cluster;
//!   `Eq`/`Playlist` detach independently and snap flush + edge-aligned across monitors).
//! - Both `Ghost` (default, 240Hz/360Hz layered outline) and `FastLive` move/resize modes.
//! - Zero-allocation L1-cache 60fps visualizer (`24, 43, 76, 16`) and 160ms marquee
//!   (`111, 27, 154, 6`) dirty-rect updates that keep animating continuously during drags.
//! - `.wsz` drag-and-drop hot-swapping with instant `SkinUiPalette` re-sampling and
//!   `REGION.TXT` cutout updates (`SetWindowRgn`).
//! - Static button-anchored hover tooltips (`550ms` delay) drawn strictly on hover change.

#![forbid(unsafe_code)]

use std::path::Path;

use astoria_wsz::{
    playlist_visible_rows_for, snap_options_width, snap_pl_width, ClassicHit, ClassicPlayState,
    ClassicRenderState, ClassicRepeatMode, ClassicShuffleMode, ClassicTrackRow, ClassicVisMode,
    SkinUiPalette, WinampWindowKind, WszSkin, EQ_HEIGHT, LYRICS_DEFAULT_HEIGHT, LYRICS_MAX_HEIGHT,
    LYRICS_MIN_HEIGHT, LYRICS_MIN_WIDTH, MAIN_HEIGHT, MARQUEE_HEIGHT, MARQUEE_WIDTH, MARQUEE_X,
    MARQUEE_Y, OPTIONS_DEFAULT_HEIGHT, OPTIONS_MAX_HEIGHT, OPTIONS_MIN_HEIGHT, OPTIONS_MIN_WIDTH,
    PL_HEIGHT, PL_MAX_HEIGHT, PL_MIN_HEIGHT, SHADE_HEIGHT, VIS_HEIGHT, VIS_WIDTH, VIS_X, VIS_Y,
    WINAMP_WIDTH,
};

use crate::bitmap_ui::{
    draw_modern_eq_window, draw_modern_main_window, draw_modern_playlist_window,
    draw_text_5x7_clipped, draw_tooltip_pill, UiColors,
};
use crate::dock::{
    DockLayout, DockWindowId, ScreenRect, DEFAULT_SCALE_PERCENT, DEFAULT_SNAP_PX,
    MAX_SCALE_PERCENT, MIN_SCALE_PERCENT,
};
use crate::platform::{
    ControlFlow, GhostOutlineSpec, HostError, HostEvent, KeyCode, MouseButton, MoveResizeMode,
    PlatformHost, WindowCreateConfig,
};
use crate::scaler::{region_mask_to_rects, ScaleQuality};
use crate::surface::{rgb, BgraSurface, DirtyRect};
use crate::win32_host::{HostWakeHandle, Win32Host};

/// Static hover tooltip reveal delay in milliseconds.
pub const TOOLTIP_DELAY_MS: u32 = 550;

/// Marquee horizontal scroll step interval in milliseconds.
pub const MARQUEE_TICK_MS: u32 = 160;

/// Target tick interval in milliseconds for smooth 60fps visualizer animation.
pub const VIS_TICK_MS: u32 = 16;

/// Backend abstraction consumed by `NativeWinampSession` (implemented by `Win32Host`
/// and by deterministic headless mocks in tests).
pub trait SessionHost {
    fn create_windows(&mut self, configs: &[WindowCreateConfig]) -> Result<(), HostError>;

    fn present_surface(
        &mut self,
        window: DockWindowId,
        surface: &BgraSurface,
        dirty: DirtyRect,
        quality: ScaleQuality,
    ) -> Result<(), HostError>;

    fn set_window_region(
        &mut self,
        window: DockWindowId,
        rects: Option<&[ScreenRect]>,
    ) -> Result<(), HostError>;

    fn defer_move_resize(
        &mut self,
        updates: &[(DockWindowId, ScreenRect, bool)],
    ) -> Result<(), HostError>;

    fn show_ghost_outline(&mut self, spec: &GhostOutlineSpec) -> Result<(), HostError>;

    fn hide_ghost_outline(&mut self) -> Result<(), HostError>;

    fn monitor_work_areas(&self) -> Vec<ScreenRect>;

    fn dpi_scale_for(&self, window: DockWindowId) -> f32;

    fn is_primary_mouse_down(&self) -> bool;

    fn cursor_screen_pos(&self) -> Option<(i32, i32)>;

    fn set_capture(&mut self, window: DockWindowId);

    fn release_capture(&mut self);

    fn minimize_window(&mut self, window: DockWindowId);

    fn set_always_on_top(&mut self, _on_top: bool) {}

    fn set_window_title(&mut self, window: DockWindowId, title: &str) -> Result<(), HostError>;

    fn set_tick_interval_ms(&mut self, ms: u32);

    fn main_hwnd(&self) -> u64 {
        0
    }

    fn wake_handle(&self) -> HostWakeHandle {
        HostWakeHandle::noop()
    }

    fn show_popup(
        &mut self,
        _rect: ScreenRect,
        _surface: &BgraSurface,
        _quality: ScaleQuality,
    ) -> Result<(), HostError> {
        Ok(())
    }

    fn present_popup_dirty(
        &mut self,
        _surface: &BgraSurface,
        _dirty: DirtyRect,
        _quality: ScaleQuality,
    ) -> Result<(), HostError> {
        Ok(())
    }

    fn hide_popup(&mut self) {}

    fn set_popup_transient(&mut self, _transient: bool) {}

    fn set_popup_capture(&mut self) {}

    fn focus_popup(&mut self) {}

    fn get_clipboard_text(&self) -> Option<String> {
        None
    }

    fn set_clipboard_text(&mut self, _text: &str) -> bool {
        false
    }
}

impl SessionHost for Win32Host {
    fn create_windows(&mut self, configs: &[WindowCreateConfig]) -> Result<(), HostError> {
        <Self as PlatformHost>::create_windows(self, configs)
    }

    fn present_surface(
        &mut self,
        window: DockWindowId,
        surface: &BgraSurface,
        dirty: DirtyRect,
        quality: ScaleQuality,
    ) -> Result<(), HostError> {
        Win32Host::present_dirty_rect(self, window, surface, dirty, quality)
    }

    fn set_window_region(
        &mut self,
        window: DockWindowId,
        rects: Option<&[ScreenRect]>,
    ) -> Result<(), HostError> {
        <Self as PlatformHost>::set_window_region(self, window, rects)
    }

    fn defer_move_resize(
        &mut self,
        updates: &[(DockWindowId, ScreenRect, bool)],
    ) -> Result<(), HostError> {
        Win32Host::defer_move_resize(self, updates)
    }

    fn show_ghost_outline(&mut self, spec: &GhostOutlineSpec) -> Result<(), HostError> {
        <Self as PlatformHost>::show_ghost_outline(self, spec)
    }

    fn hide_ghost_outline(&mut self) -> Result<(), HostError> {
        <Self as PlatformHost>::hide_ghost_outline(self)
    }

    fn monitor_work_areas(&self) -> Vec<ScreenRect> {
        <Self as PlatformHost>::monitor_work_areas(self)
    }

    fn dpi_scale_for(&self, window: DockWindowId) -> f32 {
        Win32Host::dpi_scale_for(self, window)
    }

    fn is_primary_mouse_down(&self) -> bool {
        Win32Host::is_primary_mouse_down(self)
    }

    fn cursor_screen_pos(&self) -> Option<(i32, i32)> {
        Win32Host::cursor_screen_pos(self)
    }

    fn set_capture(&mut self, window: DockWindowId) {
        Win32Host::set_capture(self, window);
    }

    fn release_capture(&mut self) {
        Win32Host::release_capture(self);
    }

    fn minimize_window(&mut self, window: DockWindowId) {
        Win32Host::minimize_window(self, window);
    }

    fn set_always_on_top(&mut self, on_top: bool) {
        Win32Host::set_always_on_top(self, on_top);
    }

    fn set_window_title(&mut self, window: DockWindowId, title: &str) -> Result<(), HostError> {
        <Self as PlatformHost>::set_window_title(self, window, title)
    }

    fn set_tick_interval_ms(&mut self, ms: u32) {
        Win32Host::set_tick_interval_ms(self, ms);
    }

    fn main_hwnd(&self) -> u64 {
        Win32Host::main_hwnd(self)
    }

    fn wake_handle(&self) -> HostWakeHandle {
        Win32Host::wake_handle(self)
    }

    fn show_popup(
        &mut self,
        rect: ScreenRect,
        surface: &BgraSurface,
        quality: ScaleQuality,
    ) -> Result<(), HostError> {
        Win32Host::show_popup(self, rect, surface, quality)
    }

    fn present_popup_dirty(
        &mut self,
        surface: &BgraSurface,
        dirty: DirtyRect,
        quality: ScaleQuality,
    ) -> Result<(), HostError> {
        Win32Host::present_popup_dirty(self, surface, dirty, quality)
    }

    fn hide_popup(&mut self) {
        Win32Host::hide_popup(self);
    }

    fn set_popup_transient(&mut self, transient: bool) {
        Win32Host::set_popup_transient(self, transient);
    }

    fn set_popup_capture(&mut self) {
        Win32Host::set_popup_capture(self);
    }

    fn focus_popup(&mut self) {
        Win32Host::focus_popup(self);
    }

    fn get_clipboard_text(&self) -> Option<String> {
        Win32Host::get_clipboard_text(self)
    }

    fn set_clipboard_text(&mut self, text: &str) -> bool {
        Win32Host::set_clipboard_text(self, text)
    }
}

/// Startup configuration options for `NativeWinampSession`.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    pub scale_percent: u16,
    pub pl_height: u32,
    pub modern_mode: bool,
    pub move_resize_mode: MoveResizeMode,
    pub scale_quality: ScaleQuality,
    pub always_on_top: bool,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            scale_percent: DEFAULT_SCALE_PERCENT,
            pl_height: PL_HEIGHT,
            modern_mode: false,
            move_resize_mode: MoveResizeMode::Ghost,
            scale_quality: ScaleQuality::Smooth,
            always_on_top: false,
        }
    }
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
    SliderDrag {
        window: DockWindowId,
        target: SliderTarget,
    },
}

/// Interactive 3-window Winamp Classic / Modernized session controller.
pub struct NativeWinampSession {
    pub skin: WszSkin,
    pub palette: SkinUiPalette,
    pub ui_colors: UiColors,
    pub render_state: ClassicRenderState,
    pub dock: DockLayout,
    pub move_resize_mode: MoveResizeMode,
    pub scale_quality: ScaleQuality,
    pub modern_mode: bool,
    pub always_on_top: bool,
    pub main_surf: BgraSurface,
    pub eq_surf: BgraSurface,
    pub pl_surf: BgraSurface,
    pub lyrics_surf: BgraSurface,
    pub options_surf: BgraSurface,
    active_drag: Option<ActiveDrag>,
    pressed_window: Option<DockWindowId>,
    window_focus: [bool; DockWindowId::COUNT],
    hover_win: Option<DockWindowId>,
    hover_hit: Option<ClassicHit>,
    hover_rect: Option<ScreenRect>,
    hover_elapsed_ms: u32,
    tooltip_visible: bool,
    tooltip_window: Option<DockWindowId>,
    tooltip_rect: Option<ScreenRect>,
    vis_phase: f32,
    marquee_accum_ms: u32,
    elapsed_accum_ms: u32,
    mounted: bool,
}

impl NativeWinampSession {
    /// Constructs a new `NativeWinampSession` initialized with `skin` and `config`.
    pub fn new(skin: WszSkin, config: SessionConfig) -> Self {
        let palette = skin.sample_ui_palette();
        let ui_colors = if config.modern_mode {
            UiColors::modern()
        } else {
            UiColors::from_wsz(&palette)
        };

        let clamped_scale = config
            .scale_percent
            .clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT);
        let clamped_pl_h = config.pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT);
        let dock = DockLayout::default_stacked(120, 80, clamped_scale, clamped_pl_h, 1.0);

        let mut render_state = ClassicRenderState::default();
        render_state.pl_height = clamped_pl_h;
        render_state.show_eq = dock.eq.visible;
        render_state.show_pl = dock.playlist.visible;
        render_state.shade_mode = dock.main.shaded;
        render_state.track_marquee =
            "ASTORIA - WINAMP 2.91 NATIVE ENGINE (DROP .WSZ SKIN OR AUDIO)".to_string();
        render_state.duration_secs = 225;
        render_state.elapsed_secs = 0;
        render_state.playlist_rows = default_demo_playlist();

        Self {
            skin,
            palette,
            ui_colors,
            render_state,
            dock,
            move_resize_mode: config.move_resize_mode,
            scale_quality: config.scale_quality,
            modern_mode: config.modern_mode,
            always_on_top: config.always_on_top,
            main_surf: BgraSurface::new(WINAMP_WIDTH, MAIN_HEIGHT),
            eq_surf: BgraSurface::new(WINAMP_WIDTH, EQ_HEIGHT),
            pl_surf: BgraSurface::new(WINAMP_WIDTH, clamped_pl_h),
            lyrics_surf: BgraSurface::new(LYRICS_MIN_WIDTH, LYRICS_DEFAULT_HEIGHT),
            options_surf: BgraSurface::new(OPTIONS_MIN_WIDTH, OPTIONS_DEFAULT_HEIGHT),
            active_drag: None,
            pressed_window: None,
            window_focus: [true, false, false, false, false],
            hover_win: None,
            hover_hit: None,
            hover_rect: None,
            hover_elapsed_ms: 0,
            tooltip_visible: false,
            tooltip_window: None,
            tooltip_rect: None,
            vis_phase: 0.0,
            marquee_accum_ms: 0,
            elapsed_accum_ms: 0,
            mounted: false,
        }
    }

    /// Creates the 3 native windows, aligns them to the active monitor/DPI, applies
    /// `REGION.TXT` cutouts, and renders the initial frame of all visible modules.
    pub fn mount<H: SessionHost>(&mut self, host: &mut H) -> Result<(), HostError> {
        let monitors = host.monitor_work_areas();
        if let Some(&primary) = monitors.first() {
            let origin_x = primary.x + ((primary.w - self.dock.main.rect.w) / 2).max(24);
            let origin_y = primary.y + 80;
            self.dock = DockLayout::default_stacked(
                origin_x,
                origin_y,
                self.dock.scale_percent,
                self.dock.pl_height,
                1.0,
            );
            self.dock.eq.visible = self.render_state.show_eq;
            self.dock.playlist.visible = self.render_state.show_pl;
            self.dock.main.shaded = self.render_state.shade_mode;
            self.dock.ensure_on_screen(&monitors);
        }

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
            WindowCreateConfig {
                id: DockWindowId::Options,
                rect: self.dock.options.rect,
                visible: self.dock.options.visible,
                always_on_top: self.always_on_top,
            },
        ];
        host.create_windows(&configs)?;
        self.mounted = true;

        // Re-apply scale using actual per-monitor DPI if display scaling != 100%.
        let dpi = host.dpi_scale_for(DockWindowId::Main);
        if (dpi - 1.0).abs() > 0.01 {
            self.dock.apply_scale_percent(self.dock.scale_percent, dpi);
            self.dock.ensure_on_screen(&monitors);
            self.sync_all_window_bounds(host)?;
        }

        self.apply_all_regions(host)?;
        self.repaint_all(host)?;
        self.update_window_title(host)?;
        self.update_tick_cadence(host);
        Ok(())
    }

    /// Returns `true` if a pointer drag (move, scale, playlist height, or slider) is active.
    pub fn is_dragging(&self) -> bool {
        self.active_drag.is_some()
    }

    /// Returns the window currently owning an active drag, if any.
    pub fn active_drag_window(&self) -> Option<DockWindowId> {
        match self.active_drag {
            Some(ActiveDrag::MoveWindow { id, .. }) => Some(id),
            Some(ActiveDrag::ResizeScale { source_win, .. }) => Some(source_win),
            Some(ActiveDrag::ResizePlHeight { .. }) => Some(DockWindowId::Playlist),
            Some(ActiveDrag::SliderDrag { window, .. }) => Some(window),
            None => None,
        }
    }

    /// Returns `true` if a static hover tooltip is currently drawn.
    pub fn is_tooltip_visible(&self) -> bool {
        self.tooltip_visible
    }

    /// Hot-swaps the active `.wsz` skin, re-samples `SkinUiPalette`, updates `REGION.TXT`
    /// cutouts on all windows, and repaints all visible modules.
    pub fn hot_swap_skin<H: SessionHost>(
        &mut self,
        host: &mut H,
        new_skin: WszSkin,
    ) -> Result<(), HostError> {
        self.skin = new_skin;
        self.palette = self.skin.sample_ui_palette();
        self.modern_mode = false;
        self.ui_colors = UiColors::from_wsz(&self.palette);
        self.clear_tooltip_state();
        self.apply_all_regions(host)?;
        self.repaint_all(host)?;
        self.update_window_title(host)?;
        Ok(())
    }

    /// Processes one `HostEvent` from the OS event loop, returning `ControlFlow::Exit`
    /// when the user requests to close the player.
    pub fn handle_event<H: SessionHost>(&mut self, host: &mut H, event: HostEvent) -> ControlFlow {
        match event {
            HostEvent::MouseDown {
                window,
                x,
                y,
                button,
                ..
            }
            | HostEvent::MouseDoubleClick {
                window,
                x,
                y,
                button,
                ..
            } => self.on_mouse_down(host, window, x, y, button),
            HostEvent::MouseMove { window, x, y, .. } => {
                self.on_mouse_move(host, window, x, y);
                ControlFlow::Continue
            }
            HostEvent::MouseUp {
                window,
                x,
                y,
                button,
                ..
            } => self.on_mouse_up(host, window, x, y, button),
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
            } => {
                self.on_mouse_wheel(host, window, delta_y);
                ControlFlow::Continue
            }
            HostEvent::KeyDown {
                window,
                key,
                modifiers,
            } => {
                self.on_key_down(host, window, key, modifiers);
                ControlFlow::Continue
            }
            HostEvent::Char { ch, .. } | HostEvent::CharInput(ch) => {
                self.on_char(host, ch);
                ControlFlow::Continue
            }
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
                    self.render_state.pl_search_focused = false;
                    let _ = self.repaint_window(host, DockWindowId::Playlist);
                }
                ControlFlow::Continue
            }
            HostEvent::FilesDropped { paths, .. } => {
                self.on_files_dropped(host, &paths);
                ControlFlow::Continue
            }
            HostEvent::WindowClose { window } => match window {
                DockWindowId::Main => ControlFlow::Exit,
                DockWindowId::Eq => {
                    self.set_eq_visible(host, false);
                    ControlFlow::Continue
                }
                DockWindowId::Playlist => {
                    self.set_pl_visible(host, false);
                    ControlFlow::Continue
                }
                DockWindowId::Lyrics => {
                    self.dock.lyrics.visible = false;
                    let _ = self.sync_all_window_bounds(host);
                    ControlFlow::Continue
                }
                DockWindowId::Options => {
                    self.dock.options.visible = false;
                    let _ = self.sync_all_window_bounds(host);
                    ControlFlow::Continue
                }
            },
            HostEvent::Tick { dt_ms } => {
                self.on_tick(host, dt_ms);
                ControlFlow::Continue
            }
            HostEvent::HotSwapRequested
            | HostEvent::DockMoved { .. }
            | HostEvent::PopupMouseDown { .. }
            | HostEvent::PopupMouseUp { .. }
            | HostEvent::PopupMouseMove { .. }
            | HostEvent::PopupMouseWheel { .. }
            | HostEvent::PopupMouseLeave
            | HostEvent::PopupKeyDown { .. }
            | HostEvent::PopupFocusLost
            | HostEvent::PopupCaptureLost
            | HostEvent::PopupClose
            | HostEvent::WindowCommand(_)
            | HostEvent::TaskbarCreated => ControlFlow::Continue,
        }
    }

    /// Drives the 60fps visualizer, 160ms marquee, 550ms static hover tooltip, and
    /// primary-button safety check. Continues animating non-stop during both `Ghost`
    /// and `FastLive` moves and resizes.
    pub fn on_tick<H: SessionHost>(&mut self, host: &mut H, dt_ms: u32) {
        let dt = dt_ms.max(1);

        // Safety check: if a pointer drag is active but OS reports button released, commit/end cleanly.
        if self.active_drag.is_some() && !host.is_primary_mouse_down() {
            self.finish_drag_on_button_release(host);
        }

        // 1. Static button-anchored hover tooltip (550ms delay, drawn strictly on reveal).
        if self.active_drag.is_none() && !self.tooltip_visible {
            if let (Some(h_win), Some(h_hit), Some(h_rect)) =
                (self.hover_win, self.hover_hit, self.hover_rect)
            {
                self.hover_elapsed_ms = self.hover_elapsed_ms.saturating_add(dt);
                if self.hover_elapsed_ms >= TOOLTIP_DELAY_MS {
                    if let Some(label) = tooltip_label_for(h_hit) {
                        self.reveal_tooltip(host, h_win, h_rect, label);
                    }
                }
            }
        }

        // 2. Visualizer animation (L1-cache dirty-rect ONLY: 24, 43, 76, 16).
        let vis_active = self.advance_visualizer(dt);
        if vis_active && !self.render_state.shade_mode && self.dock.main.visible {
            self.present_vis_only(host);
        }

        // 3. Marquee scroll (always-ticking 160ms dirty-rect ONLY: 111, 27, 154, 6).
        let needs_marquee = self.marquee_needs_scroll();
        if needs_marquee {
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

        // 4. Playback elapsed clock (1 Hz update when Playing).
        if self.render_state.play_state == ClassicPlayState::Playing
            && self.render_state.duration_secs > 0
        {
            self.elapsed_accum_ms = self.elapsed_accum_ms.saturating_add(dt);
            if self.elapsed_accum_ms >= 1000 {
                let secs = self.elapsed_accum_ms / 1000;
                self.elapsed_accum_ms %= 1000;
                self.render_state.elapsed_secs =
                    (self.render_state.elapsed_secs + secs) % self.render_state.duration_secs.max(1);
                let _ = self.repaint_window(host, DockWindowId::Main);
                if self.dock.playlist.visible {
                    let _ = self.repaint_window(host, DockWindowId::Playlist);
                }
            }
        }

        self.update_tick_cadence(host);
    }

    fn update_tick_cadence<H: SessionHost>(&self, host: &mut H) {
        let vis_running = self.render_state.play_state == ClassicPlayState::Playing
            || self.has_nonzero_vis_energy();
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

    fn advance_visualizer(&mut self, dt_ms: u32) -> bool {
        let dt_s = (dt_ms as f32) / 1000.0;
        if self.render_state.play_state == ClassicPlayState::Playing {
            self.vis_phase = (self.vis_phase + dt_s * 6.5) % (std::f32::consts::TAU * 64.0);
            for i in 0..19 {
                let f = i as f32;
                let bass_weight = (1.0 - f / 24.0).clamp(0.28, 1.0);
                let wave_a = (self.vis_phase * (1.1 + f * 0.17) + f * 0.65).sin() * 0.5 + 0.5;
                let wave_b =
                    ((self.vis_phase * (2.3 - f * 0.08) + f * 1.15).cos() * 0.5 + 0.5) * 0.6;
                let level = ((wave_a * 0.72 + wave_b * 0.45) * bass_weight).clamp(0.05, 1.0);
                self.render_state.spectrum_bars[i] = level;
                let decayed_peak = (self.render_state.spectrum_peaks[i] - dt_s * 0.55).max(0.0);
                self.render_state.spectrum_peaks[i] = decayed_peak.max(level);
            }
            for i in 0..76 {
                let t = i as f32 / 75.0;
                let s = (t * std::f32::consts::TAU * 2.5 + self.vis_phase * 2.4).sin() * 0.65
                    + (t * std::f32::consts::TAU * 6.0 - self.vis_phase * 3.8).cos() * 0.25;
                self.render_state.oscilloscope[i] = s.clamp(-1.0, 1.0);
            }
            true
        } else if self.has_nonzero_vis_energy() {
            let decay = dt_s * 2.4;
            let peak_decay = dt_s * 1.1;
            for i in 0..19 {
                self.render_state.spectrum_bars[i] =
                    (self.render_state.spectrum_bars[i] - decay).max(0.0);
                self.render_state.spectrum_peaks[i] =
                    (self.render_state.spectrum_peaks[i] - peak_decay).max(0.0);
            }
            for sample in &mut self.render_state.oscilloscope {
                *sample *= (1.0 - decay).max(0.0);
            }
            true
        } else {
            false
        }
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
        // If a static tooltip overlaps the vis box on Main, re-stamp it cleanly.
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
            if let Some(label) = tooltip_label_for(hit) {
                let colors = self.ui_colors;
                let surf = self.surface_mut(window);
                let _ = draw_tooltip_pill(surf, anchor, label, &colors);
            }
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
            DockWindowId::Options => {
                if self.render_state.options_shaded {
                    SHADE_HEIGHT
                } else {
                    self.dock
                        .options_height
                        .clamp(OPTIONS_MIN_HEIGHT, OPTIONS_MAX_HEIGHT)
                }
            }
        }
    }

    fn client_to_logical(&self, id: DockWindowId, x: i32, y: i32) -> (f32, f32) {
        let rect = self.dock.window(id).rect;
        let log_h = self.logical_height_for(id) as f32;
        let lx = (x as f32) * (WINAMP_WIDTH as f32) / (rect.w.max(1) as f32);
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

    fn on_mouse_down<H: SessionHost>(
        &mut self,
        host: &mut H,
        window: DockWindowId,
        x: i32,
        y: i32,
        button: MouseButton,
    ) -> ControlFlow {
        self.dismiss_hover_tooltip(host);

        if button != MouseButton::Left {
            return ControlFlow::Continue;
        }

        let (lx, ly) = self.client_to_logical(window, x, y);
        let kind = dock_to_wsz_kind(window);
        let hit_opt = self
            .skin
            .hit_test_window_with_rect(kind, &self.render_state, lx, ly);

        let Some((hit, _)) = hit_opt else {
            if self.render_state.pl_search_focused {
                self.render_state.pl_search_focused = false;
                let _ = self.repaint_window(host, DockWindowId::Playlist);
            }
            return ControlFlow::Continue;
        };

        let screen_pt = self.resolve_screen_cursor(host, window, x, y);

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
            }
            ClassicHit::ResizeGrip | ClassicHit::ResizePlCorner => {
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
            }
            ClassicHit::Volume(v) => {
                self.render_state.volume = v.clamp(0.0, 1.0);
                self.render_state.pressed = Some(hit);
                self.pressed_window = Some(window);
                self.active_drag = Some(ActiveDrag::SliderDrag {
                    window,
                    target: SliderTarget::Volume,
                });
                host.set_capture(window);
                let _ = self.repaint_window(host, DockWindowId::Main);
            }
            ClassicHit::Balance(b) => {
                self.render_state.balance = b.clamp(-1.0, 1.0);
                self.render_state.pressed = Some(hit);
                self.pressed_window = Some(window);
                self.active_drag = Some(ActiveDrag::SliderDrag {
                    window,
                    target: SliderTarget::Balance,
                });
                host.set_capture(window);
                let _ = self.repaint_window(host, DockWindowId::Main);
            }
            ClassicHit::Seek(frac) => {
                if self.render_state.duration_secs > 0 {
                    self.render_state.elapsed_secs =
                        ((frac.clamp(0.0, 1.0)) * self.render_state.duration_secs as f32).round()
                            as u32;
                }
                self.render_state.pressed = Some(hit);
                self.pressed_window = Some(window);
                self.active_drag = Some(ActiveDrag::SliderDrag {
                    window,
                    target: SliderTarget::Seek,
                });
                host.set_capture(window);
                let _ = self.repaint_window(host, DockWindowId::Main);
            }
            ClassicHit::EqPreamp(db) => {
                self.render_state.eq_preamp_db = db.clamp(-12.0, 12.0);
                self.render_state.pressed = Some(hit);
                self.pressed_window = Some(window);
                self.active_drag = Some(ActiveDrag::SliderDrag {
                    window,
                    target: SliderTarget::EqPreamp,
                });
                host.set_capture(window);
                let _ = self.repaint_window(host, DockWindowId::Eq);
            }
            ClassicHit::EqBand(band, db) if band < 10 => {
                self.render_state.eq_bands_db[band] = db.clamp(-12.0, 12.0);
                self.render_state.pressed = Some(hit);
                self.pressed_window = Some(window);
                self.active_drag = Some(ActiveDrag::SliderDrag {
                    window,
                    target: SliderTarget::EqBand(band),
                });
                host.set_capture(window);
                let _ = self.repaint_window(host, DockWindowId::Eq);
            }
            other => {
                self.render_state.pressed = Some(other);
                self.pressed_window = Some(window);
                let _ = self.repaint_window(host, window);
            }
        }

        ControlFlow::Continue
    }

    fn on_mouse_move<H: SessionHost>(
        &mut self,
        host: &mut H,
        window: DockWindowId,
        x: i32,
        y: i32,
    ) {
        if let Some(drag) = self.active_drag.clone() {
            let screen_pt = self.resolve_screen_cursor(host, window, x, y);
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
                ActiveDrag::SliderDrag { window: s_win, target } => {
                    let (lx, ly) = self.client_to_logical(s_win, x, y);
                    match target {
                        SliderTarget::Volume => {
                            let v = ((lx - 107.0) / 68.0).clamp(0.0, 1.0);
                            self.render_state.volume = v;
                            self.render_state.pressed = Some(ClassicHit::Volume(v));
                            let _ = self.repaint_window(host, DockWindowId::Main);
                        }
                        SliderTarget::Balance => {
                            let b = (((lx - 177.0) / 38.0).clamp(0.0, 1.0) * 2.0) - 1.0;
                            self.render_state.balance = b;
                            self.render_state.pressed = Some(ClassicHit::Balance(b));
                            let _ = self.repaint_window(host, DockWindowId::Main);
                        }
                        SliderTarget::Seek => {
                            let frac = ((lx - 16.0) / 248.0).clamp(0.0, 1.0);
                            if self.render_state.duration_secs > 0 {
                                self.render_state.elapsed_secs =
                                    (frac * self.render_state.duration_secs as f32).round() as u32;
                            }
                            self.render_state.pressed = Some(ClassicHit::Seek(frac));
                            let _ = self.repaint_window(host, DockWindowId::Main);
                        }
                        SliderTarget::EqPreamp => {
                            let db =
                                (1.0 - ((ly - 38.0) / 63.0).clamp(0.0, 1.0)) * 24.0 - 12.0;
                            self.render_state.eq_preamp_db = db;
                            self.render_state.pressed = Some(ClassicHit::EqPreamp(db));
                            let _ = self.repaint_window(host, DockWindowId::Eq);
                        }
                        SliderTarget::EqBand(band) if band < 10 => {
                            let db =
                                (1.0 - ((ly - 38.0) / 63.0).clamp(0.0, 1.0)) * 24.0 - 12.0;
                            self.render_state.eq_bands_db[band] = db;
                            self.render_state.pressed = Some(ClassicHit::EqBand(band, db));
                            let _ = self.repaint_window(host, DockWindowId::Eq);
                        }
                        _ => {}
                    }
                }
            }
            return;
        }

        // Hover tracking for static button-anchored tooltips (drawn strictly on hover change).
        let (lx, ly) = self.client_to_logical(window, x, y);
        let hit_res = self
            .skin
            .hit_test_window_with_rect(dock_to_wsz_kind(window), &self.render_state, lx, ly);

        let next_hover = hit_res.and_then(|(hit, (rx, ry, rw, rh))| {
            tooltip_label_for(hit)?;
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

    fn on_mouse_up<H: SessionHost>(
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
            self.finish_drag_on_button_release(host);
            return ControlFlow::Continue;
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
                        return self.execute_click(host, hit);
                    }
                }
            }
        }

        ControlFlow::Continue
    }

    fn finish_drag_on_button_release<H: SessionHost>(&mut self, host: &mut H) {
        let Some(drag) = self.active_drag.take() else {
            return;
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
                    let _ = self.update_window_title(host);
                }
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
            }
            ActiveDrag::SliderDrag { window, .. } => {
                self.render_state.pressed = None;
                self.pressed_window = None;
                let _ = self.repaint_window(host, window);
            }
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
            ActiveDrag::SliderDrag { window, .. } => {
                self.render_state.pressed = None;
                self.pressed_window = None;
                let _ = self.repaint_window(host, window);
            }
        }
    }

    fn clear_pressed_on<H: SessionHost>(&mut self, host: &mut H, window: DockWindowId) {
        if self.render_state.pressed.is_some() && self.pressed_window == Some(window) {
            self.render_state.pressed = None;
            self.pressed_window = None;
            let _ = self.repaint_window(host, window);
        }
    }

    fn execute_click<H: SessionHost>(&mut self, host: &mut H, hit: ClassicHit) -> ControlFlow {
        match hit {
            ClassicHit::CloseWindow => return ControlFlow::Exit,
            ClassicHit::MinimizeWindow => {
                host.minimize_window(DockWindowId::Main);
            }
            ClassicHit::ToggleShade => {
                self.toggle_shade(host);
            }
            ClassicHit::ToggleEq => {
                let next = !self.dock.eq.visible;
                self.set_eq_visible(host, next);
            }
            ClassicHit::TogglePl => {
                let next = !self.dock.playlist.visible;
                self.set_pl_visible(host, next);
            }
            ClassicHit::Play => {
                self.render_state.play_state = ClassicPlayState::Playing;
                let _ = self.repaint_window(host, DockWindowId::Main);
                self.update_tick_cadence(host);
            }
            ClassicHit::Pause => {
                self.render_state.play_state = match self.render_state.play_state {
                    ClassicPlayState::Playing => ClassicPlayState::Paused,
                    ClassicPlayState::Paused | ClassicPlayState::Stopped => {
                        ClassicPlayState::Playing
                    }
                };
                let _ = self.repaint_window(host, DockWindowId::Main);
                self.update_tick_cadence(host);
            }
            ClassicHit::Stop => {
                self.render_state.play_state = ClassicPlayState::Stopped;
                self.render_state.elapsed_secs = 0;
                self.elapsed_accum_ms = 0;
                let _ = self.repaint_window(host, DockWindowId::Main);
                if self.dock.playlist.visible {
                    let _ = self.repaint_window(host, DockWindowId::Playlist);
                }
                self.update_tick_cadence(host);
            }
            ClassicHit::Prev => {
                self.step_playlist_track(host, -1);
            }
            ClassicHit::Next => {
                self.step_playlist_track(host, 1);
            }
            ClassicHit::Shuffle => {
                self.render_state.shuffle = match self.render_state.shuffle {
                    ClassicShuffleMode::Off => ClassicShuffleMode::On,
                    ClassicShuffleMode::On => ClassicShuffleMode::Smart,
                    ClassicShuffleMode::Smart => ClassicShuffleMode::Off,
                };
                let _ = self.repaint_window(host, DockWindowId::Main);
            }
            ClassicHit::Repeat => {
                self.render_state.repeat = match self.render_state.repeat {
                    ClassicRepeatMode::Off => ClassicRepeatMode::All,
                    ClassicRepeatMode::All => ClassicRepeatMode::One,
                    ClassicRepeatMode::One => ClassicRepeatMode::Off,
                };
                let _ = self.repaint_window(host, DockWindowId::Main);
            }
            ClassicHit::ToggleVis => {
                self.render_state.vis_mode = match self.render_state.vis_mode {
                    ClassicVisMode::Spectrum => ClassicVisMode::Oscilloscope,
                    ClassicVisMode::Oscilloscope => ClassicVisMode::Off,
                    ClassicVisMode::Off => ClassicVisMode::Spectrum,
                };
                self.present_vis_only(host);
            }
            ClassicHit::ToggleTimeMode => {
                self.render_state.time_remaining = !self.render_state.time_remaining;
                let _ = self.repaint_window(host, DockWindowId::Main);
                if self.dock.playlist.visible {
                    let _ = self.repaint_window(host, DockWindowId::Playlist);
                }
            }
            ClassicHit::SetMono(is_mono) => {
                self.render_state.stereo = !is_mono;
                let _ = self.repaint_window(host, DockWindowId::Main);
            }
            ClassicHit::ClutterDoubleSize => {
                let target = if self.dock.scale_percent == 200 {
                    100
                } else {
                    200
                };
                self.set_scale_percent(host, target);
            }
            ClassicHit::EqToggleOn => {
                self.render_state.eq_enabled = !self.render_state.eq_enabled;
                let _ = self.repaint_window(host, DockWindowId::Eq);
            }
            ClassicHit::EqToggleAuto => {
                self.render_state.eq_auto = !self.render_state.eq_auto;
                let _ = self.repaint_window(host, DockWindowId::Eq);
            }
            ClassicHit::EqPresets => {
                // Reset all 10 EQ bands and preamp to flat 0.0 dB.
                self.render_state.eq_preamp_db = 0.0;
                self.render_state.eq_bands_db = [0.0; 10];
                let _ = self.repaint_window(host, DockWindowId::Eq);
            }
            ClassicHit::PlaylistRow(idx) => {
                self.select_playlist_index(host, idx);
            }
            ClassicHit::PlaylistScroll(delta) => {
                self.scroll_playlist(host, delta);
            }
            ClassicHit::PlTab(tab) => {
                self.render_state.pl_active_tab = tab;
                let _ = self.repaint_window(host, DockWindowId::Playlist);
            }
            ClassicHit::PlSearchBox => {
                self.render_state.pl_search_focused = true;
                let _ = self.repaint_window(host, DockWindowId::Playlist);
            }
            ClassicHit::PlSearchSubmit => {
                self.render_state.pl_search_focused = false;
                let _ = self.repaint_window(host, DockWindowId::Playlist);
            }
            _ => {}
        }
        ControlFlow::Continue
    }

    fn on_mouse_wheel<H: SessionHost>(
        &mut self,
        host: &mut H,
        window: DockWindowId,
        delta_y: f32,
    ) {
        if delta_y.abs() < f32::EPSILON {
            return;
        }
        match window {
            DockWindowId::Playlist => {
                let lines = if delta_y > 0.0 { -2 } else { 2 };
                self.scroll_playlist(host, lines);
            }
            DockWindowId::Main => {
                let step = if delta_y > 0.0 { 0.05 } else { -0.05 };
                self.render_state.volume = (self.render_state.volume + step).clamp(0.0, 1.0);
                let _ = self.repaint_window(host, DockWindowId::Main);
            }
            DockWindowId::Eq => {
                let step = if delta_y > 0.0 { 1.0 } else { -1.0 };
                self.render_state.eq_preamp_db =
                    (self.render_state.eq_preamp_db + step).clamp(-12.0, 12.0);
                let _ = self.repaint_window(host, DockWindowId::Eq);
            }
            DockWindowId::Lyrics | DockWindowId::Options => {}
        }
    }

    fn on_key_down<H: SessionHost>(
        &mut self,
        host: &mut H,
        _window: DockWindowId,
        key: KeyCode,
        modifiers: crate::platform::Modifiers,
    ) {
        if key == KeyCode::Escape {
            if self.active_drag.is_some() {
                self.cancel_active_drag(host);
                return;
            }
            if self.render_state.pl_search_focused {
                self.render_state.pl_search_focused = false;
                let _ = self.repaint_window(host, DockWindowId::Playlist);
                return;
            }
        }

        if self.render_state.pl_search_focused {
            match key {
                KeyCode::Backspace => {
                    self.render_state.pl_search_text.pop();
                    let _ = self.repaint_window(host, DockWindowId::Playlist);
                    return;
                }
                KeyCode::Enter => {
                    self.render_state.pl_search_focused = false;
                    let _ = self.repaint_window(host, DockWindowId::Playlist);
                    return;
                }
                _ => {}
            }
        }

        if modifiers.ctrl && !modifiers.alt {
            match key {
                KeyCode::Char('=') | KeyCode::Char('+') => {
                    let next = self.dock.scale_percent.saturating_add(25).min(MAX_SCALE_PERCENT);
                    self.set_scale_percent(host, next);
                    return;
                }
                KeyCode::Char('-') => {
                    let next = self.dock.scale_percent.saturating_sub(25).max(MIN_SCALE_PERCENT);
                    self.set_scale_percent(host, next);
                    return;
                }
                KeyCode::Char('0') => {
                    self.set_scale_percent(host, DEFAULT_SCALE_PERCENT);
                    return;
                }
                KeyCode::Char('d') => {
                    let target = if self.dock.scale_percent == 200 {
                        100
                    } else {
                        200
                    };
                    self.set_scale_percent(host, target);
                    return;
                }
                _ => {}
            }
        }

        if !modifiers.ctrl && !modifiers.alt && !self.render_state.pl_search_focused {
            match key {
                KeyCode::Char('g') => {
                    if self.active_drag.is_none() {
                        self.move_resize_mode = match self.move_resize_mode {
                            MoveResizeMode::Ghost => MoveResizeMode::FastLive,
                            MoveResizeMode::FastLive => MoveResizeMode::Ghost,
                        };
                        let _ = self.update_window_title(host);
                    }
                }
                KeyCode::Char('f') => {
                    self.scale_quality = match self.scale_quality {
                        ScaleQuality::Smooth => ScaleQuality::Crisp,
                        ScaleQuality::Crisp => ScaleQuality::Smooth,
                    };
                    let _ = self.present_all_existing_surfaces(host);
                    let _ = self.update_window_title(host);
                }
                KeyCode::Char('m') => {
                    self.toggle_modern_mode(host);
                }
                KeyCode::Space => {
                    self.render_state.play_state = match self.render_state.play_state {
                        ClassicPlayState::Playing => ClassicPlayState::Paused,
                        ClassicPlayState::Paused | ClassicPlayState::Stopped => {
                            ClassicPlayState::Playing
                        }
                    };
                    let _ = self.repaint_window(host, DockWindowId::Main);
                    self.update_tick_cadence(host);
                }
                _ => {}
            }
        }
    }

    fn on_char<H: SessionHost>(&mut self, host: &mut H, ch: char) {
        if self.render_state.pl_search_focused && !ch.is_control() {
            if self.render_state.pl_search_text.len() < 48 {
                self.render_state.pl_search_text.push(ch);
                let _ = self.repaint_window(host, DockWindowId::Playlist);
            }
        }
    }

    fn on_files_dropped<H: SessionHost>(&mut self, host: &mut H, paths: &[std::path::PathBuf]) {
        let mut added_tracks = false;
        for path in paths {
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if ext == "wsz" || ext == "zip" {
                if let Ok(new_skin) = WszSkin::from_path(path) {
                    let _ = self.hot_swap_skin(host, new_skin);
                }
            } else if is_audio_ext(&ext) {
                let title = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Audio Track")
                    .to_string();
                self.render_state.playlist_rows.push(ClassicTrackRow {
                    label: title,
                    duration_text: "3:45".to_string(),
                    is_current: false,
                });
                added_tracks = true;
            }
        }
        if added_tracks {
            let last_idx = self.render_state.playlist_rows.len().saturating_sub(1);
            self.select_playlist_index(host, last_idx);
        }
    }

    pub fn set_scale_percent<H: SessionHost>(&mut self, host: &mut H, new_scale: u16) {
        let clamped = new_scale.clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT);
        let dpi = host.dpi_scale_for(DockWindowId::Main);
        self.dock.apply_scale_percent(clamped, dpi);
        let monitors = host.monitor_work_areas();
        self.dock.ensure_on_screen(&monitors);
        self.clear_tooltip_state();
        let _ = self.sync_all_window_bounds(host);
        let _ = self.apply_all_regions(host);
        let _ = self.repaint_all(host);
        let _ = self.update_window_title(host);
    }

    pub fn toggle_modern_mode<H: SessionHost>(&mut self, host: &mut H) {
        self.modern_mode = !self.modern_mode;
        self.ui_colors = if self.modern_mode {
            UiColors::modern()
        } else {
            UiColors::from_wsz(&self.palette)
        };
        self.clear_tooltip_state();
        let _ = self.apply_all_regions(host);
        let _ = self.repaint_all(host);
        let _ = self.update_window_title(host);
    }

    pub fn toggle_shade<H: SessionHost>(&mut self, host: &mut H) {
        let next_shade = !self.render_state.shade_mode;
        self.render_state.shade_mode = next_shade;
        let dpi = host.dpi_scale_for(DockWindowId::Main);
        self.dock
            .set_window_shaded(DockWindowId::Main, next_shade, dpi);
        self.clear_tooltip_state();
        let _ = self.sync_all_window_bounds(host);
        let _ = self.apply_region_for(host, DockWindowId::Main);
        let _ = self.repaint_window(host, DockWindowId::Main);
        self.update_tick_cadence(host);
    }

    pub fn set_eq_visible<H: SessionHost>(&mut self, host: &mut H, visible: bool) {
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

    pub fn set_pl_visible<H: SessionHost>(&mut self, host: &mut H, visible: bool) {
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

    fn step_playlist_track<H: SessionHost>(&mut self, host: &mut H, dir: i32) {
        let len = self.render_state.playlist_rows.len();
        if len == 0 {
            return;
        }
        let cur = self
            .render_state
            .playlist_rows
            .iter()
            .position(|r| r.is_current)
            .unwrap_or(0) as i32;
        let next = (cur + dir).rem_euclid(len as i32) as usize;
        self.select_playlist_index(host, next);
    }

    fn select_playlist_index<H: SessionHost>(&mut self, host: &mut H, idx: usize) {
        if idx >= self.render_state.playlist_rows.len() {
            return;
        }
        for (i, row) in self.render_state.playlist_rows.iter_mut().enumerate() {
            row.is_current = i == idx;
        }
        let label = self.render_state.playlist_rows[idx].label.clone();
        self.render_state.track_marquee = format!("{label}   (ASTORIA NATIVE)");
        self.render_state.marquee_offset = 0;
        self.render_state.elapsed_secs = 0;
        self.elapsed_accum_ms = 0;
        self.render_state.play_state = ClassicPlayState::Playing;
        let _ = self.repaint_window(host, DockWindowId::Main);
        if self.dock.playlist.visible {
            let _ = self.repaint_window(host, DockWindowId::Playlist);
        }
        self.update_tick_cadence(host);
    }

    fn scroll_playlist<H: SessionHost>(&mut self, host: &mut H, delta: i32) {
        let vis = playlist_visible_rows_for(self.dock.pl_height, self.render_state.pl_nav_enabled);
        let max_scroll = self.render_state.playlist_rows.len().saturating_sub(vis);
        let cur = self.render_state.playlist_scroll as i32;
        self.render_state.playlist_scroll = (cur + delta).clamp(0, max_scroll as i32) as usize;
        if self.dock.playlist.visible {
            let _ = self.repaint_window(host, DockWindowId::Playlist);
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
            (
                DockWindowId::Options,
                self.dock.options.rect,
                self.dock.options.visible,
            ),
        ];
        host.defer_move_resize(&updates)
    }

    fn apply_all_regions<H: SessionHost>(&self, host: &mut H) -> Result<(), HostError> {
        self.apply_region_for(host, DockWindowId::Main)?;
        self.apply_region_for(host, DockWindowId::Eq)?;
        self.apply_region_for(host, DockWindowId::Playlist)?;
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
        if let Some((mask, mw, mh)) = self
            .skin
            .region_mask_for(kind, self.render_state.shade_mode)
        {
            let r = self.dock.window(window).rect;
            let rects = region_mask_to_rects(mask, mw, mh, r.w.max(1) as u32, r.h.max(1) as u32);
            host.set_window_region(window, Some(&rects))
        } else {
            host.set_window_region(window, None)
        }
    }

    /// Re-renders and presents all visible modules.
    pub fn repaint_all<H: SessionHost>(&mut self, host: &mut H) -> Result<(), HostError> {
        for id in DockWindowId::ALL {
            if self.dock.window(id).visible {
                self.repaint_window(host, id)?;
            }
        }
        Ok(())
    }

    /// Re-presents existing 1x surfaces (e.g. after toggling `Smooth` / `Crisp` filter).
    fn present_all_existing_surfaces<H: SessionHost>(
        &mut self,
        host: &mut H,
    ) -> Result<(), HostError> {
        for id in DockWindowId::ALL {
            if self.dock.window(id).visible {
                let bounds = self.surface(id).bounds();
                host.present_surface(id, self.surface(id), bounds, self.scale_quality)?;
            }
        }
        Ok(())
    }

    /// Re-renders a single window's 1x `BgraSurface` and presents it to `host`.
    /// Preserves any currently visible hover tooltip on `window` by re-stamping it before present.
    pub fn repaint_window<H: SessionHost>(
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
                if self.eq_surf.width != WINAMP_WIDTH || self.eq_surf.height != EQ_HEIGHT {
                    self.eq_surf.resize_clear(WINAMP_WIDTH, EQ_HEIGHT);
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
                let pl_w = snap_pl_width(self.dock.pl_width);
                if self.pl_surf.width != pl_w || self.pl_surf.height != target_h {
                    self.pl_surf.resize_clear(pl_w, target_h);
                }
                if self.modern_mode {
                    draw_modern_playlist_window(&mut self.pl_surf, &self.render_state);
                } else {
                    let img = self.skin.render_playlist_window(&self.render_state);
                    WszSkin::blit_rgba_to_bgra(
                        &img,
                        &mut self.pl_surf.pixels,
                        pl_w as usize,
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
                let lw = snap_pl_width(self.dock.lyrics_width);
                if self.lyrics_surf.width != lw || self.lyrics_surf.height != target_h {
                    self.lyrics_surf.resize_clear(lw, target_h);
                }
                let img = self.skin.render_lyrics_window(&self.render_state);
                WszSkin::blit_rgba_to_bgra(&img, &mut self.lyrics_surf.pixels, lw as usize);
                self.lyrics_surf.mark_all_dirty();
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
            DockWindowId::Options => {
                let ow = snap_options_width(self.dock.options_width);
                if self.options_surf.width != ow || self.options_surf.height != target_h {
                    self.options_surf.resize_clear(ow, target_h);
                }
                let (img, _) = self.skin.render_options_frame(&self.render_state);
                WszSkin::blit_rgba_to_bgra(&img, &mut self.options_surf.pixels, ow as usize);
                self.options_surf.mark_all_dirty();
                let dirty = self
                    .options_surf
                    .take_dirty()
                    .unwrap_or_else(|| self.options_surf.bounds());
                host.present_surface(
                    DockWindowId::Options,
                    &self.options_surf,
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
            if let Some(label) = tooltip_label_for(hit) {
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

    fn update_window_title<H: SessionHost>(&self, host: &mut H) -> Result<(), HostError> {
        let mode_tag = if self.modern_mode {
            "Modern"
        } else {
            self.skin.name.as_str()
        };
        let drag_tag = match self.move_resize_mode {
            MoveResizeMode::Ghost => "Ghost",
            MoveResizeMode::FastLive => "FastLive",
        };
        let filter_tag = match self.scale_quality {
            ScaleQuality::Smooth => "Smooth",
            ScaleQuality::Crisp => "Crisp",
        };
        let title = format!(
            "Astoria - {mode_tag} ({}% | {drag_tag} | {filter_tag})",
            self.dock.scale_percent
        );
        host.set_window_title(DockWindowId::Main, &title)
    }

    fn surface(&self, id: DockWindowId) -> &BgraSurface {
        match id {
            DockWindowId::Main => &self.main_surf,
            DockWindowId::Eq => &self.eq_surf,
            DockWindowId::Playlist => &self.pl_surf,
            DockWindowId::Lyrics => &self.lyrics_surf,
            DockWindowId::Options => &self.options_surf,
        }
    }

    fn surface_mut(&mut self, id: DockWindowId) -> &mut BgraSurface {
        match id {
            DockWindowId::Main => &mut self.main_surf,
            DockWindowId::Eq => &mut self.eq_surf,
            DockWindowId::Playlist => &mut self.pl_surf,
            DockWindowId::Lyrics => &mut self.lyrics_surf,
            DockWindowId::Options => &mut self.options_surf,
        }
    }
}

/// Discovers a default `.wsz` skin (`%LOCALAPPDATA%\astoria\skins\base-2.91.wsz`) or
/// falls back cleanly to Astoria's built-in clean-room skin (`Astoria Slate`).
pub fn load_default_or_path_skin(explicit_path: Option<&Path>) -> WszSkin {
    if let Some(p) = explicit_path {
        if let Ok(skin) = WszSkin::from_path(p) {
            return skin;
        }
    }
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        let candidate = std::path::PathBuf::from(local_app)
            .join("astoria")
            .join("skins")
            .join("base-2.91.wsz");
        if let Ok(skin) = WszSkin::from_path(&candidate) {
            return skin;
        }
    }
    WszSkin::default_clean_room()
}

fn dock_to_wsz_kind(id: DockWindowId) -> WinampWindowKind {
    match id {
        DockWindowId::Main => WinampWindowKind::Main,
        DockWindowId::Eq => WinampWindowKind::Eq,
        DockWindowId::Playlist => WinampWindowKind::Playlist,
        DockWindowId::Lyrics => WinampWindowKind::Lyrics,
        DockWindowId::Options => WinampWindowKind::Options,
    }
}

fn visible_window_rects(dock: &DockLayout) -> Vec<ScreenRect> {
    let mut rects = Vec::with_capacity(DockWindowId::COUNT);
    for id in DockWindowId::ALL {
        let st = dock.window(id);
        if st.visible {
            rects.push(st.rect);
        }
    }
    rects
}

fn is_audio_ext(ext: &str) -> bool {
    matches!(ext, "mp3" | "flac" | "wav" | "ogg" | "opus" | "m4a" | "aac")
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

fn tooltip_label_for(hit: ClassicHit) -> Option<&'static str> {
    match hit {
        ClassicHit::Prev => Some("PREVIOUS"),
        ClassicHit::Play => Some("PLAY (SPACE)"),
        ClassicHit::Pause => Some("PAUSE (SPACE)"),
        ClassicHit::Stop => Some("STOP"),
        ClassicHit::Next => Some("NEXT"),
        ClassicHit::Eject => Some("OPEN FILE"),
        ClassicHit::Shuffle => Some("SHUFFLE"),
        ClassicHit::Repeat => Some("REPEAT"),
        ClassicHit::ToggleEq => Some("EQUALIZER"),
        ClassicHit::TogglePl => Some("PLAYLIST"),
        ClassicHit::ToggleVis => Some("VISUALIZER"),
        ClassicHit::ToggleTimeMode => Some("TIME MODE"),
        ClassicHit::SetMono(true) => Some("MONO"),
        ClassicHit::SetMono(false) => Some("STEREO"),
        ClassicHit::ClutterInfo => Some("TRACK INFO"),
        ClassicHit::ClutterDoubleSize => Some("DOUBLE SIZE (CTRL+D)"),
        ClassicHit::MainMenu => Some("ASTORIA MENU"),
        ClassicHit::MinimizeWindow => Some("MINIMIZE"),
        ClassicHit::ToggleShade => Some("WINDOWSHADE"),
        ClassicHit::CloseWindow => Some("CLOSE"),
        ClassicHit::Seek(_) => Some("SEEK"),
        ClassicHit::Volume(_) => Some("VOLUME"),
        ClassicHit::Balance(_) => Some("BALANCE"),
        ClassicHit::EqToggleOn => Some("EQ ON/OFF"),
        ClassicHit::EqToggleAuto => Some("EQ AUTO"),
        ClassicHit::EqPresets => Some("RESET EQ"),
        ClassicHit::EqPreamp(_) => Some("PREAMP"),
        ClassicHit::EqBand(_, _) => Some("EQ BAND"),
        ClassicHit::ResizeGrip => Some("DRAG TO SCALE"),
        ClassicHit::ResizePlHeight => Some("DRAG HEIGHT"),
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
        ClassicVisMode::Off => {}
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

fn default_demo_playlist() -> Vec<ClassicTrackRow> {
    vec![
        ClassicTrackRow {
            label: "Astoria - Reference Sine & Sweep".to_string(),
            duration_text: "3:45".to_string(),
            is_current: true,
        },
        ClassicTrackRow {
            label: "Boards of Canada - Roygbiv".to_string(),
            duration_text: "2:31".to_string(),
            is_current: false,
        },
        ClassicTrackRow {
            label: "Daft Punk - Veridis Quo".to_string(),
            duration_text: "5:45".to_string(),
            is_current: false,
        },
        ClassicTrackRow {
            label: "Aphex Twin - Xtal".to_string(),
            duration_text: "4:54".to_string(),
            is_current: false,
        },
        ClassicTrackRow {
            label: "Nujabes - Feather".to_string(),
            duration_text: "2:55".to_string(),
            is_current: false,
        },
        ClassicTrackRow {
            label: "Tycho - Awake".to_string(),
            duration_text: "4:43".to_string(),
            is_current: false,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dock::are_flush_touching;
    use crate::platform::Modifiers;

    struct MockHost {
        monitors: Vec<ScreenRect>,
        dpi: f32,
        primary_down: bool,
        created: Vec<WindowCreateConfig>,
        presents: Vec<(DockWindowId, DirtyRect, ScaleQuality)>,
        regions: Vec<(DockWindowId, Option<Vec<ScreenRect>>)>,
        defers: Vec<Vec<(DockWindowId, ScreenRect, bool)>>,
        ghost_specs: Vec<GhostOutlineSpec>,
        ghost_visible: bool,
        hide_ghost_calls: usize,
        captured: Option<DockWindowId>,
        last_title: String,
        tick_ms: u32,
        minimized: usize,
    }

    impl MockHost {
        fn new() -> Self {
            Self {
                monitors: vec![ScreenRect::new(0, 0, 1920, 1080)],
                dpi: 1.0,
                primary_down: false,
                created: Vec::new(),
                presents: Vec::new(),
                regions: Vec::new(),
                defers: Vec::new(),
                ghost_specs: Vec::new(),
                ghost_visible: false,
                hide_ghost_calls: 0,
                captured: None,
                last_title: String::new(),
                tick_ms: 16,
                minimized: 0,
            }
        }
    }

    impl SessionHost for MockHost {
        fn create_windows(&mut self, configs: &[WindowCreateConfig]) -> Result<(), HostError> {
            self.created = configs.to_vec();
            Ok(())
        }

        fn present_surface(
            &mut self,
            window: DockWindowId,
            _surface: &BgraSurface,
            dirty: DirtyRect,
            quality: ScaleQuality,
        ) -> Result<(), HostError> {
            self.presents.push((window, dirty, quality));
            Ok(())
        }

        fn set_window_region(
            &mut self,
            window: DockWindowId,
            rects: Option<&[ScreenRect]>,
        ) -> Result<(), HostError> {
            self.regions
                .push((window, rects.map(|slice| slice.to_vec())));
            Ok(())
        }

        fn defer_move_resize(
            &mut self,
            updates: &[(DockWindowId, ScreenRect, bool)],
        ) -> Result<(), HostError> {
            self.defers.push(updates.to_vec());
            Ok(())
        }

        fn show_ghost_outline(&mut self, spec: &GhostOutlineSpec) -> Result<(), HostError> {
            self.ghost_specs.push(spec.clone());
            self.ghost_visible = true;
            Ok(())
        }

        fn hide_ghost_outline(&mut self) -> Result<(), HostError> {
            self.ghost_visible = false;
            self.hide_ghost_calls += 1;
            Ok(())
        }

        fn monitor_work_areas(&self) -> Vec<ScreenRect> {
            self.monitors.clone()
        }

        fn dpi_scale_for(&self, _window: DockWindowId) -> f32 {
            self.dpi
        }

        fn is_primary_mouse_down(&self) -> bool {
            self.primary_down
        }

        fn cursor_screen_pos(&self) -> Option<(i32, i32)> {
            None
        }

        fn set_capture(&mut self, window: DockWindowId) {
            self.captured = Some(window);
        }

        fn release_capture(&mut self) {
            self.captured = None;
        }

        fn minimize_window(&mut self, _window: DockWindowId) {
            self.minimized += 1;
        }

        fn set_window_title(
            &mut self,
            _window: DockWindowId,
            title: &str,
        ) -> Result<(), HostError> {
            self.last_title = title.to_string();
            Ok(())
        }

        fn set_tick_interval_ms(&mut self, ms: u32) {
            self.tick_ms = ms;
        }
    }

    #[test]
    fn session_mount_creates_three_windows_and_paints_all() {
        let mut host = MockHost::new();
        let mut session =
            NativeWinampSession::new(WszSkin::default_clean_room(), SessionConfig::default());
        session.mount(&mut host).expect("mount");

        assert_eq!(host.created.len(), 5);
        assert_eq!(host.presents.len(), 3);
        assert!(host.last_title.contains("100%"));
        assert!(host.last_title.contains("Ghost"));
        assert!(are_flush_touching(session.dock.main.rect, session.dock.eq.rect));
        assert!(are_flush_touching(
            session.dock.eq.rect,
            session.dock.playlist.rect
        ));
    }

    #[test]
    fn session_vis_and_marquee_dirty_rect_isolation_during_ghost_and_fast_live_drags() {
        for mode in [MoveResizeMode::Ghost, MoveResizeMode::FastLive] {
            let mut host = MockHost::new();
            let mut cfg = SessionConfig::default();
            cfg.move_resize_mode = mode;
            let mut session = NativeWinampSession::new(WszSkin::default_clean_room(), cfg);
            session.render_state.play_state = ClassicPlayState::Playing;
            session.mount(&mut host).expect("mount");

            let orig_main = session.dock.main.rect;
            let orig_eq = session.dock.eq.rect;
            let orig_pl = session.dock.playlist.rect;

            // Start dragging Main titlebar at (100, 6).
            host.primary_down = true;
            session.handle_event(
                &mut host,
                HostEvent::MouseDown {
                    window: DockWindowId::Main,
                    x: 100,
                    y: 6,
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                },
            );
            assert!(session.is_dragging());
            assert_eq!(host.captured, Some(DockWindowId::Main));

            // Move pointer by (+50, +30).
            session.handle_event(
                &mut host,
                HostEvent::MouseMove {
                    window: DockWindowId::Main,
                    x: 150,
                    y: 36,
                    modifiers: Modifiers::default(),
                },
            );
            if mode == MoveResizeMode::Ghost {
                assert!(host.ghost_visible);
                assert_eq!(host.ghost_specs.last().unwrap().rects.len(), 3);
                assert_eq!(session.dock.main.rect, orig_main);
            } else {
                assert!(!host.ghost_visible);
                assert_eq!(session.dock.main.rect, orig_main.translated(50, 30));
            }

            // Clear presents and fire a 16ms vis tick DURING the active drag!
            host.presents.clear();
            session.handle_event(&mut host, HostEvent::Tick { dt_ms: 16 });
            assert_eq!(
                host.presents,
                vec![(
                    DockWindowId::Main,
                    DirtyRect::new(VIS_X, VIS_Y, VIS_WIDTH, VIS_HEIGHT),
                    ScaleQuality::Smooth
                )],
                "60fps vis tick in {mode:?} drag must ONLY present (24, 43, 76, 16)"
            );

            // Fire a 160ms tick DURING the active drag: vis + marquee ONLY (zero full repaints!).
            host.presents.clear();
            let prev_marquee = session.render_state.marquee_offset;
            session.handle_event(&mut host, HostEvent::Tick { dt_ms: 160 });
            assert!(session.render_state.marquee_offset > prev_marquee);
            assert_eq!(host.presents.len(), 2);
            assert_eq!(
                host.presents[0].1,
                DirtyRect::new(VIS_X, VIS_Y, VIS_WIDTH, VIS_HEIGHT)
            );
            assert_eq!(
                host.presents[1].1,
                DirtyRect::new(MARQUEE_X, MARQUEE_Y, MARQUEE_WIDTH, MARQUEE_HEIGHT)
            );

            // Release pointer to finalize move.
            host.primary_down = false;
            session.handle_event(
                &mut host,
                HostEvent::MouseUp {
                    window: DockWindowId::Main,
                    x: 150,
                    y: 36,
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                },
            );
            assert!(!session.is_dragging());
            assert!(!host.ghost_visible);
            assert_eq!(host.captured, None);
            assert_eq!(session.dock.main.rect, orig_main.translated(50, 30));
            assert_eq!(session.dock.eq.rect, orig_eq.translated(50, 30));
            assert_eq!(session.dock.playlist.rect, orig_pl.translated(50, 30));
        }
    }

    #[test]
    fn session_detach_eq_snaps_magnetically_to_right_of_main() {
        let mut host = MockHost::new();
        let mut session =
            NativeWinampSession::new(WszSkin::default_clean_room(), SessionConfig::default());
        session.mount(&mut host).expect("mount");

        let main_r = session.dock.main.rect;
        let eq_r = session.dock.eq.rect;
        let pl_r = session.dock.playlist.rect;

        // Drag EQ titlebar from (50, 5) to (+280, -112): 5px right of Main.right and 4px below Main.y
        host.primary_down = true;
        session.handle_event(
            &mut host,
            HostEvent::MouseDown {
                window: DockWindowId::Eq,
                x: 50,
                y: 5,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        session.handle_event(
            &mut host,
            HostEvent::MouseMove {
                window: DockWindowId::Eq,
                x: 50 + 280,
                y: 5 - 112,
                modifiers: Modifiers::default(),
            },
        );
        // Only EQ is in the ghost outline when detaching EQ.
        assert_eq!(host.ghost_specs.last().unwrap().rects.len(), 1);

        host.primary_down = false;
        session.handle_event(
            &mut host,
            HostEvent::MouseUp {
                window: DockWindowId::Eq,
                x: 50 + 280,
                y: 5 - 112,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );

        assert_eq!(session.dock.main.rect, main_r);
        assert_eq!(session.dock.playlist.rect, pl_r);
        assert_eq!(session.dock.eq.rect.x, main_r.right());
        assert_eq!(session.dock.eq.rect.y, main_r.y);
        assert_ne!(session.dock.eq.rect, eq_r);
    }

    #[test]
    fn session_scale_grip_and_playlist_height_stretch_reflow() {
        let mut host = MockHost::new();
        let mut session =
            NativeWinampSession::new(WszSkin::default_clean_room(), SessionConfig::default());
        session.mount(&mut host).expect("mount");

        // 1. Drag bottom-right corner of Playlist (ResizeGrip: x=265, y=pl_h-8) rightward by +137px (~150%).
        let pl_h = session.dock.pl_height as i32;
        host.primary_down = true;
        session.handle_event(
            &mut host,
            HostEvent::MouseDown {
                window: DockWindowId::Playlist,
                x: 265,
                y: pl_h - 8,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        session.handle_event(
            &mut host,
            HostEvent::MouseMove {
                window: DockWindowId::Playlist,
                x: 265 + 138,
                y: pl_h - 8,
                modifiers: Modifiers::default(),
            },
        );
        assert!(host.ghost_specs.last().unwrap().label.ends_with('%'));
        host.primary_down = false;
        session.handle_event(
            &mut host,
            HostEvent::MouseUp {
                window: DockWindowId::Playlist,
                x: 265 + 138,
                y: pl_h - 8,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(session.dock.scale_percent, 150);
        assert_eq!(session.dock.main.rect.bottom(), session.dock.eq.rect.y);
        assert_eq!(session.dock.eq.rect.bottom(), session.dock.playlist.rect.y);

        // 2. Reset to 100%, place Playlist ABOVE Main, and drag bottom edge (+60px) to verify reflow.
        session.set_scale_percent(&mut host, 100);
        let main_r = session.dock.main.rect;
        session.dock.playlist.rect =
            ScreenRect::new(main_r.x, main_r.y - session.dock.pl_height as i32, 275, session.dock.pl_height as i32);
        let pl_y_bot = session.dock.pl_height as i32 - 2;
        host.primary_down = true;
        session.handle_event(
            &mut host,
            HostEvent::MouseDown {
                window: DockWindowId::Playlist,
                x: 120,
                y: pl_y_bot,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        session.handle_event(
            &mut host,
            HostEvent::MouseMove {
                window: DockWindowId::Playlist,
                x: 120,
                y: pl_y_bot + 60,
                modifiers: Modifiers::default(),
            },
        );
        assert!(host.ghost_specs.last().unwrap().label.contains("ROWS"));
        host.primary_down = false;
        session.handle_event(
            &mut host,
            HostEvent::MouseUp {
                window: DockWindowId::Playlist,
                x: 120,
                y: pl_y_bot + 60,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(session.dock.pl_height, PL_HEIGHT + 60);
        assert_eq!(session.dock.playlist.rect.bottom(), session.dock.main.rect.y);
        assert_eq!(session.dock.main.rect.y, main_r.y + 60);
    }

    #[test]
    fn session_shortcuts_shade_toggles_and_escape_cancel() {
        let mut host = MockHost::new();
        let mut session =
            NativeWinampSession::new(WszSkin::default_clean_room(), SessionConfig::default());
        session.mount(&mut host).expect("mount");

        let plain = Modifiers::default();
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };

        // G toggles Ghost / FastLive
        session.handle_event(
            &mut host,
            HostEvent::KeyDown {
                window: DockWindowId::Main,
                key: KeyCode::Char('g'),
                modifiers: plain,
            },
        );
        assert_eq!(session.move_resize_mode, MoveResizeMode::FastLive);

        // F toggles Smooth / Crisp
        session.handle_event(
            &mut host,
            HostEvent::KeyDown {
                window: DockWindowId::Main,
                key: KeyCode::Char('f'),
                modifiers: plain,
            },
        );
        assert_eq!(session.scale_quality, ScaleQuality::Crisp);

        // M toggles Classic / Modernized
        session.handle_event(
            &mut host,
            HostEvent::KeyDown {
                window: DockWindowId::Main,
                key: KeyCode::Char('m'),
                modifiers: plain,
            },
        );
        assert!(session.modern_mode);

        // Ctrl+= / Ctrl+- / Ctrl+D / Ctrl+0
        session.handle_event(
            &mut host,
            HostEvent::KeyDown {
                window: DockWindowId::Main,
                key: KeyCode::Char('='),
                modifiers: ctrl,
            },
        );
        assert_eq!(session.dock.scale_percent, 125);
        session.handle_event(
            &mut host,
            HostEvent::KeyDown {
                window: DockWindowId::Main,
                key: KeyCode::Char('-'),
                modifiers: ctrl,
            },
        );
        assert_eq!(session.dock.scale_percent, 100);
        session.handle_event(
            &mut host,
            HostEvent::KeyDown {
                window: DockWindowId::Main,
                key: KeyCode::Char('d'),
                modifiers: ctrl,
            },
        );
        assert_eq!(session.dock.scale_percent, 200);
        session.handle_event(
            &mut host,
            HostEvent::KeyDown {
                window: DockWindowId::Main,
                key: KeyCode::Char('0'),
                modifiers: ctrl,
            },
        );
        assert_eq!(session.dock.scale_percent, 100);

        // Shade toggle updates Main height to 14px and reflows EQ flush below it.
        session.toggle_shade(&mut host);
        assert!(session.render_state.shade_mode);
        assert_eq!(session.dock.main.rect.h, SHADE_HEIGHT as i32);
        assert_eq!(session.dock.main.rect.bottom(), session.dock.eq.rect.y);

        // Escape cancels an active FastLive drag and restores original layout.
        let before_drag = session.dock.clone();
        host.primary_down = true;
        session.handle_event(
            &mut host,
            HostEvent::MouseDown {
                window: DockWindowId::Main,
                x: 80,
                y: 5,
                button: MouseButton::Left,
                modifiers: plain,
            },
        );
        session.handle_event(
            &mut host,
            HostEvent::MouseMove {
                window: DockWindowId::Main,
                x: 180,
                y: 55,
                modifiers: plain,
            },
        );
        assert_ne!(session.dock.main.rect, before_drag.main.rect);
        session.handle_event(
            &mut host,
            HostEvent::KeyDown {
                window: DockWindowId::Main,
                key: KeyCode::Escape,
                modifiers: plain,
            },
        );
        assert!(!session.is_dragging());
        assert_eq!(session.dock.main.rect, before_drag.main.rect);
    }

    #[test]
    fn session_hover_tooltip_550ms_delay_and_skin_hotswap_region_update() {
        let mut host = MockHost::new();
        let mut session =
            NativeWinampSession::new(WszSkin::default_clean_room(), SessionConfig::default());
        session.mount(&mut host).expect("mount");

        // Move pointer over Play button (x=48, y=96).
        session.handle_event(
            &mut host,
            HostEvent::MouseMove {
                window: DockWindowId::Main,
                x: 48,
                y: 96,
                modifiers: Modifiers::default(),
            },
        );
        session.handle_event(&mut host, HostEvent::Tick { dt_ms: 500 });
        assert!(!session.is_tooltip_visible());

        host.presents.clear();
        session.handle_event(&mut host, HostEvent::Tick { dt_ms: 60 });
        assert!(session.is_tooltip_visible());
        assert!(
            host.presents
                .iter()
                .any(|&(win, dirty, _)| win == DockWindowId::Main && dirty.w < WINAMP_WIDTH),
            "tooltip reveal must present only the pill dirty rect"
        );

        // MouseLeave dismisses the static tooltip cleanly.
        session.handle_event(
            &mut host,
            HostEvent::MouseLeave {
                window: DockWindowId::Main,
            },
        );
        assert!(!session.is_tooltip_visible());

        // Hot-swap skin with a non-rectangular REGION.TXT mask -> verifies SetWindowRgn update.
        let mut masked_skin = WszSkin::default_clean_room();
        masked_skin.name = "Masked Test".to_string();
        let mut mask = vec![1u8; (WINAMP_WIDTH * MAIN_HEIGHT) as usize];
        // Cut out top-left 4x4 corner
        for y in 0..4usize {
            for x in 0..4usize {
                mask[y * WINAMP_WIDTH as usize + x] = 0;
            }
        }
        masked_skin.region_mask_normal = Some(mask);

        host.regions.clear();
        host.presents.clear();
        session.hot_swap_skin(&mut host, masked_skin).expect("hot swap");

        let main_rgn = host
            .regions
            .iter()
            .find(|(w, _)| *w == DockWindowId::Main)
            .and_then(|(_, r)| r.as_ref())
            .expect("Main must receive non-empty SetWindowRgn rects");
        assert_eq!(main_rgn.len(), 2);
        assert_eq!(main_rgn[0], ScreenRect::new(4, 0, 271, 4));
        assert_eq!(main_rgn[1], ScreenRect::new(0, 4, 275, 112));
        assert_eq!(host.presents.len(), 3);
    }

    #[test]
    fn session_focus_lost_and_window_scoped_capture_lost_cancel_drags() {
        let mut host = MockHost::new();
        let mut cfg = SessionConfig::default();
        cfg.move_resize_mode = MoveResizeMode::FastLive;
        let mut session = NativeWinampSession::new(WszSkin::default_clean_room(), cfg);
        session.mount(&mut host).expect("mount");

        let orig = session.dock.main.rect;
        host.primary_down = true;
        session.handle_event(
            &mut host,
            HostEvent::MouseDown {
                window: DockWindowId::Main,
                x: 80,
                y: 5,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        session.handle_event(
            &mut host,
            HostEvent::MouseMove {
                window: DockWindowId::Main,
                x: 130,
                y: 35,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(session.active_drag_window(), Some(DockWindowId::Main));

        // CaptureLost from an unrelated window (Eq) must NOT cancel Main's drag.
        session.handle_event(
            &mut host,
            HostEvent::CaptureLost {
                window: DockWindowId::Eq,
            },
        );
        assert!(session.is_dragging());

        // CaptureLost on Main cancels Main's drag and restores original layout.
        session.handle_event(
            &mut host,
            HostEvent::CaptureLost {
                window: DockWindowId::Main,
            },
        );
        assert!(!session.is_dragging());
        assert_eq!(session.dock.main.rect, orig);

        // FocusLost on the active drag window also cancels cleanly.
        session.handle_event(
            &mut host,
            HostEvent::MouseDown {
                window: DockWindowId::Main,
                x: 80,
                y: 5,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        session.handle_event(
            &mut host,
            HostEvent::MouseMove {
                window: DockWindowId::Main,
                x: 140,
                y: 45,
                modifiers: Modifiers::default(),
            },
        );
        assert!(session.is_dragging());
        session.handle_event(
            &mut host,
            HostEvent::FocusLost {
                window: DockWindowId::Main,
            },
        );
        assert!(!session.is_dragging());
        assert_eq!(session.dock.main.rect, orig);
    }

    #[test]
    fn session_tooltip_preserved_across_repaint_and_cleared_on_hide_or_scale() {
        let mut host = MockHost::new();
        let mut session =
            NativeWinampSession::new(WszSkin::default_clean_room(), SessionConfig::default());
        session.mount(&mut host).expect("mount");

        // Reveal tooltip over Play button on Main.
        session.handle_event(
            &mut host,
            HostEvent::MouseMove {
                window: DockWindowId::Main,
                x: 48,
                y: 96,
                modifiers: Modifiers::default(),
            },
        );
        session.handle_event(&mut host, HostEvent::Tick { dt_ms: 600 });
        assert!(session.is_tooltip_visible());
        let tr = session.tooltip_rect.expect("tooltip rect");

        // A full repaint (such as the 1Hz clock tick) must re-stamp the tooltip cleanly.
        session.repaint_window(&mut host, DockWindowId::Main).expect("repaint");
        assert!(session.is_tooltip_visible());
        assert_eq!(
            session.main_surf.get_pixel(tr.x as u32, tr.y as u32),
            session.ui_colors.accent
        );

        // Rescaling clears tooltip state cleanly.
        session.set_scale_percent(&mut host, 150);
        assert!(!session.is_tooltip_visible());

        // Reveal tooltip over EQ ON button, then hide EQ -> tooltip state clears cleanly.
        session.set_scale_percent(&mut host, 100);
        session.handle_event(
            &mut host,
            HostEvent::MouseMove {
                window: DockWindowId::Eq,
                x: 20,
                y: 22,
                modifiers: Modifiers::default(),
            },
        );
        session.handle_event(&mut host, HostEvent::Tick { dt_ms: 600 });
        assert!(session.is_tooltip_visible());
        session.set_eq_visible(&mut host, false);
        assert!(!session.is_tooltip_visible());
    }

    #[test]
    fn session_mouse_up_requires_matching_press_and_ghost_scale_updates_title_and_g_guarded() {
        let mut host = MockHost::new();
        let mut session =
            NativeWinampSession::new(WszSkin::default_clean_room(), SessionConfig::default());
        session.mount(&mut host).expect("mount");

        // Stray MouseUp over [X] Close without prior press must NOT exit.
        let flow = session.handle_event(
            &mut host,
            HostEvent::MouseUp {
                window: DockWindowId::Main,
                x: 268,
                y: 6,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(flow, ControlFlow::Continue);

        // Pressing Play then releasing over [X] Close must NOT exit.
        session.handle_event(
            &mut host,
            HostEvent::MouseDown {
                window: DockWindowId::Main,
                x: 48,
                y: 96,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        let flow2 = session.handle_event(
            &mut host,
            HostEvent::MouseUp {
                window: DockWindowId::Main,
                x: 268,
                y: 6,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(flow2, ControlFlow::Continue);
        assert_eq!(session.render_state.pressed, None);

        // During Ghost ResizeScale drag: G key is ignored, and release updates window title.
        let pl_h = session.dock.pl_height as i32;
        host.primary_down = true;
        session.handle_event(
            &mut host,
            HostEvent::MouseDown {
                window: DockWindowId::Playlist,
                x: 265,
                y: pl_h - 8,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        session.handle_event(
            &mut host,
            HostEvent::KeyDown {
                window: DockWindowId::Playlist,
                key: KeyCode::Char('g'),
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(session.move_resize_mode, MoveResizeMode::Ghost);
        session.handle_event(
            &mut host,
            HostEvent::MouseMove {
                window: DockWindowId::Playlist,
                x: 265 + 138,
                y: pl_h - 8,
                modifiers: Modifiers::default(),
            },
        );
        host.primary_down = false;
        session.handle_event(
            &mut host,
            HostEvent::MouseUp {
                window: DockWindowId::Playlist,
                x: 265 + 138,
                y: pl_h - 8,
                button: MouseButton::Left,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(session.dock.scale_percent, 150);
        assert!(host.last_title.contains("150%"));
    }
}

