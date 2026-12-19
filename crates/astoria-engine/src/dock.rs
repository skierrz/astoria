//! Authentic Winamp 2.91 5-window magnetic docking engine (`Main`, `Eq`, `Playlist`, `Lyrics`, `Options`).
//!
//! Pure, OS-independent integer geometry matching real Winamp Classic docking rules:
//! - `Main` is the master anchor: dragging `Main` moves the entire transitively flush-docked
//!   cluster rigidly (stacked, side-by-side, Playlist above Main, L-shapes, chains).
//! - Holding `Shift` while dragging `Main` detaches `Main` alone (bypassing cluster move and
//!   magnetic snapping); holding `Shift` on any secondary window bypasses magnetic snapping.
//! - Dragging any non-`Main` window detaches and moves only that window, snapping flush
//!   (`0px` gap) and perpendicular-edge-aligned against every other visible window and all
//!   monitor work areas.
//! - Supports scale-preserving re-seating, dynamic Playlist/Lyrics/Options resize reflow,
//!   per-window WindowShade reflow, and multi-monitor clamping.

#![forbid(unsafe_code)]

use astoria_wsz::{
    snap_options_height, snap_options_width, snap_pl_width, EQ_HEIGHT, LYRICS_DEFAULT_HEIGHT,
    LYRICS_MAX_HEIGHT, LYRICS_MIN_HEIGHT, LYRICS_MIN_WIDTH, MAIN_HEIGHT, OPTIONS_DEFAULT_HEIGHT,
    OPTIONS_EXPANDED_WIDTH, OPTIONS_MAX_HEIGHT, OPTIONS_MIN_HEIGHT, OPTIONS_MIN_WIDTH, PL_HEIGHT,
    PL_MAX_HEIGHT, PL_MIN_HEIGHT, PL_MIN_WIDTH, SHADE_HEIGHT, WINAMP_WIDTH,
};
use serde::{Deserialize, Serialize};

/// Default magnetic snap radius in physical screen pixels (matches classic Winamp 2.91).
pub const DEFAULT_SNAP_PX: i32 = 10;

/// Minimum user UI scale percentage.
pub const MIN_SCALE_PERCENT: u16 = 50;

/// Maximum user UI scale percentage.
pub const MAX_SCALE_PERCENT: u16 = 300;

/// Default user UI scale percentage.
pub const DEFAULT_SCALE_PERCENT: u16 = 100;

/// Default logical Playlist window height in 1x Winamp pixels.
pub const DEFAULT_PL_HEIGHT: u32 = PL_HEIGHT;

/// Identifier for each of the five independent Winamp-style player windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DockWindowId {
    Main,
    Eq,
    Playlist,
    Lyrics,
    Options,
}

impl DockWindowId {
    /// Total number of dockable windows.
    pub const COUNT: usize = 5;

    /// All five dock windows in canonical order.
    pub const ALL: [DockWindowId; Self::COUNT] = [
        DockWindowId::Main,
        DockWindowId::Eq,
        DockWindowId::Playlist,
        DockWindowId::Lyrics,
        DockWindowId::Options,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        match self {
            DockWindowId::Main => 0,
            DockWindowId::Eq => 1,
            DockWindowId::Playlist => 2,
            DockWindowId::Lyrics => 3,
            DockWindowId::Options => 4,
        }
    }
}

/// Axis-aligned rectangle in virtual desktop screen coordinates (physical pixels).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl ScreenRect {
    #[inline]
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    #[inline]
    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.w)
    }

    #[inline]
    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.h)
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    #[inline]
    pub const fn contains(self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    #[inline]
    pub const fn translated(self, dx: i32, dy: i32) -> Self {
        Self {
            x: self.x.saturating_add(dx),
            y: self.y.saturating_add(dy),
            w: self.w,
            h: self.h,
        }
    }

    #[inline]
    pub fn intersection_area(self, other: Self) -> i64 {
        let x0 = self.x.max(other.x) as i64;
        let y0 = self.y.max(other.y) as i64;
        let x1 = self.right().min(other.right()) as i64;
        let y1 = self.bottom().min(other.bottom()) as i64;
        let iw = (x1 - x0).max(0);
        let ih = (y1 - y0).max(0);
        iw * ih
    }
}

/// Position, size, visibility, and WindowShade state of a single dockable window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockWindowState {
    pub rect: ScreenRect,
    pub visible: bool,
    pub shaded: bool,
}

impl DockWindowState {
    #[inline]
    pub const fn new(rect: ScreenRect, visible: bool, shaded: bool) -> Self {
        Self {
            rect,
            visible,
            shaded,
        }
    }
}

fn default_lyrics_window() -> DockWindowState {
    DockWindowState::new(
        ScreenRect::new(
            100 + WINAMP_WIDTH as i32,
            100,
            LYRICS_MIN_WIDTH as i32,
            LYRICS_DEFAULT_HEIGHT as i32,
        ),
        false,
        false,
    )
}

fn default_pl_width() -> u32 {
    PL_MIN_WIDTH
}

fn default_lyrics_width() -> u32 {
    LYRICS_MIN_WIDTH
}

fn default_lyrics_height() -> u32 {
    LYRICS_DEFAULT_HEIGHT
}

fn default_options_window() -> DockWindowState {
    DockWindowState::new(
        ScreenRect::new(
            100 + WINAMP_WIDTH as i32,
            100,
            OPTIONS_MIN_WIDTH as i32,
            OPTIONS_DEFAULT_HEIGHT as i32,
        ),
        false,
        false,
    )
}

fn default_options_width() -> u32 {
    OPTIONS_MIN_WIDTH
}

fn default_options_height() -> u32 {
    OPTIONS_DEFAULT_HEIGHT
}

/// Complete serializable 5-window magnetic docking layout state
/// (`Main`, `Eq`, `Playlist`, `Lyrics`, `Options`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockLayout {
    pub main: DockWindowState,
    pub eq: DockWindowState,
    pub playlist: DockWindowState,
    #[serde(default = "default_lyrics_window")]
    pub lyrics: DockWindowState,
    #[serde(default = "default_options_window")]
    pub options: DockWindowState,
    pub scale_percent: u16,
    #[serde(default = "default_pl_width")]
    pub pl_width: u32,
    pub pl_height: u32,
    #[serde(default = "default_lyrics_width")]
    pub lyrics_width: u32,
    #[serde(default = "default_lyrics_height")]
    pub lyrics_height: u32,
    #[serde(default = "default_options_width")]
    pub options_width: u32,
    #[serde(default = "default_options_height")]
    pub options_height: u32,
}

impl Default for DockLayout {
    fn default() -> Self {
        Self::default_stacked(100, 100, DEFAULT_SCALE_PERCENT, DEFAULT_PL_HEIGHT, 1.0)
    }
}

/// Converts a 1x logical Winamp dimension into rounded physical screen pixels.
#[inline]
pub fn scaled_dim(logical: u32, scale_percent: u16, dpi_scale: f32) -> i32 {
    let pct = scale_percent.clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT) as f64 / 100.0;
    let dpi = if dpi_scale.is_finite() && dpi_scale > 0.0 {
        (dpi_scale as f64).clamp(0.5, 4.0)
    } else {
        1.0
    };
    ((logical as f64) * pct * dpi).round().max(1.0) as i32
}

#[inline]
fn x_ranges_overlap(a: ScreenRect, b: ScreenRect) -> bool {
    a.x < b.right() && b.x < a.right()
}

#[inline]
fn y_ranges_overlap(a: ScreenRect, b: ScreenRect) -> bool {
    a.y < b.bottom() && b.y < a.bottom()
}

/// Returns `true` when two rectangles share an exact flush `0px` horizontal or vertical edge
/// with a strictly positive overlap along the perpendicular axis (Winamp 2.91 docking rule;
/// corner-only touches and intentional `Shift`-placed gaps do not glue together).
#[inline]
pub fn are_flush_touching(a: ScreenRect, b: ScreenRect) -> bool {
    let horiz_touch = (a.right() == b.x || b.right() == a.x) && y_ranges_overlap(a, b);
    let vert_touch = (a.bottom() == b.y || b.bottom() == a.y) && x_ranges_overlap(a, b);
    horiz_touch || vert_touch
}

#[inline]
fn consider_snap(best: &mut Option<(i32, i32)>, delta: i32, snap_px: i32) {
    let dist = delta.abs();
    if dist <= snap_px {
        match *best {
            None => *best = Some((dist, delta)),
            Some((best_dist, _)) if dist < best_dist => *best = Some((dist, delta)),
            _ => {}
        }
    }
}

/// Evaluates authentic Winamp 2.91 magnetic flush-docking + perpendicular edge-alignment snaps
/// between a moving rectangle and a stationary visible window rectangle.
///
/// - Snaps flush (`0px`) on X when vertically overlapping (or within `snap_px` for crisp corner
///   docking), and aligns top-to-top / bottom-to-bottom when X docks flush.
/// - Snaps flush (`0px`) on Y when horizontally overlapping (or within `snap_px`), and aligns
///   left-to-left / right-to-right when Y docks flush.
/// - Guards against diagonal corner-only anti-flush snaps when a window overlaps both edges of a
///   target corner simultaneously, resolving cleanly onto the dominant flush edge.
fn snap_rect_to_target_window(
    moving: ScreenRect,
    target: ScreenRect,
    snap_px: i32,
    best_x: &mut Option<(i32, i32)>,
    best_y: &mut Option<(i32, i32)>,
) {
    if snap_px <= 0 {
        return;
    }

    let y_overlap = y_ranges_overlap(moving, target);
    let x_overlap = x_ranges_overlap(moving, target);

    let d_left_to_right = target.right() - moving.x;
    let d_right_to_left = target.x - moving.right();
    let dx_flush = if d_left_to_right.abs() <= d_right_to_left.abs() {
        d_left_to_right
    } else {
        d_right_to_left
    };

    let d_top_to_bottom = target.bottom() - moving.y;
    let d_bottom_to_top = target.y - moving.bottom();
    let dy_flush = if d_top_to_bottom.abs() <= d_bottom_to_top.abs() {
        d_top_to_bottom
    } else {
        d_bottom_to_top
    };

    let dy_align_top = target.y - moving.y;
    let dy_align_bot = target.bottom() - moving.bottom();
    let has_y_align = dy_align_top.abs() <= snap_px || dy_align_bot.abs() <= snap_px;

    let dx_align_left = target.x - moving.x;
    let dx_align_right = target.right() - moving.right();
    let has_x_align = dx_align_left.abs() <= snap_px || dx_align_right.abs() <= snap_px;

    let can_horiz_dock = dx_flush.abs() <= snap_px && (y_overlap || has_y_align);
    let can_vert_dock = dy_flush.abs() <= snap_px && (x_overlap || has_x_align);

    if can_horiz_dock && can_vert_dock {
        let ox = (moving.right().min(target.right()) - moving.x.max(target.x)).max(0);
        let oy = (moving.bottom().min(target.bottom()) - moving.y.max(target.y)).max(0);
        let prefer_horiz = if oy != ox {
            oy > ox
        } else {
            dx_flush.abs() <= dy_flush.abs()
        };
        if prefer_horiz {
            consider_snap(best_x, dx_flush, snap_px);
            consider_snap(best_y, dy_align_top, snap_px);
            consider_snap(best_y, dy_align_bot, snap_px);
        } else {
            consider_snap(best_y, dy_flush, snap_px);
            consider_snap(best_x, dx_align_left, snap_px);
            consider_snap(best_x, dx_align_right, snap_px);
        }
        return;
    }

    if can_horiz_dock {
        consider_snap(best_x, d_left_to_right, snap_px);
        consider_snap(best_x, d_right_to_left, snap_px);
        consider_snap(best_y, dy_align_top, snap_px);
        consider_snap(best_y, dy_align_bot, snap_px);
    }

    if can_vert_dock {
        consider_snap(best_y, d_top_to_bottom, snap_px);
        consider_snap(best_y, d_bottom_to_top, snap_px);
        consider_snap(best_x, dx_align_left, snap_px);
        consider_snap(best_x, dx_align_right, snap_px);
    }
}

/// Evaluates magnetic snaps between a moving rectangle and a monitor work-area rect.
fn snap_rect_to_monitor(
    moving: ScreenRect,
    monitor: ScreenRect,
    snap_px: i32,
    best_x: &mut Option<(i32, i32)>,
    best_y: &mut Option<(i32, i32)>,
) {
    if monitor.is_empty() {
        return;
    }
    let y_near = moving.y < monitor.bottom().saturating_add(snap_px)
        && moving.bottom() > monitor.y.saturating_sub(snap_px);
    if y_near {
        consider_snap(best_x, monitor.x - moving.x, snap_px);
        consider_snap(best_x, monitor.right() - moving.right(), snap_px);
    }

    let x_near = moving.x < monitor.right().saturating_add(snap_px)
        && moving.right() > monitor.x.saturating_sub(snap_px);
    if x_near {
        consider_snap(best_y, monitor.y - moving.y, snap_px);
        consider_snap(best_y, monitor.bottom() - moving.bottom(), snap_px);
    }
}

#[derive(Debug, Clone, Copy)]
enum AlignAxis {
    Start,
    End,
    Proportional(f64),
}

#[derive(Debug, Clone, Copy)]
enum DockContact {
    Below(AlignAxis),
    Above(AlignAxis),
    RightOf(AlignAxis),
    LeftOf(AlignAxis),
}

fn classify_contact(parent: ScreenRect, child: ScreenRect) -> Option<DockContact> {
    if parent.bottom() == child.y && x_ranges_overlap(parent, child) {
        let align = if child.x == parent.x {
            AlignAxis::Start
        } else if child.right() == parent.right() {
            AlignAxis::End
        } else {
            AlignAxis::Proportional((child.x - parent.x) as f64 / parent.w.max(1) as f64)
        };
        return Some(DockContact::Below(align));
    }
    if child.bottom() == parent.y && x_ranges_overlap(parent, child) {
        let align = if child.x == parent.x {
            AlignAxis::Start
        } else if child.right() == parent.right() {
            AlignAxis::End
        } else {
            AlignAxis::Proportional((child.x - parent.x) as f64 / parent.w.max(1) as f64)
        };
        return Some(DockContact::Above(align));
    }
    if parent.right() == child.x && y_ranges_overlap(parent, child) {
        let align = if child.y == parent.y {
            AlignAxis::Start
        } else if child.bottom() == parent.bottom() {
            AlignAxis::End
        } else {
            AlignAxis::Proportional((child.y - parent.y) as f64 / parent.h.max(1) as f64)
        };
        return Some(DockContact::RightOf(align));
    }
    if child.right() == parent.x && y_ranges_overlap(parent, child) {
        let align = if child.y == parent.y {
            AlignAxis::Start
        } else if child.bottom() == parent.bottom() {
            AlignAxis::End
        } else {
            AlignAxis::Proportional((child.y - parent.y) as f64 / parent.h.max(1) as f64)
        };
        return Some(DockContact::LeftOf(align));
    }
    None
}

fn seat_child_rect(parent: ScreenRect, child_w: i32, child_h: i32, contact: DockContact) -> ScreenRect {
    match contact {
        DockContact::Below(align) => {
            let x = match align {
                AlignAxis::Start => parent.x,
                AlignAxis::End => parent.right() - child_w,
                AlignAxis::Proportional(r) => parent.x + (r * parent.w as f64).round() as i32,
            };
            ScreenRect::new(x, parent.bottom(), child_w, child_h)
        }
        DockContact::Above(align) => {
            let x = match align {
                AlignAxis::Start => parent.x,
                AlignAxis::End => parent.right() - child_w,
                AlignAxis::Proportional(r) => parent.x + (r * parent.w as f64).round() as i32,
            };
            ScreenRect::new(x, parent.y - child_h, child_w, child_h)
        }
        DockContact::RightOf(align) => {
            let y = match align {
                AlignAxis::Start => parent.y,
                AlignAxis::End => parent.bottom() - child_h,
                AlignAxis::Proportional(r) => parent.y + (r * parent.h as f64).round() as i32,
            };
            ScreenRect::new(parent.right(), y, child_w, child_h)
        }
        DockContact::LeftOf(align) => {
            let y = match align {
                AlignAxis::Start => parent.y,
                AlignAxis::End => parent.bottom() - child_h,
                AlignAxis::Proportional(r) => parent.y + (r * parent.h as f64).round() as i32,
            };
            ScreenRect::new(parent.x - child_w, y, child_w, child_h)
        }
    }
}

fn nearest_monitor(rect: ScreenRect, monitors: &[ScreenRect]) -> Option<ScreenRect> {
    let mut best_overlap: Option<(i64, ScreenRect)> = None;
    for &m in monitors {
        if m.is_empty() {
            continue;
        }
        let area = rect.intersection_area(m);
        if area > 0 {
            match best_overlap {
                None => best_overlap = Some((area, m)),
                Some((best_area, _)) if area > best_area => best_overlap = Some((area, m)),
                _ => {}
            }
        }
    }
    if let Some((_, m)) = best_overlap {
        return Some(m);
    }

    let cx = rect.x as i64 + (rect.w as i64) / 2;
    let cy = rect.y as i64 + (rect.h as i64) / 2;
    let mut best_dist: Option<(i64, ScreenRect)> = None;
    for &m in monitors {
        if m.is_empty() {
            continue;
        }
        let mx = cx.clamp(m.x as i64, m.right() as i64);
        let my = cy.clamp(m.y as i64, m.bottom() as i64);
        let dx = cx - mx;
        let dy = cy - my;
        let dist_sq = dx * dx + dy * dy;
        match best_dist {
            None => best_dist = Some((dist_sq, m)),
            Some((best_d, _)) if dist_sq < best_d => best_dist = Some((dist_sq, m)),
            _ => {}
        }
    }
    best_dist.map(|(_, m)| m)
}

impl DockLayout {
    /// Builds the canonical Winamp vertical stack (`Main` on top, `Eq` flush below `Main`,
    /// `Playlist` flush below `Eq`) with exact 0px flush seams at any scale and DPI.
    pub fn default_stacked(
        origin_x: i32,
        origin_y: i32,
        scale_percent: u16,
        pl_height: u32,
        dpi_scale: f32,
    ) -> Self {
        let pct = scale_percent.clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT);
        let clamped_pl = pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT);

        let w = scaled_dim(WINAMP_WIDTH, pct, dpi_scale);
        let main_h = scaled_dim(MAIN_HEIGHT, pct, dpi_scale);
        let eq_h = scaled_dim(EQ_HEIGHT, pct, dpi_scale);
        let pl_h = scaled_dim(clamped_pl, pct, dpi_scale);
        let lyrics_h = scaled_dim(LYRICS_DEFAULT_HEIGHT, pct, dpi_scale);
        let options_h = scaled_dim(OPTIONS_DEFAULT_HEIGHT, pct, dpi_scale);

        let main_rect = ScreenRect::new(origin_x, origin_y, w, main_h);
        let eq_rect = ScreenRect::new(origin_x, main_rect.bottom(), w, eq_h);
        let pl_rect = ScreenRect::new(origin_x, eq_rect.bottom(), w, pl_h);
        let lyrics_rect = ScreenRect::new(main_rect.right(), origin_y, w, lyrics_h);
        let options_rect = ScreenRect::new(main_rect.right(), origin_y, w, options_h);

        Self {
            main: DockWindowState::new(main_rect, true, false),
            eq: DockWindowState::new(eq_rect, true, false),
            playlist: DockWindowState::new(pl_rect, true, false),
            lyrics: DockWindowState::new(lyrics_rect, false, false),
            options: DockWindowState::new(options_rect, false, false),
            scale_percent: pct,
            pl_width: PL_MIN_WIDTH,
            pl_height: clamped_pl,
            lyrics_width: LYRICS_MIN_WIDTH,
            lyrics_height: LYRICS_DEFAULT_HEIGHT,
            options_width: OPTIONS_MIN_WIDTH,
            options_height: OPTIONS_DEFAULT_HEIGHT,
        }
    }

    #[inline]
    pub const fn window(&self, id: DockWindowId) -> &DockWindowState {
        match id {
            DockWindowId::Main => &self.main,
            DockWindowId::Eq => &self.eq,
            DockWindowId::Playlist => &self.playlist,
            DockWindowId::Lyrics => &self.lyrics,
            DockWindowId::Options => &self.options,
        }
    }

    #[inline]
    pub fn window_mut(&mut self, id: DockWindowId) -> &mut DockWindowState {
        match id {
            DockWindowId::Main => &mut self.main,
            DockWindowId::Eq => &mut self.eq,
            DockWindowId::Playlist => &mut self.playlist,
            DockWindowId::Lyrics => &mut self.lyrics,
            DockWindowId::Options => &mut self.options,
        }
    }

    /// Computes the physical `(width, height)` for a dock window at the current
    /// scale, size, and `shaded` state.
    pub fn physical_size_for(&self, id: DockWindowId, dpi_scale: f32) -> (i32, i32) {
        let st = self.window(id);
        let logical_w = match id {
            DockWindowId::Main | DockWindowId::Eq => WINAMP_WIDTH,
            DockWindowId::Playlist => snap_pl_width(self.pl_width),
            DockWindowId::Lyrics => snap_pl_width(self.lyrics_width),
            DockWindowId::Options => snap_options_width(self.options_width),
        };
        let logical_h = if st.shaded {
            SHADE_HEIGHT
        } else {
            match id {
                DockWindowId::Main => MAIN_HEIGHT,
                DockWindowId::Eq => EQ_HEIGHT,
                DockWindowId::Playlist => self.pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT),
                DockWindowId::Lyrics => self
                    .lyrics_height
                    .clamp(LYRICS_MIN_HEIGHT, LYRICS_MAX_HEIGHT),
                DockWindowId::Options => self
                    .options_height
                    .clamp(OPTIONS_MIN_HEIGHT, OPTIONS_MAX_HEIGHT),
            }
        };
        (
            scaled_dim(logical_w, self.scale_percent, dpi_scale),
            scaled_dim(logical_h, self.scale_percent, dpi_scale),
        )
    }

    /// Applies a batch of `(DockWindowId, ScreenRect)` updates (such as the output of
    /// `compute_drag_positions`) directly into the layout.
    pub fn apply_positions(&mut self, positions: &[(DockWindowId, ScreenRect)]) {
        for &(id, rect) in positions {
            self.window_mut(id).rect = rect;
        }
    }

    /// Returns the connected component of visible windows reachable from `seed` via
    /// exact flush-touching edges (`0px` seam with overlapping perpendicular span).
    pub fn docked_cluster_from(&self, seed: DockWindowId) -> Vec<DockWindowId> {
        if !self.window(seed).visible {
            return Vec::new();
        }
        let mut visited = [false; DockWindowId::COUNT];
        let mut cluster = Vec::with_capacity(DockWindowId::COUNT);
        let mut head = 0usize;

        visited[seed.index()] = true;
        cluster.push(seed);

        while head < cluster.len() {
            let cur_id = cluster[head];
            head += 1;
            let cur_rect = self.window(cur_id).rect;

            for other_id in DockWindowId::ALL {
                if visited[other_id.index()] {
                    continue;
                }
                let other = self.window(other_id);
                if !other.visible {
                    continue;
                }
                if are_flush_touching(cur_rect, other.rect) {
                    visited[other_id.index()] = true;
                    cluster.push(other_id);
                }
            }
        }

        cluster
    }

    /// Returns the connected component of visible windows reachable from `Main` via
    /// flush-touching edges.
    pub fn docked_cluster_from_main(&self) -> Vec<DockWindowId> {
        self.docked_cluster_from(DockWindowId::Main)
    }

    /// Computes authentic Winamp 2.91 magnetic drag positions for a raw pointer delta
    /// `(raw_dx, raw_dy)` relative to the current layout.
    ///
    /// - Dragging `Main` (without `Shift`) moves the entire `docked_cluster_from_main()` rigidly
    ///   and snaps all cluster window edges against monitor work areas and non-cluster windows.
    /// - Dragging any secondary window (`Eq`, `Playlist`, `Lyrics`, `Options`) detaches only that
    ///   window and snaps all 4 edges flush + aligned against all other visible windows and
    ///   monitor work areas.
    pub fn compute_drag_positions(
        &self,
        dragged: DockWindowId,
        raw_dx: i32,
        raw_dy: i32,
        monitors: &[ScreenRect],
        snap_px: i32,
    ) -> Vec<(DockWindowId, ScreenRect)> {
        self.compute_drag_positions_with_opts(dragged, raw_dx, raw_dy, monitors, snap_px, false)
    }

    /// Authentic Winamp 2.91 drag computation with explicit `detach_cluster` (`Shift`-drag on
    /// `Main` moves only `Main` without pulling docked windows; `snap_px = 0` disables snapping).
    pub fn compute_drag_positions_with_opts(
        &self,
        dragged: DockWindowId,
        raw_dx: i32,
        raw_dy: i32,
        monitors: &[ScreenRect],
        snap_px: i32,
        detach_cluster: bool,
    ) -> Vec<(DockWindowId, ScreenRect)> {
        let snap = snap_px.max(0);
        let moves_cluster = dragged == DockWindowId::Main && !detach_cluster;

        if moves_cluster {
            let mut cluster = self.docked_cluster_from_main();
            if cluster.is_empty() {
                cluster.push(DockWindowId::Main);
            }

            let mut in_cluster = [false; DockWindowId::COUNT];
            for &id in &cluster {
                in_cluster[id.index()] = true;
            }

            let mut candidates: Vec<(DockWindowId, ScreenRect)> = Vec::with_capacity(cluster.len());
            for &id in &cluster {
                candidates.push((id, self.window(id).rect.translated(raw_dx, raw_dy)));
            }

            if snap > 0 {
                let mut best_x: Option<(i32, i32)> = None;
                let mut best_y: Option<(i32, i32)> = None;

                for &(_, cand) in &candidates {
                    for &mon in monitors {
                        snap_rect_to_monitor(cand, mon, snap, &mut best_x, &mut best_y);
                    }
                    for other_id in DockWindowId::ALL {
                        if in_cluster[other_id.index()] {
                            continue;
                        }
                        let other = self.window(other_id);
                        if !other.visible {
                            continue;
                        }
                        snap_rect_to_target_window(cand, other.rect, snap, &mut best_x, &mut best_y);
                    }
                }

                let adj_x = best_x.map_or(0, |(_, d)| d);
                let adj_y = best_y.map_or(0, |(_, d)| d);
                for (_, rect) in &mut candidates {
                    *rect = rect.translated(adj_x, adj_y);
                }
            }
            candidates
        } else {
            let cand = self.window(dragged).rect.translated(raw_dx, raw_dy);
            if snap == 0 {
                return vec![(dragged, cand)];
            }
            let mut best_x: Option<(i32, i32)> = None;
            let mut best_y: Option<(i32, i32)> = None;

            for other_id in DockWindowId::ALL {
                if other_id == dragged {
                    continue;
                }
                let other = self.window(other_id);
                if !other.visible {
                    continue;
                }
                snap_rect_to_target_window(cand, other.rect, snap, &mut best_x, &mut best_y);
            }
            for &mon in monitors {
                snap_rect_to_monitor(cand, mon, snap, &mut best_x, &mut best_y);
            }

            let adj_x = best_x.map_or(0, |(_, d)| d);
            let adj_y = best_y.map_or(0, |(_, d)| d);
            vec![(dragged, cand.translated(adj_x, adj_y))]
        }
    }

    /// Resizes all dock windows to `new_scale` (`50..=300`) while keeping
    /// `Main`'s top-left anchor fixed and re-seating every window in
    /// `docked_cluster_from_main()` with exact 0px flush contact.
    pub fn apply_scale_percent(&mut self, new_scale: u16, dpi_scale: f32) {
        let clamped = new_scale.clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT);

        // Capture the spanning tree of docking contacts from Main before resizing.
        let mut tree: Vec<(DockWindowId, DockWindowId, DockContact)> =
            Vec::with_capacity(DockWindowId::COUNT - 1);
        let mut in_cluster = [false; DockWindowId::COUNT];
        if self.main.visible {
            let mut queue = Vec::with_capacity(DockWindowId::COUNT);
            in_cluster[DockWindowId::Main.index()] = true;
            queue.push(DockWindowId::Main);
            let mut head = 0usize;
            while head < queue.len() {
                let parent_id = queue[head];
                head += 1;
                let parent_rect = self.window(parent_id).rect;
                for child_id in DockWindowId::ALL {
                    if in_cluster[child_id.index()] {
                        continue;
                    }
                    let child = self.window(child_id);
                    if !child.visible {
                        continue;
                    }
                    if let Some(contact) = classify_contact(parent_rect, child.rect) {
                        in_cluster[child_id.index()] = true;
                        queue.push(child_id);
                        tree.push((parent_id, child_id, contact));
                    }
                }
            }
        }

        self.scale_percent = clamped;

        let (main_w, main_h) = self.physical_size_for(DockWindowId::Main, dpi_scale);
        self.main.rect.w = main_w;
        self.main.rect.h = main_h;

        // Re-seat docked cluster neighbors in BFS order for exact 0px seams.
        for &(parent_id, child_id, contact) in &tree {
            let parent_rect = self.window(parent_id).rect;
            let (cw, ch) = self.physical_size_for(child_id, dpi_scale);
            self.window_mut(child_id).rect = seat_child_rect(parent_rect, cw, ch, contact);
        }

        // Detached or hidden windows keep their top-left anchor and update their dimensions.
        for id in [
            DockWindowId::Eq,
            DockWindowId::Playlist,
            DockWindowId::Lyrics,
            DockWindowId::Options,
        ] {
            if !in_cluster[id.index()] {
                let (w, h) = self.physical_size_for(id, dpi_scale);
                let win = self.window_mut(id);
                win.rect.w = w;
                win.rect.h = h;
            }
        }
    }

    /// Updates `Playlist` height (clamped to `116..=464`) and shifts any window(s) docked
    /// flush below `Playlist` vertically by `delta_h` so modules never overlap or separate.
    pub fn apply_pl_height(&mut self, new_pl_h: u32, dpi_scale: f32) {
        let cur_w = self.pl_width;
        self.apply_pl_size(cur_w, new_pl_h, dpi_scale);
    }

    /// Updates `Playlist` width (snapped in 25px Winamp tiles `275..=800`) and height
    /// (`116..=464`), shifting windows docked flush below or right of `Playlist` to keep seams exact.
    pub fn apply_pl_size(&mut self, new_pl_w: u32, new_pl_h: u32, dpi_scale: f32) {
        let snapped_w = snap_pl_width(new_pl_w);
        let clamped_h = new_pl_h.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT);
        self.pl_width = snapped_w;
        self.pl_height = clamped_h;

        let old_rect = self.playlist.rect;
        let (new_w, new_h) = self.physical_size_for(DockWindowId::Playlist, dpi_scale);
        let delta_w = new_w - old_rect.w;
        let delta_h = new_h - old_rect.h;
        self.playlist.rect.w = new_w;
        self.playlist.rect.h = new_h;

        if !self.playlist.visible || (delta_w == 0 && delta_h == 0) {
            return;
        }
        if delta_h != 0 {
            self.shift_windows_below(DockWindowId::Playlist, old_rect, delta_h);
        }
        if delta_w != 0 {
            self.shift_windows_right_of(DockWindowId::Playlist, old_rect, delta_w);
        }
    }

    /// Updates `Lyrics` width (snapped in 25px Winamp tiles `275..=800`) and height
    /// (`116..=580`), shifting docked neighbors cleanly.
    pub fn apply_lyrics_size(&mut self, new_w: u32, new_h: u32, dpi_scale: f32) {
        let snapped_w = snap_pl_width(new_w);
        let clamped_h = new_h.clamp(LYRICS_MIN_HEIGHT, LYRICS_MAX_HEIGHT);
        self.lyrics_width = snapped_w;
        self.lyrics_height = clamped_h;

        let old_rect = self.lyrics.rect;
        let (phys_w, phys_h) = self.physical_size_for(DockWindowId::Lyrics, dpi_scale);
        let delta_w = phys_w - old_rect.w;
        let delta_h = phys_h - old_rect.h;
        self.lyrics.rect.w = phys_w;
        self.lyrics.rect.h = phys_h;

        if !self.lyrics.visible || (delta_w == 0 && delta_h == 0) {
            return;
        }
        if delta_h != 0 {
            self.shift_windows_below(DockWindowId::Lyrics, old_rect, delta_h);
        }
        if delta_w != 0 {
            self.shift_windows_right_of(DockWindowId::Lyrics, old_rect, delta_w);
        }
    }

    /// Updates `Options` width (snapped in 25px Winamp tiles `275..=600`) and height
    /// (snapped in 29px Winamp tiles `174..=580`), shifting docked neighbors cleanly.
    pub fn apply_options_size(&mut self, new_w: u32, new_h: u32, dpi_scale: f32) {
        let snapped_w = snap_options_width(new_w);
        let snapped_h = snap_options_height(new_h);
        self.options_width = snapped_w;
        self.options_height = snapped_h;

        let old_rect = self.options.rect;
        let (phys_w, phys_h) = self.physical_size_for(DockWindowId::Options, dpi_scale);
        let delta_w = phys_w - old_rect.w;
        let delta_h = phys_h - old_rect.h;
        self.options.rect.w = phys_w;
        self.options.rect.h = phys_h;

        if !self.options.visible || (delta_w == 0 && delta_h == 0) {
            return;
        }
        if delta_h != 0 {
            self.shift_windows_below(DockWindowId::Options, old_rect, delta_h);
        }
        if delta_w != 0 {
            self.shift_windows_right_of(DockWindowId::Options, old_rect, delta_w);
        }
    }

    /// Toggles `Options` between compact (`275px`) and expanded (`400px`) drawer widths.
    pub fn toggle_options_expanded(&mut self, dpi_scale: f32) {
        let target_w = if self.options_width >= OPTIONS_EXPANDED_WIDTH {
            OPTIONS_MIN_WIDTH
        } else {
            OPTIONS_EXPANDED_WIDTH
        };
        let cur_h = self.options_height;
        self.apply_options_size(target_w, cur_h, dpi_scale);
    }

    fn shift_windows_below(&mut self, source: DockWindowId, old_rect: ScreenRect, delta_h: i32) {
        let mut to_shift = [false; DockWindowId::COUNT];
        let mut queue = Vec::with_capacity(DockWindowId::COUNT - 1);
        for other_id in DockWindowId::ALL {
            if other_id == source {
                continue;
            }
            let other = self.window(other_id);
            if !other.visible {
                continue;
            }
            let flush_below =
                old_rect.bottom() == other.rect.y && x_ranges_overlap(old_rect, other.rect);
            if flush_below {
                to_shift[other_id.index()] = true;
                queue.push(other_id);
            }
        }
        let mut head = 0usize;
        while head < queue.len() {
            let cur_id = queue[head];
            head += 1;
            let cur_rect = self.window(cur_id).rect;
            for other_id in DockWindowId::ALL {
                if other_id == source || to_shift[other_id.index()] {
                    continue;
                }
                let other = self.window(other_id);
                if !other.visible {
                    continue;
                }
                if are_flush_touching(cur_rect, other.rect) {
                    to_shift[other_id.index()] = true;
                    queue.push(other_id);
                }
            }
        }
        for other_id in DockWindowId::ALL {
            if to_shift[other_id.index()] {
                self.window_mut(other_id).rect = self.window(other_id).rect.translated(0, delta_h);
            }
        }
    }

    fn shift_windows_right_of(&mut self, source: DockWindowId, old_rect: ScreenRect, delta_w: i32) {
        let mut to_shift = [false; DockWindowId::COUNT];
        let mut queue = Vec::with_capacity(DockWindowId::COUNT - 1);
        for other_id in DockWindowId::ALL {
            if other_id == source {
                continue;
            }
            let other = self.window(other_id);
            if !other.visible {
                continue;
            }
            let flush_right =
                old_rect.right() == other.rect.x && y_ranges_overlap(old_rect, other.rect);
            if flush_right {
                to_shift[other_id.index()] = true;
                queue.push(other_id);
            }
        }
        let mut head = 0usize;
        while head < queue.len() {
            let cur_id = queue[head];
            head += 1;
            let cur_rect = self.window(cur_id).rect;
            for other_id in DockWindowId::ALL {
                if other_id == source || to_shift[other_id.index()] {
                    continue;
                }
                let other = self.window(other_id);
                if !other.visible {
                    continue;
                }
                if are_flush_touching(cur_rect, other.rect) {
                    to_shift[other_id.index()] = true;
                    queue.push(other_id);
                }
            }
        }
        for other_id in DockWindowId::ALL {
            if to_shift[other_id.index()] {
                self.window_mut(other_id).rect = self.window(other_id).rect.translated(delta_w, 0);
            }
        }
    }

    /// Toggles WindowShade on a window, updating its physical height and shifting any
    /// windows docked directly below it by `delta_h` to preserve flush docking contact.
    pub fn set_window_shaded(&mut self, id: DockWindowId, shaded: bool, dpi_scale: f32) {
        let old_rect = self.window(id).rect;
        let was_visible = self.window(id).visible;
        self.window_mut(id).shaded = shaded;
        let (_, new_h) = self.physical_size_for(id, dpi_scale);
        let delta_h = new_h - old_rect.h;
        self.window_mut(id).rect.h = new_h;

        if delta_h == 0 || !was_visible {
            return;
        }
        self.shift_windows_below(id, old_rect, delta_h);
    }

    /// Clamps `Main` (and its docked cluster rigidly) inside visible monitor bounds if a
    /// disconnected display or saved coordinates leave them offscreen. Detached visible
    /// windows that are completely offscreen are also pulled back onto the nearest monitor.
    pub fn ensure_on_screen(&mut self, monitors: &[ScreenRect]) {
        if monitors.is_empty() {
            return;
        }

        let mut cluster = self.docked_cluster_from_main();
        if cluster.is_empty() {
            cluster.push(DockWindowId::Main);
        }

        let mut in_cluster = [false; DockWindowId::COUNT];
        for &id in &cluster {
            in_cluster[id.index()] = true;
        }

        if let Some(target_mon) = nearest_monitor(self.main.rect, monitors) {
            let mut min_x = i32::MAX;
            let mut min_y = i32::MAX;
            let mut max_x = i32::MIN;
            let mut max_y = i32::MIN;
            for &id in &cluster {
                let r = self.window(id).rect;
                min_x = min_x.min(r.x);
                min_y = min_y.min(r.y);
                max_x = max_x.max(r.right());
                max_y = max_y.max(r.bottom());
            }
            let cluster_w = max_x - min_x;
            let cluster_h = max_y - min_y;

            let dx = if cluster_w <= target_mon.w {
                if min_x < target_mon.x {
                    target_mon.x - min_x
                } else if max_x > target_mon.right() {
                    target_mon.right() - max_x
                } else {
                    0
                }
            } else {
                let mr = self.main.rect;
                if mr.x < target_mon.x {
                    target_mon.x - mr.x
                } else if mr.right() > target_mon.right() {
                    target_mon.right() - mr.right()
                } else {
                    0
                }
            };

            let dy = if cluster_h <= target_mon.h {
                if min_y < target_mon.y {
                    target_mon.y - min_y
                } else if max_y > target_mon.bottom() {
                    target_mon.bottom() - max_y
                } else {
                    0
                }
            } else {
                let mr = self.main.rect;
                if mr.y < target_mon.y {
                    target_mon.y - mr.y
                } else if mr.bottom() > target_mon.bottom() {
                    target_mon.bottom() - mr.bottom()
                } else {
                    0
                }
            };

            if dx != 0 || dy != 0 {
                for &id in &cluster {
                    self.window_mut(id).rect = self.window(id).rect.translated(dx, dy);
                }
            }
        }

        // Pull any detached visible windows that are completely offscreen onto their nearest monitor.
        for id in DockWindowId::ALL {
            if in_cluster[id.index()] {
                continue;
            }
            let st = *self.window(id);
            if !st.visible {
                continue;
            }
            let visible_on_any = monitors
                .iter()
                .any(|&m| !m.is_empty() && st.rect.intersection_area(m) > 0);
            if !visible_on_any {
                if let Some(m) = nearest_monitor(st.rect, monitors) {
                    let mut r = st.rect;
                    if r.w <= m.w {
                        r.x = r.x.clamp(m.x, m.right() - r.w);
                    } else {
                        r.x = m.x;
                    }
                    if r.h <= m.h {
                        r.y = r.y.clamp(m.y, m.bottom() - r.h);
                    } else {
                        r.y = m.y;
                    }
                    self.window_mut(id).rect = r;
                }
            }
        }
    }
}
