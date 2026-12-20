//! `.wsz`-skinned & Modernized declarative native dialog and context menu toolkit.
//!
//! Renders pixel-exact 1x dialogs, popups, and context menus onto a `BgraSurface` using
//! `WszSkin::render_dialog_frame(w, h, title)` in Classic mode or Astoria's dark-graphite
//! instrument frame in Modernized mode, paired with `UiColors` and `FONT_5X7`.

#![forbid(unsafe_code)]

use astoria_wsz::{WszSkin, DIALOG_TITLE_HEIGHT};

use crate::bitmap_ui::{
    draw_bevel_button, draw_text_5x7_clipped, measure_text_5x7, ButtonVisualState, UiColors,
    GLYPH_5X7_ADVANCE, GLYPH_5X7_H,
};
use crate::dock::ScreenRect;
use crate::surface::BgraSurface;

const BODY_PAD_X: i32 = 5;
const BODY_TOP_PAD: i32 = 4;
const BODY_BOTTOM_PAD: i32 = 5;

const HEADER_H: i32 = 13;
const HEADER_GAP: i32 = 2;
const LABEL_LINE_H: i32 = 9;
const LABEL_GAP: i32 = 2;
const DIVIDER_H: i32 = 5;
const BUTTON_ROW_H: i32 = 15;
const BUTTON_ROW_GAP: i32 = 3;
const MENU_ROW_H: i32 = 13;
const MENU_ROW_GAP: i32 = 1;
const TEXT_INPUT_H: i32 = 15;
const TEXT_INPUT_GAP: i32 = 3;
const SCROLL_GAP: i32 = 3;
const SCROLLBAR_W: i32 = 5;
const SCROLLBAR_GUTTER: i32 = SCROLLBAR_W + 2;

/// Single clickable pill button inside `DialogItem::ButtonRow`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogButton {
    pub id: String,
    pub label: String,
    pub active: bool,
    pub accent: bool,
}

impl DialogButton {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            active: false,
            accent: false,
        }
    }

    pub fn with_active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn with_accent(mut self, accent: bool) -> Self {
        self.accent = accent;
        self
    }
}

/// Declarative widget item inside a `DialogSpec`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogItem {
    /// Section header with optional right-aligned action pill `(action_id, button_label)`.
    Header {
        text: String,
        right_button: Option<(String, String)>,
    },
    /// Static text label (supports `\n` line breaks).
    Label {
        text: String,
        muted: bool,
        accent: bool,
    },
    /// 1px horizontal etched divider hairline.
    Divider,
    /// Horizontal row of evenly/proportionally distributed pill buttons.
    ButtonRow(Vec<DialogButton>),
    /// Selectable list/menu row with optional right-aligned metadata label and inline action pills
    /// `(action_id, button_label, is_active)`.
    MenuRow {
        id: String,
        label: String,
        right_label: String,
        active: bool,
        accent: bool,
        right_actions: Vec<(String, String, bool)>,
    },
    /// Single-line editable text box with optional masking and right-aligned submit button.
    TextInput {
        id: String,
        placeholder: String,
        value: String,
        focused: bool,
        masked: bool,
        submit_id: String,
        submit_label: String,
    },
    /// Scrollable vertical viewport with embedded 5px slim scrollbar (zero overlap with row text).
    ScrollRegion {
        id: String,
        height: u32,
        scroll_offset: usize,
        rows: Vec<DialogItem>,
    },
}

/// Complete declarative description of a native 1x dialog or borderless `.wsz` context menu.
///
/// Setting `height == 0` auto-computes the exact natural height from `items`.
/// Setting `borderless_menu == true` removes the titlebar and `[X]` button and draws a tight
/// Winamp 2.91 `.wsz`-sampled raised 3D menu bezel directly around `items`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogSpec {
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub transient: bool,
    pub borderless_menu: bool,
    pub items: Vec<DialogItem>,
}

impl DialogSpec {
    pub fn new(title: impl Into<String>, width: u32, height: u32, transient: bool) -> Self {
        Self {
            title: title.into(),
            width: width.max(96),
            height,
            transient,
            borderless_menu: false,
            items: Vec::new(),
        }
    }

    /// Creates a tight, titlebar-less Winamp `.wsz`-styled popup context menu (`height = 0` auto).
    pub fn context_menu(width: u32) -> Self {
        Self {
            title: String::new(),
            width: width.max(96),
            height: 0,
            transient: true,
            borderless_menu: true,
            items: Vec::new(),
        }
    }

    pub fn with_items(mut self, items: Vec<DialogItem>) -> Self {
        self.items = items;
        self
    }
}

/// Logical hit-test result produced by `DialogLayout::hit_test` / `hit_test_right_click`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogHit {
    Close,
    DragTitlebar,
    Action(String),
    FocusInput(String),
    RightClickRow(String),
    Scroll(i32),
}

#[derive(Debug, Clone)]
struct HitEntry {
    rect: ScreenRect,
    hit: DialogHit,
    hover_id: Option<String>,
    right_click_id: Option<String>,
}

#[derive(Debug, Clone)]
struct ScrollRegionRect {
    id: String,
    rect: ScreenRect,
    scrollbar_rect: Option<ScreenRect>,
    thumb_rect: Option<ScreenRect>,
}

#[derive(Debug, Clone)]
enum PlacedWidget {
    Header {
        rect: ScreenRect,
        text: String,
        right_btn: Option<(ScreenRect, String, String)>,
    },
    Label {
        rect: ScreenRect,
        text: String,
        muted: bool,
        accent: bool,
    },
    Divider {
        rect: ScreenRect,
    },
    Button {
        rect: ScreenRect,
        id: String,
        label: String,
        active: bool,
        accent: bool,
    },
    MenuRow {
        rect: ScreenRect,
        id: String,
        label: String,
        right_label: String,
        active: bool,
        accent: bool,
        actions: Vec<(ScreenRect, String, String, bool)>,
        text_max_x: i32,
    },
    TextInput {
        well_rect: ScreenRect,
        placeholder: String,
        value: String,
        focused: bool,
        masked: bool,
        submit_btn: Option<(ScreenRect, String, String)>,
    },
    ScrollFrame {
        rect: ScreenRect,
        scrollbar_track: Option<ScreenRect>,
        scrollbar_thumb: Option<ScreenRect>,
    },
}

/// Pre-computed 1x pixel layout, hit-test map, and renderer for a `DialogSpec`.
#[derive(Debug, Clone)]
pub struct DialogLayout {
    spec: DialogSpec,
    width: u32,
    height: u32,
    close_rect: ScreenRect,
    titlebar_rect: ScreenRect,
    widgets: Vec<PlacedWidget>,
    hits: Vec<HitEntry>,
    scroll_regions: Vec<ScrollRegionRect>,
    focused_input: Option<(String, String)>,
}

impl DialogLayout {
    /// Computes exact 1x layout rectangles and hit-test regions for `spec`.
    pub fn compute(spec: &DialogSpec) -> Self {
        let width = spec.width.max(96);
        let pad_x = if spec.borderless_menu { 3 } else { BODY_PAD_X };
        let content_x = pad_x;
        let content_w = (width as i32 - pad_x * 2).max(20);
        let start_y = if spec.borderless_menu {
            3
        } else {
            DIALOG_TITLE_HEIGHT as i32 + BODY_TOP_PAD
        };
        let bottom_pad = if spec.borderless_menu { 3 } else { BODY_BOTTOM_PAD };

        let mut widgets = Vec::with_capacity(spec.items.len() * 2);
        let mut hits = Vec::with_capacity(spec.items.len() * 2);
        let mut scroll_regions = Vec::new();
        let mut focused_input: Option<(String, String)> = None;

        // First pass: measure natural height if `spec.height == 0`, otherwise clamp to `spec.height`.
        let natural_body_h = measure_items_height(&spec.items);
        let min_h = if spec.borderless_menu {
            16
        } else {
            DIALOG_TITLE_HEIGHT as i32 + 18
        };
        let natural_total_h = (start_y + natural_body_h + bottom_pad).max(min_h) as u32;
        let height = if spec.height == 0 {
            natural_total_h
        } else {
            spec.height.max(min_h as u32)
        };
        let body_bottom = height as i32 - bottom_pad;

        let mut cur_y = start_y;
        layout_item_slice(
            &spec.items,
            content_x,
            content_w,
            body_bottom,
            &mut cur_y,
            &mut widgets,
            &mut hits,
            &mut scroll_regions,
            &mut focused_input,
        );

        let (close_rect, titlebar_rect) = if spec.borderless_menu {
            (ScreenRect::default(), ScreenRect::default())
        } else {
            (
                ScreenRect::new((width as i32) - 12, 2, 9, 9),
                ScreenRect::new(0, 0, (width as i32 - 12).max(1), DIALOG_TITLE_HEIGHT as i32),
            )
        };

        Self {
            spec: spec.clone(),
            width,
            height,
            close_rect,
            titlebar_rect,
            widgets,
            hits,
            scroll_regions,
            focused_input,
        }
    }

    /// Computes exact 1x layout rectangles embedded inside a pre-rendered window interior
    /// `body` (such as the `GEN.BMP` well of the 5th dockable Winamp Options window).
    pub fn compute_embedded(spec: &DialogSpec, body: ScreenRect) -> Self {
        let pad_x = 4i32;
        let content_x = body.x + pad_x;
        let content_w = (body.w - pad_x * 2).max(20);
        let mut cur_y = body.y + 4;
        let body_bottom = body.bottom() - 3;

        let mut widgets = Vec::with_capacity(spec.items.len() * 2);
        let mut hits = Vec::with_capacity(spec.items.len() * 2);
        let mut scroll_regions = Vec::new();
        let mut focused_input: Option<(String, String)> = None;

        layout_item_slice(
            &spec.items,
            content_x,
            content_w,
            body_bottom,
            &mut cur_y,
            &mut widgets,
            &mut hits,
            &mut scroll_regions,
            &mut focused_input,
        );

        Self {
            spec: spec.clone(),
            width: body.right().max(1) as u32,
            height: body.bottom().max(1) as u32,
            close_rect: ScreenRect::default(),
            titlebar_rect: ScreenRect::default(),
            widgets,
            hits,
            scroll_regions,
            focused_input,
        }
    }

    #[inline]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[inline]
    pub fn height(&self) -> u32 {
        self.height
    }

    #[inline]
    pub fn spec(&self) -> &DialogSpec {
        &self.spec
    }

    #[inline]
    pub fn close_rect(&self) -> ScreenRect {
        self.close_rect
    }

    #[inline]
    pub fn titlebar_rect(&self) -> ScreenRect {
        self.titlebar_rect
    }

    /// Returns `(input_id, submit_id)` for the currently focused `TextInput`, if any.
    pub fn focused_input(&self) -> Option<(&str, &str)> {
        self.focused_input
            .as_ref()
            .map(|(id, sub)| (id.as_str(), sub.as_str()))
    }

    /// Returns the ID of the `ScrollRegion` enclosing logical 1x point `(x, y)`, if any.
    pub fn scroll_region_at(&self, x: i32, y: i32) -> Option<&str> {
        for sr in &self.scroll_regions {
            if sr.rect.contains(x, y) {
                return Some(sr.id.as_str());
            }
        }
        None
    }

    /// Returns the hoverable action/row/input ID under logical 1x point `(x, y)`, if any.
    pub fn hovered_id_at(&self, x: i32, y: i32) -> Option<&str> {
        // Iterate in reverse so child inline action pills win over parent MenuRow background.
        for entry in self.hits.iter().rev() {
            if entry.rect.contains(x, y) {
                if let Some(ref id) = entry.hover_id {
                    return Some(id.as_str());
                }
            }
        }
        None
    }

    /// Hit-tests a left click at logical 1x point `(x, y)`.
    pub fn hit_test(&self, x: i32, y: i32) -> Option<DialogHit> {
        if self.close_rect.contains(x, y) {
            return Some(DialogHit::Close);
        }
        if self.titlebar_rect.contains(x, y) {
            return Some(DialogHit::DragTitlebar);
        }
        // Check scrollbar track clicks first.
        for sr in &self.scroll_regions {
            if let Some(track) = sr.scrollbar_rect {
                if track.contains(x, y) {
                    if let Some(thumb) = sr.thumb_rect {
                        if y < thumb.y {
                            return Some(DialogHit::Scroll(-3));
                        } else if y >= thumb.bottom() {
                            return Some(DialogHit::Scroll(3));
                        }
                    }
                    return Some(DialogHit::Scroll(0));
                }
            }
        }
        // Reverse order so inline right_actions pills win over their parent row.
        for entry in self.hits.iter().rev() {
            if entry.rect.contains(x, y) {
                return Some(entry.hit.clone());
            }
        }
        None
    }

    /// Hit-tests a right click at logical 1x point `(x, y)` (for `MenuRow` context menus).
    pub fn hit_test_right_click(&self, x: i32, y: i32) -> Option<DialogHit> {
        for entry in self.hits.iter().rev() {
            if entry.rect.contains(x, y) {
                if let Some(ref row_id) = entry.right_click_id {
                    return Some(DialogHit::RightClickRow(row_id.clone()));
                }
            }
        }
        None
    }

    /// Renders this dialog into `surface` (resizing `surface` to `self.width x self.height` if
    /// needed) using `WszSkin::render_dialog_frame` in Classic mode or Astoria's dark-graphite
    /// frame in Modernized mode.
    pub fn render_dialog(
        &self,
        skin: &WszSkin,
        classic_mode: bool,
        colors: &UiColors,
        hovered_id: Option<&str>,
        surface: &mut BgraSurface,
    ) {
        self.render_dialog_with_pressed(skin, classic_mode, colors, hovered_id, None, surface);
    }

    /// Renders this dialog with both hover and pressed states (used for native mouse-up menu
    /// activation feedback).
    pub fn render_dialog_with_pressed(
        &self,
        skin: &WszSkin,
        classic_mode: bool,
        colors: &UiColors,
        hovered_id: Option<&str>,
        pressed_id: Option<&str>,
        surface: &mut BgraSurface,
    ) {
        if surface.width != self.width || surface.height != self.height {
            surface.resize_clear(self.width, self.height);
        }

        if self.spec.borderless_menu {
            let w = self.width as i32;
            let h = self.height as i32;
            surface.draw_bevel_rect(0, 0, w, h, colors.chassis, colors.bevel_light, colors.bevel_dark);
            if w > 2 && h > 2 {
                surface.draw_bevel_rect(
                    1,
                    1,
                    w - 2,
                    h - 2,
                    colors.chassis,
                    colors.chassis,
                    colors.bevel_dark,
                );
            }
        } else if classic_mode {
            let frame = skin.render_dialog_frame(self.width, self.height, &self.spec.title);
            surface.blit_rgba_image_replace(&frame, 0, 0);
        } else {
            draw_modern_dialog_frame(surface, self.width, self.height, &self.spec.title, colors);
        }

        self.render_widgets_into(colors, hovered_id, pressed_id, surface);
    }

    /// Renders all laid-out widgets directly onto an already-framed `surface` (used by both
    /// `render_dialog` and the embedded interior of the 5th dockable `.wsz` Options window).
    pub fn render_widgets_into(
        &self,
        colors: &UiColors,
        hovered_id: Option<&str>,
        pressed_id: Option<&str>,
        surface: &mut BgraSurface,
    ) {
        for widget in &self.widgets {
            match widget {
                PlacedWidget::ScrollFrame {
                    rect,
                    scrollbar_track,
                    scrollbar_thumb,
                } => {
                    surface.draw_bevel_rect(
                        rect.x,
                        rect.y,
                        rect.w,
                        rect.h,
                        colors.well_bg,
                        colors.bevel_dark,
                        colors.bevel_light,
                    );
                    if let Some(track) = *scrollbar_track {
                        surface.fill_rect(track.x, track.y, track.w, track.h, colors.chassis);
                        surface.draw_rect_outline(
                            track.x,
                            track.y,
                            track.w,
                            track.h,
                            colors.bevel_dark,
                        );
                    }
                    if let Some(thumb) = *scrollbar_thumb {
                        surface.draw_bevel_rect(
                            thumb.x,
                            thumb.y,
                            thumb.w,
                            thumb.h,
                            colors.accent,
                            colors.bevel_light,
                            colors.bevel_dark,
                        );
                    }
                }
                PlacedWidget::Header {
                    rect,
                    text,
                    right_btn,
                } => {
                    let text_max = right_btn
                        .as_ref()
                        .map_or(rect.right(), |(br, _, _)| br.x - 3);
                    draw_text_5x7_clipped(
                        surface,
                        rect.x,
                        rect.y + 3,
                        text_max,
                        text,
                        colors.accent,
                        1,
                    );
                    if let Some((br, id, label)) = right_btn {
                        let st = if hovered_id == Some(id.as_str()) {
                            ButtonVisualState::Hovered
                        } else {
                            ButtonVisualState::Normal
                        };
                        draw_bevel_button(surface, *br, label, st, colors);
                    }
                }
                PlacedWidget::Label {
                    rect,
                    text,
                    muted,
                    accent,
                } => {
                    let col = if *accent {
                        colors.accent
                    } else if *muted {
                        colors.text_muted
                    } else {
                        colors.text_primary
                    };
                    let mut ly = rect.y + 1;
                    for line in text.split('\n') {
                        if ly + GLYPH_5X7_H as i32 > rect.bottom() + 2 {
                            break;
                        }
                        draw_text_5x7_clipped(surface, rect.x, ly, rect.right(), line, col, 1);
                        ly += LABEL_LINE_H;
                    }
                }
                PlacedWidget::Divider { rect } => {
                    let y = rect.y + 2;
                    surface.fill_rect(rect.x, y, rect.w, 1, colors.bevel_dark);
                    surface.fill_rect(rect.x, y + 1, rect.w, 1, colors.bevel_light);
                }
                PlacedWidget::Button {
                    rect,
                    id,
                    label,
                    active,
                    accent,
                } => {
                    let st = if *active || pressed_id == Some(id.as_str()) {
                        ButtonVisualState::Active
                    } else if hovered_id == Some(id.as_str()) {
                        ButtonVisualState::Hovered
                    } else {
                        ButtonVisualState::Normal
                    };
                    draw_bevel_button(surface, *rect, label, st, colors);
                    if *accent && !*active {
                        surface.draw_rect_outline(
                            rect.x,
                            rect.y,
                            rect.w,
                            rect.h,
                            colors.accent,
                        );
                    }
                }
                PlacedWidget::MenuRow {
                    rect,
                    id,
                    label,
                    right_label,
                    active,
                    accent,
                    actions,
                    text_max_x,
                } => {
                    let is_hovered =
                        hovered_id == Some(id.as_str()) || pressed_id == Some(id.as_str());
                    // Borderless context menus follow strict native hover-only selection purity
                    // (checked items use `* ` gutter rather than permanent selection bars).
                    let show_selected = if self.spec.borderless_menu {
                        is_hovered
                    } else {
                        *active || is_hovered
                    };
                    if show_selected {
                        surface.fill_rect(rect.x, rect.y, rect.w, rect.h, colors.selected_bg);
                    }
                    let text_col = if show_selected {
                        colors.selected_text
                    } else if *accent {
                        colors.accent
                    } else if self.spec.borderless_menu {
                        colors.text_primary
                    } else {
                        colors.well_text
                    };
                    draw_text_5x7_clipped(
                        surface,
                        rect.x + 3,
                        rect.y + 3,
                        *text_max_x,
                        label,
                        text_col,
                        1,
                    );
                    if !right_label.is_empty() {
                        let (rw, _) = measure_text_5x7(right_label, 1);
                        let actions_left = actions
                            .iter()
                            .map(|(ar, _, _, _)| ar.x)
                            .min()
                            .unwrap_or(rect.right() - 2);
                        let rx = (actions_left - rw as i32 - 3).max(*text_max_x + 4);
                        let rcol = if show_selected {
                            colors.selected_text
                        } else {
                            colors.well_text_muted
                        };
                        draw_text_5x7_clipped(
                            surface,
                            rx,
                            rect.y + 3,
                            actions_left - 2,
                            right_label,
                            rcol,
                            1,
                        );
                    }
                    for (ar, aid, alabel, a_active) in actions {
                        let st = if *a_active {
                            ButtonVisualState::Active
                        } else if hovered_id == Some(aid.as_str()) {
                            ButtonVisualState::Hovered
                        } else {
                            ButtonVisualState::Normal
                        };
                        draw_bevel_button(surface, *ar, alabel, st, colors);
                    }
                }
                PlacedWidget::TextInput {
                    well_rect,
                    placeholder,
                    value,
                    focused,
                    masked,
                    submit_btn,
                } => {
                    surface.draw_bevel_rect(
                        well_rect.x,
                        well_rect.y,
                        well_rect.w,
                        well_rect.h,
                        colors.well_bg,
                        colors.bevel_dark,
                        colors.bevel_light,
                    );
                    if *focused {
                        surface.draw_rect_outline(
                            well_rect.x,
                            well_rect.y,
                            well_rect.w,
                            well_rect.h,
                            colors.accent,
                        );
                    }
                    let inner_x = well_rect.x + 3;
                    let inner_max_x = (well_rect.right() - 3).max(inner_x);
                    let avail_w = (inner_max_x - inner_x).max(0) as u32;
                    let max_chars = (avail_w / GLYPH_5X7_ADVANCE).max(1) as usize;

                    let (display_str, text_col) = if value.is_empty() {
                        (placeholder.clone(), colors.well_text_muted)
                    } else {
                        let raw: String = if *masked {
                            std::iter::repeat('*').take(value.chars().count()).collect()
                        } else {
                            value.clone()
                        };
                        let char_len = raw.chars().count();
                        let shown = if char_len > max_chars {
                            let skip = char_len - max_chars;
                            raw.chars().skip(skip).collect()
                        } else {
                            raw
                        };
                        (shown, colors.well_text)
                    };

                    draw_text_5x7_clipped(
                        surface,
                        inner_x,
                        well_rect.y + 4,
                        inner_max_x,
                        &display_str,
                        text_col,
                        1,
                    );

                    if *focused {
                        let caret_chars = if value.is_empty() {
                            0
                        } else {
                            display_str.chars().count()
                        };
                        let caret_x =
                            (inner_x + (caret_chars as i32) * (GLYPH_5X7_ADVANCE as i32))
                                .min(inner_max_x - 1);
                        surface.fill_rect(caret_x, well_rect.y + 3, 1, 9, colors.accent);
                    }

                    if let Some((s_rect, s_id, s_label)) = submit_btn {
                        let st = if hovered_id == Some(s_id.as_str()) {
                            ButtonVisualState::Hovered
                        } else {
                            ButtonVisualState::Normal
                        };
                        draw_bevel_button(surface, *s_rect, s_label, st, colors);
                    }
                }
            }
        }

        surface.mark_all_dirty();
    }
}

fn draw_modern_dialog_frame(
    surface: &mut BgraSurface,
    width: u32,
    height: u32,
    title: &str,
    colors: &UiColors,
) {
    let w = width as i32;
    let h = height as i32;
    let tb_h = (DIALOG_TITLE_HEIGHT as i32).min(h);

    // Body background + outer border
    surface.fill_rect(0, 0, w, h, colors.chassis);
    surface.draw_bevel_rect(0, 0, w, h, colors.chassis, colors.bevel_light, colors.bevel_dark);

    // Titlebar strip + crisp 1px top accent hairline
    surface.fill_rect(1, 1, (w - 2).max(0), (tb_h - 1).max(0), colors.titlebar_bg);
    surface.fill_rect(1, 1, (w - 2).max(0), 1, colors.accent);
    surface.fill_rect(1, tb_h - 1, (w - 2).max(0), 1, colors.bevel_dark);

    // Centered uppercase title
    let clean = title.trim().to_ascii_uppercase();
    if !clean.is_empty() && w > 28 {
        let (tw, _) = measure_text_5x7(&clean, 1);
        let avail = w - 24;
        let tx = 8 + ((avail - (tw as i32).min(avail)) / 2).max(0);
        draw_text_5x7_clipped(surface, tx, 4, w - 16, &clean, colors.titlebar_text, 1);
    }

    // Crisp 9x9 Close [X] button matching Classic Winamp dialog coordinates (w - 12, 2)
    if w >= 14 && tb_h >= 12 {
        let cx = w - 12;
        let cy = 2;
        surface.draw_bevel_rect(cx, cy, 9, 9, colors.button_bg, colors.bevel_light, colors.bevel_dark);
        for i in 0..5i32 {
            surface.set_pixel((cx + 2 + i) as u32, (cy + 2 + i) as u32, colors.button_text);
            surface.set_pixel((cx + 6 - i) as u32, (cy + 2 + i) as u32, colors.button_text);
        }
    }
}

fn item_natural_height(item: &DialogItem) -> i32 {
    match item {
        DialogItem::Header { .. } => HEADER_H + HEADER_GAP,
        DialogItem::Label { text, .. } => {
            let lines = text.split('\n').count().max(1) as i32;
            lines * LABEL_LINE_H + LABEL_GAP
        }
        DialogItem::Divider => DIVIDER_H,
        DialogItem::ButtonRow(_) => BUTTON_ROW_H + BUTTON_ROW_GAP,
        DialogItem::MenuRow { .. } => MENU_ROW_H + MENU_ROW_GAP,
        DialogItem::TextInput { .. } => TEXT_INPUT_H + TEXT_INPUT_GAP,
        DialogItem::ScrollRegion { height, .. } => (*height as i32).max(16) + SCROLL_GAP,
    }
}

fn measure_items_height(items: &[DialogItem]) -> i32 {
    items.iter().map(item_natural_height).sum()
}

#[allow(clippy::too_many_arguments)]
fn layout_item_slice(
    items: &[DialogItem],
    x: i32,
    w: i32,
    max_y: i32,
    cur_y: &mut i32,
    widgets: &mut Vec<PlacedWidget>,
    hits: &mut Vec<HitEntry>,
    scroll_regions: &mut Vec<ScrollRegionRect>,
    focused_input: &mut Option<(String, String)>,
) {
    for item in items {
        if *cur_y >= max_y {
            break;
        }
        match item {
            DialogItem::Header { text, right_button } => {
                let h = HEADER_H.min(max_y - *cur_y);
                let rect = ScreenRect::new(x, *cur_y, w, h);
                let right_btn = right_button.as_ref().and_then(|(bid, blabel)| {
                    if blabel.is_empty() || w < 30 {
                        return None;
                    }
                    let (lw, _) = measure_text_5x7(blabel, 1);
                    let bw = ((lw as i32) + 8).min(w / 2).max(16);
                    let br = ScreenRect::new(rect.right() - bw, rect.y + 1, bw, (h - 1).max(10));
                    hits.push(HitEntry {
                        rect: br,
                        hit: DialogHit::Action(bid.clone()),
                        hover_id: Some(bid.clone()),
                        right_click_id: None,
                    });
                    Some((br, bid.clone(), blabel.clone()))
                });
                widgets.push(PlacedWidget::Header {
                    rect,
                    text: text.clone(),
                    right_btn,
                });
                *cur_y += HEADER_H + HEADER_GAP;
            }
            DialogItem::Label {
                text,
                muted,
                accent,
            } => {
                let lines = text.split('\n').count().max(1) as i32;
                let h = (lines * LABEL_LINE_H).min(max_y - *cur_y);
                widgets.push(PlacedWidget::Label {
                    rect: ScreenRect::new(x, *cur_y, w, h),
                    text: text.clone(),
                    muted: *muted,
                    accent: *accent,
                });
                *cur_y += lines * LABEL_LINE_H + LABEL_GAP;
            }
            DialogItem::Divider => {
                let rect = ScreenRect::new(x, *cur_y, w, DIVIDER_H.min(max_y - *cur_y));
                widgets.push(PlacedWidget::Divider { rect });
                *cur_y += DIVIDER_H;
            }
            DialogItem::ButtonRow(buttons) => {
                if !buttons.is_empty() {
                    let h = BUTTON_ROW_H.min(max_y - *cur_y);
                    let gap = 2i32;
                    let total_gaps = gap * ((buttons.len() as i32) - 1);
                    let avail_w = (w - total_gaps).max(buttons.len() as i32);

                    // Distribute widths proportionally to label length with equal slack sharing.
                    let mins: Vec<i32> = buttons
                        .iter()
                        .map(|b| (measure_text_5x7(&b.label, 1).0 as i32) + 6)
                        .collect();
                    let min_sum: i32 = mins.iter().sum();

                    let mut bx = x;
                    for (idx, btn) in buttons.iter().enumerate() {
                        let is_last = idx + 1 == buttons.len();
                        let bw = if is_last {
                            (x + w - bx).max(1)
                        } else if min_sum <= avail_w {
                            let extra = avail_w - min_sum;
                            let share = extra / (buttons.len() as i32);
                            let rem = if (idx as i32) < (extra % (buttons.len() as i32)) {
                                1
                            } else {
                                0
                            };
                            mins[idx] + share + rem
                        } else {
                            ((mins[idx] as i64 * avail_w as i64) / min_sum.max(1) as i64).max(1)
                                as i32
                        };
                        let rect = ScreenRect::new(bx, *cur_y, bw, h);
                        hits.push(HitEntry {
                            rect,
                            hit: DialogHit::Action(btn.id.clone()),
                            hover_id: Some(btn.id.clone()),
                            right_click_id: None,
                        });
                        widgets.push(PlacedWidget::Button {
                            rect,
                            id: btn.id.clone(),
                            label: btn.label.clone(),
                            active: btn.active,
                            accent: btn.accent,
                        });
                        bx += bw + gap;
                    }
                }
                *cur_y += BUTTON_ROW_H + BUTTON_ROW_GAP;
            }
            DialogItem::MenuRow {
                id,
                label,
                right_label,
                active,
                accent,
                right_actions,
            } => {
                let h = MENU_ROW_H.min(max_y - *cur_y);
                let rect = ScreenRect::new(x, *cur_y, w, h);

                // Place inline action pills right-to-left.
                let mut actions_placed: Vec<(ScreenRect, String, String, bool)> =
                    Vec::with_capacity(right_actions.len());
                let mut right_cursor = rect.right() - 1;
                for (aid, alabel, a_active) in right_actions.iter().rev() {
                    let (lw, _) = measure_text_5x7(alabel, 1);
                    let aw = ((lw as i32) + 6).max(12);
                    if right_cursor - aw <= rect.x + 24 {
                        break;
                    }
                    let ax = right_cursor - aw;
                    let ar = ScreenRect::new(ax, rect.y + 1, aw, (h - 2).max(9));
                    actions_placed.push((ar, aid.clone(), alabel.clone(), *a_active));
                    right_cursor = ax - 2;
                }
                actions_placed.reverse();

                // Main row hit entry first (pushed BEFORE inline pills so reverse hit-test prefers pills).
                hits.push(HitEntry {
                    rect,
                    hit: DialogHit::Action(id.clone()),
                    hover_id: Some(id.clone()),
                    right_click_id: Some(id.clone()),
                });
                for (ar, aid, _, _) in &actions_placed {
                    hits.push(HitEntry {
                        rect: *ar,
                        hit: DialogHit::Action(aid.clone()),
                        hover_id: Some(aid.clone()),
                        right_click_id: Some(id.clone()),
                    });
                }

                let right_lbl_w = if right_label.is_empty() {
                    0
                } else {
                    measure_text_5x7(right_label, 1).0 as i32 + 10
                };
                let text_max_x = (right_cursor - right_lbl_w).max(rect.x + 12);

                widgets.push(PlacedWidget::MenuRow {
                    rect,
                    id: id.clone(),
                    label: label.clone(),
                    right_label: right_label.clone(),
                    active: *active,
                    accent: *accent,
                    actions: actions_placed,
                    text_max_x,
                });
                *cur_y += MENU_ROW_H + MENU_ROW_GAP;
            }
            DialogItem::TextInput {
                id,
                placeholder,
                value,
                focused,
                masked,
                submit_id,
                submit_label,
            } => {
                let h = TEXT_INPUT_H.min(max_y - *cur_y);
                let submit_btn = if !submit_label.is_empty() && w > 40 {
                    let (sw, _) = measure_text_5x7(submit_label, 1);
                    let bw = ((sw as i32) + 8).min(w / 3).max(18);
                    let s_rect = ScreenRect::new(x + w - bw, *cur_y, bw, h);
                    Some((s_rect, submit_id.clone(), submit_label.clone()))
                } else {
                    None
                };

                let well_w = match submit_btn {
                    Some((sr, _, _)) => (sr.x - x - 2).max(16),
                    None => w,
                };
                let well_rect = ScreenRect::new(x, *cur_y, well_w, h);

                hits.push(HitEntry {
                    rect: well_rect,
                    hit: DialogHit::FocusInput(id.clone()),
                    hover_id: Some(id.clone()),
                    right_click_id: None,
                });
                if let Some((sr, ref sid, _)) = submit_btn {
                    hits.push(HitEntry {
                        rect: sr,
                        hit: DialogHit::Action(sid.clone()),
                        hover_id: Some(sid.clone()),
                        right_click_id: None,
                    });
                }
                if *focused {
                    *focused_input = Some((id.clone(), submit_id.clone()));
                }

                widgets.push(PlacedWidget::TextInput {
                    well_rect,
                    placeholder: placeholder.clone(),
                    value: value.clone(),
                    focused: *focused,
                    masked: *masked,
                    submit_btn,
                });
                *cur_y += TEXT_INPUT_H + TEXT_INPUT_GAP;
            }
            DialogItem::ScrollRegion {
                id,
                height,
                scroll_offset,
                rows,
            } => {
                let box_h = (*height as i32).max(16).min(max_y - *cur_y);
                let box_rect = ScreenRect::new(x, *cur_y, w, box_h);
                let inner_top = box_rect.y + 2;
                let inner_bottom = (box_rect.bottom() - 2).max(inner_top);
                let inner_h = inner_bottom - inner_top;

                let total_rows = rows.len();
                let total_content_h = measure_items_height(rows);
                let needs_scrollbar = total_content_h > inner_h && total_rows > 1;

                // Estimate how many rows fit from the end so we clamp scroll_offset cleanly.
                let max_scroll = compute_max_scroll_offset(rows, inner_h);
                let clamped_offset = (*scroll_offset).min(max_scroll);

                let (scrollbar_track, scrollbar_thumb, inner_w) = if needs_scrollbar {
                    let track_x = box_rect.right() - SCROLLBAR_W - 2;
                    let track_h = inner_h.max(8);
                    let track = ScreenRect::new(track_x, inner_top, SCROLLBAR_W, track_h);
                    let visible_est = count_visible_rows(&rows[clamped_offset..], inner_h).max(1);
                    let thumb_h = ((visible_est as i64 * track_h as i64) / total_rows.max(1) as i64)
                        .clamp(10, track_h as i64) as i32;
                    let travel = (track_h - thumb_h).max(0);
                    let thumb_y = if max_scroll == 0 {
                        track.y
                    } else {
                        track.y
                            + ((clamped_offset as i64 * travel as i64) / max_scroll as i64) as i32
                    };
                    let thumb = ScreenRect::new(track.x, thumb_y, SCROLLBAR_W, thumb_h);
                    (
                        Some(track),
                        Some(thumb),
                        (box_rect.w - 4 - SCROLLBAR_GUTTER).max(16),
                    )
                } else {
                    (None, None, (box_rect.w - 4).max(16))
                };

                widgets.push(PlacedWidget::ScrollFrame {
                    rect: box_rect,
                    scrollbar_track,
                    scrollbar_thumb,
                });
                scroll_regions.push(ScrollRegionRect {
                    id: id.clone(),
                    rect: box_rect,
                    scrollbar_rect: scrollbar_track,
                    thumb_rect: scrollbar_thumb,
                });

                let mut row_y = inner_top;
                let inner_x = box_rect.x + 2;
                for row in rows.iter().skip(clamped_offset) {
                    let rh = item_natural_height(row);
                    if row_y + (rh - 2).max(1) > inner_bottom {
                        break;
                    }
                    layout_item_slice(
                        std::slice::from_ref(row),
                        inner_x,
                        inner_w,
                        inner_bottom,
                        &mut row_y,
                        widgets,
                        hits,
                        scroll_regions,
                        focused_input,
                    );
                }

                *cur_y += box_h + SCROLL_GAP;
            }
        }
    }
}

fn count_visible_rows(rows: &[DialogItem], avail_h: i32) -> usize {
    let mut used = 0i32;
    let mut count = 0usize;
    for r in rows {
        let h = item_natural_height(r);
        if used + (h - 2).max(1) > avail_h {
            break;
        }
        used += h;
        count += 1;
    }
    count
}

fn compute_max_scroll_offset(rows: &[DialogItem], avail_h: i32) -> usize {
    if rows.is_empty() {
        return 0;
    }
    let mut used = 0i32;
    let mut fit_from_end = 0usize;
    for r in rows.iter().rev() {
        let h = item_natural_height(r);
        if used + (h - 2).max(1) > avail_h {
            break;
        }
        used += h;
        fit_from_end += 1;
    }
    rows.len().saturating_sub(fit_from_end.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_menu_row(id: &str, label: &str, active: bool) -> DialogItem {
        DialogItem::MenuRow {
            id: id.to_string(),
            label: label.to_string(),
            right_label: "3:45".to_string(),
            active,
            accent: false,
            right_actions: vec![
                (format!("{id}:q"), "+Q".to_string(), false),
                (format!("{id}:like"), "<3".to_string(), active),
            ],
        }
    }

    #[test]
    fn dialog_renders_classic_wsz_and_modern_frames_with_close_and_drag_hits() {
        let skin = WszSkin::default_clean_room();
        let wsz_colors = UiColors::from_wsz(&skin.sample_ui_palette());
        let modern_colors = UiColors::modern();

        let spec = DialogSpec::new("ASTORIA MENU", 260, 0, false).with_items(vec![
            DialogItem::Header {
                text: "YOUR PLAYLISTS".to_string(),
                right_button: Some(("sync".to_string(), "SYNC".to_string())),
            },
            DialogItem::Divider,
            DialogItem::ButtonRow(vec![
                DialogButton::new("tab:menu", "MENU").with_active(true),
                DialogButton::new("tab:sp", "SP"),
                DialogButton::new("tab:yt", "YT"),
                DialogButton::new("tab:skins", "SKINS"),
                DialogButton::new("tab:opts", "OPTS"),
            ]),
            DialogItem::Label {
                text: "READY TO PLAY".to_string(),
                muted: true,
                accent: false,
            },
        ]);

        let layout = DialogLayout::compute(&spec);
        assert_eq!(layout.width(), 260);
        assert!(layout.height() >= 60);

        // Close button hit at top-right (w - 12, 2)
        assert_eq!(layout.hit_test(252, 5), Some(DialogHit::Close));
        // Titlebar drag hit
        assert_eq!(layout.hit_test(40, 6), Some(DialogHit::DragTitlebar));
        // Header right button [SYNC] hit
        assert_eq!(layout.hit_test(245, 22), Some(DialogHit::Action("sync".to_string())));

        // Render Classic .wsz frame
        let mut classic_surf = BgraSurface::new(1, 1);
        layout.render_dialog(&skin, true, &wsz_colors, Some("sync"), &mut classic_surf);
        assert_eq!(classic_surf.width, layout.width());
        assert_eq!(classic_surf.height, layout.height());
        assert!(classic_surf.pixels.iter().any(|&px| px == wsz_colors.selected_bg));

        // Render Modernized graphite frame
        let mut modern_surf = BgraSurface::new(1, 1);
        layout.render_dialog(&skin, false, &modern_colors, Some("tab:yt"), &mut modern_surf);
        assert!(modern_surf.pixels.iter().any(|&px| px == modern_colors.chassis));
        assert!(modern_surf.pixels.iter().any(|&px| px == modern_colors.accent));
        assert!(modern_surf.pixels.iter().any(|&px| px == modern_colors.button_hover));
    }

    #[test]
    fn dialog_menu_row_inline_actions_right_click_and_text_input_focus() {
        let skin = WszSkin::default_clean_room();
        let colors = UiColors::modern();

        let spec = DialogSpec::new("SEARCH", 275, 140, false).with_items(vec![
            DialogItem::TextInput {
                id: "api_key".to_string(),
                placeholder: "PASTE KEY...".to_string(),
                value: "secret-token".to_string(),
                focused: true,
                masked: true,
                submit_id: "save_key".to_string(),
                submit_label: "SAVE".to_string(),
            },
            sample_menu_row("track:1", "Daft Punk - Veridis Quo", true),
        ]);

        let layout = DialogLayout::compute(&spec);
        assert_eq!(layout.focused_input(), Some(("api_key", "save_key")));

        // Click inside TextInput well -> FocusInput("api_key")
        assert_eq!(
            layout.hit_test(40, 24),
            Some(DialogHit::FocusInput("api_key".to_string()))
        );
        // Click [SAVE] submit button -> Action("save_key")
        assert_eq!(
            layout.hit_test(258, 24),
            Some(DialogHit::Action("save_key".to_string()))
        );

        // MenuRow at y ~ 36..49: left side -> Action("track:1"), right-click -> RightClickRow("track:1")
        assert_eq!(
            layout.hit_test(30, 40),
            Some(DialogHit::Action("track:1".to_string()))
        );
        assert_eq!(
            layout.hit_test_right_click(30, 40),
            Some(DialogHit::RightClickRow("track:1".to_string()))
        );
        // Rightmost inline pill [<3] -> Action("track:1:like")
        assert_eq!(
            layout.hit_test(260, 40),
            Some(DialogHit::Action("track:1:like".to_string()))
        );

        let mut surf = BgraSurface::new(275, 140);
        layout.render_dialog(&skin, false, &colors, Some("track:1:like"), &mut surf);
        assert!(surf.pixels.iter().any(|&px| px == colors.well_bg));
        assert!(surf.pixels.iter().any(|&px| px == colors.accent));
    }

    #[test]
    fn dialog_scroll_region_clamps_offset_renders_slim_scrollbar_without_overlap() {
        let skin = WszSkin::default_clean_room();
        let colors = UiColors::modern();

        let rows: Vec<DialogItem> = (0..12)
            .map(|i| sample_menu_row(&format!("row:{i}"), &format!("Track #{i}"), i == 4))
            .collect();

        let spec = DialogSpec::new("PLAYLIST", 275, 120, false).with_items(vec![
            DialogItem::ScrollRegion {
                id: "tracks".to_string(),
                height: 76,
                scroll_offset: 3,
                rows,
            },
        ]);

        let layout = DialogLayout::compute(&spec);
        assert_eq!(layout.scroll_region_at(50, 40), Some("tracks"));

        // First visible row at scroll_offset=3 must be row:3
        assert_eq!(
            layout.hit_test(40, 24),
            Some(DialogHit::Action("row:3".to_string()))
        );

        // Clicking on the slim 5px scrollbar track near the bottom must emit DialogHit::Scroll(3)
        let sb_x = 275 - BODY_PAD_X - SCROLLBAR_W;
        assert_eq!(layout.hit_test(sb_x, 86), Some(DialogHit::Scroll(3)));

        // Verify zero overlap between row rects and scrollbar track rect
        let sr = &layout.scroll_regions[0];
        let track = sr.scrollbar_rect.expect("scrollbar must appear on overflow");
        for entry in &layout.hits {
            assert_eq!(
                entry.rect.intersection_area(track),
                0,
                "row/action hit rect {:?} overlapped scrollbar {:?}",
                entry.rect,
                track
            );
        }

        let mut surf = BgraSurface::new(275, 120);
        layout.render_dialog(&skin, true, &colors, None, &mut surf);
        assert!(surf.pixels.iter().any(|&px| px == colors.accent));
    }

    #[test]
    fn borderless_context_menu_omits_titlebar_draws_wsz_bevel_and_hits_rows_at_top() {
        let skin = WszSkin::default_clean_room();
        let palette = skin.sample_ui_palette();
        let colors = UiColors::from_wsz(&palette);

        let spec = DialogSpec::context_menu(164).with_items(vec![
            sample_menu_row("play_now", "Play Now", false),
            DialogItem::Divider,
            sample_menu_row("skins_sub", "Skins", false),
        ]);
        let layout = DialogLayout::compute(&spec);
        assert!(layout.close_rect().is_empty());
        assert!(layout.titlebar_rect().is_empty());
        assert_eq!(
            layout.hit_test(20, 6),
            Some(DialogHit::Action("play_now".to_string()))
        );

        let mut surf = BgraSurface::new(164, layout.height());
        layout.render_dialog(&skin, true, &colors, Some("play_now"), &mut surf);
        assert_eq!(surf.get_pixel(0, 0), colors.bevel_light);
        assert!(surf.pixels.iter().any(|&px| px == colors.selected_bg));
    }
}
