//! Pixel-exact Winamp Classic modular and composite renderer and hit-tester.

use crate::bmp::RgbaImage;
use crate::font::{
    draw_playlist_text, draw_playlist_text_ellipsized, measure_playlist_text,
};
use crate::WszSkin;

pub const WINAMP_WIDTH: u32 = 275;
pub const MAIN_HEIGHT: u32 = 116;
pub const SHADE_HEIGHT: u32 = 14;
pub const EQ_HEIGHT: u32 = 116;
pub const PL_HEIGHT: u32 = 145; // 20 top + 3*29 mid + 38 bottom
pub const PL_MIN_WIDTH: u32 = 275;
pub const PL_MAX_WIDTH: u32 = 800;
pub const PL_TILE_W: u32 = 25;
pub const PL_TILE_H: u32 = 29;
pub const PL_MIN_HEIGHT: u32 = 116;
pub const PL_MAX_HEIGHT: u32 = 464;
pub const LYRICS_MIN_WIDTH: u32 = 275;
pub const LYRICS_MAX_WIDTH: u32 = 800;
pub const LYRICS_MIN_HEIGHT: u32 = 116;
pub const LYRICS_MAX_HEIGHT: u32 = 580;
pub const LYRICS_DEFAULT_HEIGHT: u32 = 203; // 20 top + 6*29 + 9 -> clean roomy synced lyrics
pub const OPTIONS_MIN_WIDTH: u32 = 275;
pub const OPTIONS_EXPANDED_WIDTH: u32 = 400;
pub const OPTIONS_MAX_WIDTH: u32 = 600;
pub const OPTIONS_MIN_HEIGHT: u32 = 174; // 116 + 2*29
pub const OPTIONS_DEFAULT_HEIGHT: u32 = 319; // 116 + 7*29
pub const OPTIONS_MAX_HEIGHT: u32 = 580; // 116 + 16*29
pub const MARQUEE_X: u32 = 111;
pub const MARQUEE_Y: u32 = 27;
pub const MARQUEE_WIDTH: u32 = 154;
pub const MARQUEE_HEIGHT: u32 = 6;
pub const VIS_X: u32 = 24;
pub const VIS_Y: u32 = 43;
pub const VIS_WIDTH: u32 = 76;
pub const VIS_HEIGHT: u32 = 16;

/// Maps Main window logical `x` to Winamp Volume slider value (`0.0..=1.0`).
///
/// The track spans `107..175` (`68 px`) with a `14 px` thumb rendered at
/// `107 + vol * 54`, so the thumb center travels `114.0..=168.0` (`54 px`).
/// Mapping by thumb center ensures dragging the thumb flush to the right wall
/// (`x = 168`) or clicking the right end of the bar reliably reaches `100%`.
pub fn volume_slider_from_x(x: f32) -> f32 {
    ((x - 114.0) / 54.0).clamp(0.0, 1.0)
}

/// Maps Main window logical `x` to Winamp Balance slider value (`-1.0..=1.0`).
///
/// The track spans `177..215` (`38 px`) with a `14 px` thumb rendered at
/// `177 + ((bal + 1) * 0.5) * 24`, so the thumb center travels `184.0..=208.0`
/// (`24 px`), with a Winamp-style center detent snapping near-center clicks to `0.0`.
pub fn balance_slider_from_x(x: f32) -> f32 {
    let raw = (((x - 184.0) / 24.0).clamp(0.0, 1.0) * 2.0) - 1.0;
    if raw.abs() < 0.08 {
        0.0
    } else {
        raw
    }
}

/// Maps Main window logical `x` to Winamp Position seekbar fraction (`0.0..=1.0`).
///
/// The track spans `16..264` (`248 px`) with a `29 px` thumb rendered at
/// `16 + frac * 219`, so the thumb center travels `30.5..=249.5` (`219 px`).
pub fn seek_slider_from_x(x: f32) -> f32 {
    ((x - 30.5) / 219.0).clamp(0.0, 1.0)
}

/// Maps EQ window local `y` to Winamp EQ Preamp / Band gain in dB (`-12.0..=12.0`).
///
/// Each vertical slider spans `38..101` (`63 px`) with an `11 px` thumb rendered at
/// `38 + (1 - norm) * 51`, so the thumb center travels `43.5..=94.5` (`51 px`),
/// with a classic `0.0 dB` center detent.
pub fn eq_slider_db_from_y(y: f32) -> f32 {
    let raw = (1.0 - ((y - 43.5) / 51.0).clamp(0.0, 1.0)) * 24.0 - 12.0;
    if raw.abs() < 0.6 {
        0.0
    } else {
        raw
    }
}

/// Snaps a Playlist / Lyrics logical width to authentic Winamp 25px tile increments (`275..=800`).
pub fn snap_pl_width(w: u32) -> u32 {
    let clamped = w.clamp(PL_MIN_WIDTH, PL_MAX_WIDTH);
    let extra = clamped - PL_MIN_WIDTH;
    let tiles = (extra + PL_TILE_W / 2) / PL_TILE_W;
    (PL_MIN_WIDTH + tiles * PL_TILE_W).min(PL_MAX_WIDTH)
}

/// Snaps a Playlist logical height to authentic Winamp 29px tile increments (`116..=464`).
pub fn snap_pl_height(h: u32) -> u32 {
    let clamped = h.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT);
    let extra = clamped - PL_MIN_HEIGHT;
    let tiles = (extra + PL_TILE_H / 2) / PL_TILE_H;
    (PL_MIN_HEIGHT + tiles * PL_TILE_H).min(PL_MAX_HEIGHT)
}

/// Snaps the Options window logical width to authentic Winamp 25px tile increments (`275..=600`).
pub fn snap_options_width(w: u32) -> u32 {
    let clamped = w.clamp(OPTIONS_MIN_WIDTH, OPTIONS_MAX_WIDTH);
    let extra = clamped - OPTIONS_MIN_WIDTH;
    let tiles = (extra + PL_TILE_W / 2) / PL_TILE_W;
    (OPTIONS_MIN_WIDTH + tiles * PL_TILE_W).min(OPTIONS_MAX_WIDTH)
}

/// Snaps the Options window logical height to authentic Winamp 29px tile increments (`174..=580`).
pub fn snap_options_height(h: u32) -> u32 {
    let clamped = h.clamp(OPTIONS_MIN_HEIGHT, OPTIONS_MAX_HEIGHT);
    let extra = clamped - OPTIONS_MIN_HEIGHT;
    let tiles = (extra + PL_TILE_H / 2) / PL_TILE_H;
    (OPTIONS_MIN_HEIGHT + tiles * PL_TILE_H).min(OPTIONS_MAX_HEIGHT)
}

/// Identifies one of the five independent Winamp Classic native OS windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WinampWindowKind {
    Main,
    Eq,
    Playlist,
    Lyrics,
    Options,
}

/// Packs an RGBA `[r, g, b, a]` pixel into a little-endian Windows DIB `0xAARRGGBB` BGRA `u32`.
#[inline]
pub fn rgba_to_bgra_u32(rgba: [u8; 4]) -> u32 {
    ((rgba[3] as u32) << 24)
        | ((rgba[0] as u32) << 16)
        | ((rgba[1] as u32) << 8)
        | (rgba[2] as u32)
}

const LED_AMBER: [u8; 4] = [242, 183, 73, 255];
const LED_AMBER_HI: [u8; 4] = [255, 232, 152, 255];
const LED_AMBER_GLOW: [u8; 4] = [184, 120, 32, 255];
const GLYPH_SHADOW: [u8; 4] = [18, 16, 14, 255];

/// Returns the number of visible 10px playlist rows for a given Playlist window height.
pub fn playlist_visible_rows(pl_height: u32) -> usize {
    ((pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT).saturating_sub(58)) / 10).max(4) as usize
}

/// Returns the number of visible 10px playlist rows for a given Playlist window height
/// and navigation/search strip mode.
pub fn playlist_visible_rows_for(pl_height: u32, nav_enabled: bool) -> usize {
    playlist_visible_rows_for_state(pl_height, nav_enabled, false)
}

/// Returns the number of visible 10px playlist rows accounting for both the top/bottom
/// nav/search strips and the optional 12px Radio steering chip bar.
pub fn playlist_visible_rows_for_state(
    pl_height: u32,
    nav_enabled: bool,
    has_radio_chips: bool,
) -> usize {
    if !nav_enabled {
        return playlist_visible_rows(pl_height);
    }
    let chrome = if has_radio_chips { 95 } else { 83 };
    ((pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT).saturating_sub(chrome)) / 10).max(2) as usize
}

/// Returns `true` when the skin-native Radio steering chip bar is visible below the tab strip.
pub fn pl_radio_chips_visible(st: &ClassicRenderState) -> bool {
    st.pl_nav_enabled
        && st.pl_breadcrumb.is_none()
        && st.pl_active_tab == ClassicPlTab::Radio
        && !st.pl_radio_chips.is_empty()
}

/// One Spotify Song Radio steering pill (e.g. "Make it non-personalized", "More discovery tracks").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassicRadioChip {
    pub label: String,
    pub selected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClassicPlTab {
    #[default]
    Queue,
    Search,
    Playlists,
    Liked,
    Recent,
    Radio,
    Dj,
    Devices,
}

/// Computes the balanced, abbreviation-free Playlist navigation tab layout
/// `(tab, label, x0, x1)` spanning `12..(pl_width - 20)`:
/// - Default 6 tabs: `QUEUE | LIKED | LISTS | RECENT | DJ | SEARCH` (`PLAYLISTS` at `>= 350px`)
/// - With active Song Radio (7 tabs): `QUEUE | LIKED | LISTS | RECENT | RADIO | DJ | SEARCH`
///
/// Each tab receives its measured label width plus identical horizontal padding so every
/// label sits centered with uniform breathing room and zero cramped abbreviations.
pub fn pl_tab_layout_for(
    pl_width: u32,
    has_radio: bool,
) -> Vec<(ClassicPlTab, &'static str, i32, i32)> {
    let pl_w = snap_pl_width(pl_width) as i32;
    let x_start = 12i32;
    let x_end = pl_w - 20;
    let inner_w = (x_end - x_start).max(140);

    let wide = pl_w >= 350;
    let mut tabs: Vec<(ClassicPlTab, &'static str)> = vec![
        (ClassicPlTab::Queue, "QUEUE"),
        (ClassicPlTab::Liked, "LIKED"),
        (ClassicPlTab::Playlists, if wide { "PLAYLISTS" } else { "LISTS" }),
        (ClassicPlTab::Recent, "RECENT"),
    ];
    if has_radio {
        tabs.push((ClassicPlTab::Radio, "RADIO"));
    }
    tabs.push((ClassicPlTab::Dj, "DJ"));
    tabs.push((ClassicPlTab::Search, "SEARCH"));

    let text_widths: Vec<i32> = tabs
        .iter()
        .map(|&(_, label)| measure_playlist_text(label).max(10))
        .collect();
    let total_text: i32 = text_widths.iter().sum();
    let count = tabs.len() as i32;
    let pad_each = ((inner_w - total_text).max(0)) / count;
    let weights: Vec<i32> = text_widths.iter().map(|&tw| tw + pad_each.max(4)).collect();
    let weight_sum: i32 = weights.iter().sum::<i32>().max(1);

    let len = tabs.len();
    let mut out = Vec::with_capacity(len);
    let mut cur_x = x_start;
    let mut acc_w = 0i32;
    for (i, ((tab, label), wt)) in tabs.into_iter().zip(weights).enumerate() {
        acc_w += wt;
        let next_x = if i + 1 == len {
            x_end
        } else {
            x_start + (inner_w * acc_w) / weight_sum
        };
        out.push((tab, label, cur_x, next_x));
        cur_x = next_x;
    }
    out
}

/// Computes the compact uppercase display text for a Radio steering pill at the current width.
fn compact_radio_chip_label(raw: &str, pl_width: u32) -> String {
    let upper = to_playlist_upper(raw.trim());
    if pl_width >= 400 {
        return upper;
    }
    for prefix in [
        "MAKE IT MORE ",
        "MAKE IT ",
        "LEAN INTO ",
        "GIVE ME MORE ",
        "GIVE ME ",
        "MORE ",
    ] {
        if let Some(rest) = upper.strip_prefix(prefix) {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                if prefix == "MORE " && trimmed.ends_with(" TRACKS") {
                    return format!("+{}", trimmed.trim_end_matches(" TRACKS"));
                }
                if prefix == "MORE " || prefix == "MAKE IT MORE " || prefix == "GIVE ME MORE " {
                    return format!("+{trimmed}");
                }
                return trimmed.to_string();
            }
        }
    }
    upper
}

/// Computes the horizontal layout of visible Radio steering pills `(hit, text, selected, x0, x1)`
/// inside `x=12..(pl_width - 20)`, `py=31..43`. Adds compact `[<]` / `[>]` scroll arrows at the
/// right edge whenever the chips overflow the available Playlist width.
pub fn pl_radio_chip_layout(
    pl_width: u32,
    chips: &[ClassicRadioChip],
    scroll: usize,
) -> Vec<(ClassicHit, String, bool, i32, i32)> {
    if chips.is_empty() {
        return Vec::new();
    }
    let pl_w = snap_pl_width(pl_width) as i32;
    let x_start = 12i32;
    let x_end = pl_w - 20;
    let start_idx = scroll.min(chips.len().saturating_sub(1));

    let mut all_w = 0i32;
    for (i, chip) in chips.iter().enumerate() {
        let lbl = compact_radio_chip_label(&chip.label, pl_width);
        let cw = (measure_playlist_text(&lbl) + 8).min(126).max(26);
        all_w += cw + if i > 0 { 2 } else { 0 };
    }
    let need_arrows = start_idx > 0 || all_w > (x_end - x_start);
    let pills_max_x = if need_arrows { x_end - 22 } else { x_end };

    let mut out = Vec::new();
    let mut cx = x_start;
    for (idx, chip) in chips.iter().enumerate().skip(start_idx) {
        let lbl = compact_radio_chip_label(&chip.label, pl_width);
        let max_pill_w = (pills_max_x - cx).min(126);
        let want_w = (measure_playlist_text(&lbl) + 8).max(26);
        let w = if out.is_empty() {
            want_w.min((pills_max_x - cx).max(24))
        } else if want_w <= max_pill_w {
            want_w
        } else {
            break;
        };
        if cx + w > pills_max_x && !out.is_empty() {
            break;
        }
        out.push((ClassicHit::PlRadioChip(idx), lbl, chip.selected, cx, cx + w));
        cx += w + 2;
    }

    if need_arrows {
        let prev_x0 = x_end - 20;
        let next_x0 = x_end - 10;
        out.push((
            ClassicHit::PlRadioChipScroll(-1),
            "<".to_string(),
            start_idx > 0,
            prev_x0,
            prev_x0 + 9,
        ));
        let shown_pills = out
            .iter()
            .filter(|(h, ..)| matches!(h, ClassicHit::PlRadioChip(_)))
            .count();
        let has_more = start_idx + shown_pills < chips.len();
        out.push((
            ClassicHit::PlRadioChipScroll(1),
            ">".to_string(),
            has_more,
            next_x0,
            x_end,
        ));
    }
    out
}

/// Computes the default 5-tab Playlist navigation layout (without Radio).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PlSearchBarLayout {
    field_x0: i32,
    field_x1: i32,
    action_chip: Option<(i32, i32, &'static str)>,
    lyr_x0: i32,
    lyr_x1: i32,
    dev_x0: i32,
    dev_x1: i32,
}

fn pl_search_bar_layout(
    inner_x0: i32,
    inner_x1: i32,
    is_global_search: bool,
    has_search_text: bool,
) -> PlSearchBarLayout {
    let dev_x1 = inner_x1;
    let dev_x0 = (dev_x1 - 24).max(inner_x0 + 60);
    let lyr_x1 = dev_x0 - 1;
    let lyr_x0 = (lyr_x1 - 24).max(inner_x0 + 36);
    let action_chip = if is_global_search {
        Some((lyr_x0 - 20, lyr_x0 - 1, "GO"))
    } else if has_search_text {
        Some((lyr_x0 - 14, lyr_x0 - 1, "X"))
    } else {
        None
    };
    let field_x1 = action_chip.map(|(x0, ..)| x0 - 1).unwrap_or(lyr_x0 - 1);
    PlSearchBarLayout {
        field_x0: inner_x0,
        field_x1,
        action_chip,
        lyr_x0,
        lyr_x1,
        dev_x0,
        dev_x1,
    }
}

pub fn pl_tab_layout(pl_width: u32) -> Vec<(ClassicPlTab, &'static str, i32, i32)> {
    pl_tab_layout_for(pl_width, false)
}

fn hit_test_pl_tab(xi: i32, pl_width: u32, has_radio: bool) -> (ClassicPlTab, i32, i32) {
    let layout = pl_tab_layout_for(pl_width, has_radio);
    for &(tab, _, x0, x1) in &layout {
        if xi >= x0 && xi < x1 {
            return (tab, x0, x1);
        }
    }
    let last = layout[layout.len() - 1];
    (last.0, last.2, last.3)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClassicShuffleMode {
    #[default]
    Off,
    On,
    Smart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClassicRepeatMode {
    #[default]
    Off,
    All,
    One,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassicPlayState {
    Stopped,
    Playing,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassicVisMode {
    Spectrum,
    Oscilloscope,
    Off,
}

#[derive(Debug, Clone)]
pub struct ClassicTrackRow {
    pub label: String,
    pub duration_text: String,
    pub is_current: bool,
}

#[derive(Debug, Clone)]
pub struct ClassicRenderState {
    pub play_state: ClassicPlayState,
    pub elapsed_secs: u32,
    pub duration_secs: u32,
    pub time_remaining: bool,
    pub window_active: bool,
    pub always_on_top: bool,
    pub pressed: Option<ClassicHit>,
    pub track_marquee: String,
    pub marquee_offset: usize,
    pub bitrate_kbps: u32,
    pub sample_rate_khz: u32,
    pub stereo: bool,
    pub volume: f32,  // 0.0..=1.0
    pub balance: f32, // -1.0..=1.0
    pub shuffle: ClassicShuffleMode,
    pub repeat: ClassicRepeatMode,
    pub show_eq: bool,
    pub show_pl: bool,
    pub pl_width: u32,
    pub pl_height: u32,
    pub shade_mode: bool,
    pub eq_shaded: bool,
    pub pl_shaded: bool,
    pub show_lyrics: bool,
    pub lyrics_shaded: bool,
    pub lyrics_width: u32,
    pub lyrics_height: u32,
    pub lyrics_title: String,
    pub lyrics_lines: Vec<String>,
    pub lyrics_active_line: Option<usize>,
    pub lyrics_scroll: usize,
    pub lyrics_status: Option<String>,
    pub show_options: bool,
    pub options_shaded: bool,
    pub options_width: u32,
    pub options_height: u32,
    pub eq_enabled: bool,
    pub eq_auto: bool,
    pub eq_preamp_db: f32,      // -12.0..=12.0
    pub eq_bands_db: [f32; 10], // -12.0..=12.0
    pub vis_mode: ClassicVisMode,
    pub spectrum_bars: [f32; 19],
    pub spectrum_peaks: [f32; 19],
    pub oscilloscope: [f32; 76],
    pub playlist_rows: Vec<ClassicTrackRow>,
    /// Total number of logical rows in the active playlist/tab (enables O(1) virtualized
    /// viewport rendering for 100k-1M+ tracks). When `0`, defaults to `playlist_rows.len()`.
    pub playlist_total_rows: usize,
    /// Starting logical index corresponding to `playlist_rows[0]`.
    pub playlist_window_start: usize,
    /// Optional precomputed total playlist duration in seconds (avoids O(N) scan on repaint).
    pub playlist_total_secs: Option<u32>,
    pub playlist_scroll: usize,
    pub playlist_selected: Option<usize>,
    pub pl_nav_enabled: bool,
    pub pl_has_radio: bool,
    pub pl_active_tab: ClassicPlTab,
    pub pl_breadcrumb: Option<String>,
    pub pl_radio_chips: Vec<ClassicRadioChip>,
    pub pl_radio_chip_scroll: usize,
    pub pl_search_text: String,
    pub pl_search_focused: bool,
    pub pl_status_flash: Option<String>,
    pub now_playing_liked: bool,
    pub pl_jam_active: bool,
    pub pl_external_device_active: bool,
}

impl Default for ClassicRenderState {
    fn default() -> Self {
        Self {
            play_state: ClassicPlayState::Stopped,
            elapsed_secs: 0,
            duration_secs: 0,
            time_remaining: false,
            window_active: true,
            always_on_top: false,
            pressed: None,
            track_marquee: "ASTORIA - DROP AUDIO OR LOAD .WSZ SKIN".to_string(),
            marquee_offset: 0,
            bitrate_kbps: 320,
            sample_rate_khz: 44,
            stereo: true,
            volume: 0.80,
            balance: 0.0,
            shuffle: ClassicShuffleMode::Off,
            repeat: ClassicRepeatMode::Off,
            show_eq: true,
            show_pl: true,
            pl_width: PL_MIN_WIDTH,
            pl_height: PL_HEIGHT,
            shade_mode: false,
            eq_shaded: false,
            pl_shaded: false,
            show_lyrics: false,
            lyrics_shaded: false,
            lyrics_width: LYRICS_MIN_WIDTH,
            lyrics_height: LYRICS_DEFAULT_HEIGHT,
            lyrics_title: String::new(),
            lyrics_lines: Vec::new(),
            lyrics_active_line: None,
            lyrics_scroll: 0,
            lyrics_status: None,
            show_options: false,
            options_shaded: false,
            options_width: OPTIONS_MIN_WIDTH,
            options_height: OPTIONS_DEFAULT_HEIGHT,
            eq_enabled: true,
            eq_auto: false,
            eq_preamp_db: 0.0,
            eq_bands_db: [0.0; 10],
            vis_mode: ClassicVisMode::Spectrum,
            spectrum_bars: [0.0; 19],
            spectrum_peaks: [0.0; 19],
            oscilloscope: [0.0; 76],
            playlist_rows: Vec::new(),
            playlist_total_rows: 0,
            playlist_window_start: 0,
            playlist_total_secs: None,
            playlist_scroll: 0,
            playlist_selected: None,
            pl_nav_enabled: true,
            pl_has_radio: false,
            pl_active_tab: ClassicPlTab::Queue,
            pl_breadcrumb: None,
            pl_radio_chips: Vec::new(),
            pl_radio_chip_scroll: 0,
            pl_search_text: String::new(),
            pl_search_focused: false,
            pl_status_flash: None,
            now_playing_liked: false,
            pl_jam_active: false,
            pl_external_device_active: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ClassicHit {
    Prev,
    Play,
    Pause,
    Stop,
    Next,
    Eject,
    Shuffle,
    Repeat,
    ToggleEq,
    ToggleEqShade,
    TogglePl,
    TogglePlShade,
    ToggleLyrics,
    ToggleLyricsShade,
    CloseLyrics,
    ToggleOptionsExpand,
    ToggleOptionsShade,
    CloseOptions,
    ToggleVis,
    ToggleTimeMode,
    SetMono(bool),
    ClutterOptions,
    ClutterAlwaysOnTop,
    ClutterInfo,
    ClutterDoubleSize,
    MainMenu,
    DragWindow,
    MinimizeWindow,
    ToggleShade,
    CloseWindow,
    Seek(f32),
    Volume(f32),
    Balance(f32),
    EqToggleOn,
    EqToggleAuto,
    EqPresets,
    EqPreamp(f32),
    EqBand(usize, f32),
    PlaylistRow(usize),
    PlaylistScroll(i32),
    PlTab(ClassicPlTab),
    PlRadioChip(usize),
    PlRadioChipScroll(i32),
    PlBreadcrumbBack,
    PlBreadcrumbPlayAll,
    PlSearchBox,
    PlSearchSubmit,
    PlQuickLyrics,
    PlQuickConnect,
    PlAdd,
    PlRem,
    PlSel,
    PlMisc,
    PlListOpts,
    ResizePlHeight,
    ResizePlCorner,
    ResizeLyricsCorner,
    ResizeOptionsCorner,
    LyricsScroll(i32),
    LyricsLine(usize),
    ResizeGrip,
}

/// Maps a Unicode character to its authentic 3-row Winamp 2.91 `TEXT.BMP` `(x, y)` cell.
///
/// Row 0 (y=0):  `A..Z` (0..25), `"` (26), `@` (27), space (28..30)
/// Row 1 (y=6):  `0..9` (0..9), ellipsis (10), blank (11), `:` (12), `(` (13), `)` (14),
///               `-` (15), `'` (16), `!` (17), `_` (18), `+` (19), `\` (20), `/` (21),
///               `[` (22), `]` (23), `^` (24), `&` (25), `%` (26), `.` / `,` (27),
///               `=` (28), `$` (29), `#` (30)
/// Row 2 (y=12): `A-ring/A-circumflex` (0), `O-umlaut` (1), `A-umlaut` (2), `?` (3), `*` (4), space (5+)
fn glyph_coords(ch: char, font_height: u32) -> (u32, u32) {
    // Space cell at col 29 (x=145) is guaranteed blank across real Winamp 2.x TEXT.BMP
    // sheets (col 28 often contains '>' or '@' overhang) and fits 154px-wide sheets.
    const SPACE: (u32, u32) = (29 * 5, 0);

    let (col, row, fallback_col) = match ch {
        'A'..='Z' => ((ch as u32) - ('A' as u32), 0, None),
        'a'..='z' => ((ch as u32) - ('a' as u32), 0, None),
        '"' | '\u{201C}' | '\u{201D}' => (26, 0, None),
        '@' => (27, 0, None),
        ' ' => return SPACE,
        '0'..='9' => ((ch as u32) - ('0' as u32), 1, None),
        '\u{2026}' => (10, 1, None),
        ':' | ';' => (12, 1, None),
        '(' | '{' => (13, 1, None),
        ')' | '}' => (14, 1, None),
        '-' | '~' | '\u{2013}' | '\u{2014}' => (15, 1, None),
        '\'' | '`' | '\u{2018}' | '\u{2019}' => (16, 1, None),
        '!' => (17, 1, None),
        '_' => (18, 1, None),
        '+' => (19, 1, None),
        '\\' => (20, 1, None),
        '/' | '|' => (21, 1, None),
        '[' => (22, 1, None),
        ']' => (23, 1, None),
        '^' => (24, 1, None),
        '&' => (25, 1, None),
        '%' => (26, 1, None),
        '.' | ',' => (27, 1, None),
        '=' => (28, 1, None),
        '$' => (29, 1, None),
        '#' => (30, 1, None),
        // Row-2 native Winamp glyphs (with clean ASCII row-0 fallback on 2-row sheets)
        '\u{00C0}'..='\u{00C3}' | '\u{00C5}' | '\u{00E0}'..='\u{00E3}' | '\u{00E5}' => {
            (0, 2, Some(0))
        }
        '\u{00D2}'..='\u{00D6}' | '\u{00D8}' | '\u{00F2}'..='\u{00F6}' | '\u{00F8}' => {
            (1, 2, Some(14))
        }
        '\u{00C4}' | '\u{00C6}' | '\u{00E4}' | '\u{00E6}' => (2, 2, Some(0)),
        '?' => (3, 2, None),
        '*' | '\u{2022}' => (4, 2, None),
        // Accented Latin transliteration to ASCII row-0 glyphs so titles never show blank gaps
        '\u{00C8}'..='\u{00CB}' | '\u{00E8}'..='\u{00EB}' => (4, 0, None), // E
        '\u{00CC}'..='\u{00CF}' | '\u{00EC}'..='\u{00EF}' | '\u{0130}' | '\u{0131}' => {
            (8, 0, None) // I
        }
        '\u{00D9}'..='\u{00DC}' | '\u{00F9}'..='\u{00FC}' => (20, 0, None), // U
        '\u{00D1}' | '\u{00F1}' | '\u{0143}' | '\u{0144}' => (13, 0, None), // N
        '\u{00C7}' | '\u{00E7}' | '\u{0106}' | '\u{0107}' | '\u{010C}' | '\u{010D}' => {
            (2, 0, None) // C
        }
        '\u{00DD}' | '\u{00FD}' | '\u{00FF}' | '\u{0178}' => (24, 0, None), // Y
        '\u{00D0}' | '\u{00F0}' => (3, 0, None),                            // D
        '\u{00DF}' | '\u{015A}' | '\u{015B}' | '\u{015E}' | '\u{015F}' | '\u{0160}'
        | '\u{0161}' => (18, 0, None), // S
        '\u{017D}' | '\u{017E}' => (25, 0, None),                           // Z
        '\u{0141}' | '\u{0142}' => (11, 0, None),                           // L
        '\u{011E}' | '\u{011F}' => (6, 0, None),                            // G
        '\u{0152}' | '\u{0153}' => (14, 0, None),                           // O
        _ => return SPACE,
    };

    let y = row * 6;
    if y + 6 > font_height {
        if let Some(fb_col) = fallback_col {
            (fb_col * 5, 0)
        } else {
            SPACE
        }
    } else {
        (col * 5, y)
    }
}

pub(crate) fn draw_skin_text(
    dst: &mut RgbaImage,
    font: &RgbaImage,
    text: &str,
    x0: i32,
    y0: i32,
    max_chars: usize,
) {
    let mut x = x0;
    for ch in text.chars().take(max_chars) {
        let (gx, gy) = glyph_coords(ch, font.height);
        dst.blit_sub(font, gx, gy, 5, 6, x, y0);
        x += 5;
    }
}

/// Renders the 154x6 Winamp title marquee with pixel-smooth horizontal scrolling
/// and zero heap allocations.
fn draw_skin_marquee(
    dst: &mut RgbaImage,
    font: &RgbaImage,
    text: &str,
    pixel_offset: usize,
    x0: i32,
    y0: i32,
    slot_w: u32,
) {
    const SEP: &str = "  ***  ";
    let slot_w_i = slot_w as i32;
    let (sp_x, sp_y) = glyph_coords(' ', font.height);

    // Clear the slot with the skin's own TEXT.BMP space background first.
    let mut cx = 0i32;
    while cx < slot_w_i {
        let w = (slot_w_i - cx).min(5) as u32;
        dst.blit_sub(font, sp_x, sp_y, w, 6, x0 + cx, y0);
        cx += 5;
    }

    let char_count = text.chars().count();
    if char_count == 0 {
        return;
    }

    if char_count * 5 <= slot_w as usize {
        let mut dx = x0;
        for ch in text.chars() {
            let rem = (x0 + slot_w_i - dx).min(5);
            if rem <= 0 {
                break;
            }
            let (gx, gy) = glyph_coords(ch, font.height);
            dst.blit_sub(font, gx, gy, rem as u32, 6, dx, y0);
            dx += 5;
        }
        return;
    }

    let total_chars = char_count + SEP.len();
    let total_px = total_chars * 5;
    let px_off = pixel_offset % total_px;
    let start_char = px_off / 5;
    let sub_x = (px_off % 5) as u32;

    let mut iter = text.chars().chain(SEP.chars()).cycle().skip(start_char);
    let mut drawn = 0u32;

    // First glyph may be clipped on the left by `sub_x`.
    if let Some(first_ch) = iter.next() {
        let (gx, gy) = glyph_coords(first_ch, font.height);
        let first_w = (5 - sub_x).min(slot_w);
        dst.blit_sub(font, gx + sub_x, gy, first_w, 6, x0, y0);
        drawn += first_w;
    }

    while drawn < slot_w {
        let Some(ch) = iter.next() else {
            break;
        };
        let rem = (slot_w - drawn).min(5);
        let (gx, gy) = glyph_coords(ch, font.height);
        dst.blit_sub(font, gx, gy, rem, 6, x0 + drawn as i32, y0);
        drawn += rem;
    }
}

#[inline(always)]
fn put_bgra(dst_bgra: &mut [u32], dst_stride_px: usize, x: usize, y: usize, px: u32) {
    if x < dst_stride_px {
        if let Some(idx) = y.checked_mul(dst_stride_px).and_then(|r| r.checked_add(x)) {
            if let Some(slot) = dst_bgra.get_mut(idx) {
                *slot = px;
            }
        }
    }
}

/// Blits a sub-rectangle `(sx, sy, sw, sh)` from an RGBA image into a packed BGRA `u32`
/// surface at `(dst_x, dst_y)` with row stride `dst_stride_px`, performing zero allocations.
#[allow(clippy::too_many_arguments)]
fn blit_rgba_sub_to_bgra(
    src: &RgbaImage,
    sx: u32,
    sy: u32,
    sw: u32,
    sh: u32,
    dst_bgra: &mut [u32],
    dst_stride_px: usize,
    dst_x: usize,
    dst_y: usize,
) {
    if sx >= src.width || sy >= src.height || sw == 0 || sh == 0 || dst_stride_px == 0 {
        return;
    }
    if dst_x >= dst_stride_px {
        return;
    }
    let copy_w = (sw.min(src.width - sx) as usize).min(dst_stride_px - dst_x);
    let copy_h = sh.min(src.height - sy) as usize;
    let src_stride = (src.width as usize) * 4;

    for row in 0..copy_h {
        let Some(dst_off) = (dst_y + row)
            .checked_mul(dst_stride_px)
            .and_then(|r| r.checked_add(dst_x))
        else {
            break;
        };
        if dst_off >= dst_bgra.len() {
            break;
        }
        let span = copy_w.min(dst_bgra.len() - dst_off);
        let src_off = (sy as usize + row) * src_stride + (sx as usize) * 4;
        let src_row = &src.pixels[src_off..src_off + span * 4];
        let dst_row = &mut dst_bgra[dst_off..dst_off + span];
        for (dst_px, src_px) in dst_row.iter_mut().zip(src_row.chunks_exact(4)) {
            let a = src_px[3];
            if a == 255 {
                *dst_px = rgba_to_bgra_u32([src_px[0], src_px[1], src_px[2], 255]);
            } else if a > 0 {
                let au = a as u32;
                let inv = 255 - au;
                let cur = *dst_px;
                let dr = (cur >> 16) & 0xFF;
                let dg = (cur >> 8) & 0xFF;
                let db = cur & 0xFF;
                let r = ((src_px[0] as u32 * au + dr * inv) / 255) as u8;
                let g = ((src_px[1] as u32 * au + dg * inv) / 255) as u8;
                let b = ((src_px[2] as u32 * au + db * inv) / 255) as u8;
                *dst_px = rgba_to_bgra_u32([r, g, b, 255]);
            }
        }
    }
}

fn display_clock_mm_ss(st: &ClassicRenderState) -> (u32, u32) {
    let disp_secs = if st.time_remaining {
        st.duration_secs.saturating_sub(st.elapsed_secs)
    } else {
        st.elapsed_secs
    };
    ((disp_secs / 60).min(99), disp_secs % 60)
}

fn apply_precomputed_mask(img: &mut RgbaImage, mask: Option<&[u8]>) {
    let Some(mask) = mask else {
        return;
    };
    for (px, &keep) in img.pixels.chunks_exact_mut(4).zip(mask.iter()) {
        if keep == 0 {
            px.copy_from_slice(&[0, 0, 0, 0]);
        }
    }
}

fn parse_duration_secs(text: &str) -> u32 {
    let parts: Vec<&str> = text.trim().split(':').collect();
    match parts.len() {
        2 => {
            let m = parts[0].parse::<u32>().unwrap_or(0);
            let s = parts[1].parse::<u32>().unwrap_or(0);
            m.saturating_mul(60).saturating_add(s)
        }
        3 => {
            let h = parts[0].parse::<u32>().unwrap_or(0);
            let m = parts[1].parse::<u32>().unwrap_or(0);
            let s = parts[2].parse::<u32>().unwrap_or(0);
            h.saturating_mul(3600)
                .saturating_add(m.saturating_mul(60))
                .saturating_add(s)
        }
        _ => 0,
    }
}

fn format_short_time(secs: u32) -> String {
    if secs >= 3600 {
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        let s = secs % 60;
        format!("{h}:{m:02}:{s:02}")
    } else {
        let m = secs / 60;
        let s = secs % 60;
        format!("{m:02}:{s:02}")
    }
}

fn playlist_thumb_y(
    row_count: usize,
    scroll: usize,
    pl_height: u32,
    nav_enabled: bool,
    has_radio_chips: bool,
) -> i32 {
    let clamped_h = pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT);
    let visible_rows = playlist_visible_rows_for_state(clamped_h, nav_enabled, has_radio_chips);
    let max_scroll = row_count.saturating_sub(visible_rows);
    let frac = if max_scroll == 0 {
        0.0
    } else {
        (scroll.min(max_scroll) as f32) / (max_scroll as f32)
    };
    let travel = clamped_h.saturating_sub(58).saturating_sub(18) as f32;
    20 + (frac * travel).round() as i32
}

/// Linearly blends `a` toward `b` by `num / den` while preserving alpha from `a`.
fn blend_rgba(a: [u8; 4], b: [u8; 4], num: u16, den: u16) -> [u8; 4] {
    let inv = den.saturating_sub(num);
    [
        ((a[0] as u16 * inv + b[0] as u16 * num) / den) as u8,
        ((a[1] as u16 * inv + b[1] as u16 * num) / den) as u8,
        ((a[2] as u16 * inv + b[2] as u16 * num) / den) as u8,
        a[3],
    ]
}

/// Normalizes text to crisp uppercase ASCII for playlist nav breadcrumbs and inline search input.
fn to_playlist_upper(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let mapped = match ch {
            'a'..='z' => ch.to_ascii_uppercase(),
            'A'..='Z' | '0'..='9' | ' ' | '.' | ',' | ':' | ';' | '-' | '_' | '/' | '\\'
            | '(' | ')' | '[' | ']' | '\'' | '"' | '!' | '?' | '&' | '+' | '=' | '*' | '#'
            | '%' | '@' | '$' | '~' | '|' | '<' | '>' => ch,
            '{' => '(',
            '}' => ')',
            '`' | '\u{2018}' | '\u{2019}' => '\'',
            '\u{201C}' | '\u{201D}' => '"',
            '\u{2013}' | '\u{2014}' => '-',
            '\u{00C0}'..='\u{00C6}' | '\u{00E0}'..='\u{00E6}' => 'A',
            '\u{00C7}' | '\u{00E7}' | '\u{0106}' | '\u{0107}' | '\u{010C}' | '\u{010D}' => 'C',
            '\u{00D0}' | '\u{00F0}' => 'D',
            '\u{00C8}'..='\u{00CB}' | '\u{00E8}'..='\u{00EB}' => 'E',
            '\u{011E}' | '\u{011F}' => 'G',
            '\u{00CC}'..='\u{00CF}' | '\u{00EC}'..='\u{00EF}' | '\u{0130}' | '\u{0131}' => 'I',
            '\u{0141}' | '\u{0142}' => 'L',
            '\u{00D1}' | '\u{00F1}' | '\u{0143}' | '\u{0144}' => 'N',
            '\u{00D2}'..='\u{00D6}'
            | '\u{00D8}'
            | '\u{00F2}'..='\u{00F6}'
            | '\u{00F8}'
            | '\u{0152}'
            | '\u{0153}' => 'O',
            '\u{00DF}' | '\u{015A}' | '\u{015B}' | '\u{015E}' | '\u{015F}' | '\u{0160}'
            | '\u{0161}' => 'S',
            '\u{00D9}'..='\u{00DC}' | '\u{00F9}'..='\u{00FC}' => 'U',
            '\u{00DD}' | '\u{00FD}' | '\u{00FF}' | '\u{0178}' => 'Y',
            '\u{017D}' | '\u{017E}' => 'Z',
            c if c.is_control() => continue,
            _ => ' ',
        };
        out.push(mapped);
    }
    out
}

/// Returns the longest suffix of `text` that fits within `max_width` pixels in the playlist font.
fn trailing_visible_slice(text: &str, max_width: i32) -> &str {
    if max_width <= 0 || text.is_empty() {
        return "";
    }
    let mut total_w = 0i32;
    let mut start = text.len();
    let mut buf = [0u8; 4];
    for (idx, ch) in text.char_indices().rev() {
        let cw = measure_playlist_text(ch.encode_utf8(&mut buf));
        let next_w = if start == text.len() {
            cw
        } else {
            total_w + 1 + cw
        };
        if next_w > max_width {
            break;
        }
        total_w = next_w;
        start = idx;
    }
    &text[start..]
}

#[inline]
fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let d = max - min;
    let s = if max > 1e-6 { d / max } else { 0.0 };
    let h = if d <= 1e-6 {
        0.0
    } else if (max - rf).abs() <= 1e-6 {
        ((gf - bf) / d).rem_euclid(6.0) / 6.0
    } else if (max - gf).abs() <= 1e-6 {
        ((bf - rf) / d + 2.0) / 6.0
    } else {
        ((rf - gf) / d + 4.0) / 6.0
    };
    (h, s, max)
}

#[inline]
fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (f32, f32, f32) {
    let h6 = h.rem_euclid(1.0) * 6.0;
    let i = h6.floor() as i32;
    let f = h6 - i as f32;
    let p = v * (1.0 - s);
    let q = v * (1.0 - f * s);
    let t = v * (1.0 - (1.0 - f) * s);
    match i.rem_euclid(6) {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    }
}

/// Systemically renders the 3rd LED/indicator state (`Smart Shuffle` / `Repeat: One`) on any
/// `.wsz` skin's `SHUFREP.BMP` sprite by analyzing the continuous ON-vs-OFF pixel delta:
///
/// 1. Filters BMP/JPEG compression noise below `delta <= 20` and smoothly ramps change weight
///    up to `1.0` at `delta >= 76`, preserving exact anti-aliasing, glow halos, and bezels.
/// 2. Preserves each changed pixel's exact HSV Value (shading/specular) and Saturation while
///    shifting only the Hue to warm gold (`38 deg`) - or automatically electric cyan (`192 deg`)
///    when the skin's normal ON state is already warm yellow/gold/orange (`12..=88 deg`).
/// 3. Handles achromatic/grayscale ON indicators (e.g. Win95 sunken bevels, white icons) via
///    luminance-preserving warm gold tinting, and falls back to a tiny 3x3 recessed amber pip
///    only on degenerate skins whose ON and OFF sprites are byte-for-byte identical.
#[allow(clippy::too_many_arguments)]
fn recolor_shufrep_third_state(
    dst: &mut RgbaImage,
    shufrep: &RgbaImage,
    src_x: u32,
    press_off: u32,
    w: u32,
    h: u32,
    dst_x: u32,
    dst_y: u32,
) {
    let total = (w as usize) * (h as usize);
    let mut weights = vec![0.0f32; total];
    let mut changed_count = 0usize;
    let mut max_delta = 0i32;
    let mut sin_sum = 0.0f32;
    let mut cos_sum = 0.0f32;
    let mut chroma_w_sum = 0.0f32;
    let mut sat_sum = 0.0f32;
    let mut w_sum = 0.0f32;

    for dy in 0..h {
        for dx in 0..w {
            let off_px = shufrep.get_pixel(src_x + dx, press_off + dy);
            let on_px = shufrep.get_pixel(src_x + dx, 30 + press_off + dy);
            let delta = (on_px[0] as i32 - off_px[0] as i32).abs()
                + (on_px[1] as i32 - off_px[1] as i32).abs()
                + (on_px[2] as i32 - off_px[2] as i32).abs();
            if delta > max_delta {
                max_delta = delta;
            }
            if delta <= 20 {
                continue;
            }
            let t = ((delta - 20) as f32 / 56.0).clamp(0.0, 1.0);
            let wt = t * t * (3.0 - 2.0 * t);
            weights[(dy * w + dx) as usize] = wt;
            changed_count += 1;
            w_sum += wt;
            let (h1, s1, v1) = rgb_to_hsv(on_px[0], on_px[1], on_px[2]);
            sat_sum += s1 * wt;
            if s1 >= 0.18 && v1 >= 0.15 {
                let ang = h1 * std::f32::consts::TAU;
                let cw = wt * s1 * v1;
                sin_sum += ang.sin() * cw;
                cos_sum += ang.cos() * cw;
                chroma_w_sum += cw;
            }
        }
    }

    if max_delta <= 20 || w_sum <= 0.01 {
        // Degenerate skin with identical OFF and ON sprites: draw a small 3x3 recessed amber pip.
        let lx = dst_x + w.saturating_sub(6);
        let ly = dst_y + 3;
        dst.draw_rect_outline(lx as i32 - 1, ly as i32 - 1, 5, 5, GLYPH_SHADOW);
        dst.fill_rect(lx as i32, ly as i32, 3, 3, LED_AMBER);
        dst.set_pixel(lx, ly, LED_AMBER_HI);
        dst.set_pixel(lx + 2, ly + 2, LED_AMBER_GLOW);
        return;
    }

    let avg_sat = sat_sum / w_sum;
    let chg_ratio = changed_count as f32 / (total.max(1) as f32);
    let is_achromatic = avg_sat < 0.16;

    // Warm gold default (38 deg); automatically switch to electric cyan (192 deg) if the
    // skin's normal chromatic ON indicator is already warm yellow/gold/orange (12..=88 deg).
    let mut target_h = 38.0 / 360.0;
    if !is_achromatic && chroma_w_sum > 0.05 {
        let on_deg = (sin_sum.atan2(cos_sum).to_degrees() + 360.0) % 360.0;
        if (12.0..=88.0).contains(&on_deg) {
            target_h = 192.0 / 360.0;
        }
    }

    for dy in 0..h {
        for dx in 0..w {
            let wt = weights[(dy * w + dx) as usize];
            if wt <= 0.0 {
                continue;
            }
            let on_px = dst.get_pixel(dst_x + dx, dst_y + dy);
            let (_h1, s1, v1) = rgb_to_hsv(on_px[0], on_px[1], on_px[2]);
            let (nr, ng, nb) = if is_achromatic {
                let tgt_s = if chg_ratio > 0.35 {
                    0.34
                } else if changed_count <= 45 {
                    0.88
                } else {
                    0.72
                };
                let tgt_v = if changed_count <= 45 {
                    (v1 * 1.18).min(1.0)
                } else {
                    v1
                };
                hsv_to_rgb(target_h, tgt_s, tgt_v)
            } else if changed_count <= 45 {
                // Small localized hardware LED dot/bar (e.g. Sony 3x4 LED or base-2.91 bar):
                // boost chroma and brightness so the 3rd-state LED pops crisply on metal/dark decks.
                let tgt_s = if s1 > 0.12 { s1.max(0.92) } else { s1 };
                let tgt_v = if s1 > 0.12 { (v1 * 1.25).min(1.0) } else { v1 };
                hsv_to_rgb(target_h, tgt_s, tgt_v)
            } else {
                let tgt_s = if s1 > 0.12 {
                    s1.max((s1 * 1.15).min(0.85))
                } else {
                    s1
                };
                hsv_to_rgb(target_h, tgt_s, v1)
            };
            let rr = (on_px[0] as f32 * (1.0 - wt) + nr * 255.0 * wt)
                .round()
                .clamp(0.0, 255.0) as u8;
            let gg = (on_px[1] as f32 * (1.0 - wt) + ng * 255.0 * wt)
                .round()
                .clamp(0.0, 255.0) as u8;
            let bb = (on_px[2] as f32 * (1.0 - wt) + nb * 255.0 * wt)
                .round()
                .clamp(0.0, 255.0) as u8;
            dst.set_pixel(dst_x + dx, dst_y + dy, [rr, gg, bb, on_px[3]]);
        }
    }
}

/// Evaluates a smooth Catmull-Rom spline across the 10 EQ bands at normalized `t in 0.0..=9.0`.
fn sample_eq_spline(bands: &[f32; 10], pos: f32) -> f32 {
    let seg = (pos.floor() as isize).clamp(0, 8);
    let t = (pos - seg as f32).clamp(0.0, 1.0);
    let get = |idx: isize| bands[idx.clamp(0, 9) as usize];
    let p0 = get(seg - 1);
    let p1 = get(seg);
    let p2 = get(seg + 1);
    let p3 = get(seg + 2);
    let t2 = t * t;
    let t3 = t2 * t;
    let val = 0.5
        * ((2.0 * p1)
            + (-p0 + p2) * t
            + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
            + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3);
    val.clamp(-12.0, 12.0)
}

fn dim_color(rgba: [u8; 4]) -> [u8; 4] {
    [
        (rgba[0] as u16 * 55 / 100) as u8,
        (rgba[1] as u16 * 55 / 100) as u8,
        (rgba[2] as u16 * 55 / 100) as u8,
        rgba[3],
    ]
}

impl WszSkin {
    /// Returns the logical 1x `(width, height)` for an individual Winamp window module.
    pub fn logical_size_for(&self, kind: WinampWindowKind, st: &ClassicRenderState) -> (u32, u32) {
        match kind {
            WinampWindowKind::Main => (
                WINAMP_WIDTH,
                if st.shade_mode {
                    SHADE_HEIGHT
                } else {
                    MAIN_HEIGHT
                },
            ),
            WinampWindowKind::Eq => (
                WINAMP_WIDTH,
                if st.eq_shaded {
                    SHADE_HEIGHT
                } else {
                    EQ_HEIGHT
                },
            ),
            WinampWindowKind::Playlist => (
                snap_pl_width(st.pl_width),
                if st.pl_shaded {
                    SHADE_HEIGHT
                } else {
                    st.pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT)
                },
            ),
            WinampWindowKind::Lyrics => (
                snap_pl_width(st.lyrics_width),
                if st.lyrics_shaded {
                    SHADE_HEIGHT
                } else {
                    st.lyrics_height.clamp(LYRICS_MIN_HEIGHT, LYRICS_MAX_HEIGHT)
                },
            ),
            WinampWindowKind::Options => (
                snap_options_width(st.options_width),
                if st.options_shaded {
                    SHADE_HEIGHT
                } else {
                    st.options_height.clamp(OPTIONS_MIN_HEIGHT, OPTIONS_MAX_HEIGHT)
                },
            ),
        }
    }

    pub fn logical_height(&self, st: &ClassicRenderState) -> u32 {
        if st.shade_mode {
            return SHADE_HEIGHT;
        }
        let mut h = MAIN_HEIGHT;
        if st.show_eq {
            h += if st.eq_shaded { SHADE_HEIGHT } else { EQ_HEIGHT };
        }
        if st.show_pl {
            h += if st.pl_shaded {
                SHADE_HEIGHT
            } else {
                st.pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT)
            };
        }
        h
    }

    pub fn render_composite(&self, st: &ClassicRenderState) -> RgbaImage {
        self.render_composite_opts(st, true, true)
    }

    /// Renders the static Classic skin frame without the 30fps live visualizer bars,
    /// allowing the UI canvas to cache the frame and draw only the 76x16 visualizer live.
    pub fn render_static_composite(&self, st: &ClassicRenderState) -> RgbaImage {
        self.render_composite_opts(st, false, true)
    }

    /// Renders the static Classic skin frame without the live visualizer bars or scrolling
    /// title marquee, allowing the UI layer to stack the 154x6 marquee strip independently.
    pub fn render_static_frame_without_marquee(&self, st: &ClassicRenderState) -> RgbaImage {
        self.render_composite_opts(st, false, false)
    }

    /// Renders only the exact 154x6 Winamp title marquee strip (`MAIN.BMP` slot at `(111, 27)`)
    /// using the skin's `TEXT.BMP` so scrolling marquee ticks never re-render the full skin.
    pub fn render_marquee_strip(&self, text: &str, pixel_offset: usize) -> RgbaImage {
        let mut strip = RgbaImage::new(MARQUEE_WIDTH, MARQUEE_HEIGHT, [0, 0, 0, 255]);
        draw_skin_marquee(&mut strip, &self.text, text, pixel_offset, 0, 0, MARQUEE_WIDTH);
        strip
    }

    /// Renders and integer-upscales the static Classic skin frame (`scale = 1` or `2`),
    /// allowing the UI layer to cache a 1:1 framebuffer and avoid per-frame CPU upscaling
    /// during 30fps visualizer ticks.
    pub fn render_static_scaled(&self, st: &ClassicRenderState, scale: u32) -> RgbaImage {
        let base = self.render_static_composite(st);
        if scale <= 1 {
            base
        } else {
            base.scale_nearest(scale)
        }
    }

    /// Renders the standalone Main window (`275x116` normal or `275x14` WindowShade)
    /// and applies the corresponding `REGION.TXT` alpha mask when present.
    pub fn render_main_window(&self, st: &ClassicRenderState) -> RgbaImage {
        self.render_main_window_opts(st, true, true)
    }

    fn render_main_window_opts(
        &self,
        st: &ClassicRenderState,
        draw_live_vis: bool,
        draw_marquee: bool,
    ) -> RgbaImage {
        let (mins, secs) = display_clock_mm_ss(st);

        if st.shade_mode {
            let mut shade = RgbaImage::new(WINAMP_WIDTH, SHADE_HEIGHT, [0, 0, 0, 0]);
            let shade_y = if st.window_active { 29 } else { 42 };
            shade.blit_sub(&self.titlebar, 27, shade_y, WINAMP_WIDTH, SHADE_HEIGHT, 0, 0);
            // Pressed shade-bar buttons
            match st.pressed {
                Some(ClassicHit::MainMenu) => {
                    shade.blit_sub(&self.titlebar, 0, 9, 9, 9, 6, 3);
                }
                Some(ClassicHit::MinimizeWindow) => {
                    shade.blit_sub(&self.titlebar, 9, 9, 9, 9, 244, 3);
                }
                Some(ClassicHit::ToggleShade) => {
                    shade.blit_sub(&self.titlebar, 9, 27, 9, 9, 254, 3);
                }
                Some(ClassicHit::CloseWindow) => {
                    shade.blit_sub(&self.titlebar, 18, 9, 9, 9, 264, 3);
                }
                _ => {}
            }
            if st.time_remaining {
                draw_skin_text(&mut shade, &self.text, "-", 128, 4, 1);
            }
            let mm_str = format!("{mins:02}");
            let ss_str = format!("{secs:02}");
            draw_skin_text(&mut shade, &self.text, &mm_str, 133, 4, 2);
            draw_skin_text(&mut shade, &self.text, &ss_str, 147, 4, 2);
            apply_precomputed_mask(&mut shade, self.region_mask_shade.as_deref());
            return shade;
        }

        // 1. Main Window (275x116)
        let mut main = RgbaImage::new(WINAMP_WIDTH, MAIN_HEIGHT, [0, 0, 0, 255]);
        main.blit_sub(&self.main, 0, 0, WINAMP_WIDTH, MAIN_HEIGHT, 0, 0);

        // Titlebar (active y=0 vs inactive y=15)
        let tb_y = if st.window_active { 0 } else { 15 };
        main.blit_sub(&self.titlebar, 27, tb_y, WINAMP_WIDTH, 14, 0, 0);

        // Pressed titlebar buttons (Menu O, Min, Shade, Close)
        match st.pressed {
            Some(ClassicHit::MainMenu) => {
                main.blit_sub(&self.titlebar, 0, 9, 9, 9, 6, 3);
            }
            Some(ClassicHit::MinimizeWindow) => {
                main.blit_sub(&self.titlebar, 9, 9, 9, 9, 244, 3);
            }
            Some(ClassicHit::ToggleShade) => {
                main.blit_sub(&self.titlebar, 9, 18, 9, 9, 254, 3);
            }
            Some(ClassicHit::CloseWindow) => {
                main.blit_sub(&self.titlebar, 18, 9, 9, 9, 264, 3);
            }
            _ => {}
        }

        // Clutterbar (O A I D V) at (10, 22), size 8x43 from TITLEBAR.BMP.
        // Pressed letters light up momentarily; A stays lit when Always on Top (Pin) is active.
        if self.titlebar.width >= 312 && self.titlebar.height >= 43 {
            let can_lit = self.titlebar.height >= 86;
            let lit_x = match st.pressed {
                Some(ClassicHit::ClutterOptions) if can_lit && self.titlebar.width >= 312 => Some(304),
                Some(ClassicHit::ClutterAlwaysOnTop) if can_lit && self.titlebar.width >= 320 => Some(312),
                Some(ClassicHit::ClutterInfo) if can_lit && self.titlebar.width >= 328 => Some(320),
                Some(ClassicHit::ClutterDoubleSize) if can_lit && self.titlebar.width >= 336 => Some(328),
                Some(ClassicHit::ToggleVis) if can_lit && self.titlebar.width >= 344 => Some(336),
                _ if st.always_on_top && can_lit && self.titlebar.width >= 320 => Some(312),
                _ => None,
            };
            if let Some(sx) = lit_x {
                main.blit_sub(&self.titlebar, sx, 44, 8, 43, 10, 22);
            } else {
                main.blit_sub(&self.titlebar, 304, 0, 8, 43, 10, 22);
            }
        }

        // Transport buttons (Prev, Play, Pause, Stop, Next, Eject) with authentic pressed sprites
        let prev_y = if st.pressed == Some(ClassicHit::Prev) { 18 } else { 0 };
        let play_y = if st.pressed == Some(ClassicHit::Play) { 18 } else { 0 };
        let pause_y = if st.pressed == Some(ClassicHit::Pause) { 18 } else { 0 };
        let stop_y = if st.pressed == Some(ClassicHit::Stop) { 18 } else { 0 };
        let next_y = if st.pressed == Some(ClassicHit::Next) { 18 } else { 0 };
        let eject_y = if st.pressed == Some(ClassicHit::Eject) { 16 } else { 0 };
        main.blit_sub(&self.cbuttons, 0, prev_y, 23, 18, 16, 88);
        main.blit_sub(&self.cbuttons, 23, play_y, 23, 18, 39, 88);
        main.blit_sub(&self.cbuttons, 46, pause_y, 23, 18, 62, 88);
        main.blit_sub(&self.cbuttons, 69, stop_y, 23, 18, 85, 88);
        main.blit_sub(&self.cbuttons, 92, next_y, 22, 18, 108, 88);
        main.blit_sub(&self.cbuttons, 114, eject_y, 22, 16, 136, 89);

        // Shuffle / Repeat / EQ / PL toggles with authentic pressed sprites + 3-state LEDs
        let shuf_pressed = st.pressed == Some(ClassicHit::Shuffle);
        let shuf_press_off = if shuf_pressed { 15 } else { 0 };
        let shuf_active = st.shuffle != ClassicShuffleMode::Off;
        let shuf_y = (if shuf_active { 30 } else { 0 }) + shuf_press_off;

        let rep_pressed = st.pressed == Some(ClassicHit::Repeat);
        let rep_press_off = if rep_pressed { 15 } else { 0 };
        let rep_active = st.repeat != ClassicRepeatMode::Off;
        let rep_y = (if rep_active { 30 } else { 0 }) + rep_press_off;

        main.blit_sub(&self.shufrep, 28, shuf_y, 47, 15, 164, 89);
        if st.shuffle == ClassicShuffleMode::Smart {
            recolor_shufrep_third_state(
                &mut main,
                &self.shufrep,
                28,
                shuf_press_off,
                47,
                15,
                164,
                89,
            );
        }

        main.blit_sub(&self.shufrep, 0, rep_y, 28, 15, 210, 89);
        if st.repeat == ClassicRepeatMode::One {
            recolor_shufrep_third_state(
                &mut main,
                &self.shufrep,
                0,
                rep_press_off,
                28,
                15,
                210,
                89,
            );
        }

        let eq_btn_x = if st.pressed == Some(ClassicHit::ToggleEq) && self.shufrep.width >= 69 {
            46
        } else {
            0
        };
        let pl_btn_x = if st.pressed == Some(ClassicHit::TogglePl) && self.shufrep.width >= 92 {
            69
        } else {
            23
        };
        main.blit_sub(
            &self.shufrep,
            eq_btn_x,
            if st.show_eq { 73 } else { 61 },
            23,
            12,
            219,
            58,
        );
        main.blit_sub(
            &self.shufrep,
            pl_btn_x,
            if st.show_pl { 73 } else { 61 },
            23,
            12,
            242,
            58,
        );

        // Volume slider (0..27 frames, 68x13 track at (107, 57))
        let vol_clamped = st.volume.clamp(0.0, 1.0);
        let vol_frame = ((vol_clamped * 27.0).round() as u32).min(27);
        main.blit_sub(&self.volume, 0, vol_frame * 15, 68, 13, 107, 57);
        let vol_thumb_x = 107 + (vol_clamped * 54.0).round() as i32;
        if self.volume.height >= 433 {
            let vol_tx = if matches!(st.pressed, Some(ClassicHit::Volume(_))) {
                0
            } else {
                15
            };
            main.blit_sub(&self.volume, vol_tx, 422, 14, 11, vol_thumb_x, 58);
        }

        // Balance slider (frame depends on abs(balance))
        let bal_clamped = st.balance.clamp(-1.0, 1.0);
        let bal_frame = ((bal_clamped.abs() * 27.0).round() as u32).min(27);
        main.blit_sub(&self.balance, 9, bal_frame * 15, 38, 13, 177, 57);
        let bal_norm = (bal_clamped + 1.0) * 0.5;
        let bal_thumb_x = 177 + (bal_norm * 24.0).round() as i32;
        if self.balance.height >= 433 {
            let bal_tx = if matches!(st.pressed, Some(ClassicHit::Balance(_))) {
                0
            } else {
                15
            };
            main.blit_sub(&self.balance, bal_tx, 422, 14, 11, bal_thumb_x, 58);
        }

        // Position seekbar (248x10 at (16, 72); authentic Winamp hides thumb when stopped)
        main.blit_sub(&self.posbar, 0, 0, 248, 10, 16, 72);
        let pos_pressed = matches!(st.pressed, Some(ClassicHit::Seek(_)));
        let show_pos_thumb =
            pos_pressed || (st.play_state != ClassicPlayState::Stopped && st.duration_secs > 0);
        if show_pos_thumb {
            let frac = if st.duration_secs > 0 {
                (st.elapsed_secs as f32 / st.duration_secs as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let pos_thumb_x = 16 + (frac * 219.0).round() as i32;
            if pos_pressed && self.posbar.width >= 306 {
                main.blit_sub(&self.posbar, 278, 0, 29, 10, pos_thumb_x, 72);
            } else if self.posbar.width >= 277 {
                main.blit_sub(&self.posbar, 248, 0, 29, 10, pos_thumb_x, 72);
            }
        }

        // Mono / Stereo indicators (adapt cleanly to 56px or 58px MONOSTER.BMP)
        let ms_half = (self.monoster.width / 2).clamp(1, 29);
        let mono_w = self.monoster.width.saturating_sub(ms_half).min(27);
        main.blit_sub(
            &self.monoster,
            ms_half,
            if st.stereo { 12 } else { 0 },
            mono_w,
            12,
            212,
            41,
        );
        main.blit_sub(
            &self.monoster,
            0,
            if st.stereo { 0 } else { 12 },
            ms_half,
            12,
            239,
            41,
        );

        // Play/Pause/Stop glyph + work LED indicator
        if st.play_state == ClassicPlayState::Playing && self.playpaus.width >= 39 {
            main.blit_sub(&self.playpaus, 36, 0, 3, 9, 24, 28);
        }
        let pp_x = match st.play_state {
            ClassicPlayState::Playing => 0,
            ClassicPlayState::Paused => 9,
            ClassicPlayState::Stopped => 18,
        };
        main.blit_sub(&self.playpaus, pp_x, 0, 9, 9, 26, 28);

        // LCD Time digits (MM:SS) + minus sign for time_remaining mode
        if st.time_remaining {
            if self.numbers.width >= 108 {
                // NUMS_EX.BMP native minus sign at cell 11 (x=99)
                main.blit_sub(&self.numbers, 99, 0, 9, 13, 36, 26);
            } else {
                // Classic NUMBERS.BMP (99x13): blank cell + middle horizontal stroke from digit '2'
                main.blit_sub(&self.numbers, 90, 0, 9, 13, 36, 26);
                main.blit_sub(&self.numbers, 20, 6, 5, 1, 38, 32);
            }
        } else {
            main.blit_sub(&self.numbers, 90, 0, 9, 13, 36, 26);
        }

        let digits = [mins / 10, mins % 10, secs / 10, secs % 10];
        let xs = [48, 60, 78, 90];
        for (d, x) in digits.iter().zip(xs.iter()) {
            main.blit_sub(&self.numbers, (*d) * 9, 0, 9, 13, *x, 26);
        }

        // Pixel-smooth marquee text inside 154x6 LCD slot at (111, 27)
        if draw_marquee {
            draw_skin_marquee(
                &mut main,
                &self.text,
                &st.track_marquee,
                st.marquee_offset,
                MARQUEE_X as i32,
                MARQUEE_Y as i32,
                MARQUEE_WIDTH,
            );
        } else {
            draw_skin_marquee(
                &mut main,
                &self.text,
                "",
                0,
                MARQUEE_X as i32,
                MARQUEE_Y as i32,
                MARQUEE_WIDTH,
            );
        }

        // Bitrate & sample rate readouts
        let kbps_str = format!("{:>3}", st.bitrate_kbps.min(999));
        let khz_str = format!("{:>2}", st.sample_rate_khz.min(99));
        draw_skin_text(&mut main, &self.text, &kbps_str, 111, 43, 3);
        draw_skin_text(&mut main, &self.text, &khz_str, 156, 43, 2);

        // Live Visualizer well: 76x16 at (24, 43)
        main.fill_rect(24, 43, 76, 16, self.vis_colors.colors[0]);
        for gx in (24..100).step_by(2) {
            for gy in (43..59).step_by(2) {
                main.set_pixel(gx, gy, self.vis_colors.colors[1]);
            }
        }
        if draw_live_vis {
            match st.vis_mode {
                ClassicVisMode::Spectrum => {
                    for (i, (&val, &peak)) in st
                        .spectrum_bars
                        .iter()
                        .zip(st.spectrum_peaks.iter())
                        .enumerate()
                    {
                        let bx = 24 + (i as u32) * 4;
                        let bh = (val.clamp(0.0, 1.0) * 16.0).round() as u32;
                        for row in 0..bh {
                            let py = 58u32.saturating_sub(row);
                            let c_idx = 17usize.saturating_sub(row as usize).clamp(2, 17);
                            let col = self.vis_colors.colors[c_idx];
                            for dx in 0..3 {
                                main.set_pixel(bx + dx, py, col);
                            }
                        }
                        let ph = (peak.clamp(0.0, 1.0) * 15.0).round() as u32;
                        let py = 58u32.saturating_sub(ph);
                        let pk_col = self.vis_colors.colors[23];
                        for dx in 0..3 {
                            main.set_pixel(bx + dx, py, pk_col);
                        }
                    }
                }
                ClassicVisMode::Oscilloscope => {
                    for (i, &sample) in st.oscilloscope.iter().enumerate() {
                        let y_off = ((1.0 - sample.clamp(-1.0, 1.0)) * 7.5).round() as u32;
                        let py = (43 + y_off).min(58);
                        let dist = (sample.abs() * 4.0).round() as usize;
                        let col = self.vis_colors.colors[18 + dist.min(4)];
                        main.set_pixel(24 + i as u32, py, col);
                    }
                }
                ClassicVisMode::Off => {}
            }
        }

        apply_precomputed_mask(&mut main, self.region_mask_normal.as_deref());
        main
    }

    /// Renders the standalone Equalizer window (`275x116` normal or `275x14` WindowShade)
    /// and applies the `REGION.TXT` Equalizer alpha mask when present.
    pub fn render_eq_window(&self, st: &ClassicRenderState) -> RgbaImage {
        if st.eq_shaded {
            let mut shade = RgbaImage::new(WINAMP_WIDTH, SHADE_HEIGHT, [0, 0, 0, 255]);
            if let Some(ref eq_ex) = self.eq_ex {
                let sy = if st.window_active { 0 } else { 15 };
                if eq_ex.width >= WINAMP_WIDTH && eq_ex.height >= sy + SHADE_HEIGHT {
                    shade.blit_sub(eq_ex, 0, sy, WINAMP_WIDTH, SHADE_HEIGHT, 0, 0);
                    if st.pressed == Some(ClassicHit::ToggleEqShade) && eq_ex.height >= 56 {
                        shade.blit_sub(eq_ex, 1, 47, 9, 9, 254, 3);
                    } else if st.pressed == Some(ClassicHit::ToggleEq) && eq_ex.height >= 56 {
                        shade.blit_sub(eq_ex, 11, 47, 9, 9, 264, 3);
                    }
                    return shade;
                }
            }
            // Fallback for skins without EQ_EX.BMP: EQ titlebar strip + unshade/close sprites.
            let eq_tb_y = if st.window_active { 134 } else { 149 };
            shade.blit_sub(&self.eqmain, 0, eq_tb_y, WINAMP_WIDTH, SHADE_HEIGHT, 0, 0);
            if self.titlebar.width >= 27 && self.titlebar.height >= 36 {
                let shade_sx = if st.pressed == Some(ClassicHit::ToggleEqShade) { 9 } else { 0 };
                shade.blit_sub(&self.titlebar, shade_sx, 27, 9, 9, 254, 3);
                if st.pressed == Some(ClassicHit::ToggleEq) {
                    shade.blit_sub(&self.titlebar, 18, 9, 9, 9, 264, 3);
                }
            }
            return shade;
        }

        let mut eq = RgbaImage::new(WINAMP_WIDTH, EQ_HEIGHT, [0, 0, 0, 255]);
        eq.blit_sub(&self.eqmain, 0, 0, WINAMP_WIDTH, EQ_HEIGHT, 0, 0);
        let eq_tb_y = if st.window_active { 134 } else { 149 };
        eq.blit_sub(&self.eqmain, 0, eq_tb_y, WINAMP_WIDTH, 14, 0, 0);
        if st.pressed == Some(ClassicHit::ToggleEqShade) {
            if let Some(ref eq_ex) = self.eq_ex {
                if eq_ex.width >= 10 && eq_ex.height >= 47 {
                    eq.blit_sub(eq_ex, 1, 38, 9, 9, 254, 3);
                }
            }
        } else if st.pressed == Some(ClassicHit::ToggleEq) && self.eqmain.height >= 128 {
            eq.blit_sub(&self.eqmain, 0, 116, 9, 9, 264, 3);
        }

        // ON button at (14, 18)
        let on_pressed = st.pressed == Some(ClassicHit::EqToggleOn);
        let on_sx = match (st.eq_enabled, on_pressed) {
            (false, false) => 10,
            (true, false) => 69,
            (false, true) => 128,
            (true, true) => 187,
        };
        eq.blit_sub(&self.eqmain, on_sx, 119, 25, 12, 14, 18);

        // AUTO button at (39, 18)
        let auto_pressed = st.pressed == Some(ClassicHit::EqToggleAuto);
        let auto_sx = match (st.eq_auto, auto_pressed) {
            (false, false) => 35,
            (true, false) => 94,
            (false, true) => 153,
            (true, true) => 212,
        };
        eq.blit_sub(&self.eqmain, auto_sx, 119, 33, 12, 39, 18);

        // PRESETS button at (217, 18)
        let presets_sy = if st.pressed == Some(ClassicHit::EqPresets) {
            176
        } else {
            164
        };
        eq.blit_sub(&self.eqmain, 224, presets_sy, 44, 12, 217, 18);

        // Draw Preamp + 10 EQ sliders (normal thumb at (0, 164), pressed at (0, 176))
        let draw_eq_slider = |eq: &mut RgbaImage, x: i32, db: f32, pressed: bool| {
            let norm = ((db.clamp(-12.0, 12.0) + 12.0) / 24.0).clamp(0.0, 1.0);
            let frame = (norm * 27.0).round() as u32;
            let col = frame % 14;
            let row = frame / 14;
            let sx = 13 + col * 15;
            let sy = 164 + row * 65;
            eq.blit_sub(&self.eqmain, sx, sy, 14, 63, x, 38);
            let thumb_y = 38 + ((1.0 - norm) * 51.0).round() as i32;
            let thumb_sy = if pressed { 176 } else { 164 };
            eq.blit_sub(&self.eqmain, 0, thumb_sy, 11, 11, x + 1, thumb_y);
        };
        let preamp_pressed = matches!(st.pressed, Some(ClassicHit::EqPreamp(_)));
        draw_eq_slider(&mut eq, 21, st.eq_preamp_db, preamp_pressed);
        for (i, &db) in st.eq_bands_db.iter().enumerate() {
            let band_pressed = matches!(st.pressed, Some(ClassicHit::EqBand(b, _)) if b == i);
            draw_eq_slider(&mut eq, 78 + (i as i32) * 18, db, band_pressed);
        }

        // Authentic EQ spline graph inside (86, 17, 113x19)
        let has_eq_graph = self.eqmain.height >= 313 && self.eqmain.width >= 116;
        if has_eq_graph {
            eq.blit_sub(&self.eqmain, 0, 294, 113, 19, 86, 17);
            if self.eqmain.height >= 315 {
                let preamp_norm = ((st.eq_preamp_db.clamp(-12.0, 12.0) + 12.0) / 24.0)
                    .clamp(0.0, 1.0);
                let preamp_y = 17 + ((1.0 - preamp_norm) * 18.0).round() as i32;
                eq.blit_sub(&self.eqmain, 0, 314, 113, 1, 86, preamp_y);
            }
        }

        let spline_color = |row: u32| -> [u8; 4] {
            let base = if has_eq_graph {
                self.eqmain.get_pixel(115, 294 + row.min(18))
            } else {
                let c_idx = 2 + ((row as usize * 15) / 18).min(15);
                self.vis_colors.colors[c_idx]
            };
            if st.eq_enabled {
                base
            } else {
                dim_color(base)
            }
        };

        let mut prev_row: Option<u32> = None;
        for px in 0..113u32 {
            let pos = (px as f32 / 112.0) * 9.0;
            let db = sample_eq_spline(&st.eq_bands_db, pos);
            let norm = ((db + 12.0) / 24.0).clamp(0.0, 1.0);
            let row = ((1.0 - norm) * 18.0).round().clamp(0.0, 18.0) as u32;
            let (r_lo, r_hi) = if let Some(pr) = prev_row {
                (pr.min(row), pr.max(row))
            } else {
                (row, row)
            };
            for r in r_lo..=r_hi {
                eq.set_pixel(86 + px, 17 + r, spline_color(r));
            }
            prev_row = Some(row);
        }

        apply_precomputed_mask(&mut eq, self.region_mask_eq.as_deref());
        eq
    }

    /// Renders the standalone Playlist window (`snap_pl_width(275..=800) x pl_height` or `x 14` WindowShade).
    pub fn render_playlist_window(&self, st: &ClassicRenderState) -> RgbaImage {
        let (mins, secs) = display_clock_mm_ss(st);
        let pl_w = snap_pl_width(st.pl_width);
        let pl_w_i = pl_w as i32;

        if st.pl_shaded {
            let mut shade = RgbaImage::new(pl_w, SHADE_HEIGHT, self.pledit_config.normal_bg);
            if self.pledit.width >= 149 && self.pledit.height >= 71 {
                shade.blit_sub(&self.pledit, 72, 42, 25, 14, 0, 0);
                let mut tx = 25i32;
                while tx < pl_w_i - 50 {
                    let tile_w = (pl_w_i - 50 - tx).min(25) as u32;
                    shade.blit_sub(&self.pledit, 72, 57, tile_w, 14, tx, 0);
                    tx += tile_w as i32;
                }
                let right_sy = if st.window_active { 42 } else { 57 };
                shade.blit_sub(&self.pledit, 99, right_sy, 50, 14, pl_w_i - 50, 0);
                if st.pressed == Some(ClassicHit::TogglePlShade) && self.pledit.width >= 159 {
                    shade.blit_sub(&self.pledit, 150, 42, 9, 9, pl_w_i - 21, 3);
                } else if st.pressed == Some(ClassicHit::TogglePl) {
                    shade.blit_sub(&self.pledit, 52, 42, 9, 9, pl_w_i - 11, 3);
                }
            } else {
                let pl_top_y = if st.window_active { 0 } else { 21 };
                shade.blit_sub(&self.pledit, 0, pl_top_y, 25, 14, 0, 0);
                for x in (25..(pl_w_i - 25)).step_by(25) {
                    shade.blit_sub(&self.pledit, 127, pl_top_y, 25, 14, x, 0);
                }
                shade.blit_sub(&self.pledit, 153, pl_top_y, 25, 14, pl_w_i - 25, 0);
            }
            let title = if let Some(cur) = st.playlist_rows.iter().find(|r| r.is_current) {
                cur.label.as_str()
            } else {
                st.track_marquee.as_str()
            };
            draw_playlist_text_ellipsized(
                &mut shade,
                title,
                8,
                4,
                pl_w_i - 54,
                self.pledit_config.normal,
            );
            return shade;
        }

        let pl_h = st.pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT);
        let mid_h = pl_h - 58;
        let bot_y = (pl_h - 38) as i32;
        let inner_x0 = 12i32;
        let inner_x1 = pl_w_i - 20;
        let inner_w = (inner_x1 - inner_x0).max(120);
        let right_dx = pl_w_i - WINAMP_WIDTH as i32;
        let mut pl = RgbaImage::new(pl_w, pl_h, self.pledit_config.normal_bg);
        let pl_top_y = if st.window_active { 0 } else { 21 };

        // Top chrome (tiled 25px spacers around centered 100px Winamp Playlist title)
        pl.blit_sub(&self.pledit, 0, pl_top_y, 25, 20, 0, 0);
        let mut tx = 25i32;
        while tx < pl_w_i - 25 {
            let tile_w = (pl_w_i - 25 - tx).min(25) as u32;
            pl.blit_sub(&self.pledit, 127, pl_top_y, tile_w, 20, tx, 0);
            tx += tile_w as i32;
        }
        let title_x = (pl_w_i - 100) / 2;
        pl.blit_sub(&self.pledit, 26, pl_top_y, 100, 20, title_x, 0);
        pl.blit_sub(&self.pledit, 153, pl_top_y, 25, 20, pl_w_i - 25, 0);
        if st.pressed == Some(ClassicHit::TogglePlShade) && self.pledit.width >= 71 {
            pl.blit_sub(&self.pledit, 62, 42, 9, 9, pl_w_i - 21, 3);
        } else if st.pressed == Some(ClassicHit::TogglePl) && self.pledit.width >= 61 {
            pl.blit_sub(&self.pledit, 52, 42, 9, 9, pl_w_i - 11, 3);
        }

        // Side tiles (29px vertical tiles smoothly clipped down to pl_h - 38)
        let mut ty = 20i32;
        while ty < bot_y {
            let tile_h = (bot_y - ty).min(29) as u32;
            pl.blit_sub(&self.pledit, 0, 42, 12, tile_h, 0, ty);
            pl.blit_sub(&self.pledit, 31, 42, 20, tile_h, inner_x1, ty);
            ty += tile_h as i32;
        }

        // Authentic PLEDIT.BMP scrollbar thumb (8x18 at normal x=52, pressed x=61, y=53..71)
        let has_radio_chips = pl_radio_chips_visible(st);
        let total_rows = st.playlist_total_rows.max(st.playlist_rows.len());
        let thumb_y = playlist_thumb_y(
            total_rows,
            st.playlist_scroll,
            pl_h,
            st.pl_nav_enabled,
            has_radio_chips,
        );
        let thumb_sx = if matches!(st.pressed, Some(ClassicHit::PlaylistScroll(_)))
            && self.pledit.width >= 69
        {
            61
        } else {
            52
        };
        if self.pledit.width >= 60 && self.pledit.height >= 71 {
            pl.blit_sub(&self.pledit, thumb_sx, 53, 8, 18, pl_w_i - 15, thumb_y);
        }

        // Bottom bar (38px tall at bot_y = pl_h - 38): left 125px + tiled 25px spacers + right 150px
        pl.blit_sub(&self.pledit, 0, 72, 125, 38, 0, bot_y);
        if pl_w > WINAMP_WIDTH {
            let mut bx = 125i32;
            let right_start = pl_w_i - 150;
            while bx < right_start {
                let tile_w = (right_start - bx).min(25) as u32;
                if self.pledit.width >= 204 {
                    pl.blit_sub(&self.pledit, 179, 0, tile_w, 38, bx, bot_y);
                } else {
                    pl.blit_sub(&self.pledit, 100, 72, tile_w, 38, bx, bot_y);
                }
                bx += tile_w as i32;
            }
        }
        pl.blit_sub(&self.pledit, 126, 72, 150, 38, pl_w_i - 150, bot_y);

        // Track list area: x=12..(pl_w - 20), y=20..bot_y (mid_h tall -> 10px per row)
        pl.fill_rect(inner_x0, 20, inner_w, mid_h as i32, self.pledit_config.normal_bg);
        let mut current_row_secs = st.duration_secs;
        let mut total_pl_secs = match st.playlist_total_secs {
            Some(precomputed) => {
                for row in &st.playlist_rows {
                    if row.is_current {
                        let s = parse_duration_secs(&row.duration_text);
                        if s > 0 {
                            current_row_secs = s;
                        }
                        break;
                    }
                }
                precomputed
            }
            None => {
                let mut sum = 0u32;
                for row in &st.playlist_rows {
                    let s = parse_duration_secs(&row.duration_text);
                    sum = sum.saturating_add(s);
                    if row.is_current && s > 0 {
                        current_row_secs = s;
                    }
                }
                sum
            }
        };
        if total_pl_secs == 0 {
            total_pl_secs = st.duration_secs;
        }

        let visible_rows = playlist_visible_rows_for_state(pl_h, st.pl_nav_enabled, has_radio_chips);
        if st.pl_nav_enabled {
            let normal_bg = self.pledit_config.normal_bg;
            let normal_text = self.pledit_config.normal;
            let current_text = self.pledit_config.current;
            let selected_bg = self.pledit_config.selected_bg;
            let sep_col = blend_rgba(normal_bg, normal_text, 30, 100);

            // Top Nav Strip (x=12..inner_x1, py=20..31, 11px tall)
            pl.fill_rect(inner_x0, 20, inner_w, 11, normal_bg);
            pl.fill_rect(inner_x0, 30, inner_w, 1, sep_col);
            if let Some(ref crumb) = st.pl_breadcrumb {
                // [<] back chip at x=12..30, py=20..30
                pl.fill_rect(12, 20, 18, 10, selected_bg);
                let back_w = measure_playlist_text("<");
                let back_x = 12 + (18 - back_w) / 2;
                draw_playlist_text(&mut pl, "<", back_x, 22, 30, current_text);

                // [PLAY] chip anchored at right edge (inner_x1 - 32)..inner_x1
                let play_x0 = inner_x1 - 32;
                let crumb_upper = to_playlist_upper(crumb);
                draw_playlist_text_ellipsized(&mut pl, &crumb_upper, 33, 22, play_x0 - 3, current_text);

                pl.fill_rect(play_x0, 20, 32, 10, selected_bg);
                let play_w = measure_playlist_text("PLAY");
                let play_tx = play_x0 + (32 - play_w) / 2;
                draw_playlist_text(&mut pl, "PLAY", play_tx, 22, inner_x1, current_text);
            } else {
                let tabs = pl_tab_layout_for(pl_w, st.pl_has_radio);
                for (idx, &(tab, label, x0, x1)) in tabs.iter().enumerate() {
                    let w = x1 - x0;
                    let is_active = tab == st.pl_active_tab;
                    if is_active {
                        pl.fill_rect(x0, 20, w, 10, selected_bg);
                    } else {
                        pl.fill_rect(x0, 20, w, 10, normal_bg);
                        if idx + 1 < tabs.len() && tabs[idx + 1].0 != st.pl_active_tab {
                            pl.fill_rect(x1 - 1, 21, 1, 8, sep_col);
                        }
                    }
                    let lw = measure_playlist_text(label);
                    let lx = x0 + (w - lw) / 2;
                    let text_col = if is_active { current_text } else { normal_text };
                    draw_playlist_text(&mut pl, label, lx, 22, x1, text_col);
                }
            }

            // Optional Radio Steering Chips strip (py=31..43, 12px tall)
            let rows_top = if has_radio_chips {
                let chip_y = 31i32;
                let pill_bg_idle = blend_rgba(normal_bg, normal_text, 14, 100);
                let pill_border_idle = blend_rgba(normal_bg, normal_text, 34, 100);
                pl.fill_rect(inner_x0, chip_y, inner_w, 12, normal_bg);
                pl.fill_rect(inner_x0, chip_y + 11, inner_w, 1, sep_col);
                let chips_layout = pl_radio_chip_layout(pl_w, &st.pl_radio_chips, st.pl_radio_chip_scroll);
                for (hit, label, active, x0, x1) in chips_layout {
                    let w = (x1 - x0).max(6);
                    let is_arrow = matches!(hit, ClassicHit::PlRadioChipScroll(_));
                    let bg = if active && !is_arrow {
                        selected_bg
                    } else {
                        pill_bg_idle
                    };
                    let border = if active && !is_arrow {
                        current_text
                    } else {
                        pill_border_idle
                    };
                    let fg = if active {
                        current_text
                    } else if is_arrow {
                        blend_rgba(normal_text, normal_bg, 45, 100)
                    } else {
                        normal_text
                    };
                    pl.fill_rect(x0, chip_y + 1, w, 9, border);
                    if w > 2 {
                        pl.fill_rect(x0 + 1, chip_y + 2, w - 2, 7, bg);
                    }
                    let lw = measure_playlist_text(&label);
                    let tx = if lw + 4 <= w {
                        x0 + (w - lw) / 2
                    } else {
                        x0 + 2
                    };
                    draw_playlist_text_ellipsized(&mut pl, &label, tx, chip_y + 3, x1 - 1, fg);
                }
                44i32
            } else {
                32i32
            };

            // Middle Track / List Rows (py=rows_top..(pl_h - 51))
            let rows_bot = (pl_h - 51) as i32;
            for vis_row in 0..visible_rows {
                let idx = st.playlist_scroll + vis_row;
                let Some(local_idx) = idx.checked_sub(st.playlist_window_start) else {
                    continue;
                };
                let Some(row) = st.playlist_rows.get(local_idx) else {
                    break;
                };
                let row_y = rows_top + (vis_row as i32) * 10;
                if row_y + 10 > rows_bot {
                    break;
                }
                let is_sel = st.playlist_selected == Some(idx)
                    || (st.playlist_selected.is_none() && row.is_current);
                if is_sel {
                    pl.fill_rect(inner_x0, row_y, inner_w, 10, selected_bg);
                }
                let col = if row.is_current { current_text } else { normal_text };
                let dur_w = measure_playlist_text(&row.duration_text);
                let dur_x = (inner_x1 - 3 - dur_w).max(inner_x0 + 80);
                let numbered = format!("{}. {}", idx + 1, row.label);
                draw_playlist_text_ellipsized(&mut pl, &numbered, inner_x0 + 3, row_y + 2, dur_x - 5, col);
                draw_playlist_text(&mut pl, &row.duration_text, dur_x, row_y + 2, inner_x1 - 1, col);
            }

            // Bottom Inline Skin-Styled Search/Filter Bar + persistent [LYR] and [DEV]/[JAM] pills
            // (x=12..inner_x1, py=(pl_h - 50)..(pl_h - 38))
            let search_top = (pl_h - 50) as i32;
            let is_global_search =
                st.pl_active_tab == ClassicPlTab::Search && st.pl_breadcrumb.is_none();
            let bar = pl_search_bar_layout(
                inner_x0,
                inner_x1,
                is_global_search,
                !st.pl_search_text.is_empty(),
            );
            let show_flash = !st.pl_search_focused && st.pl_status_flash.is_some();
            let border_col = if st.pl_search_focused || show_flash {
                current_text
            } else {
                blend_rgba(normal_bg, normal_text, 35, 100)
            };
            pl.fill_rect(inner_x0, search_top, inner_w, 1, border_col);
            pl.fill_rect(
                inner_x0,
                search_top + 1,
                inner_w,
                11,
                if show_flash { selected_bg } else { normal_bg },
            );

            let text_y = search_top + 3;
            let field_max_x = bar.field_x1 - 2;
            if let Some(ref flash_msg) = st.pl_status_flash.as_ref().filter(|_| show_flash) {
                draw_playlist_text_ellipsized(
                    &mut pl,
                    flash_msg,
                    inner_x0 + 3,
                    text_y,
                    inner_x1 - 3,
                    current_text,
                );
            } else {
                if st.pl_search_text.is_empty() && !st.pl_search_focused {
                    let muted = blend_rgba(normal_text, normal_bg, 55, 100);
                    let placeholder = if is_global_search {
                        "SEARCH SPOTIFY..."
                    } else {
                        "FILTER... (CTRL+F)"
                    };
                    draw_playlist_text(
                        &mut pl,
                        placeholder,
                        inner_x0 + 3,
                        text_y,
                        field_max_x,
                        muted,
                    );
                } else {
                    let prefix = if is_global_search {
                        "SEARCH: "
                    } else {
                        "FILTER: "
                    };
                    draw_playlist_text(&mut pl, prefix, inner_x0 + 3, text_y, field_max_x, current_text);
                    let query_x = inner_x0 + 3 + measure_playlist_text(prefix) + 1;
                    let query_upper = to_playlist_upper(&st.pl_search_text);
                    let cursor_reserve = if st.pl_search_focused { 5 } else { 0 };
                    let max_text_x = field_max_x - cursor_reserve;
                    let avail_w = (max_text_x - query_x).max(0);
                    let visible_q = trailing_visible_slice(&query_upper, avail_w);
                    if !visible_q.is_empty() {
                        draw_playlist_text(
                            &mut pl,
                            visible_q,
                            query_x,
                            text_y,
                            max_text_x,
                            normal_text,
                        );
                    }
                    if st.pl_search_focused {
                        let cursor_x = if visible_q.is_empty() {
                            query_x
                        } else {
                            query_x + measure_playlist_text(visible_q) + 1
                        };
                        if cursor_x + 4 <= bar.field_x1 - 1 {
                            pl.fill_rect(cursor_x, text_y, 4, 7, current_text);
                        }
                    }
                }

                let chip_idle_bg = blend_rgba(normal_bg, normal_text, 16, 100);
                let chip_sep = blend_rgba(normal_bg, normal_text, 30, 100);
                if let Some((ax0, ax1, chip_label)) = bar.action_chip {
                    let go_active = !st.pl_search_text.is_empty() || st.pl_search_focused;
                    let go_bg = if go_active { selected_bg } else { chip_idle_bg };
                    let aw = (ax1 - ax0).max(1);
                    pl.fill_rect(ax0, search_top + 1, aw, 10, go_bg);
                    let tw = measure_playlist_text(chip_label);
                    draw_playlist_text(
                        &mut pl,
                        chip_label,
                        ax0 + (aw - tw) / 2,
                        text_y,
                        ax1,
                        current_text,
                    );
                    pl.fill_rect(ax1, search_top + 1, 1, 10, chip_sep);
                }

                // Always-visible 1-click [LYR] toggle pill
                let lyr_w = (bar.lyr_x1 - bar.lyr_x0).max(1);
                let lyr_pressed = st.pressed == Some(ClassicHit::PlQuickLyrics);
                let lyr_bg = if st.show_lyrics || lyr_pressed {
                    selected_bg
                } else {
                    chip_idle_bg
                };
                let lyr_fg = if st.show_lyrics || lyr_pressed {
                    current_text
                } else {
                    normal_text
                };
                pl.fill_rect(bar.lyr_x0, search_top + 1, lyr_w, 10, lyr_bg);
                let lyr_tw = measure_playlist_text("LYR");
                draw_playlist_text(
                    &mut pl,
                    "LYR",
                    bar.lyr_x0 + (lyr_w - lyr_tw) / 2,
                    text_y,
                    bar.lyr_x1,
                    lyr_fg,
                );
                pl.fill_rect(bar.lyr_x1, search_top + 1, 1, 10, chip_sep);

                // Always-visible 1-click [DEV] / [JAM] Connect & Jam pill
                let dev_w = (bar.dev_x1 - bar.dev_x0).max(1);
                let dev_pressed = st.pressed == Some(ClassicHit::PlQuickConnect);
                let dev_lit = st.pl_jam_active || st.pl_external_device_active || dev_pressed;
                let dev_label = if st.pl_jam_active { "JAM" } else { "DEV" };
                let dev_bg = if dev_lit { selected_bg } else { chip_idle_bg };
                let dev_fg = if dev_lit { current_text } else { normal_text };
                pl.fill_rect(bar.dev_x0, search_top + 1, dev_w, 10, dev_bg);
                let dev_tw = measure_playlist_text(dev_label);
                draw_playlist_text(
                    &mut pl,
                    dev_label,
                    bar.dev_x0 + (dev_w - dev_tw) / 2,
                    text_y,
                    bar.dev_x1,
                    dev_fg,
                );
            }
        } else {
            for vis_row in 0..visible_rows {
                let idx = st.playlist_scroll + vis_row;
                let Some(local_idx) = idx.checked_sub(st.playlist_window_start) else {
                    continue;
                };
                let Some(row) = st.playlist_rows.get(local_idx) else {
                    break;
                };
                let ry = 22 + (vis_row as i32) * 10;
                if ry + 9 > bot_y {
                    break;
                }
                let is_sel = st.playlist_selected == Some(idx)
                    || (st.playlist_selected.is_none() && row.is_current);
                if is_sel {
                    pl.fill_rect(inner_x0, ry - 1, inner_w, 10, self.pledit_config.selected_bg);
                }
                let col = if row.is_current {
                    self.pledit_config.current
                } else {
                    self.pledit_config.normal
                };
                let dur_w = measure_playlist_text(&row.duration_text);
                let dur_x = (inner_x1 - 3 - dur_w).max(inner_x0 + 80);
                let numbered = format!("{}. {}", idx + 1, row.label);
                draw_playlist_text_ellipsized(&mut pl, &numbered, inner_x0 + 3, ry + 1, dur_x - 5, col);
                draw_playlist_text(&mut pl, &row.duration_text, dur_x, ry + 1, inner_x1 - 1, col);
            }
        }

        // Bottom total-time readout anchored inside right 150px cap
        let total_readout = format!(
            "{}/{}",
            format_short_time(current_row_secs),
            format_short_time(total_pl_secs)
        );
        let readout_w = measure_playlist_text(&total_readout);
        let readout_x = (219 + right_dx - readout_w).max(132 + right_dx);
        draw_playlist_text(
            &mut pl,
            &total_readout,
            readout_x,
            bot_y + 10,
            221 + right_dx,
            self.pledit_config.normal,
        );

        // Bottom mini-clock (`MM:SS`) anchored inside right 150px cap
        let clock_y = bot_y + 23;
        if st.time_remaining {
            draw_skin_text(&mut pl, &self.text, "-", 193 + right_dx, clock_y, 1);
        }
        let mm_str = format!("{mins:02}");
        let ss_str = format!("{secs:02}");
        let colon_check_y = (clock_y + 1) as u32;
        let colon_x = (208 + right_dx) as u32;
        let bg_sample = pl.get_pixel(colon_x.saturating_sub(1), colon_check_y);
        let has_baked_colon = pl.get_pixel(colon_x, colon_check_y) != bg_sample
            || pl.get_pixel(colon_x + 1, colon_check_y) != bg_sample;
        draw_skin_text(&mut pl, &self.text, &mm_str, 198 + right_dx, clock_y, 2);
        if !has_baked_colon {
            draw_playlist_text(
                &mut pl,
                ":",
                208 + right_dx,
                clock_y,
                210 + right_dx,
                self.pledit_config.normal,
            );
        }
        draw_skin_text(&mut pl, &self.text, &ss_str, 211 + right_dx, clock_y, 2);

        pl
    }

    /// Renders the 4th dockable `.wsz` Lyrics window (`GEN.BMP` when present, seamless `PLEDIT.BMP`
    /// fallback when absent) at `snap_pl_width(275..=800) x lyrics_height` (or `x 14` WindowShade).
    pub fn render_lyrics_window(&self, st: &ClassicRenderState) -> RgbaImage {
        let lw = snap_pl_width(st.lyrics_width);
        let lw_i = lw as i32;

        if st.lyrics_shaded {
            let mut shade = RgbaImage::new(lw, SHADE_HEIGHT, self.pledit_config.normal_bg);
            if self.pledit.width >= 149 && self.pledit.height >= 71 {
                shade.blit_sub(&self.pledit, 72, 42, 25, 14, 0, 0);
                let mut tx = 25i32;
                while tx < lw_i - 50 {
                    let tile_w = (lw_i - 50 - tx).min(25) as u32;
                    shade.blit_sub(&self.pledit, 72, 57, tile_w, 14, tx, 0);
                    tx += tile_w as i32;
                }
                let right_sy = if st.window_active { 42 } else { 57 };
                shade.blit_sub(&self.pledit, 99, right_sy, 50, 14, lw_i - 50, 0);
            } else {
                let top_y = if st.window_active { 0 } else { 21 };
                shade.blit_sub(&self.pledit, 0, top_y, 25, 14, 0, 0);
                for x in (25..(lw_i - 25)).step_by(25) {
                    shade.blit_sub(&self.pledit, 127, top_y, 25, 14, x, 0);
                }
                shade.blit_sub(&self.pledit, 153, top_y, 25, 14, lw_i - 25, 0);
            }
            let banner = if st.lyrics_title.is_empty() {
                "LYRICS".to_string()
            } else {
                format!("LYRICS - {}", st.lyrics_title)
            };
            draw_playlist_text_ellipsized(
                &mut shade,
                &banner,
                8,
                4,
                lw_i - 54,
                self.pledit_config.normal,
            );
            return shade;
        }

        let lh = st.lyrics_height.clamp(LYRICS_MIN_HEIGHT, LYRICS_MAX_HEIGHT);
        let lh_i = lh as i32;
        let bot_y = lh_i - 14;
        let normal_bg = self.pledit_config.normal_bg;
        let normal_text = self.pledit_config.normal;
        let current_text = self.pledit_config.current;
        let selected_bg = self.pledit_config.selected_bg;
        let mut img = RgbaImage::new(lw, lh, normal_bg);
        let top_y = if st.window_active { 0 } else { 21 };

        let use_gen = self
            .gen
            .as_ref()
            .is_some_and(|g| g.width >= 155 && g.height >= 86);

        let (inner_x0, inner_x1) = if let (true, Some(gen)) = (use_gen, self.gen.as_ref()) {
            // Top bar from GEN.BMP: left (0), spacer (104), centered 75px title band (26/52/78), right (130)
            img.blit_sub(gen, 0, top_y, 25, 20, 0, 0);
            let mut tx = 25i32;
            while tx < lw_i - 25 {
                let tile_w = (lw_i - 25 - tx).min(25) as u32;
                img.blit_sub(gen, 104, top_y, tile_w, 20, tx, 0);
                tx += tile_w as i32;
            }
            let title_x = (lw_i - 75) / 2;
            img.blit_sub(gen, 26, top_y, 25, 20, title_x, 0);
            img.blit_sub(gen, 52, top_y, 25, 20, title_x + 25, 0);
            img.blit_sub(gen, 78, top_y, 25, 20, title_x + 50, 0);
            img.blit_sub(gen, 130, top_y, 25, 20, lw_i - 25, 0);

            // Overlay shade button from TITLEBAR.BMP left of [X] so Lyrics supports WindowShade too
            if self.titlebar.width >= 18 && self.titlebar.height >= 27 {
                let sh_sx = if st.pressed == Some(ClassicHit::ToggleLyricsShade) { 9 } else { 0 };
                img.blit_sub(&self.titlebar, sh_sx, 18, 9, 9, lw_i - 21, 3);
            }
            if st.pressed == Some(ClassicHit::CloseLyrics) {
                img.blit_sub(gen, 148, 42, 9, 9, lw_i - 11, 3);
            }

            // Left (11px) and Right (8px) tiled borders
            let mut ty = 20i32;
            while ty < bot_y {
                let tile_h = (bot_y - ty).min(29) as u32;
                img.blit_sub(gen, 127, 42, 11, tile_h, 0, ty);
                img.blit_sub(gen, 139, 42, 8, tile_h, lw_i - 8, ty);
                ty += tile_h as i32;
            }

            // Bottom bar (14px): left (0,42,125x14), spacer (127,72,25x14), right (0,57,125x14)
            img.blit_sub(gen, 0, 42, 125, 14, 0, bot_y);
            let mut bx = 125i32;
            while bx < lw_i - 125 {
                let tile_w = (lw_i - 125 - bx).min(25) as u32;
                img.blit_sub(gen, 127, 72, tile_w, 14, bx, bot_y);
                bx += tile_w as i32;
            }
            img.blit_sub(gen, 0, 57, 125, 14, lw_i - 125, bot_y);
            (11i32, lw_i - 8)
        } else {
            // Seamless PLEDIT.BMP fallback for skins without GEN.BMP
            img.blit_sub(&self.pledit, 0, top_y, 25, 20, 0, 0);
            let mut tx = 25i32;
            while tx < lw_i - 25 {
                let tile_w = (lw_i - 25 - tx).min(25) as u32;
                img.blit_sub(&self.pledit, 127, top_y, tile_w, 20, tx, 0);
                tx += tile_w as i32;
            }
            img.blit_sub(&self.pledit, 153, top_y, 25, 20, lw_i - 25, 0);
            if st.pressed == Some(ClassicHit::ToggleLyricsShade) && self.pledit.width >= 71 {
                img.blit_sub(&self.pledit, 62, 42, 9, 9, lw_i - 21, 3);
            } else if st.pressed == Some(ClassicHit::CloseLyrics) && self.pledit.width >= 61 {
                img.blit_sub(&self.pledit, 52, 42, 9, 9, lw_i - 11, 3);
            }
            let mut ty = 20i32;
            while ty < bot_y {
                let tile_h = (bot_y - ty).min(29) as u32;
                img.blit_sub(&self.pledit, 0, 42, 12, tile_h, 0, ty);
                img.blit_sub(&self.pledit, 43, 42, 8, tile_h, lw_i - 8, ty);
                ty += tile_h as i32;
            }
            let mut bx = 0i32;
            while bx < lw_i {
                let tile_w = (lw_i - bx).min(25) as u32;
                if self.pledit.width >= 204 {
                    img.blit_sub(&self.pledit, 179, 24, tile_w, 14, bx, bot_y);
                } else {
                    img.blit_sub(&self.pledit, 127, top_y, tile_w, 14, bx, bot_y);
                }
                bx += tile_w as i32;
            }
            (12i32, lw_i - 8)
        };

        // Crisp centered "LYRICS" title pill in top bar
        let lbl = "LYRICS";
        let lbl_w = measure_playlist_text(lbl);
        let pill_w = lbl_w + 12;
        let pill_x = (lw_i - pill_w) / 2;
        img.fill_rect(pill_x, 5, pill_w, 10, normal_bg);
        img.draw_rect_outline(pill_x, 5, pill_w, 10, blend_rgba(normal_bg, normal_text, 40, 100));
        draw_playlist_text(
            &mut img,
            lbl,
            pill_x + 6,
            7,
            pill_x + pill_w - 2,
            current_text,
        );

        // Interior lyrics body
        let inner_w = (inner_x1 - inner_x0).max(80);
        let inner_h = (bot_y - 20).max(20);
        img.fill_rect(inner_x0, 20, inner_w, inner_h, normal_bg);

        let sep_col = blend_rgba(normal_bg, normal_text, 30, 100);
        let track_hdr = if st.lyrics_title.is_empty() {
            "SPOTIFY SYNCED LYRICS".to_string()
        } else {
            to_playlist_upper(&st.lyrics_title)
        };
        draw_playlist_text_ellipsized(
            &mut img,
            &track_hdr,
            inner_x0 + 4,
            22,
            inner_x1 - 6,
            current_text,
        );
        img.fill_rect(inner_x0, 31, inner_w, 1, sep_col);

        let content_top = 34i32;
        let content_bot = bot_y - 2;
        let line_h = 11i32;
        let visible_lines = ((content_bot - content_top) / line_h).max(1) as usize;
        let text_max_x = inner_x1 - 9;

        if st.lyrics_lines.is_empty() {
            let msg = st
                .lyrics_status
                .as_deref()
                .unwrap_or("PLAY A SPOTIFY TRACK FOR SYNCED LYRICS");
            let upper = to_playlist_upper(msg);
            let muted = blend_rgba(normal_text, normal_bg, 40, 100);
            let cy = content_top + ((content_bot - content_top - 7) / 2).max(0);
            draw_playlist_text_ellipsized(&mut img, &upper, inner_x0 + 6, cy, text_max_x, muted);
        } else {
            let max_scroll = st.lyrics_lines.len().saturating_sub(visible_lines);
            let scroll = st.lyrics_scroll.min(max_scroll);
            let past_col = blend_rgba(normal_text, normal_bg, 45, 100);

            for vis in 0..visible_lines {
                let idx = scroll + vis;
                let Some(line) = st.lyrics_lines.get(idx) else {
                    break;
                };
                let ry = content_top + (vis as i32) * line_h;
                if ry + line_h > content_bot {
                    break;
                }
                let is_active = st.lyrics_active_line == Some(idx);
                if is_active {
                    img.fill_rect(inner_x0 + 1, ry - 1, inner_w - 8, line_h, selected_bg);
                }
                let col = if is_active {
                    current_text
                } else if st.lyrics_active_line.is_some_and(|a| idx < a) {
                    past_col
                } else {
                    normal_text
                };
                draw_playlist_text_ellipsized(
                    &mut img,
                    line,
                    inner_x0 + 5,
                    ry + 1,
                    text_max_x,
                    col,
                );
            }

            // Slim 4px scrollbar inside right interior edge
            if st.lyrics_lines.len() > visible_lines {
                let track_x = inner_x1 - 6;
                let track_h = (content_bot - content_top).max(12);
                img.fill_rect(track_x, content_top, 4, track_h, blend_rgba(normal_bg, normal_text, 16, 100));
                let thumb_h = ((visible_lines as f32 / st.lyrics_lines.len() as f32) * track_h as f32)
                    .round()
                    .clamp(10.0, track_h as f32) as i32;
                let frac = if max_scroll == 0 {
                    0.0
                } else {
                    scroll as f32 / max_scroll as f32
                };
                let thumb_y = content_top + ((track_h - thumb_h) as f32 * frac).round() as i32;
                img.fill_rect(track_x, thumb_y, 4, thumb_h, current_text);
            }
        }

        img
    }

    /// Renders the 5th dockable `.wsz` Options/Preferences window chrome (`GEN.BMP` when present,
    /// seamless `PLEDIT.BMP` fallback when absent) at `snap_options_width(275..=600) x options_height`
    /// (or `x 14` WindowShade), with `[+]/[-]` Expand, `[=]` Shade, and `[X]` Close controls.
    /// Returns `(frame_image, (inner_x, inner_y, inner_w, inner_h))` for embedding interactive widgets.
    pub fn render_options_frame(
        &self,
        st: &ClassicRenderState,
    ) -> (RgbaImage, (i32, i32, i32, i32)) {
        let ow = snap_options_width(st.options_width);
        let ow_i = ow as i32;
        let normal_bg = self.pledit_config.normal_bg;
        let normal_text = self.pledit_config.normal;
        let current_text = self.pledit_config.current;
        let is_expanded = ow >= OPTIONS_EXPANDED_WIDTH;

        let draw_expand_btn = |dst: &mut RgbaImage, bx: i32, by: i32, pressed: bool| {
            let bg = if pressed {
                blend_rgba(normal_bg, current_text, 35, 100)
            } else {
                blend_rgba(normal_bg, normal_text, 18, 100)
            };
            let hi = if pressed {
                blend_rgba(normal_bg, [0, 0, 0, 255], 50, 100)
            } else {
                blend_rgba(normal_bg, normal_text, 65, 100)
            };
            let lo = if pressed {
                blend_rgba(normal_bg, normal_text, 55, 100)
            } else {
                blend_rgba(normal_bg, [0, 0, 0, 255], 60, 100)
            };
            dst.fill_rect(bx, by, 9, 9, bg);
            dst.fill_rect(bx, by, 9, 1, hi);
            dst.fill_rect(bx, by, 1, 9, hi);
            dst.fill_rect(bx, by + 8, 9, 1, lo);
            dst.fill_rect(bx + 8, by, 1, 9, lo);
            let fg = if pressed { current_text } else { normal_text };
            // Horizontal bar (`-` when expanded, `+` when compact)
            dst.fill_rect(bx + 2, by + 4, 5, 1, fg);
            if !is_expanded {
                dst.fill_rect(bx + 4, by + 2, 1, 5, fg);
            }
        };

        if st.options_shaded {
            let mut shade = RgbaImage::new(ow, SHADE_HEIGHT, normal_bg);
            if self.pledit.width >= 149 && self.pledit.height >= 71 {
                shade.blit_sub(&self.pledit, 72, 42, 25, 14, 0, 0);
                let mut tx = 25i32;
                while tx < ow_i - 50 {
                    let tile_w = (ow_i - 50 - tx).min(25) as u32;
                    shade.blit_sub(&self.pledit, 72, 57, tile_w, 14, tx, 0);
                    tx += tile_w as i32;
                }
                let right_sy = if st.window_active { 42 } else { 57 };
                shade.blit_sub(&self.pledit, 99, right_sy, 50, 14, ow_i - 50, 0);
            } else {
                let top_y = if st.window_active { 0 } else { 21 };
                shade.blit_sub(&self.pledit, 0, top_y, 25, 14, 0, 0);
                for x in (25..(ow_i - 25)).step_by(25) {
                    shade.blit_sub(&self.pledit, 127, top_y, 25, 14, x, 0);
                }
                shade.blit_sub(&self.pledit, 153, top_y, 25, 14, ow_i - 25, 0);
            }
            draw_expand_btn(
                &mut shade,
                ow_i - 31,
                3,
                st.pressed == Some(ClassicHit::ToggleOptionsExpand),
            );
            draw_playlist_text_ellipsized(
                &mut shade,
                "ASTORIA OPTIONS",
                8,
                4,
                ow_i - 56,
                normal_text,
            );
            return (shade, (0, 0, 0, 0));
        }

        let oh = st.options_height.clamp(OPTIONS_MIN_HEIGHT, OPTIONS_MAX_HEIGHT);
        let oh_i = oh as i32;
        let bot_y = oh_i - 14;
        let mut img = RgbaImage::new(ow, oh, normal_bg);
        let top_y = if st.window_active { 0 } else { 21 };

        let use_gen = self
            .gen
            .as_ref()
            .is_some_and(|g| g.width >= 155 && g.height >= 86);

        let (inner_x0, inner_x1) = if let (true, Some(gen)) = (use_gen, self.gen.as_ref()) {
            img.blit_sub(gen, 0, top_y, 25, 20, 0, 0);
            let mut tx = 25i32;
            while tx < ow_i - 25 {
                let tile_w = (ow_i - 25 - tx).min(25) as u32;
                img.blit_sub(gen, 104, top_y, tile_w, 20, tx, 0);
                tx += tile_w as i32;
            }
            let title_x = (ow_i - 75) / 2;
            img.blit_sub(gen, 26, top_y, 25, 20, title_x, 0);
            img.blit_sub(gen, 52, top_y, 25, 20, title_x + 25, 0);
            img.blit_sub(gen, 78, top_y, 25, 20, title_x + 50, 0);
            img.blit_sub(gen, 130, top_y, 25, 20, ow_i - 25, 0);

            draw_expand_btn(
                &mut img,
                ow_i - 31,
                3,
                st.pressed == Some(ClassicHit::ToggleOptionsExpand),
            );
            if self.titlebar.width >= 18 && self.titlebar.height >= 27 {
                let sh_sx = if st.pressed == Some(ClassicHit::ToggleOptionsShade) {
                    9
                } else {
                    0
                };
                img.blit_sub(&self.titlebar, sh_sx, 18, 9, 9, ow_i - 21, 3);
            }
            if st.pressed == Some(ClassicHit::CloseOptions) {
                img.blit_sub(gen, 148, 42, 9, 9, ow_i - 11, 3);
            }

            let mut ty = 20i32;
            while ty < bot_y {
                let tile_h = (bot_y - ty).min(29) as u32;
                img.blit_sub(gen, 127, 42, 11, tile_h, 0, ty);
                img.blit_sub(gen, 139, 42, 8, tile_h, ow_i - 8, ty);
                ty += tile_h as i32;
            }

            img.blit_sub(gen, 0, 42, 125, 14, 0, bot_y);
            let mut bx = 125i32;
            while bx < ow_i - 125 {
                let tile_w = (ow_i - 125 - bx).min(25) as u32;
                img.blit_sub(gen, 127, 72, tile_w, 14, bx, bot_y);
                bx += tile_w as i32;
            }
            img.blit_sub(gen, 0, 57, 125, 14, ow_i - 125, bot_y);
            (11i32, ow_i - 8)
        } else {
            img.blit_sub(&self.pledit, 0, top_y, 25, 20, 0, 0);
            let mut tx = 25i32;
            while tx < ow_i - 25 {
                let tile_w = (ow_i - 25 - tx).min(25) as u32;
                img.blit_sub(&self.pledit, 127, top_y, tile_w, 20, tx, 0);
                tx += tile_w as i32;
            }
            img.blit_sub(&self.pledit, 153, top_y, 25, 20, ow_i - 25, 0);
            draw_expand_btn(
                &mut img,
                ow_i - 31,
                3,
                st.pressed == Some(ClassicHit::ToggleOptionsExpand),
            );
            if st.pressed == Some(ClassicHit::ToggleOptionsShade) && self.pledit.width >= 71 {
                img.blit_sub(&self.pledit, 62, 42, 9, 9, ow_i - 21, 3);
            } else if st.pressed == Some(ClassicHit::CloseOptions) && self.pledit.width >= 61 {
                img.blit_sub(&self.pledit, 52, 42, 9, 9, ow_i - 11, 3);
            }
            let mut ty = 20i32;
            while ty < bot_y {
                let tile_h = (bot_y - ty).min(29) as u32;
                img.blit_sub(&self.pledit, 0, 42, 12, tile_h, 0, ty);
                img.blit_sub(&self.pledit, 43, 42, 8, tile_h, ow_i - 8, ty);
                ty += tile_h as i32;
            }
            let mut bx = 0i32;
            while bx < ow_i {
                let tile_w = (ow_i - bx).min(25) as u32;
                if self.pledit.width >= 204 {
                    img.blit_sub(&self.pledit, 179, 24, tile_w, 14, bx, bot_y);
                } else {
                    img.blit_sub(&self.pledit, 127, top_y, tile_w, 14, bx, bot_y);
                }
                bx += tile_w as i32;
            }
            (12i32, ow_i - 8)
        };

        // Crisp centered "OPTIONS" title pill in top bar
        let lbl = "OPTIONS";
        let lbl_w = measure_playlist_text(lbl);
        let pill_w = lbl_w + 12;
        let pill_x = ((ow_i - pill_w) / 2).min(ow_i - 36 - pill_w).max(26);
        img.fill_rect(pill_x, 5, pill_w, 10, normal_bg);
        img.draw_rect_outline(
            pill_x,
            5,
            pill_w,
            10,
            blend_rgba(normal_bg, normal_text, 40, 100),
        );
        draw_playlist_text(
            &mut img,
            lbl,
            pill_x + 6,
            7,
            pill_x + pill_w - 2,
            current_text,
        );

        let inner_w = (inner_x1 - inner_x0).max(80);
        let inner_h = (bot_y - 20).max(40);
        img.fill_rect(inner_x0, 20, inner_w, inner_h, normal_bg);

        (img, (inner_x0, 20, inner_w, inner_h))
    }

    fn render_composite_opts(
        &self,
        st: &ClassicRenderState,
        draw_live_vis: bool,
        draw_marquee: bool,
    ) -> RgbaImage {
        if st.shade_mode {
            return self.render_main_window_opts(st, draw_live_vis, draw_marquee);
        }

        let total_h = self.logical_height(st);
        let mut canvas = RgbaImage::new(WINAMP_WIDTH, total_h, [0, 0, 0, 0]);

        let main = self.render_main_window_opts(st, draw_live_vis, draw_marquee);
        canvas.blit_sub(&main, 0, 0, WINAMP_WIDTH, MAIN_HEIGHT, 0, 0);

        let mut y_cursor = MAIN_HEIGHT as i32;

        if st.show_eq {
            let eq = self.render_eq_window(st);
            canvas.blit_sub(&eq, 0, 0, WINAMP_WIDTH, EQ_HEIGHT, 0, y_cursor);
            y_cursor += EQ_HEIGHT as i32;
        }

        if st.show_pl {
            let pl = self.render_playlist_window(st);
            let pl_h = pl.height;
            canvas.blit_sub(&pl, 0, 0, WINAMP_WIDTH, pl_h, 0, y_cursor);
        }

        canvas
    }

    /// Converts an `RgbaImage` row-by-row into packed little-endian `0xAARRGGBB` BGRA `u32`
    /// pixels inside `dst_bgra` with zero heap allocations.
    pub fn blit_rgba_to_bgra(src: &RgbaImage, dst_bgra: &mut [u32], dst_stride_px: usize) {
        if src.width == 0 || src.height == 0 || dst_stride_px == 0 {
            return;
        }
        let copy_w = (src.width as usize).min(dst_stride_px);
        let src_row_bytes = (src.width as usize) * 4;
        for y in 0..src.height as usize {
            let Some(dst_start) = y.checked_mul(dst_stride_px) else {
                break;
            };
            if dst_start >= dst_bgra.len() {
                break;
            }
            let avail_w = (dst_bgra.len() - dst_start).min(copy_w);
            let src_start = y * src_row_bytes;
            let src_slice = &src.pixels[src_start..src_start + avail_w * 4];
            let dst_slice = &mut dst_bgra[dst_start..dst_start + avail_w];
            for (dst_px, src_px) in dst_slice.iter_mut().zip(src_slice.chunks_exact(4)) {
                *dst_px = rgba_to_bgra_u32([src_px[0], src_px[1], src_px[2], src_px[3]]);
            }
        }
    }

    /// Draws the 76x16 Winamp visualizer (background + 2px dotted grid + 19-bar `VISCOLOR.TXT`
    /// spectrum with peak dots OR 76-sample oscilloscope) directly into `dst_bgra` in-place
    /// with zero heap allocations.
    #[allow(clippy::too_many_arguments)]
    pub fn blit_vis_bgra(
        &self,
        mode: ClassicVisMode,
        bars: &[f32; 19],
        peaks: &[f32; 19],
        osc: &[f32; 76],
        dst_bgra: &mut [u32],
        dst_stride_px: usize,
        dst_x: usize,
        dst_y: usize,
    ) {
        if dst_stride_px == 0 || dst_x >= dst_stride_px {
            return;
        }
        let vis_w = VIS_WIDTH as usize;
        let vis_h = VIS_HEIGHT as usize;
        let bg = rgba_to_bgra_u32(self.vis_colors.colors[0]);
        let dot = rgba_to_bgra_u32(self.vis_colors.colors[1]);
        let max_w = (dst_stride_px - dst_x).min(vis_w);

        for dy in 0..vis_h {
            let Some(row_base) = (dst_y + dy)
                .checked_mul(dst_stride_px)
                .and_then(|r| r.checked_add(dst_x))
            else {
                break;
            };
            if row_base >= dst_bgra.len() {
                break;
            }
            let w = (dst_bgra.len() - row_base).min(max_w);
            let row = &mut dst_bgra[row_base..row_base + w];
            row.fill(bg);
            if dy & 1 == 0 {
                let mut dx = 0;
                while dx < w {
                    row[dx] = dot;
                    dx += 2;
                }
            }
        }

        match mode {
            ClassicVisMode::Spectrum => {
                let pk_col = rgba_to_bgra_u32(self.vis_colors.colors[23]);
                for (i, (&val, &peak)) in bars.iter().zip(peaks.iter()).enumerate() {
                    let bx = dst_x + i * 4;
                    let v = if val.is_finite() { val.clamp(0.0, 1.0) } else { 0.0 };
                    let bh = ((v * 16.0).round() as usize).min(16);
                    for row in 0..bh {
                        let py = dst_y + 15usize.saturating_sub(row);
                        let c_idx = 17usize.saturating_sub(row).clamp(2, 17);
                        let col = rgba_to_bgra_u32(self.vis_colors.colors[c_idx]);
                        for dx in 0..3 {
                            put_bgra(dst_bgra, dst_stride_px, bx + dx, py, col);
                        }
                    }
                    let p = if peak.is_finite() { peak.clamp(0.0, 1.0) } else { 0.0 };
                    let ph = ((p * 15.0).round() as usize).min(15);
                    let py = dst_y + 15usize.saturating_sub(ph);
                    for dx in 0..3 {
                        put_bgra(dst_bgra, dst_stride_px, bx + dx, py, pk_col);
                    }
                }
            }
            ClassicVisMode::Oscilloscope => {
                for (i, &sample) in osc.iter().enumerate() {
                    let s = if sample.is_finite() {
                        sample.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    };
                    let y_off = (((1.0 - s) * 7.5).round() as usize).min(15);
                    let py = dst_y + y_off;
                    let dist = (s.abs() * 4.0).round() as usize;
                    let col = rgba_to_bgra_u32(self.vis_colors.colors[18 + dist.min(4)]);
                    put_bgra(dst_bgra, dst_stride_px, dst_x + i, py, col);
                }
            }
            ClassicVisMode::Off => {}
        }
    }

    /// Draws the 154x6 Winamp `TEXT.BMP` marquee strip directly into `dst_bgra` in-place
    /// with zero heap allocations, clearing the well with the skin's marquee background
    /// sampled from `MAIN.BMP` at `(111, 27)` (falling back to black).
    pub fn blit_marquee_bgra(
        &self,
        text: &str,
        pixel_offset: usize,
        dst_bgra: &mut [u32],
        dst_stride_px: usize,
        dst_x: usize,
        dst_y: usize,
    ) {
        const SEP: &str = "  ***  ";
        if dst_stride_px == 0 || dst_x >= dst_stride_px {
            return;
        }
        let slot_w = MARQUEE_WIDTH as usize;
        let slot_h = MARQUEE_HEIGHT as usize;

        let bg_rgba = if self.main.width > MARQUEE_X && self.main.height > MARQUEE_Y {
            let px = self.main.get_pixel(MARQUEE_X, MARQUEE_Y);
            if px[3] > 0 {
                [px[0], px[1], px[2], 255]
            } else {
                [0, 0, 0, 255]
            }
        } else {
            [0, 0, 0, 255]
        };
        let bg_u32 = rgba_to_bgra_u32(bg_rgba);
        let clear_w = (dst_stride_px - dst_x).min(slot_w);
        for row in 0..slot_h {
            let Some(dst_off) = (dst_y + row)
                .checked_mul(dst_stride_px)
                .and_then(|r| r.checked_add(dst_x))
            else {
                break;
            };
            if dst_off >= dst_bgra.len() {
                break;
            }
            let span = clear_w.min(dst_bgra.len() - dst_off);
            dst_bgra[dst_off..dst_off + span].fill(bg_u32);
        }

        let char_count = text.chars().count();
        if char_count == 0 {
            return;
        }

        if char_count * 5 <= slot_w {
            let mut dx = 0usize;
            for ch in text.chars() {
                let rem = slot_w.saturating_sub(dx).min(5);
                if rem == 0 {
                    break;
                }
                let (gx, gy) = glyph_coords(ch, self.text.height);
                blit_rgba_sub_to_bgra(
                    &self.text,
                    gx,
                    gy,
                    rem as u32,
                    MARQUEE_HEIGHT,
                    dst_bgra,
                    dst_stride_px,
                    dst_x + dx,
                    dst_y,
                );
                dx += 5;
            }
            return;
        }

        let total_chars = char_count + SEP.len();
        let total_px = total_chars * 5;
        let px_off = pixel_offset % total_px;
        let start_char = px_off / 5;
        let sub_x = (px_off % 5) as u32;

        let mut iter = text.chars().chain(SEP.chars()).cycle().skip(start_char);
        let mut drawn = 0usize;

        if let Some(first_ch) = iter.next() {
            let (gx, gy) = glyph_coords(first_ch, self.text.height);
            let first_w = (5 - sub_x).min(MARQUEE_WIDTH);
            blit_rgba_sub_to_bgra(
                &self.text,
                gx + sub_x,
                gy,
                first_w,
                MARQUEE_HEIGHT,
                dst_bgra,
                dst_stride_px,
                dst_x,
                dst_y,
            );
            drawn += first_w as usize;
        }

        while drawn < slot_w {
            let Some(ch) = iter.next() else {
                break;
            };
            let rem = (slot_w - drawn).min(5);
            let (gx, gy) = glyph_coords(ch, self.text.height);
            blit_rgba_sub_to_bgra(
                &self.text,
                gx,
                gy,
                rem as u32,
                MARQUEE_HEIGHT,
                dst_bgra,
                dst_stride_px,
                dst_x + drawn,
                dst_y,
            );
            drawn += rem;
        }
    }

    /// Returns the pre-rasterized `REGION.TXT` opacity mask `(mask_bytes, width, height)`
    /// for a given Winamp window module, or `None` when the window is rectangular.
    pub fn region_mask_for(
        &self,
        kind: WinampWindowKind,
        shade_mode: bool,
    ) -> Option<(&[u8], u32, u32)> {
        match kind {
            WinampWindowKind::Main => {
                if shade_mode {
                    self.region_mask_shade
                        .as_deref()
                        .map(|m| (m, WINAMP_WIDTH, SHADE_HEIGHT))
                } else {
                    self.region_mask_normal
                        .as_deref()
                        .map(|m| (m, WINAMP_WIDTH, MAIN_HEIGHT))
                }
            }
            WinampWindowKind::Eq => {
                if shade_mode {
                    None
                } else {
                    self.region_mask_eq
                        .as_deref()
                        .map(|m| (m, WINAMP_WIDTH, EQ_HEIGHT))
                }
            }
            WinampWindowKind::Playlist | WinampWindowKind::Lyrics | WinampWindowKind::Options => {
                None
            }
        }
    }

    /// Maps a logical 1x Winamp pixel coordinate `(x, y)` to a clickable Classic control.
    pub fn hit_test(&self, st: &ClassicRenderState, x: f32, y: f32) -> Option<ClassicHit> {
        self.hit_test_with_rect(st, x, y).map(|(hit, _)| hit)
    }

    /// Maps a local 1x pixel coordinate `(x, y)` inside an individual Winamp window
    /// (`Main`, `Eq`, or `Playlist`) to a clickable Classic control.
    pub fn hit_test_window(
        &self,
        kind: WinampWindowKind,
        st: &ClassicRenderState,
        x: f32,
        y: f32,
    ) -> Option<ClassicHit> {
        self.hit_test_window_with_rect(kind, st, x, y).map(|(hit, _)| hit)
    }

    /// Maps a local 1x pixel coordinate `(x, y)` (`x: 0..275`, `y: 0..win_h`) inside an
    /// independent Winamp window module (`Main`, `Eq`, or `Playlist`) to a clickable control
    /// and its local `(x, y, w, h)` bounding box.
    ///
    /// Includes titlebar `DragWindow` hits on `Eq` (`y: 0..14`, excluding `[X]`) and
    /// `Playlist` (`y: 0..20`, excluding `[X]`) so each module can be dragged and docked.
    pub fn hit_test_window_with_rect(
        &self,
        kind: WinampWindowKind,
        st: &ClassicRenderState,
        x: f32,
        y: f32,
    ) -> Option<(ClassicHit, (f32, f32, f32, f32))> {
        match kind {
            WinampWindowKind::Main => self.hit_test_main_local(st, x, y),
            WinampWindowKind::Eq => self.hit_test_eq_local(st, x, y, true),
            WinampWindowKind::Playlist => self.hit_test_playlist_local(st, x, y, true),
            WinampWindowKind::Lyrics => self.hit_test_lyrics_local(st, x, y, true),
            WinampWindowKind::Options => self.hit_test_options_local(st, x, y, true),
        }
    }

    /// Maps a logical 1x Winamp pixel coordinate `(x, y)` to a clickable Classic control
    /// together with the exact `(x, y, w, h)` bounding box of the specific region matched
    /// under `(x, y)` (distinguishing duplicate controls such as Playlist mini-transport,
    /// EQ/PL close buttons, Clutterbar O/V, and Main lightning-bolt menu).
    pub fn hit_test_with_rect(
        &self,
        st: &ClassicRenderState,
        x: f32,
        y: f32,
    ) -> Option<(ClassicHit, (f32, f32, f32, f32))> {
        if !(0.0..WINAMP_WIDTH as f32).contains(&x) || !y.is_finite() || y < 0.0 {
            return None;
        }
        let yi = y as i32;

        if st.shade_mode {
            return self.hit_test_main_local(st, x, y);
        }

        // Main window (0..116)
        if yi < MAIN_HEIGHT as i32 {
            return self.hit_test_main_local(st, x, y);
        }

        let mut y_cursor = MAIN_HEIGHT as i32;

        // Equalizer window
        if st.show_eq {
            if yi >= y_cursor && yi < y_cursor + EQ_HEIGHT as i32 {
                let eq_y = y_cursor as f32;
                return self
                    .hit_test_eq_local(st, x, y - eq_y, false)
                    .map(|(hit, (rx, ry, rw, rh))| (hit, (rx, ry + eq_y, rw, rh)));
            }
            y_cursor += EQ_HEIGHT as i32;
        }

        // Playlist window (smooth height in PL_MIN_HEIGHT..=PL_MAX_HEIGHT)
        if st.show_pl {
            let pl_h_i = st.pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT) as i32;
            if yi >= y_cursor && yi < y_cursor + pl_h_i {
                let pl_y = y_cursor as f32;
                return self
                    .hit_test_playlist_local(st, x, y - pl_y, false)
                    .map(|(hit, (rx, ry, rw, rh))| (hit, (rx, ry + pl_y, rw, rh)));
            }
        }

        None
    }

    fn hit_test_main_local(
        &self,
        st: &ClassicRenderState,
        x: f32,
        y: f32,
    ) -> Option<(ClassicHit, (f32, f32, f32, f32))> {
        if !(0.0..WINAMP_WIDTH as f32).contains(&x) || !y.is_finite() || y < 0.0 {
            return None;
        }
        let xi = x as i32;
        let yi = y as i32;

        if st.shade_mode {
            if yi >= SHADE_HEIGHT as i32 {
                return None;
            }
            if xi >= 6 && xi <= 15 && yi >= 2 && yi <= 12 {
                return Some((ClassicHit::MainMenu, (6.0, 2.0, 10.0, 11.0)));
            }
            if xi >= 125 && xi <= 157 && yi >= 2 && yi <= 12 {
                return Some((ClassicHit::ToggleTimeMode, (125.0, 2.0, 33.0, 11.0)));
            }
            if yi >= 2 && yi <= 12 {
                if xi >= 168 && xi < 176 {
                    return Some((ClassicHit::Prev, (168.0, 2.0, 8.0, 11.0)));
                }
                if xi >= 176 && xi < 185 {
                    return Some((ClassicHit::Play, (176.0, 2.0, 9.0, 11.0)));
                }
                if xi >= 185 && xi < 194 {
                    return Some((ClassicHit::Pause, (185.0, 2.0, 9.0, 11.0)));
                }
                if xi >= 194 && xi < 203 {
                    return Some((ClassicHit::Stop, (194.0, 2.0, 9.0, 11.0)));
                }
                if xi >= 203 && xi < 212 {
                    return Some((ClassicHit::Next, (203.0, 2.0, 9.0, 11.0)));
                }
                if xi >= 212 && xi < 222 {
                    return Some((ClassicHit::Eject, (212.0, 2.0, 10.0, 11.0)));
                }
            }
            if xi >= 244 && xi <= 253 && yi >= 2 && yi <= 12 {
                return Some((ClassicHit::MinimizeWindow, (244.0, 2.0, 10.0, 11.0)));
            }
            if xi >= 254 && xi <= 263 && yi >= 2 && yi <= 12 {
                return Some((ClassicHit::ToggleShade, (254.0, 2.0, 10.0, 11.0)));
            }
            if xi >= 264 && xi <= 273 && yi >= 2 && yi <= 12 {
                return Some((ClassicHit::CloseWindow, (264.0, 2.0, 10.0, 11.0)));
            }
            return Some((
                ClassicHit::DragWindow,
                (0.0, 0.0, WINAMP_WIDTH as f32, SHADE_HEIGHT as f32),
            ));
        }

        if yi >= MAIN_HEIGHT as i32 {
            return None;
        }

        // Native Winamp TITLEBAR.BMP buttons & drag region (y = 0..14)
        if yi < 14 {
            if xi >= 6 && xi <= 15 && yi >= 3 && yi <= 11 {
                return Some((ClassicHit::MainMenu, (6.0, 3.0, 10.0, 9.0)));
            }
            if xi >= 244 && xi <= 253 && yi >= 2 && yi <= 11 {
                return Some((ClassicHit::MinimizeWindow, (244.0, 2.0, 10.0, 10.0)));
            }
            if xi >= 254 && xi <= 263 && yi >= 2 && yi <= 11 {
                return Some((ClassicHit::ToggleShade, (254.0, 2.0, 10.0, 10.0)));
            }
            if xi >= 264 && xi <= 273 && yi >= 2 && yi <= 11 {
                return Some((ClassicHit::CloseWindow, (264.0, 2.0, 10.0, 10.0)));
            }
            return Some((ClassicHit::DragWindow, (0.0, 0.0, WINAMP_WIDTH as f32, 14.0)));
        }
        // Clutterbar O A I D V at (10..18, 22..65)
        if xi >= 10 && xi < 18 && yi >= 22 && yi < 65 {
            if yi < 31 {
                return Some((ClassicHit::ClutterOptions, (10.0, 22.0, 8.0, 9.0)));
            }
            if yi < 39 {
                return Some((ClassicHit::ClutterAlwaysOnTop, (10.0, 31.0, 8.0, 8.0)));
            }
            if yi < 47 {
                return Some((ClassicHit::ClutterInfo, (10.0, 39.0, 8.0, 8.0)));
            }
            if yi < 55 {
                return Some((ClassicHit::ClutterDoubleSize, (10.0, 47.0, 8.0, 8.0)));
            }
            return Some((ClassicHit::ToggleVis, (10.0, 55.0, 8.0, 10.0)));
        }
        // LCD clock (36..99, 26..39) toggles elapsed vs remaining time
        if xi >= 36 && xi <= 99 && yi >= 26 && yi <= 39 {
            return Some((ClassicHit::ToggleTimeMode, (36.0, 26.0, 64.0, 14.0)));
        }
        // Mono / Stereo toggles (212..239 -> mono, 239..268 -> stereo, y=41..53)
        if yi >= 41 && yi < 53 {
            if xi >= 212 && xi < 239 {
                return Some((ClassicHit::SetMono(true), (212.0, 41.0, 27.0, 12.0)));
            }
            if xi >= 239 && xi < 268 {
                return Some((ClassicHit::SetMono(false), (239.0, 41.0, 29.0, 12.0)));
            }
        }
        // Visualizer well (24..100, 43..59)
        if xi >= 24 && xi <= 100 && yi >= 43 && yi <= 59 {
            return Some((ClassicHit::ToggleVis, (24.0, 43.0, 76.0, 16.0)));
        }
        // Volume (107..175, 57..70)
        if xi >= 107 && xi <= 175 && yi >= 56 && yi <= 70 {
            let frac = volume_slider_from_x(x);
            return Some((ClassicHit::Volume(frac), (107.0, 56.0, 68.0, 14.0)));
        }
        // Balance (177..215, 57..70)
        if xi >= 177 && xi <= 215 && yi >= 56 && yi <= 70 {
            let frac = balance_slider_from_x(x);
            return Some((ClassicHit::Balance(frac), (177.0, 56.0, 38.0, 14.0)));
        }
        // EQ / PL buttons
        if xi >= 219 && xi < 242 && yi >= 58 && yi <= 70 {
            return Some((ClassicHit::ToggleEq, (219.0, 58.0, 23.0, 12.0)));
        }
        if xi >= 242 && xi < 265 && yi >= 58 && yi <= 70 {
            return Some((ClassicHit::TogglePl, (242.0, 58.0, 23.0, 12.0)));
        }
        // Seekbar (16..264, 72..82)
        if xi >= 16 && xi <= 264 && yi >= 71 && yi <= 83 {
            let frac = seek_slider_from_x(x);
            return Some((ClassicHit::Seek(frac), (16.0, 71.0, 248.0, 12.0)));
        }
        // Bottom-right uniform resize grip when Main is the bottom-most visible window
        if !st.show_eq
            && !st.show_pl
            && xi >= 256
            && xi < WINAMP_WIDTH as i32
            && yi >= MAIN_HEIGHT as i32 - 16
            && yi < MAIN_HEIGHT as i32
        {
            return Some((
                ClassicHit::ResizeGrip,
                (256.0, MAIN_HEIGHT as f32 - 16.0, 19.0, 16.0),
            ));
        }
        // Transport buttons & bottom-right logo (y=88..106)
        if yi >= 88 && yi <= 106 {
            if xi >= 16 && xi < 39 {
                return Some((ClassicHit::Prev, (16.0, 88.0, 23.0, 18.0)));
            }
            if xi >= 39 && xi < 62 {
                return Some((ClassicHit::Play, (39.0, 88.0, 23.0, 18.0)));
            }
            if xi >= 62 && xi < 85 {
                return Some((ClassicHit::Pause, (62.0, 88.0, 23.0, 18.0)));
            }
            if xi >= 85 && xi < 108 {
                return Some((ClassicHit::Stop, (85.0, 88.0, 23.0, 18.0)));
            }
            if xi >= 108 && xi < 130 {
                return Some((ClassicHit::Next, (108.0, 88.0, 22.0, 18.0)));
            }
            if xi >= 136 && xi < 158 {
                return Some((ClassicHit::Eject, (136.0, 88.0, 22.0, 18.0)));
            }
            if xi >= 164 && xi < 210 {
                return Some((ClassicHit::Shuffle, (164.0, 88.0, 46.0, 18.0)));
            }
            if xi >= 210 && xi < 238 {
                return Some((ClassicHit::Repeat, (210.0, 88.0, 28.0, 18.0)));
            }
            if xi >= 250 && xi <= 268 {
                return Some((ClassicHit::MainMenu, (250.0, 88.0, 19.0, 18.0)));
            }
        }
        None
    }

    fn hit_test_eq_local(
        &self,
        st: &ClassicRenderState,
        x: f32,
        y: f32,
        allow_titlebar_drag: bool,
    ) -> Option<(ClassicHit, (f32, f32, f32, f32))> {
        let eq_h = if st.eq_shaded { SHADE_HEIGHT } else { EQ_HEIGHT };
        if !(0.0..WINAMP_WIDTH as f32).contains(&x) || !(0.0..eq_h as f32).contains(&y) {
            return None;
        }
        let xi = x as i32;
        let ey = y as i32;

        if ey < 14 {
            if xi >= 254 && xi <= 263 && ey >= 3 && ey <= 11 {
                return Some((ClassicHit::ToggleEqShade, (254.0, 3.0, 10.0, 9.0)));
            }
            if xi >= 264 && xi <= 273 && ey >= 3 && ey <= 11 {
                return Some((ClassicHit::ToggleEq, (264.0, 3.0, 10.0, 9.0)));
            }
            if allow_titlebar_drag {
                return Some((ClassicHit::DragWindow, (0.0, 0.0, WINAMP_WIDTH as f32, 14.0)));
            }
            return None;
        }
        if st.eq_shaded {
            return None;
        }
        if !st.show_pl
            && xi >= 256
            && xi < WINAMP_WIDTH as i32
            && ey >= EQ_HEIGHT as i32 - 18
            && ey < EQ_HEIGHT as i32
        {
            return Some((
                ClassicHit::ResizeGrip,
                (256.0, EQ_HEIGHT as f32 - 18.0, 19.0, 18.0),
            ));
        }
        if xi >= 14 && xi < 39 && ey >= 18 && ey <= 30 {
            return Some((ClassicHit::EqToggleOn, (14.0, 18.0, 25.0, 12.0)));
        }
        if xi >= 39 && xi < 72 && ey >= 18 && ey <= 30 {
            return Some((ClassicHit::EqToggleAuto, (39.0, 18.0, 33.0, 12.0)));
        }
        if xi >= 217 && xi < 261 && ey >= 18 && ey <= 30 {
            return Some((ClassicHit::EqPresets, (217.0, 18.0, 44.0, 12.0)));
        }
        if ey >= 38 && ey <= 101 {
            let db = eq_slider_db_from_y(y);
            if xi >= 20 && xi <= 36 {
                return Some((ClassicHit::EqPreamp(db), (21.0, 38.0, 14.0, 63.0)));
            }
            for band in 0..10 {
                let bx = 78 + (band as i32) * 18;
                if xi >= bx - 2 && xi <= bx + 15 {
                    return Some((
                        ClassicHit::EqBand(band, db),
                        (bx as f32, 38.0, 14.0, 63.0),
                    ));
                }
            }
        }
        None
    }

    fn hit_test_playlist_local(
        &self,
        st: &ClassicRenderState,
        x: f32,
        y: f32,
        allow_titlebar_drag: bool,
    ) -> Option<(ClassicHit, (f32, f32, f32, f32))> {
        let pl_w = snap_pl_width(st.pl_width);
        let pl_w_i = pl_w as i32;
        let pl_w_f = pl_w as f32;
        if st.pl_shaded {
            if !(0.0..pl_w_f).contains(&x) || !(0.0..SHADE_HEIGHT as f32).contains(&y) {
                return None;
            }
            let xi = x as i32;
            let py = y as i32;
            if xi >= pl_w_i - 21 && xi <= pl_w_i - 12 && py >= 2 && py <= 12 {
                return Some((
                    ClassicHit::TogglePlShade,
                    ((pl_w_i - 21) as f32, 2.0, 10.0, 10.0),
                ));
            }
            if xi >= pl_w_i - 11 && xi <= pl_w_i - 2 && py >= 2 && py <= 12 {
                return Some((
                    ClassicHit::TogglePl,
                    ((pl_w_i - 11) as f32, 2.0, 10.0, 10.0),
                ));
            }
            if allow_titlebar_drag {
                return Some((ClassicHit::DragWindow, (0.0, 0.0, pl_w_f, SHADE_HEIGHT as f32)));
            }
            return None;
        }

        let pl_h = st.pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT);
        if !(0.0..pl_w_f).contains(&x) || !(0.0..pl_h as f32).contains(&y) {
            return None;
        }
        let xi = x as i32;
        let py = y as i32;
        let pl_h_i = pl_h as i32;
        let bot_y = pl_h_i - 38;
        let by = py - bot_y;
        let pl_bot_y = bot_y as f32;
        let inner_x0 = 12i32;
        let inner_x1 = pl_w_i - 20;
        let inner_w_f = (inner_x1 - inner_x0) as f32;
        let right_dx = pl_w_i - WINAMP_WIDTH as i32;
        let rdx_f = right_dx as f32;

        if py < 20 {
            if xi >= pl_w_i - 21 && xi <= pl_w_i - 12 && py >= 3 && py <= 11 {
                return Some((
                    ClassicHit::TogglePlShade,
                    ((pl_w_i - 21) as f32, 3.0, 10.0, 9.0),
                ));
            }
            if xi >= pl_w_i - 11 && xi <= pl_w_i - 2 && py >= 3 && py <= 11 {
                return Some((
                    ClassicHit::TogglePl,
                    ((pl_w_i - 11) as f32, 3.0, 10.0, 9.0),
                ));
            }
            if allow_titlebar_drag {
                return Some((ClassicHit::DragWindow, (0.0, 0.0, pl_w_f, 20.0)));
            }
            return None;
        }
        // Bottom-right Winamp tiled corner resize handle (resizes width + height in 25x29 tiles)
        if xi >= pl_w_i - 19 && xi < pl_w_i && py >= pl_h_i - 18 && py < pl_h_i {
            let hit = if allow_titlebar_drag {
                ClassicHit::ResizePlCorner
            } else {
                ClassicHit::ResizeGrip
            };
            return Some((hit, ((pl_w_i - 19) as f32, (pl_h_i - 18) as f32, 19.0, 18.0)));
        }
        // Bottom edge vertical Playlist stretch handle
        if xi >= 0 && xi < pl_w_i - 19 && py >= pl_h_i - 5 && py < pl_h_i {
            return Some((
                ClassicHit::ResizePlHeight,
                (0.0, (pl_h_i - 5) as f32, (pl_w_i - 19) as f32, 5.0),
            ));
        }
        // Playlist scrollbar track + thumb
        let has_radio_chips = pl_radio_chips_visible(st);
        let total_rows = st.playlist_total_rows.max(st.playlist_rows.len());
        if xi >= pl_w_i - 17 && xi <= pl_w_i - 5 && py >= 20 && py < bot_y {
            let thumb_y = playlist_thumb_y(
                total_rows,
                st.playlist_scroll,
                pl_h,
                st.pl_nav_enabled,
                has_radio_chips,
            );
            let delta = if py < thumb_y {
                -3
            } else if py >= thumb_y + 18 {
                3
            } else if py < thumb_y + 9 {
                -1
            } else {
                1
            };
            return Some((
                ClassicHit::PlaylistScroll(delta),
                ((pl_w_i - 17) as f32, 20.0, 12.0, (bot_y - 20) as f32),
            ));
        }
        // Playlist bottom-right scroll arrows
        if xi >= pl_w_i - 17 && xi <= pl_w_i - 5 && by >= 1 && by <= 19 {
            return if by <= 9 {
                Some((
                    ClassicHit::PlaylistScroll(-1),
                    ((pl_w_i - 17) as f32, pl_bot_y + 1.0, 12.0, 9.0),
                ))
            } else {
                Some((
                    ClassicHit::PlaylistScroll(1),
                    ((pl_w_i - 17) as f32, pl_bot_y + 10.0, 12.0, 10.0),
                ))
            };
        }
        // Playlist bottom action buttons: ADD, REM, SEL, MISC (left cap), LIST OPTS (right cap)
        if by >= 8 && by <= 29 {
            if xi >= 11 && xi <= 36 {
                return Some((ClassicHit::PlAdd, (11.0, pl_bot_y + 8.0, 26.0, 22.0)));
            }
            if xi >= 40 && xi <= 65 {
                return Some((ClassicHit::PlRem, (40.0, pl_bot_y + 8.0, 26.0, 22.0)));
            }
            if xi >= 69 && xi <= 94 {
                return Some((ClassicHit::PlSel, (69.0, pl_bot_y + 8.0, 26.0, 22.0)));
            }
            if xi >= 98 && xi <= 123 {
                return Some((ClassicHit::PlMisc, (98.0, pl_bot_y + 8.0, 26.0, 22.0)));
            }
            if xi >= 225 + right_dx && xi < 256 + right_dx {
                return Some((
                    ClassicHit::PlListOpts,
                    (225.0 + rdx_f, pl_bot_y + 8.0, 31.0, 22.0),
                ));
            }
        }
        // Playlist bottom mini transport controls and mini-clock (right cap)
        if by >= 20 && by <= 32 {
            let rx = xi - right_dx;
            if rx >= 133 && rx < 142 {
                return Some((ClassicHit::Prev, (133.0 + rdx_f, pl_bot_y + 20.0, 9.0, 13.0)));
            }
            if rx >= 142 && rx < 151 {
                return Some((ClassicHit::Play, (142.0 + rdx_f, pl_bot_y + 20.0, 9.0, 13.0)));
            }
            if rx >= 151 && rx < 160 {
                return Some((ClassicHit::Pause, (151.0 + rdx_f, pl_bot_y + 20.0, 9.0, 13.0)));
            }
            if rx >= 160 && rx < 169 {
                return Some((ClassicHit::Stop, (160.0 + rdx_f, pl_bot_y + 20.0, 9.0, 13.0)));
            }
            if rx >= 169 && rx < 178 {
                return Some((ClassicHit::Next, (169.0 + rdx_f, pl_bot_y + 20.0, 9.0, 13.0)));
            }
            if rx >= 178 && rx < 187 {
                return Some((ClassicHit::Eject, (178.0 + rdx_f, pl_bot_y + 20.0, 9.0, 13.0)));
            }
            if rx >= 188 && rx <= 222 {
                return Some((
                    ClassicHit::ToggleTimeMode,
                    (188.0 + rdx_f, pl_bot_y + 20.0, 35.0, 13.0),
                ));
            }
        }
        if xi >= inner_x0 && xi <= inner_x1 {
            if st.pl_nav_enabled {
                // Top Nav Strip (py=20..31)
                if py >= 20 && py < 31 {
                    if st.pl_breadcrumb.is_some() {
                        if xi <= 30 {
                            return Some((
                                ClassicHit::PlBreadcrumbBack,
                                (12.0, 20.0, 18.0, 11.0),
                            ));
                        }
                        if xi >= inner_x1 - 33 {
                            return Some((
                                ClassicHit::PlBreadcrumbPlayAll,
                                ((inner_x1 - 32) as f32, 20.0, 32.0, 11.0),
                            ));
                        }
                        return None;
                    }
                    let (tab, x0, x1) = hit_test_pl_tab(xi, pl_w, st.pl_has_radio);
                    return Some((
                        ClassicHit::PlTab(tab),
                        (x0 as f32, 20.0, (x1 - x0) as f32, 11.0),
                    ));
                }
                // Bottom Inline Search/Filter Bar + [LYR] and [DEV]/[JAM] pills (py=(pl_h - 50)..(pl_h - 38))
                let search_top = pl_h_i - 50;
                if py >= search_top && py < bot_y {
                    let sy = search_top as f32;
                    let is_global_search =
                        st.pl_active_tab == ClassicPlTab::Search && st.pl_breadcrumb.is_none();
                    let bar = pl_search_bar_layout(
                        inner_x0,
                        inner_x1,
                        is_global_search,
                        !st.pl_search_text.is_empty(),
                    );
                    if xi >= bar.dev_x0 {
                        return Some((
                            ClassicHit::PlQuickConnect,
                            (bar.dev_x0 as f32, sy, (bar.dev_x1 - bar.dev_x0) as f32, 12.0),
                        ));
                    }
                    if xi >= bar.lyr_x0 {
                        return Some((
                            ClassicHit::PlQuickLyrics,
                            (bar.lyr_x0 as f32, sy, (bar.lyr_x1 - bar.lyr_x0) as f32, 12.0),
                        ));
                    }
                    if let Some((ax0, ax1, _)) = bar.action_chip {
                        if xi >= ax0 {
                            return Some((
                                ClassicHit::PlSearchSubmit,
                                (ax0 as f32, sy, (ax1 - ax0) as f32, 12.0),
                            ));
                        }
                    }
                    return Some((
                        ClassicHit::PlSearchBox,
                        (
                            bar.field_x0 as f32,
                            sy,
                            (bar.field_x1 - bar.field_x0) as f32,
                            12.0,
                        ),
                    ));
                }
                // Optional Radio Steering Chips strip (py=31..43)
                if has_radio_chips && py >= 31 && py < 43 {
                    let chips_layout =
                        pl_radio_chip_layout(pl_w, &st.pl_radio_chips, st.pl_radio_chip_scroll);
                    for (hit, _, _, x0, x1) in chips_layout {
                        if xi >= x0 && xi < x1 {
                            return Some((hit, (x0 as f32, 31.0, (x1 - x0) as f32, 12.0)));
                        }
                    }
                    return None;
                }
                // Middle Track / List Rows (py=rows_top..(pl_h - 51))
                let rows_top = if has_radio_chips { 44 } else { 32 };
                let rows_bot = pl_h_i - 51;
                if py >= rows_top && py < rows_bot {
                    let vis_row = ((py - rows_top) / 10) as usize;
                    if vis_row < playlist_visible_rows_for_state(pl_h, true, has_radio_chips) {
                        let idx = st.playlist_scroll + vis_row;
                        if idx < total_rows {
                            return Some((
                                ClassicHit::PlaylistRow(idx),
                                (
                                    inner_x0 as f32,
                                    rows_top as f32 + (vis_row as f32) * 10.0,
                                    inner_w_f,
                                    10.0,
                                ),
                            ));
                        }
                    }
                }
            } else if py >= 21 && py < bot_y {
                let vis_row = ((py - 21) / 10) as usize;
                if vis_row < playlist_visible_rows(pl_h) {
                    let idx = st.playlist_scroll + vis_row;
                    if idx < total_rows {
                        return Some((
                            ClassicHit::PlaylistRow(idx),
                            (inner_x0 as f32, 21.0 + (vis_row as f32) * 10.0, inner_w_f, 10.0),
                        ));
                    }
                }
            }
        }
        None
    }

    fn hit_test_lyrics_local(
        &self,
        st: &ClassicRenderState,
        x: f32,
        y: f32,
        allow_titlebar_drag: bool,
    ) -> Option<(ClassicHit, (f32, f32, f32, f32))> {
        let lw = snap_pl_width(st.lyrics_width);
        let lw_i = lw as i32;
        let lw_f = lw as f32;
        if st.lyrics_shaded {
            if !(0.0..lw_f).contains(&x) || !(0.0..SHADE_HEIGHT as f32).contains(&y) {
                return None;
            }
            let xi = x as i32;
            let py = y as i32;
            if xi >= lw_i - 21 && xi <= lw_i - 12 && py >= 2 && py <= 12 {
                return Some((
                    ClassicHit::ToggleLyricsShade,
                    ((lw_i - 21) as f32, 2.0, 10.0, 10.0),
                ));
            }
            if xi >= lw_i - 11 && xi <= lw_i - 2 && py >= 2 && py <= 12 {
                return Some((
                    ClassicHit::CloseLyrics,
                    ((lw_i - 11) as f32, 2.0, 10.0, 10.0),
                ));
            }
            if allow_titlebar_drag {
                return Some((ClassicHit::DragWindow, (0.0, 0.0, lw_f, SHADE_HEIGHT as f32)));
            }
            return None;
        }

        let lh = st.lyrics_height.clamp(LYRICS_MIN_HEIGHT, LYRICS_MAX_HEIGHT);
        let lh_i = lh as i32;
        if !(0.0..lw_f).contains(&x) || !(0.0..lh as f32).contains(&y) {
            return None;
        }
        let xi = x as i32;
        let py = y as i32;

        if py < 20 {
            if xi >= lw_i - 21 && xi <= lw_i - 12 && py >= 2 && py <= 12 {
                return Some((
                    ClassicHit::ToggleLyricsShade,
                    ((lw_i - 21) as f32, 2.0, 10.0, 10.0),
                ));
            }
            if xi >= lw_i - 11 && xi <= lw_i - 2 && py >= 2 && py <= 12 {
                return Some((
                    ClassicHit::CloseLyrics,
                    ((lw_i - 11) as f32, 2.0, 10.0, 10.0),
                ));
            }
            if allow_titlebar_drag {
                return Some((ClassicHit::DragWindow, (0.0, 0.0, lw_f, 20.0)));
            }
            return None;
        }

        // Bottom-right Winamp tiled corner resize handle
        if xi >= lw_i - 16 && xi < lw_i && py >= lh_i - 14 && py < lh_i {
            return Some((
                ClassicHit::ResizeLyricsCorner,
                ((lw_i - 16) as f32, (lh_i - 14) as f32, 16.0, 14.0),
            ));
        }

        // Clickable lyric line (seeks to synced line timestamp)
        let content_top = 34i32;
        let content_bot = lh_i - 16;
        if py >= content_top && py < content_bot && xi >= 11 && xi < lw_i - 14 {
            let visible_lines = ((content_bot - content_top) / 11).max(1) as usize;
            let max_scroll = st.lyrics_lines.len().saturating_sub(visible_lines);
            let scroll = st.lyrics_scroll.min(max_scroll);
            let vis = ((py - content_top) / 11) as usize;
            let idx = scroll + vis;
            if idx < st.lyrics_lines.len() {
                return Some((
                    ClassicHit::LyricsLine(idx),
                    (11.0, (content_top + (vis as i32) * 11) as f32, (lw_i - 25) as f32, 11.0),
                ));
            }
        }
        None
    }

    fn hit_test_options_local(
        &self,
        st: &ClassicRenderState,
        x: f32,
        y: f32,
        allow_titlebar_drag: bool,
    ) -> Option<(ClassicHit, (f32, f32, f32, f32))> {
        let ow = snap_options_width(st.options_width);
        let ow_i = ow as i32;
        let ow_f = ow as f32;
        if st.options_shaded {
            if !(0.0..ow_f).contains(&x) || !(0.0..SHADE_HEIGHT as f32).contains(&y) {
                return None;
            }
            let xi = x as i32;
            let py = y as i32;
            if xi >= ow_i - 31 && xi <= ow_i - 22 && py >= 2 && py <= 12 {
                return Some((
                    ClassicHit::ToggleOptionsExpand,
                    ((ow_i - 31) as f32, 2.0, 10.0, 10.0),
                ));
            }
            if xi >= ow_i - 21 && xi <= ow_i - 12 && py >= 2 && py <= 12 {
                return Some((
                    ClassicHit::ToggleOptionsShade,
                    ((ow_i - 21) as f32, 2.0, 10.0, 10.0),
                ));
            }
            if xi >= ow_i - 11 && xi <= ow_i - 2 && py >= 2 && py <= 12 {
                return Some((
                    ClassicHit::CloseOptions,
                    ((ow_i - 11) as f32, 2.0, 10.0, 10.0),
                ));
            }
            if allow_titlebar_drag {
                return Some((ClassicHit::DragWindow, (0.0, 0.0, ow_f, SHADE_HEIGHT as f32)));
            }
            return None;
        }

        let oh = st.options_height.clamp(OPTIONS_MIN_HEIGHT, OPTIONS_MAX_HEIGHT);
        let oh_i = oh as i32;
        if !(0.0..ow_f).contains(&x) || !(0.0..oh as f32).contains(&y) {
            return None;
        }
        let xi = x as i32;
        let py = y as i32;

        if py < 20 {
            if xi >= ow_i - 31 && xi <= ow_i - 22 && py >= 2 && py <= 12 {
                return Some((
                    ClassicHit::ToggleOptionsExpand,
                    ((ow_i - 31) as f32, 2.0, 10.0, 10.0),
                ));
            }
            if xi >= ow_i - 21 && xi <= ow_i - 12 && py >= 2 && py <= 12 {
                return Some((
                    ClassicHit::ToggleOptionsShade,
                    ((ow_i - 21) as f32, 2.0, 10.0, 10.0),
                ));
            }
            if xi >= ow_i - 11 && xi <= ow_i - 2 && py >= 2 && py <= 12 {
                return Some((
                    ClassicHit::CloseOptions,
                    ((ow_i - 11) as f32, 2.0, 10.0, 10.0),
                ));
            }
            if allow_titlebar_drag {
                return Some((ClassicHit::DragWindow, (0.0, 0.0, ow_f, 20.0)));
            }
            return None;
        }

        // Bottom-right Winamp tiled corner resize handle
        if xi >= ow_i - 16 && xi < ow_i && py >= oh_i - 14 && py < oh_i {
            return Some((
                ClassicHit::ResizeOptionsCorner,
                ((ow_i - 16) as f32, (oh_i - 14) as f32, 16.0, 14.0),
            ));
        }
        None
    }

    /// Returns the exact `(x, y, w, h)` bounding box in 1x Winamp logical coordinates
    /// (`0..275, 0..total_h`) for a clickable/hoverable `ClassicHit` variant, accounting for
    /// `shade_mode`, `show_eq`, `show_pl`, `pl_height`, `pl_nav_enabled`, and `pl_breadcrumb`.
    /// Returns `None` for `DragWindow`, `PlaylistRow(_)`, and controls not currently visible.
    pub fn hit_rect(
        &self,
        st: &ClassicRenderState,
        hit: ClassicHit,
    ) -> Option<(f32, f32, f32, f32)> {
        if st.shade_mode {
            return match hit {
                ClassicHit::MainMenu => Some((6.0, 2.0, 10.0, 11.0)),
                ClassicHit::ToggleTimeMode => Some((125.0, 2.0, 33.0, 11.0)),
                ClassicHit::Prev => Some((168.0, 2.0, 8.0, 11.0)),
                ClassicHit::Play => Some((176.0, 2.0, 9.0, 11.0)),
                ClassicHit::Pause => Some((185.0, 2.0, 9.0, 11.0)),
                ClassicHit::Stop => Some((194.0, 2.0, 9.0, 11.0)),
                ClassicHit::Next => Some((203.0, 2.0, 9.0, 11.0)),
                ClassicHit::Eject => Some((212.0, 2.0, 10.0, 11.0)),
                ClassicHit::MinimizeWindow => Some((244.0, 2.0, 10.0, 11.0)),
                ClassicHit::ToggleShade => Some((254.0, 2.0, 10.0, 11.0)),
                ClassicHit::CloseWindow => Some((264.0, 2.0, 10.0, 11.0)),
                _ => None,
            };
        }

        let eq_y = MAIN_HEIGHT as f32;
        let pl_y = (MAIN_HEIGHT + if st.show_eq { EQ_HEIGHT } else { 0 }) as f32;
        let pl_h = st.pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT) as f32;
        let pl_bot_y = pl_y + (pl_h - 38.0);

        match hit {
            ClassicHit::DragWindow | ClassicHit::PlaylistRow(_) => None,
            ClassicHit::MainMenu => Some((6.0, 3.0, 10.0, 9.0)),
            ClassicHit::MinimizeWindow => Some((244.0, 2.0, 10.0, 10.0)),
            ClassicHit::ToggleShade => Some((254.0, 2.0, 10.0, 10.0)),
            ClassicHit::CloseWindow => Some((264.0, 2.0, 10.0, 10.0)),
            ClassicHit::ClutterOptions => Some((10.0, 22.0, 8.0, 9.0)),
            ClassicHit::ClutterAlwaysOnTop => Some((10.0, 31.0, 8.0, 8.0)),
            ClassicHit::ClutterInfo => Some((10.0, 39.0, 8.0, 8.0)),
            ClassicHit::ClutterDoubleSize => Some((10.0, 47.0, 8.0, 8.0)),
            ClassicHit::ToggleTimeMode => Some((36.0, 26.0, 64.0, 14.0)),
            ClassicHit::SetMono(true) => Some((212.0, 41.0, 27.0, 12.0)),
            ClassicHit::SetMono(false) => Some((239.0, 41.0, 29.0, 12.0)),
            ClassicHit::ToggleVis => Some((24.0, 43.0, 76.0, 16.0)),
            ClassicHit::Volume(_) => Some((107.0, 56.0, 68.0, 14.0)),
            ClassicHit::Balance(_) => Some((177.0, 56.0, 38.0, 14.0)),
            ClassicHit::ToggleEq => Some((219.0, 58.0, 23.0, 12.0)),
            ClassicHit::TogglePl => Some((242.0, 58.0, 23.0, 12.0)),
            ClassicHit::Seek(_) => Some((16.0, 71.0, 248.0, 12.0)),
            ClassicHit::Prev => Some((16.0, 88.0, 23.0, 18.0)),
            ClassicHit::Play => Some((39.0, 88.0, 23.0, 18.0)),
            ClassicHit::Pause => Some((62.0, 88.0, 23.0, 18.0)),
            ClassicHit::Stop => Some((85.0, 88.0, 23.0, 18.0)),
            ClassicHit::Next => Some((108.0, 88.0, 22.0, 18.0)),
            ClassicHit::Eject => Some((136.0, 88.0, 22.0, 18.0)),
            ClassicHit::Shuffle => Some((164.0, 88.0, 46.0, 18.0)),
            ClassicHit::Repeat => Some((210.0, 88.0, 28.0, 18.0)),
            ClassicHit::EqToggleOn if st.show_eq => Some((14.0, eq_y + 18.0, 25.0, 12.0)),
            ClassicHit::EqToggleAuto if st.show_eq => Some((39.0, eq_y + 18.0, 33.0, 12.0)),
            ClassicHit::EqPresets if st.show_eq => Some((217.0, eq_y + 18.0, 44.0, 12.0)),
            ClassicHit::EqPreamp(_) if st.show_eq => Some((21.0, eq_y + 38.0, 14.0, 63.0)),
            ClassicHit::EqBand(b, _) if st.show_eq && b < 10 => {
                Some((78.0 + (b as f32) * 18.0, eq_y + 38.0, 14.0, 63.0))
            }
            ClassicHit::PlaylistScroll(_) if st.show_pl => {
                Some((258.0, pl_y + 20.0, 12.0, pl_h - 58.0))
            }
            ClassicHit::PlTab(target)
                if st.show_pl && st.pl_nav_enabled && st.pl_breadcrumb.is_none() =>
            {
                pl_tab_layout_for(st.pl_width, st.pl_has_radio)
                    .into_iter()
                    .find(|&(t, _, _, _)| t == target)
                    .map(|(_, _, x0, x1)| (x0 as f32, pl_y + 20.0, (x1 - x0) as f32, 11.0))
            }
            ClassicHit::PlRadioChip(idx) if st.show_pl && pl_radio_chips_visible(st) => {
                pl_radio_chip_layout(st.pl_width, &st.pl_radio_chips, st.pl_radio_chip_scroll)
                    .into_iter()
                    .find(|(h, ..)| *h == ClassicHit::PlRadioChip(idx))
                    .map(|(_, _, _, x0, x1)| (x0 as f32, pl_y + 31.0, (x1 - x0) as f32, 12.0))
            }
            ClassicHit::PlRadioChipScroll(d) if st.show_pl && pl_radio_chips_visible(st) => {
                pl_radio_chip_layout(st.pl_width, &st.pl_radio_chips, st.pl_radio_chip_scroll)
                    .into_iter()
                    .find(|(h, ..)| *h == ClassicHit::PlRadioChipScroll(d))
                    .map(|(_, _, _, x0, x1)| (x0 as f32, pl_y + 31.0, (x1 - x0) as f32, 12.0))
            }
            ClassicHit::PlBreadcrumbBack
                if st.show_pl && st.pl_nav_enabled && st.pl_breadcrumb.is_some() =>
            {
                Some((12.0, pl_y + 20.0, 18.0, 11.0))
            }
            ClassicHit::PlBreadcrumbPlayAll
                if st.show_pl && st.pl_nav_enabled && st.pl_breadcrumb.is_some() =>
            {
                Some((223.0, pl_y + 20.0, 32.0, 11.0))
            }
            ClassicHit::PlSearchBox if st.show_pl && st.pl_nav_enabled => {
                let inner_x1 = snap_pl_width(st.pl_width) as i32 - 20;
                let is_global_search =
                    st.pl_active_tab == ClassicPlTab::Search && st.pl_breadcrumb.is_none();
                let bar = pl_search_bar_layout(
                    12,
                    inner_x1,
                    is_global_search,
                    !st.pl_search_text.is_empty(),
                );
                Some((
                    bar.field_x0 as f32,
                    pl_y + (pl_h - 50.0),
                    (bar.field_x1 - bar.field_x0) as f32,
                    12.0,
                ))
            }
            ClassicHit::PlSearchSubmit if st.show_pl && st.pl_nav_enabled => {
                let inner_x1 = snap_pl_width(st.pl_width) as i32 - 20;
                let is_global_search =
                    st.pl_active_tab == ClassicPlTab::Search && st.pl_breadcrumb.is_none();
                let bar = pl_search_bar_layout(
                    12,
                    inner_x1,
                    is_global_search,
                    !st.pl_search_text.is_empty(),
                );
                bar.action_chip.map(|(ax0, ax1, _)| {
                    (ax0 as f32, pl_y + (pl_h - 50.0), (ax1 - ax0) as f32, 12.0)
                })
            }
            ClassicHit::PlQuickLyrics if st.show_pl && st.pl_nav_enabled => {
                let inner_x1 = snap_pl_width(st.pl_width) as i32 - 20;
                let bar = pl_search_bar_layout(12, inner_x1, false, false);
                Some((
                    bar.lyr_x0 as f32,
                    pl_y + (pl_h - 50.0),
                    (bar.lyr_x1 - bar.lyr_x0) as f32,
                    12.0,
                ))
            }
            ClassicHit::PlQuickConnect if st.show_pl && st.pl_nav_enabled => {
                let inner_x1 = snap_pl_width(st.pl_width) as i32 - 20;
                let bar = pl_search_bar_layout(12, inner_x1, false, false);
                Some((
                    bar.dev_x0 as f32,
                    pl_y + (pl_h - 50.0),
                    (bar.dev_x1 - bar.dev_x0) as f32,
                    12.0,
                ))
            }
            ClassicHit::PlAdd if st.show_pl => Some((11.0, pl_bot_y + 8.0, 26.0, 22.0)),
            ClassicHit::PlRem if st.show_pl => Some((40.0, pl_bot_y + 8.0, 26.0, 22.0)),
            ClassicHit::PlSel if st.show_pl => Some((69.0, pl_bot_y + 8.0, 26.0, 22.0)),
            ClassicHit::PlMisc if st.show_pl => Some((98.0, pl_bot_y + 8.0, 26.0, 22.0)),
            ClassicHit::PlListOpts if st.show_pl => Some((225.0, pl_bot_y + 8.0, 31.0, 22.0)),
            ClassicHit::ResizePlHeight if st.show_pl => {
                Some((0.0, pl_y + pl_h - 5.0, 256.0, 5.0))
            }
            ClassicHit::ResizeGrip => {
                if st.show_pl {
                    Some((256.0, pl_y + pl_h - 18.0, 19.0, 18.0))
                } else if st.show_eq {
                    Some((256.0, eq_y + EQ_HEIGHT as f32 - 18.0, 19.0, 18.0))
                } else {
                    Some((256.0, MAIN_HEIGHT as f32 - 16.0, 19.0, 16.0))
                }
            }
            _ => None,
        }
    }
}
