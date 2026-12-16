//! Custom iced Canvas widgets for Astoria:
//! 1. Live FFT spectrum / oscilloscope instrument display (Modernized mode).
//! 2. Isolated `76x16` Classic Winamp `VISCOLOR.TXT` visualizer canvas (`ClassicVisCanvas`)
//!    for minimal partial-damage updates during 30fps playback.
//! 3. Interactive Classic Winamp `.wsz` viewport (`ClassicViewport`) for authentic mouse
//!    press/release state, slider/scale/playlist-height dragging (with Win32 ghost outline),
//!    scroll-wheel volume & playlist scroll, and hover target reporting for static button tooltips.
//! 4. Matching bottom-edge playlist stretch + bottom-right scale grip bar for Modernized mode.

use std::sync::Arc;

use astoria_audio::{NUM_BARS, OSC_SAMPLES};
use astoria_wsz::{
    playlist_visible_rows_for, ClassicHit, ClassicPlTab, ClassicRenderState, ClassicRepeatMode,
    ClassicShuffleMode, ClassicVisMode, SkinUiPalette, WszSkin, EQ_HEIGHT, MAIN_HEIGHT,
    PL_MAX_HEIGHT, PL_MIN_HEIGHT, WINAMP_WIDTH,
};
use iced::mouse;
use iced::widget::canvas::{self, Canvas, Event, Frame, Geometry, Path, Stroke};
use iced::{Color, Element, Length, Point, Rectangle, Renderer, Size, Theme};

use crate::settings::{ResizeDragMode, MAX_SCALE_PERCENT, MIN_SCALE_PERCENT};
use crate::theme::{AMBER, BORDER_STRONG, CHASSIS_BG, MINT, PEAK_RED, WELL_BG};

pub struct VisualizerWidget {
    pub bars: [f32; NUM_BARS],
    pub peaks: [f32; NUM_BARS],
    pub osc: [f32; OSC_SAMPLES],
    pub mode: ClassicVisMode,
    pub on_click: fn() -> crate::Message,
}

impl canvas::Program<crate::Message> for VisualizerWidget {
    type State = ();

    fn update(
        &self,
        _state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<crate::Message>> {
        if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) = event {
            if cursor.is_over(bounds) {
                return Some(canvas::Action::publish((self.on_click)()).and_capture());
            }
        }
        None
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if cursor.is_over(bounds) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), WELL_BG);

        let grid_col = Color::from_rgba(1.0, 1.0, 1.0, 0.045);
        let mut gx = 4.0;
        while gx < bounds.width {
            let mut gy = 4.0;
            while gy < bounds.height {
                frame.fill_rectangle(Point::new(gx, gy), Size::new(1.0, 1.0), grid_col);
                gy += 6.0;
            }
            gx += 6.0;
        }

        match self.mode {
            ClassicVisMode::Spectrum => {
                let pad = 2.0;
                let gap = 1.0;
                let usable_w = (bounds.width - pad * 2.0).max(19.0);
                let usable_h = (bounds.height - pad * 2.0).max(8.0);
                let bw = ((usable_w - gap * (NUM_BARS as f32 - 1.0)) / NUM_BARS as f32).max(2.0);

                for i in 0..NUM_BARS {
                    let bx = pad + i as f32 * (bw + gap);
                    let val = self.bars[i].clamp(0.0, 1.0);
                    let bh = (val * usable_h).round();
                    if bh >= 1.0 {
                        let seg_h = 2.0;
                        let seg_gap = 1.0;
                        let mut y = 0.0;
                        while y < bh {
                            let frac = y / usable_h;
                            let col = if frac > 0.78 {
                                PEAK_RED
                            } else if frac > 0.45 {
                                AMBER
                            } else {
                                MINT
                            };
                            let py = bounds.height - pad - y - seg_h;
                            if py >= pad {
                                frame.fill_rectangle(Point::new(bx, py), Size::new(bw, seg_h), col);
                            }
                            y += seg_h + seg_gap;
                        }
                    }
                    let peak = self.peaks[i].clamp(0.0, 1.0);
                    if peak > 0.03 {
                        let py = (bounds.height - pad - (peak * usable_h).round() - 2.0).max(pad);
                        frame.fill_rectangle(
                            Point::new(bx, py),
                            Size::new(bw, 1.5),
                            Color::from_rgb(0.88, 0.91, 0.95),
                        );
                    }
                }
            }
            ClassicVisMode::Oscilloscope => {
                let mid_y = bounds.height * 0.5;
                let amp = (bounds.height * 0.42).max(4.0);
                let path = Path::new(|b| {
                    for (i, &s) in self.osc.iter().enumerate() {
                        let x = (i as f32 / (OSC_SAMPLES - 1) as f32) * bounds.width;
                        let y = mid_y - s.clamp(-1.0, 1.0) * amp;
                        if i == 0 {
                            b.move_to(Point::new(x, y));
                        } else {
                            b.line_to(Point::new(x, y));
                        }
                    }
                });
                frame.stroke(&path, Stroke::default().with_color(MINT).with_width(1.5));
            }
        }

        vec![frame.into_geometry()]
    }
}

pub fn visualizer_canvas<'a>(
    bars: [f32; NUM_BARS],
    peaks: [f32; NUM_BARS],
    osc: [f32; OSC_SAMPLES],
    mode: ClassicVisMode,
    width: f32,
    height: f32,
) -> Element<'a, crate::Message> {
    Canvas::new(VisualizerWidget {
        bars,
        peaks,
        osc,
        mode,
        on_click: || crate::Message::ToggleVisMode,
    })
    .width(width)
    .height(height)
    .into()
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct GhostPlDrag {
    win_x: i32,
    win_y: i32,
    orig_w: i32,
    orig_h: i32,
    start_cy: i32,
    px_per_logical_y: f32,
    min_pl_height: u32,
    last_pl_height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct GhostScaleDrag {
    win_x: i32,
    win_y: i32,
    orig_w: i32,
    orig_h: i32,
    start_cx: i32,
    start_cy: i32,
    last_scale: u16,
}

fn compute_ghost_scale(start_scale: u16, g: &GhostScaleDrag, cx: i32, cy: i32) -> (u16, i32, i32) {
    let dx = (cx - g.start_cx) as f32;
    let dy = (cy - g.start_cy) as f32;
    let px_per_pct_x = (g.orig_w.max(1) as f32) / (start_scale.max(1) as f32);
    let px_per_pct_y = (g.orig_h.max(1) as f32) / (start_scale.max(1) as f32);
    let delta_pct = ((dx / px_per_pct_x + dy / px_per_pct_y) * 0.5).round() as i32;
    let target = (start_scale as i32 + delta_pct)
        .clamp(MIN_SCALE_PERCENT as i32, MAX_SCALE_PERCENT as i32) as u16;
    let ratio = (target as f32) / (start_scale.max(1) as f32);
    let gw = (g.orig_w as f32 * ratio).round().max(32.0) as i32;
    let gh = (g.orig_h as f32 * ratio).round().max(32.0) as i32;
    (target, gw, gh)
}

fn compute_ghost_pl_height(start_pl_height: u32, g: &GhostPlDrag, cy: i32) -> (u32, i32) {
    let delta_logical = ((cy - g.start_cy) as f32 / g.px_per_logical_y.max(0.01)).round() as i32;
    let min_h = g.min_pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT) as i32;
    let target = (start_pl_height as i32 + delta_logical).clamp(min_h, PL_MAX_HEIGHT as i32) as u32;
    let delta_committed = target as i32 - start_pl_height as i32;
    let gh = (g.orig_h as f32 + delta_committed as f32 * g.px_per_logical_y)
        .round()
        .max(32.0) as i32;
    (target, gh)
}

/// Isolated `76x16` Classic Winamp live `VISCOLOR.TXT` visualizer canvas positioned at `(24, 43)`.
/// Kept separate from `ClassicViewport` so 30fps playback only damages a `76x16` rect.
pub struct ClassicVisCanvas {
    pub vis_colors: [[u8; 4]; 24],
    pub mode: ClassicVisMode,
    pub bars: [f32; NUM_BARS],
    pub peaks: [f32; NUM_BARS],
    pub osc: [f32; OSC_SAMPLES],
}

impl canvas::Program<crate::Message> for ClassicVisCanvas {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let vc = &self.vis_colors;

        match self.mode {
            ClassicVisMode::Spectrum => {
                for i in 0..NUM_BARS {
                    let bx = i as f32 * 4.0;
                    let bh = (self.bars[i].clamp(0.0, 1.0) * 16.0).round() as usize;
                    for row in 0..bh {
                        let py = (15 - row) as f32;
                        let c_idx = 17usize.saturating_sub(row).clamp(2, 17);
                        frame.fill_rectangle(
                            Point::new(bx, py),
                            Size::new(3.0, 1.0),
                            rgba_to_color(vc[c_idx]),
                        );
                    }
                    let ph = (self.peaks[i].clamp(0.0, 1.0) * 15.0).round() as usize;
                    if ph > 0 {
                        let py = (15 - ph) as f32;
                        frame.fill_rectangle(
                            Point::new(bx, py),
                            Size::new(3.0, 1.0),
                            rgba_to_color(vc[23]),
                        );
                    }
                }
            }
            ClassicVisMode::Oscilloscope => {
                for (i, &sample) in self.osc.iter().enumerate() {
                    let y_off = ((1.0 - sample.clamp(-1.0, 1.0)) * 7.5)
                        .round()
                        .clamp(0.0, 15.0);
                    let dist = (sample.abs() * 4.0).round() as usize;
                    let col = rgba_to_color(vc[18 + dist.min(4)]);
                    frame.fill_rectangle(
                        Point::new(i as f32, y_off),
                        Size::new(1.0, 1.0),
                        col,
                    );
                }
            }
        }

        vec![frame.into_geometry()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ClassicDragControl {
    Seek,
    Volume,
    Balance,
    EqPreamp,
    EqBand(usize),
    ResizePlHeight {
        start_pl_height: u32,
        start_ly: f32,
        screen: Option<GhostPlDrag>,
        use_ghost: bool,
    },
    ResizeScale {
        start_scale: u16,
        start_phys_x: f32,
        start_phys_y: f32,
        logical_w: f32,
        logical_h: f32,
        screen: Option<GhostScaleDrag>,
        use_ghost: bool,
    },
}

/// Interactive Classic Winamp `.wsz` overlay viewport.
/// Handles mouse hit/drag/wheel and hover target reporting ONLY, always returning empty
/// geometry so 30fps playback causes ZERO full-window canvas damage.
pub struct ClassicViewport {
    pub skin: Arc<WszSkin>,
    pub palette: SkinUiPalette,
    pub state: ClassicRenderState,
    pub scale_percent: u16,
    pub window_raw_id: u64,
    pub resize_drag_mode: ResizeDragMode,
    pub is_window_moving: bool,
}

#[derive(Default)]
pub struct ClassicViewportState {
    drag_control: Option<ClassicDragControl>,
    pressed_button: Option<ClassicHit>,
    hovered_hit: Option<(ClassicHit, [f32; 4])>,
}

fn rgba_to_color(c: [u8; 4]) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], c[3] as f32 / 255.0)
}

fn drag_control_for(hit: ClassicHit) -> Option<ClassicDragControl> {
    match hit {
        ClassicHit::Seek(_) => Some(ClassicDragControl::Seek),
        ClassicHit::Volume(_) => Some(ClassicDragControl::Volume),
        ClassicHit::Balance(_) => Some(ClassicDragControl::Balance),
        ClassicHit::EqPreamp(_) => Some(ClassicDragControl::EqPreamp),
        ClassicHit::EqBand(b, _) => Some(ClassicDragControl::EqBand(b)),
        _ => None,
    }
}

fn compute_drag_hit(ctrl: ClassicDragControl, lx: f32, ly: f32) -> Option<ClassicHit> {
    match ctrl {
        ClassicDragControl::Seek => {
            let frac = ((lx - 16.0) / 248.0).clamp(0.0, 1.0);
            Some(ClassicHit::Seek(frac))
        }
        ClassicDragControl::Volume => {
            let frac = ((lx - 107.0) / 68.0).clamp(0.0, 1.0);
            Some(ClassicHit::Volume(frac))
        }
        ClassicDragControl::Balance => {
            let frac = (((lx - 177.0) / 38.0).clamp(0.0, 1.0) * 2.0) - 1.0;
            Some(ClassicHit::Balance(frac))
        }
        ClassicDragControl::EqPreamp => {
            let ey = ly - MAIN_HEIGHT as f32;
            let db = (1.0 - ((ey - 38.0) / 63.0).clamp(0.0, 1.0)) * 24.0 - 12.0;
            Some(ClassicHit::EqPreamp(db))
        }
        ClassicDragControl::EqBand(band) => {
            let ey = ly - MAIN_HEIGHT as f32;
            let db = (1.0 - ((ey - 38.0) / 63.0).clamp(0.0, 1.0)) * 24.0 - 12.0;
            Some(ClassicHit::EqBand(band, db))
        }
        ClassicDragControl::ResizePlHeight { .. } | ClassicDragControl::ResizeScale { .. } => None,
    }
}

fn compute_scale_from_anchor(
    start_scale: u16,
    start_phys_x: f32,
    start_phys_y: f32,
    logical_w: f32,
    logical_h: f32,
    cur_scale: u16,
    cur_logical: Point,
) -> u16 {
    let cur_sf = (cur_scale as f32) / 100.0;
    let cur_phys_x = cur_logical.x * cur_sf;
    let cur_phys_y = cur_logical.y * cur_sf;
    let dx = cur_phys_x - start_phys_x;
    let dy = cur_phys_y - start_phys_y;
    let pct_x = (dx / logical_w.max(1.0)) * 100.0;
    let pct_y = (dy / logical_h.max(1.0)) * 100.0;
    let delta_pct = ((pct_x + pct_y) * 0.5).round() as i32;
    (start_scale as i32 + delta_pct).clamp(MIN_SCALE_PERCENT as i32, MAX_SCALE_PERCENT as i32)
        as u16
}

pub fn same_hover_target(a: ClassicHit, b: ClassicHit) -> bool {
    match (a, b) {
        (ClassicHit::Seek(_), ClassicHit::Seek(_))
        | (ClassicHit::Volume(_), ClassicHit::Volume(_))
        | (ClassicHit::Balance(_), ClassicHit::Balance(_))
        | (ClassicHit::EqPreamp(_), ClassicHit::EqPreamp(_))
        | (ClassicHit::PlaylistScroll(_), ClassicHit::PlaylistScroll(_)) => true,
        (ClassicHit::EqBand(i, _), ClassicHit::EqBand(j, _)) => i == j,
        (x, y) => x == y,
    }
}

pub fn same_hover_rect(a: [f32; 4], b: [f32; 4]) -> bool {
    (a[0] - b[0]).abs() < 0.5
        && (a[1] - b[1]).abs() < 0.5
        && (a[2] - b[2]).abs() < 0.5
        && (a[3] - b[3]).abs() < 0.5
}

pub fn classic_tooltip_label(hit: ClassicHit, st: &ClassicRenderState) -> Option<&'static str> {
    match hit {
        ClassicHit::DragWindow | ClassicHit::PlaylistRow(_) => None,
        ClassicHit::Prev => Some("Previous Track"),
        ClassicHit::Play => Some("Play"),
        ClassicHit::Pause => Some("Pause"),
        ClassicHit::Stop => Some("Stop"),
        ClassicHit::Next => Some("Next Track"),
        ClassicHit::Eject => Some("Open Menu / Files"),
        ClassicHit::Shuffle => Some(match st.shuffle {
            ClassicShuffleMode::Off => "Shuffle: Off",
            ClassicShuffleMode::On => "Shuffle: On",
            ClassicShuffleMode::Smart => "Smart Shuffle",
        }),
        ClassicHit::Repeat => Some(match st.repeat {
            ClassicRepeatMode::Off => "Repeat: Off",
            ClassicRepeatMode::All => "Repeat: All",
            ClassicRepeatMode::One => "Repeat: One",
        }),
        ClassicHit::ToggleEq => Some("Toggle Equalizer"),
        ClassicHit::TogglePl => Some("Toggle Playlist"),
        ClassicHit::ToggleVis => Some("Switch Spectrum / Scope"),
        ClassicHit::ToggleTimeMode => Some("Toggle Elapsed / Remaining"),
        ClassicHit::SetMono(true) => Some("Mono Output"),
        ClassicHit::SetMono(false) => Some("Stereo Output"),
        ClassicHit::ClutterInfo => Some("Track Info"),
        ClassicHit::ClutterDoubleSize => Some("Toggle 200% Scale"),
        ClassicHit::MainMenu => Some("Main Menu"),
        ClassicHit::MinimizeWindow => Some("Minimize"),
        ClassicHit::ToggleShade => Some("Window Shade"),
        ClassicHit::CloseWindow => Some("Close Astoria"),
        ClassicHit::Seek(_) => Some("Seek Position"),
        ClassicHit::Volume(_) => Some("Volume (Wheel +-5%)"),
        ClassicHit::Balance(_) => Some("Stereo Balance"),
        ClassicHit::EqToggleOn => Some("EQ On / Off"),
        ClassicHit::EqToggleAuto => Some("Spotify Autoplay"),
        ClassicHit::EqPresets => Some("Cycle EQ Preset"),
        ClassicHit::EqPreamp(_) => Some("EQ Preamp"),
        ClassicHit::EqBand(_, _) => Some("EQ Band"),
        ClassicHit::PlaylistScroll(_) => Some("Scroll Playlist"),
        ClassicHit::PlTab(ClassicPlTab::Queue) => Some("Live Queue / Track List"),
        ClassicHit::PlTab(ClassicPlTab::Playlists) => Some("Spotify Playlists"),
        ClassicHit::PlTab(ClassicPlTab::Liked) => Some("Liked Songs"),
        ClassicHit::PlTab(ClassicPlTab::Recent) => Some("Recently Played"),
        ClassicHit::PlTab(ClassicPlTab::Dj) => Some("Spotify AI DJ"),
        ClassicHit::PlTab(ClassicPlTab::Devices) => Some("Soloist & Connect Devices"),
        ClassicHit::PlBreadcrumbBack => Some("Back to Tabs"),
        ClassicHit::PlBreadcrumbPlayAll => Some("Play All Tracks"),
        ClassicHit::PlSearchBox => Some("Search Spotify (Ctrl+F)"),
        ClassicHit::PlSearchSubmit => Some("Run Spotify Search"),
        ClassicHit::PlAdd => Some("Add / Like / Playlist"),
        ClassicHit::PlRem => Some("Remove / Unlike / Clear"),
        ClassicHit::PlSel => Some("Select Queue / View"),
        ClassicHit::PlMisc => Some("AI DJ / Radio / Devices / Info"),
        ClassicHit::PlListOpts => Some("Options & Scale"),
        ClassicHit::ResizePlHeight => Some("Drag Playlist Height"),
        ClassicHit::ResizeGrip => Some("Drag Scale %"),
    }
}

fn wheel_direction(delta: &mouse::ScrollDelta) -> i32 {
    match delta {
        mouse::ScrollDelta::Lines { y, .. } => {
            if *y > 0.0 {
                1
            } else if *y < 0.0 {
                -1
            } else {
                0
            }
        }
        mouse::ScrollDelta::Pixels { y, .. } => {
            if *y > 4.0 {
                1
            } else if *y < -4.0 {
                -1
            } else {
                0
            }
        }
    }
}

impl canvas::Program<crate::Message> for ClassicViewport {
    type State = ClassicViewportState;

    fn update(
        &self,
        local: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<crate::Message>> {
        // Viewport scaling (`scale_percent`) is handled by iced's `scale_factor`, so bounds and
        // cursor positions here are already in exact 1x Winamp logical coordinates (`0..275`).

        // Cancel any active resize drag on Escape so Ghost or Fast Live drags never stick.
        if let Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
            ..
        }) = event
        {
            if let Some(ctrl) = local.drag_control.take() {
                match ctrl {
                    ClassicDragControl::ResizeScale { use_ghost: true, .. }
                    | ClassicDragControl::ResizePlHeight { use_ghost: true, .. } => {
                        crate::win_resize_ghost::hide();
                        return Some(canvas::Action::capture());
                    }
                    ClassicDragControl::ResizeScale { use_ghost: false, .. }
                    | ClassicDragControl::ResizePlHeight { use_ghost: false, .. } => {
                        return Some(
                            canvas::Action::publish(crate::Message::EndResizeDrag).and_capture(),
                        );
                    }
                    other => {
                        local.drag_control = Some(other);
                    }
                }
            }
        }

        // Cancel any active resize drag or hover target if focus leaves the window.
        if let Event::Window(iced::window::Event::Unfocused) = event {
            local.pressed_button = None;
            let had_hover = local.hovered_hit.take().is_some();
            if let Some(ctrl) = local.drag_control.take() {
                match ctrl {
                    ClassicDragControl::ResizeScale { use_ghost: true, .. }
                    | ClassicDragControl::ResizePlHeight { use_ghost: true, .. } => {
                        crate::win_resize_ghost::hide();
                    }
                    ClassicDragControl::ResizeScale { use_ghost: false, .. }
                    | ClassicDragControl::ResizePlHeight { use_ghost: false, .. } => {
                        return Some(canvas::Action::publish(crate::Message::EndResizeDrag));
                    }
                    _ => {}
                }
            }
            if had_hover {
                return Some(canvas::Action::publish(crate::Message::ClassicHoverTarget(
                    None,
                )));
            }
            return None;
        }

        // Always handle left release even if cursor moved outside the window bounds so no sprite sticks pressed.
        if let Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) = event {
            if let Some(ctrl) = local.drag_control.take() {
                match ctrl {
                    ClassicDragControl::ResizeScale {
                        start_scale,
                        screen: Some(g),
                        use_ghost: true,
                        ..
                    } => {
                        crate::win_resize_ghost::hide();
                        let msg = if g.last_scale != start_scale {
                            crate::Message::SetScalePercent(g.last_scale)
                        } else {
                            crate::Message::ClassicPress(None)
                        };
                        return Some(canvas::Action::publish(msg).and_capture());
                    }
                    ClassicDragControl::ResizePlHeight {
                        start_pl_height,
                        screen: Some(g),
                        use_ghost: true,
                        ..
                    } => {
                        crate::win_resize_ghost::hide();
                        let msg = if g.last_pl_height != start_pl_height {
                            crate::Message::SetPlHeight(g.last_pl_height)
                        } else {
                            crate::Message::ClassicPress(None)
                        };
                        return Some(canvas::Action::publish(msg).and_capture());
                    }
                    ClassicDragControl::ResizeScale { .. }
                    | ClassicDragControl::ResizePlHeight { .. } => {
                        return Some(
                            canvas::Action::publish(crate::Message::EndResizeDrag).and_capture(),
                        );
                    }
                    _ => {
                        return Some(
                            canvas::Action::publish(crate::Message::ClassicPress(None))
                                .and_capture(),
                        );
                    }
                }
            }
            if let Some(pressed) = local.pressed_button.take() {
                let activate = cursor.position_in(bounds).and_then(|pos| {
                    let current = self.skin.hit_test(&self.state, pos.x, pos.y)?;
                    let same = match (pressed, current) {
                        (ClassicHit::PlaylistScroll(_), ClassicHit::PlaylistScroll(_)) => true,
                        (a, b) => a == b,
                    };
                    if same {
                        Some(pressed)
                    } else {
                        None
                    }
                });
                return Some(
                    canvas::Action::publish(crate::Message::ClassicRelease(activate)).and_capture(),
                );
            }
            return None;
        }

        if let Event::Mouse(mouse::Event::CursorLeft) = event {
            if local.hovered_hit.take().is_some() {
                return Some(canvas::Action::publish(crate::Message::ClassicHoverTarget(
                    None,
                )));
            }
            return None;
        }

        // Smooth axis-clamped dragging + non-intrusive hover tracking.
        if let Event::Mouse(mouse::Event::CursorMoved { .. }) = event {
            if let Some(ref mut ctrl) = local.drag_control {
                match ctrl {
                    ClassicDragControl::ResizeScale {
                        start_scale,
                        screen: Some(ref mut g),
                        use_ghost,
                        ..
                    } => {
                        if let Some((cx, cy)) = crate::win_resize_ghost::get_cursor_pos() {
                            let (target, gw, gh) = compute_ghost_scale(*start_scale, g, cx, cy);
                            g.last_scale = target;
                            if *use_ghost {
                                let label = format!("{target}%");
                                let accent = [
                                    self.palette.accent[0],
                                    self.palette.accent[1],
                                    self.palette.accent[2],
                                ];
                                crate::win_resize_ghost::update_outline(
                                    g.win_x, g.win_y, gw, gh, &label, accent,
                                );
                            } else if target != self.scale_percent {
                                return Some(
                                    canvas::Action::publish(crate::Message::DragScalePercent(
                                        target,
                                    ))
                                    .and_capture(),
                                );
                            }
                        }
                        return Some(canvas::Action::capture());
                    }
                    ClassicDragControl::ResizePlHeight {
                        start_pl_height,
                        screen: Some(ref mut g),
                        use_ghost,
                        ..
                    } => {
                        if let Some((_, cy)) = crate::win_resize_ghost::get_cursor_pos() {
                            let (target, gh) = compute_ghost_pl_height(*start_pl_height, g, cy);
                            g.last_pl_height = target;
                            if *use_ghost {
                                let rows = playlist_visible_rows_for(target, true);
                                let label = format!("{rows} ROWS");
                                let accent = [
                                    self.palette.accent[0],
                                    self.palette.accent[1],
                                    self.palette.accent[2],
                                ];
                                crate::win_resize_ghost::update_outline(
                                    g.win_x, g.win_y, g.orig_w, gh, &label, accent,
                                );
                            } else if target != self.state.pl_height {
                                return Some(
                                    canvas::Action::publish(crate::Message::DragPlHeight(target))
                                        .and_capture(),
                                );
                            }
                        }
                        return Some(canvas::Action::capture());
                    }
                    _ => {}
                }

                let ctrl_copy = *ctrl;
                if let Some(pos) = cursor.position_from(bounds.position()) {
                    match ctrl_copy {
                        ClassicDragControl::ResizeScale {
                            start_scale,
                            start_phys_x,
                            start_phys_y,
                            logical_w,
                            logical_h,
                            ..
                        } => {
                            let target = compute_scale_from_anchor(
                                start_scale,
                                start_phys_x,
                                start_phys_y,
                                logical_w,
                                logical_h,
                                self.scale_percent,
                                pos,
                            );
                            if target != self.scale_percent {
                                return Some(
                                    canvas::Action::publish(crate::Message::DragScalePercent(
                                        target,
                                    ))
                                    .and_capture(),
                                );
                            }
                            return Some(canvas::Action::capture());
                        }
                        ClassicDragControl::ResizePlHeight {
                            start_pl_height,
                            start_ly,
                            ..
                        } => {
                            let delta_y = (pos.y - start_ly).round() as i32;
                            let target_h = (start_pl_height as i32 + delta_y)
                                .clamp(PL_MIN_HEIGHT as i32, PL_MAX_HEIGHT as i32)
                                as u32;
                            if target_h != self.state.pl_height {
                                return Some(
                                    canvas::Action::publish(crate::Message::DragPlHeight(target_h))
                                        .and_capture(),
                                );
                            }
                            return Some(canvas::Action::capture());
                        }
                        other => {
                            if let Some(hit) = compute_drag_hit(other, pos.x, pos.y) {
                                return Some(
                                    canvas::Action::publish(crate::Message::ClassicDrag(hit))
                                        .and_capture(),
                                );
                            }
                        }
                    }
                }
                return None;
            }

            if local.pressed_button.is_some() {
                return None;
            }

            if let Some(pos) = cursor.position_in(bounds) {
                let next_hit = self
                    .skin
                    .hit_test_with_rect(&self.state, pos.x, pos.y)
                    .filter(|(h, _)| classic_tooltip_label(*h, &self.state).is_some())
                    .map(|(h, (rx, ry, rw, rh))| (h, [rx, ry, rw, rh]));
                let changed = match (local.hovered_hit, next_hit) {
                    (Some((ah, ar)), Some((bh, br))) => {
                        !same_hover_target(ah, bh) || !same_hover_rect(ar, br)
                    }
                    (None, None) => false,
                    _ => true,
                };
                if changed {
                    local.hovered_hit = next_hit;
                    return Some(canvas::Action::publish(crate::Message::ClassicHoverTarget(
                        next_hit,
                    )));
                }
            } else if local.hovered_hit.take().is_some() {
                return Some(canvas::Action::publish(crate::Message::ClassicHoverTarget(
                    None,
                )));
            }
            return None;
        }

        let pos = cursor.position_in(bounds)?;
        let lx = pos.x;
        let ly = pos.y;

        match event {
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let dir = wheel_direction(delta);
                if dir == 0 {
                    return None;
                }
                // Main window (and shade bar): scroll wheel adjusts volume +-5% like Spotify.
                if ly < MAIN_HEIGHT as f32 {
                    return Some(
                        canvas::Action::publish(crate::Message::AdjustVolume(dir as f32 * 0.05))
                            .and_capture(),
                    );
                }
                if !self.state.shade_mode && self.state.show_pl {
                    let pl_top =
                        MAIN_HEIGHT as f32 + if self.state.show_eq { EQ_HEIGHT as f32 } else { 0.0 };
                    if ly >= pl_top {
                        return Some(
                            canvas::Action::publish(crate::Message::ClassicPlaylistScroll(-dir))
                                .and_capture(),
                        );
                    }
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let had_hover = local.hovered_hit.take().is_some();

                if let Some(hit) = self.skin.hit_test(&self.state, lx, ly) {
                    if matches!(hit, ClassicHit::DragWindow) {
                        return Some(
                            canvas::Action::publish(crate::Message::DragWindow).and_capture(),
                        );
                    }
                    if matches!(hit, ClassicHit::ResizeGrip) {
                        let sf = (self.scale_percent as f32) / 100.0;
                        let screen = crate::win_resize_ghost::get_window_rect(self.window_raw_id)
                            .and_then(|(win_x, win_y, orig_w, orig_h)| {
                                crate::win_resize_ghost::get_cursor_pos().map(|(start_cx, start_cy)| {
                                    GhostScaleDrag {
                                        win_x,
                                        win_y,
                                        orig_w,
                                        orig_h,
                                        start_cx,
                                        start_cy,
                                        last_scale: self.scale_percent,
                                    }
                                })
                            });
                        let use_ghost = self.resize_drag_mode == ResizeDragMode::GhostOutline
                            && screen.is_some();
                        if use_ghost {
                            if let Some(g) = screen {
                                let label = format!("{}%", self.scale_percent);
                                let accent = [
                                    self.palette.accent[0],
                                    self.palette.accent[1],
                                    self.palette.accent[2],
                                ];
                                crate::win_resize_ghost::update_outline(
                                    g.win_x, g.win_y, g.orig_w, g.orig_h, &label, accent,
                                );
                            }
                        }
                        local.drag_control = Some(ClassicDragControl::ResizeScale {
                            start_scale: self.scale_percent,
                            start_phys_x: lx * sf,
                            start_phys_y: ly * sf,
                            logical_w: bounds.width.max(1.0),
                            logical_h: bounds.height.max(1.0),
                            screen,
                            use_ghost,
                        });
                        return if use_ghost {
                            if self.state.pl_search_focused {
                                Some(
                                    canvas::Action::publish(crate::Message::ClassicUnfocusSearch)
                                        .and_capture(),
                                )
                            } else if had_hover {
                                Some(
                                    canvas::Action::publish(crate::Message::ClassicHoverTarget(
                                        None,
                                    ))
                                    .and_capture(),
                                )
                            } else {
                                Some(canvas::Action::capture())
                            }
                        } else {
                            Some(
                                canvas::Action::publish(crate::Message::SetResizeDragging(true))
                                    .and_capture(),
                            )
                        };
                    }
                    if matches!(hit, ClassicHit::ResizePlHeight) {
                        let screen = crate::win_resize_ghost::get_window_rect(self.window_raw_id)
                            .and_then(|(win_x, win_y, orig_w, orig_h)| {
                                crate::win_resize_ghost::get_cursor_pos().map(|(_, start_cy)| {
                                    GhostPlDrag {
                                        win_x,
                                        win_y,
                                        orig_w,
                                        orig_h,
                                        start_cy,
                                        px_per_logical_y: (orig_h.max(1) as f32)
                                            / bounds.height.max(1.0),
                                        min_pl_height: PL_MIN_HEIGHT,
                                        last_pl_height: self.state.pl_height,
                                    }
                                })
                            });
                        let use_ghost = self.resize_drag_mode == ResizeDragMode::GhostOutline
                            && screen.is_some();
                        if use_ghost {
                            if let Some(g) = screen {
                                let rows = playlist_visible_rows_for(self.state.pl_height, true);
                                let label = format!("{rows} ROWS");
                                let accent = [
                                    self.palette.accent[0],
                                    self.palette.accent[1],
                                    self.palette.accent[2],
                                ];
                                crate::win_resize_ghost::update_outline(
                                    g.win_x, g.win_y, g.orig_w, g.orig_h, &label, accent,
                                );
                            }
                        }
                        local.drag_control = Some(ClassicDragControl::ResizePlHeight {
                            start_pl_height: self.state.pl_height,
                            start_ly: ly,
                            screen,
                            use_ghost,
                        });
                        return if use_ghost {
                            if self.state.pl_search_focused {
                                Some(
                                    canvas::Action::publish(crate::Message::ClassicUnfocusSearch)
                                        .and_capture(),
                                )
                            } else if had_hover {
                                Some(
                                    canvas::Action::publish(crate::Message::ClassicHoverTarget(
                                        None,
                                    ))
                                    .and_capture(),
                                )
                            } else {
                                Some(canvas::Action::capture())
                            }
                        } else {
                            Some(
                                canvas::Action::publish(crate::Message::SetResizeDragging(true))
                                    .and_capture(),
                            )
                        };
                    }
                    if let Some(ctrl) = drag_control_for(hit) {
                        local.drag_control = Some(ctrl);
                        return Some(
                            canvas::Action::publish(crate::Message::ClassicDrag(hit)).and_capture(),
                        );
                    }
                    local.pressed_button = Some(hit);
                    return Some(
                        canvas::Action::publish(crate::Message::ClassicPress(Some(hit)))
                            .and_capture(),
                    );
                } else if self.state.pl_search_focused {
                    return Some(
                        canvas::Action::publish(crate::Message::ClassicUnfocusSearch).and_capture(),
                    );
                } else if had_hover {
                    return Some(canvas::Action::publish(crate::Message::ClassicHoverTarget(
                        None,
                    )));
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                // Right-click triggers the track context menu ONLY on song rows (never backgrounds).
                if let Some(ClassicHit::PlaylistRow(row_idx)) =
                    self.skin.hit_test(&self.state, lx, ly)
                {
                    local.hovered_hit = None;
                    return Some(
                        canvas::Action::publish(crate::Message::ClassicRightClickRow(row_idx))
                            .and_capture(),
                    );
                }
            }
            _ => {}
        }
        None
    }

    fn mouse_interaction(
        &self,
        local: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if self.is_window_moving {
            return mouse::Interaction::Grabbing;
        }
        match local.drag_control {
            Some(ClassicDragControl::ResizeScale { .. }) => {
                return mouse::Interaction::ResizingDiagonallyDown;
            }
            Some(ClassicDragControl::ResizePlHeight { .. }) => {
                return mouse::Interaction::ResizingVertically;
            }
            Some(_) => return mouse::Interaction::Grabbing,
            None => {}
        }
        let Some(pos) = cursor.position_in(bounds) else {
            return mouse::Interaction::default();
        };
        match self.skin.hit_test(&self.state, pos.x, pos.y) {
            Some(ClassicHit::ResizeGrip) => mouse::Interaction::ResizingDiagonallyDown,
            Some(ClassicHit::ResizePlHeight) => mouse::Interaction::ResizingVertically,
            Some(ClassicHit::DragWindow) => mouse::Interaction::Grab,
            Some(ClassicHit::PlSearchBox) => mouse::Interaction::Text,
            Some(_) => mouse::Interaction::Pointer,
            None => mouse::Interaction::default(),
        }
    }

    fn draw(
        &self,
        _local: &Self::State,
        _renderer: &Renderer,
        _theme: &Theme,
        _bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        // Classic tooltips are rendered as static button-anchored iced containers in `view_classic()`,
        // so this full-window interaction canvas ALWAYS returns empty geometry (zero full-window damage).
        Vec::new()
    }
}

// ---------- Modernized Mode Bottom Resize Strip (Playlist Stretch + Uniform Scale Grip) ----------

#[derive(Debug, Clone, Copy, PartialEq)]
enum ModernResizeDrag {
    PlHeight {
        start_pl_height: u32,
        start_win_y: f32,
        min_pl_height: u32,
        screen: Option<GhostPlDrag>,
        use_ghost: bool,
    },
    Scale {
        start_scale: u16,
        start_phys_x: f32,
        start_phys_y: f32,
        logical_w: f32,
        logical_h: f32,
        screen: Option<GhostScaleDrag>,
        use_ghost: bool,
    },
}

#[derive(Default)]
pub struct ModernResizeBarState {
    drag: Option<ModernResizeDrag>,
}

pub struct ModernResizeBar {
    pub scale_percent: u16,
    pub pl_height: u32,
    pub min_pl_height: u32,
    pub can_stretch_pl: bool,
    pub window_logical_h: f32,
    pub window_raw_id: u64,
    pub resize_drag_mode: ResizeDragMode,
}

impl canvas::Program<crate::Message> for ModernResizeBar {
    type State = ModernResizeBarState;

    fn update(
        &self,
        local: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<crate::Message>> {
        if let Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
            ..
        }) = event
        {
            if let Some(drag) = local.drag.take() {
                match drag {
                    ModernResizeDrag::Scale { use_ghost: true, .. }
                    | ModernResizeDrag::PlHeight { use_ghost: true, .. } => {
                        crate::win_resize_ghost::hide();
                        return Some(canvas::Action::capture());
                    }
                    ModernResizeDrag::Scale { use_ghost: false, .. }
                    | ModernResizeDrag::PlHeight { use_ghost: false, .. } => {
                        return Some(
                            canvas::Action::publish(crate::Message::EndResizeDrag).and_capture(),
                        );
                    }
                }
            }
        }

        if let Event::Window(iced::window::Event::Unfocused) = event {
            if let Some(drag) = local.drag.take() {
                match drag {
                    ModernResizeDrag::Scale { use_ghost: true, .. }
                    | ModernResizeDrag::PlHeight { use_ghost: true, .. } => {
                        crate::win_resize_ghost::hide();
                    }
                    ModernResizeDrag::Scale { use_ghost: false, .. }
                    | ModernResizeDrag::PlHeight { use_ghost: false, .. } => {
                        return Some(canvas::Action::publish(crate::Message::EndResizeDrag));
                    }
                }
            }
            return None;
        }

        if let Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) = event {
            if let Some(drag) = local.drag.take() {
                match drag {
                    ModernResizeDrag::Scale {
                        start_scale,
                        screen: Some(g),
                        use_ghost: true,
                        ..
                    } => {
                        crate::win_resize_ghost::hide();
                        let msg = if g.last_scale != start_scale {
                            crate::Message::SetScalePercent(g.last_scale)
                        } else {
                            crate::Message::FlushDirtySettings
                        };
                        return Some(canvas::Action::publish(msg).and_capture());
                    }
                    ModernResizeDrag::PlHeight {
                        start_pl_height,
                        screen: Some(g),
                        use_ghost: true,
                        ..
                    } => {
                        crate::win_resize_ghost::hide();
                        let msg = if g.last_pl_height != start_pl_height {
                            crate::Message::SetPlHeight(g.last_pl_height)
                        } else {
                            crate::Message::FlushDirtySettings
                        };
                        return Some(canvas::Action::publish(msg).and_capture());
                    }
                    _ => {
                        return Some(
                            canvas::Action::publish(crate::Message::EndResizeDrag).and_capture(),
                        );
                    }
                }
            }
            return None;
        }

        if let Event::Mouse(mouse::Event::CursorMoved { .. }) = event {
            if let Some(ref mut drag) = local.drag {
                match drag {
                    ModernResizeDrag::Scale {
                        start_scale,
                        screen: Some(ref mut g),
                        use_ghost,
                        ..
                    } => {
                        if let Some((cx, cy)) = crate::win_resize_ghost::get_cursor_pos() {
                            let (target, gw, gh) = compute_ghost_scale(*start_scale, g, cx, cy);
                            g.last_scale = target;
                            if *use_ghost {
                                let label = format!("{target}%");
                                crate::win_resize_ghost::update_outline(
                                    g.win_x,
                                    g.win_y,
                                    gw,
                                    gh,
                                    &label,
                                    crate::win_resize_ghost::DEFAULT_AMBER_RGB,
                                );
                            } else if target != self.scale_percent {
                                return Some(
                                    canvas::Action::publish(crate::Message::DragScalePercent(
                                        target,
                                    ))
                                    .and_capture(),
                                );
                            }
                        }
                        return Some(canvas::Action::capture());
                    }
                    ModernResizeDrag::PlHeight {
                        start_pl_height,
                        screen: Some(ref mut g),
                        use_ghost,
                        ..
                    } => {
                        if let Some((_, cy)) = crate::win_resize_ghost::get_cursor_pos() {
                            let (target, gh) = compute_ghost_pl_height(*start_pl_height, g, cy);
                            g.last_pl_height = target;
                            if *use_ghost {
                                let label = format!("{target}PX");
                                crate::win_resize_ghost::update_outline(
                                    g.win_x,
                                    g.win_y,
                                    g.orig_w,
                                    gh,
                                    &label,
                                    crate::win_resize_ghost::DEFAULT_AMBER_RGB,
                                );
                            } else if target != self.pl_height {
                                return Some(
                                    canvas::Action::publish(crate::Message::DragPlHeight(target))
                                        .and_capture(),
                                );
                            }
                        }
                        return Some(canvas::Action::capture());
                    }
                    _ => {}
                }

                let drag_copy = *drag;
                if let Some(win_pos) = cursor.position() {
                    match drag_copy {
                        ModernResizeDrag::PlHeight {
                            start_pl_height,
                            start_win_y,
                            min_pl_height,
                            ..
                        } => {
                            let delta_y = (win_pos.y - start_win_y).round() as i32;
                            let min_h = min_pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT) as i32;
                            let target = (start_pl_height as i32 + delta_y)
                                .clamp(min_h, PL_MAX_HEIGHT as i32)
                                as u32;
                            if target != self.pl_height {
                                return Some(
                                    canvas::Action::publish(crate::Message::DragPlHeight(target))
                                        .and_capture(),
                                );
                            }
                            return Some(canvas::Action::capture());
                        }
                        ModernResizeDrag::Scale {
                            start_scale,
                            start_phys_x,
                            start_phys_y,
                            logical_w,
                            logical_h,
                            ..
                        } => {
                            let target = compute_scale_from_anchor(
                                start_scale,
                                start_phys_x,
                                start_phys_y,
                                logical_w,
                                logical_h,
                                self.scale_percent,
                                win_pos,
                            );
                            if target != self.scale_percent {
                                return Some(
                                    canvas::Action::publish(crate::Message::DragScalePercent(
                                        target,
                                    ))
                                    .and_capture(),
                                );
                            }
                            return Some(canvas::Action::capture());
                        }
                    }
                }
            }
            return None;
        }

        if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) = event {
            let local_pos = cursor.position_in(bounds)?;
            let win_pos = cursor.position()?;
            let grip_x = (bounds.width - 19.0).max(0.0);
            if local_pos.x >= grip_x {
                let sf = (self.scale_percent as f32) / 100.0;
                let screen = crate::win_resize_ghost::get_window_rect(self.window_raw_id)
                    .and_then(|(win_x, win_y, orig_w, orig_h)| {
                        crate::win_resize_ghost::get_cursor_pos().map(|(start_cx, start_cy)| {
                            GhostScaleDrag {
                                win_x,
                                win_y,
                                orig_w,
                                orig_h,
                                start_cx,
                                start_cy,
                                last_scale: self.scale_percent,
                            }
                        })
                    });
                let use_ghost =
                    self.resize_drag_mode == ResizeDragMode::GhostOutline && screen.is_some();
                if use_ghost {
                    if let Some(g) = screen {
                        let label = format!("{}%", self.scale_percent);
                        crate::win_resize_ghost::update_outline(
                            g.win_x,
                            g.win_y,
                            g.orig_w,
                            g.orig_h,
                            &label,
                            crate::win_resize_ghost::DEFAULT_AMBER_RGB,
                        );
                    }
                }
                local.drag = Some(ModernResizeDrag::Scale {
                    start_scale: self.scale_percent,
                    start_phys_x: win_pos.x * sf,
                    start_phys_y: win_pos.y * sf,
                    logical_w: WINAMP_WIDTH as f32,
                    logical_h: self.window_logical_h.max(1.0),
                    screen,
                    use_ghost,
                });
                return if use_ghost {
                    Some(canvas::Action::capture())
                } else {
                    Some(
                        canvas::Action::publish(crate::Message::SetResizeDragging(true))
                            .and_capture(),
                    )
                };
            } else if self.can_stretch_pl {
                let screen = crate::win_resize_ghost::get_window_rect(self.window_raw_id)
                    .and_then(|(win_x, win_y, orig_w, orig_h)| {
                        crate::win_resize_ghost::get_cursor_pos().map(|(_, start_cy)| {
                            GhostPlDrag {
                                win_x,
                                win_y,
                                orig_w,
                                orig_h,
                                start_cy,
                                px_per_logical_y: (orig_h.max(1) as f32)
                                    / self.window_logical_h.max(1.0),
                                min_pl_height: self.min_pl_height,
                                last_pl_height: self.pl_height,
                            }
                        })
                    });
                let use_ghost =
                    self.resize_drag_mode == ResizeDragMode::GhostOutline && screen.is_some();
                if use_ghost {
                    if let Some(g) = screen {
                        let label = format!("{}PX", self.pl_height);
                        crate::win_resize_ghost::update_outline(
                            g.win_x,
                            g.win_y,
                            g.orig_w,
                            g.orig_h,
                            &label,
                            crate::win_resize_ghost::DEFAULT_AMBER_RGB,
                        );
                    }
                }
                local.drag = Some(ModernResizeDrag::PlHeight {
                    start_pl_height: self.pl_height,
                    start_win_y: win_pos.y,
                    min_pl_height: self.min_pl_height,
                    screen,
                    use_ghost,
                });
                return if use_ghost {
                    Some(canvas::Action::capture())
                } else {
                    Some(
                        canvas::Action::publish(crate::Message::SetResizeDragging(true))
                            .and_capture(),
                    )
                };
            }
        }

        None
    }

    fn mouse_interaction(
        &self,
        local: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        match local.drag {
            Some(ModernResizeDrag::Scale { .. }) => {
                return mouse::Interaction::ResizingDiagonallyDown;
            }
            Some(ModernResizeDrag::PlHeight { .. }) => {
                return mouse::Interaction::ResizingVertically;
            }
            None => {}
        }
        let Some(pos) = cursor.position_in(bounds) else {
            return mouse::Interaction::default();
        };
        let grip_x = (bounds.width - 19.0).max(0.0);
        if pos.x >= grip_x {
            mouse::Interaction::ResizingDiagonallyDown
        } else if self.can_stretch_pl {
            mouse::Interaction::ResizingVertically
        } else {
            mouse::Interaction::default()
        }
    }

    fn draw(
        &self,
        local: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), CHASSIS_BG);

        let hovered = cursor.position_in(bounds);
        let grip_x = (bounds.width - 19.0).max(0.0);

        // Center stretch handle bars when playlist/bay is stretchable
        if self.can_stretch_pl {
            let stretch_hot = matches!(local.drag, Some(ModernResizeDrag::PlHeight { .. }))
                || hovered.is_some_and(|p| p.x < grip_x);
            let bar_col = if stretch_hot { AMBER } else { BORDER_STRONG };
            let cx = (bounds.width * 0.5).round();
            frame.fill_rectangle(Point::new(cx - 14.0, 2.0), Size::new(28.0, 1.0), bar_col);
            frame.fill_rectangle(Point::new(cx - 8.0, 4.0), Size::new(16.0, 1.0), bar_col);
        }

        // Bottom-right diagonal resize grip dots
        let scale_hot = matches!(local.drag, Some(ModernResizeDrag::Scale { .. }))
            || hovered.is_some_and(|p| p.x >= grip_x);
        let dot_col = if scale_hot { AMBER } else { BORDER_STRONG };
        let rx = bounds.width - 3.0;
        let ry = bounds.height - 2.0;
        for &(dx, dy) in &[
            (0.0, 0.0),
            (-3.0, 0.0),
            (-6.0, 0.0),
            (0.0, -3.0),
            (-3.0, -3.0),
        ] {
            frame.fill_rectangle(
                Point::new((rx + dx).max(0.0), (ry + dy).max(0.0)),
                Size::new(1.5, 1.5),
                dot_col,
            );
        }

        vec![frame.into_geometry()]
    }
}

pub fn modern_resize_bar<'a>(
    scale_percent: u16,
    pl_height: u32,
    min_pl_height: u32,
    can_stretch_pl: bool,
    window_logical_h: f32,
    window_raw_id: u64,
    resize_drag_mode: ResizeDragMode,
) -> Element<'a, crate::Message> {
    Canvas::new(ModernResizeBar {
        scale_percent,
        pl_height,
        min_pl_height,
        can_stretch_pl,
        window_logical_h,
        window_raw_id,
        resize_drag_mode,
    })
    .width(Length::Fill)
    .height(6.0)
    .into()
}
