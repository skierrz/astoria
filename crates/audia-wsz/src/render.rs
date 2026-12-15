//! Pixel-exact Winamp Classic single-window composite renderer and hit-tester.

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
    pub pressed: Option<ClassicHit>,
    pub track_marquee: String,
    pub marquee_offset: usize,
    pub bitrate_kbps: u32,
    pub sample_rate_khz: u32,
    pub stereo: bool,
    pub volume: f32,  // 0.0..=1.0
    pub balance: f32, // -1.0..=1.0
    pub shuffle: bool,
    pub repeat: bool,
    pub show_eq: bool,
    pub show_pl: bool,
    pub shade_mode: bool,
    pub eq_enabled: bool,
    pub eq_preamp_db: f32,      // -12.0..=12.0
    pub eq_bands_db: [f32; 10], // -12.0..=12.0
    pub vis_mode: ClassicVisMode,
    pub spectrum_bars: [f32; 19],
    pub spectrum_peaks: [f32; 19],
    pub oscilloscope: [f32; 76],
    pub playlist_rows: Vec<ClassicTrackRow>,
    pub playlist_scroll: usize,
}

impl Default for ClassicRenderState {
    fn default() -> Self {
        Self {
            play_state: ClassicPlayState::Stopped,
            elapsed_secs: 0,
            duration_secs: 0,
            time_remaining: false,
            window_active: true,
            pressed: None,
            track_marquee: "AUDIA - DROP AUDIO OR LOAD .WSZ SKIN".to_string(),
            marquee_offset: 0,
            bitrate_kbps: 320,
            sample_rate_khz: 44,
            stereo: true,
            volume: 0.80,
            balance: 0.0,
            shuffle: false,
            repeat: false,
            show_eq: true,
            show_pl: true,
            shade_mode: false,
            eq_enabled: true,
            eq_preamp_db: 0.0,
            eq_bands_db: [0.0; 10],
            vis_mode: ClassicVisMode::Spectrum,
            spectrum_bars: [0.0; 19],
            spectrum_peaks: [0.0; 19],
            oscilloscope: [0.0; 76],
            playlist_rows: Vec::new(),
            playlist_scroll: 0,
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
    TogglePl,
    ToggleVis,
    ToggleTimeMode,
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

    let (col, row) = match ch {
        'A'..='Z' => ((ch as u32) - ('A' as u32), 0),
        'a'..='z' => ((ch as u32) - ('a' as u32), 0),
        '"' => (26, 0),
        '@' => (27, 0),
        ' ' => return SPACE,
        '0'..='9' => ((ch as u32) - ('0' as u32), 1),
        '\u{2026}' => (10, 1),
        ':' | ';' => (12, 1),
        '(' | '{' => (13, 1),
        ')' | '}' => (14, 1),
        '-' | '~' | '\u{2013}' | '\u{2014}' => (15, 1),
        '\'' | '`' | '\u{2019}' => (16, 1),
        '!' => (17, 1),
        '_' => (18, 1),
        '+' => (19, 1),
        '\\' => (20, 1),
        '/' | '|' => (21, 1),
        '[' => (22, 1),
        ']' => (23, 1),
        '^' => (24, 1),
        '&' => (25, 1),
        '%' => (26, 1),
        '.' | ',' => (27, 1),
        '=' => (28, 1),
        '$' => (29, 1),
        '#' => (30, 1),
        '\u{00C5}' | '\u{00E5}' | '\u{00C2}' | '\u{00E2}' | '\u{00C0}' | '\u{00E0}'
        | '\u{00C1}' | '\u{00E1}' => (0, 2),
        '\u{00D6}' | '\u{00F6}' | '\u{00D3}' | '\u{00F3}' | '\u{00D2}' | '\u{00F2}'
        | '\u{00D4}' | '\u{00F4}' => (1, 2),
        '\u{00C4}' | '\u{00E4}' | '\u{00C6}' | '\u{00E6}' => (2, 2),
        '?' => (3, 2),
        '*' => (4, 2),
        _ => return SPACE,
    };

    let y = row * 6;
    if y + 6 > font_height {
        SPACE
    } else {
        (col * 5, y)
    }
}

fn draw_skin_text(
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

/// Renders the 154x6 Winamp title marquee with pixel-smooth horizontal scrolling.
fn draw_skin_marquee(
    dst: &mut RgbaImage,
    font: &RgbaImage,
    text: &str,
    pixel_offset: usize,
    x0: i32,
    y0: i32,
    slot_w: u32,
) {
    let slot_w_i = slot_w as i32;
    let (sp_x, sp_y) = glyph_coords(' ', font.height);

    // Clear the slot with the skin's own TEXT.BMP space background first.
    let mut cx = 0i32;
    while cx < slot_w_i {
        let w = (slot_w_i - cx).min(5) as u32;
        dst.blit_sub(font, sp_x, sp_y, w, 6, x0 + cx, y0);
        cx += 5;
    }

    let raw_chars: Vec<char> = text.chars().collect();
    if raw_chars.is_empty() {
        return;
    }

    if raw_chars.len() * 5 <= slot_w as usize {
        let mut dx = x0;
        for ch in raw_chars {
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

    let padded = format!("{text}  ***  ");
    let chars: Vec<char> = padded.chars().collect();
    let total_px = chars.len() * 5;
    let px_off = pixel_offset % total_px;
    let mut char_idx = px_off / 5;
    let sub_x = (px_off % 5) as u32;

    let mut drawn = 0u32;
    // First glyph may be clipped on the left by `sub_x`.
    let (gx, gy) = glyph_coords(chars[char_idx], font.height);
    let first_w = (5 - sub_x).min(slot_w);
    dst.blit_sub(font, gx + sub_x, gy, first_w, 6, x0, y0);
    drawn += first_w;
    char_idx = (char_idx + 1) % chars.len();

    while drawn < slot_w {
        let rem = (slot_w - drawn).min(5);
        let (gx, gy) = glyph_coords(chars[char_idx], font.height);
        dst.blit_sub(font, gx, gy, rem, 6, x0 + drawn as i32, y0);
        drawn += rem;
        char_idx = (char_idx + 1) % chars.len();
    }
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

fn playlist_thumb_y(row_count: usize, scroll: usize) -> i32 {
    let max_scroll = row_count.saturating_sub(8);
    let frac = if max_scroll == 0 {
        0.0
    } else {
        (scroll.min(max_scroll) as f32) / (max_scroll as f32)
    };
    20 + (frac * 69.0).round() as i32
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
    pub fn logical_height(&self, st: &ClassicRenderState) -> u32 {
        if st.shade_mode {
            return SHADE_HEIGHT;
        }
        let mut h = MAIN_HEIGHT;
        if st.show_eq {
            h += EQ_HEIGHT;
        }
        if st.show_pl {
            h += PL_HEIGHT;
        }
        h
    }

    pub fn render_composite(&self, st: &ClassicRenderState) -> RgbaImage {
        self.render_composite_opts(st, true)
    }

    /// Renders the static Classic skin frame without the 30fps live visualizer bars,
    /// allowing the UI canvas to cache the frame and draw only the 76x16 visualizer live.
    pub fn render_static_composite(&self, st: &ClassicRenderState) -> RgbaImage {
        self.render_composite_opts(st, false)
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

    fn render_composite_opts(&self, st: &ClassicRenderState, draw_live_vis: bool) -> RgbaImage {
        let total_h = self.logical_height(st);
        let mut canvas = RgbaImage::new(WINAMP_WIDTH, total_h, [0, 0, 0, 0]);

        let disp_secs = if st.time_remaining {
            st.duration_secs.saturating_sub(st.elapsed_secs)
        } else {
            st.elapsed_secs
        };
        let mins = (disp_secs / 60).min(99);
        let secs = disp_secs % 60;

        if st.shade_mode {
            let shade_y = if st.window_active { 29 } else { 42 };
            canvas.blit_sub(&self.titlebar, 27, shade_y, WINAMP_WIDTH, SHADE_HEIGHT, 0, 0);
            // Pressed shade-bar buttons
            match st.pressed {
                Some(ClassicHit::MainMenu) => {
                    canvas.blit_sub(&self.titlebar, 0, 9, 9, 9, 6, 3);
                }
                Some(ClassicHit::MinimizeWindow) => {
                    canvas.blit_sub(&self.titlebar, 9, 9, 9, 9, 244, 3);
                }
                Some(ClassicHit::ToggleShade) => {
                    canvas.blit_sub(&self.titlebar, 9, 27, 9, 9, 254, 3);
                }
                Some(ClassicHit::CloseWindow) => {
                    canvas.blit_sub(&self.titlebar, 18, 9, 9, 9, 264, 3);
                }
                _ => {}
            }
            if st.time_remaining {
                draw_skin_text(&mut canvas, &self.text, "-", 128, 4, 1);
            }
            let mm_str = format!("{mins:02}");
            let ss_str = format!("{secs:02}");
            draw_skin_text(&mut canvas, &self.text, &mm_str, 133, 4, 2);
            draw_skin_text(&mut canvas, &self.text, &ss_str, 147, 4, 2);
            apply_precomputed_mask(&mut canvas, self.region_mask_shade.as_deref());
            return canvas;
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

        // Clutterbar (O A I D V) at (10, 22), size 8x43 from TITLEBAR.BMP
        if self.titlebar.width >= 312 && self.titlebar.height >= 43 {
            if st.pressed == Some(ClassicHit::ClutterDoubleSize)
                && self.titlebar.width >= 336
                && self.titlebar.height >= 86
            {
                main.blit_sub(&self.titlebar, 328, 44, 8, 43, 10, 22);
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

        // Shuffle / Repeat / EQ / PL toggles with authentic pressed sprites
        let shuf_y = (if st.shuffle { 30 } else { 0 })
            + (if st.pressed == Some(ClassicHit::Shuffle) { 15 } else { 0 });
        let rep_y = (if st.repeat { 30 } else { 0 })
            + (if st.pressed == Some(ClassicHit::Repeat) { 15 } else { 0 });
        main.blit_sub(&self.shufrep, 28, shuf_y, 47, 15, 164, 89);
        main.blit_sub(&self.shufrep, 0, rep_y, 28, 15, 210, 89);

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

        // Position seekbar (248x10 at (16, 72))
        main.blit_sub(&self.posbar, 0, 0, 248, 10, 16, 72);
        let frac = if st.duration_secs > 0 {
            (st.elapsed_secs as f32 / st.duration_secs as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let pos_thumb_x = 16 + (frac * 219.0).round() as i32;
        let pos_pressed = matches!(st.pressed, Some(ClassicHit::Seek(_)));
        if pos_pressed && self.posbar.width >= 306 {
            main.blit_sub(&self.posbar, 278, 0, 29, 10, pos_thumb_x, 72);
        } else if self.posbar.width >= 277 {
            main.blit_sub(&self.posbar, 248, 0, 29, 10, pos_thumb_x, 72);
        }

        // Mono / Stereo indicators (adapt cleanly to 56px or 58px MONOSTER.BMP)
        let ms_half = (self.monoster.width / 2).clamp(1, 29);
        main.blit_sub(
            &self.monoster,
            ms_half,
            if st.stereo { 12 } else { 0 },
            ms_half,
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
        draw_skin_marquee(
            &mut main,
            &self.text,
            &st.track_marquee,
            st.marquee_offset,
            111,
            27,
            154,
        );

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
            }
        }

        apply_precomputed_mask(&mut main, self.region_mask_normal.as_deref());
        canvas.blit_sub(&main, 0, 0, WINAMP_WIDTH, MAIN_HEIGHT, 0, 0);

        let mut y_cursor = MAIN_HEIGHT as i32;

        // 2. Equalizer Window (275x116)
        if st.show_eq {
            let mut eq = RgbaImage::new(WINAMP_WIDTH, EQ_HEIGHT, [0, 0, 0, 255]);
            eq.blit_sub(&self.eqmain, 0, 0, WINAMP_WIDTH, EQ_HEIGHT, 0, 0);
            let eq_tb_y = if st.window_active { 134 } else { 149 };
            eq.blit_sub(&self.eqmain, 0, eq_tb_y, WINAMP_WIDTH, 14, 0, 0);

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
            let auto_sx = if st.pressed == Some(ClassicHit::EqToggleAuto) {
                153
            } else {
                35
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
            canvas.blit_sub(&eq, 0, 0, WINAMP_WIDTH, EQ_HEIGHT, 0, y_cursor);
            y_cursor += EQ_HEIGHT as i32;
        }

        // 3. Playlist Window (275 x PL_HEIGHT)
        if st.show_pl {
            let mut pl = RgbaImage::new(WINAMP_WIDTH, PL_HEIGHT, self.pledit_config.normal_bg);
            let pl_top_y = if st.window_active { 0 } else { 21 };

            // Top chrome
            pl.blit_sub(&self.pledit, 0, pl_top_y, 25, 20, 0, 0);
            for x in (25..250).step_by(25) {
                pl.blit_sub(&self.pledit, 127, pl_top_y, 25, 20, x, 0);
            }
            pl.blit_sub(&self.pledit, 26, pl_top_y, 100, 20, 87, 0);
            pl.blit_sub(&self.pledit, 153, pl_top_y, 25, 20, 250, 0);

            // Side tiles (3 tiles x 29px = 87px middle area, including scrollbar track at x=260..268)
            for tile in 0..3 {
                let ty = 20 + tile * 29;
                pl.blit_sub(&self.pledit, 0, 42, 12, 29, 0, ty);
                pl.blit_sub(&self.pledit, 31, 42, 20, 29, 255, ty);
            }

            // Authentic PLEDIT.BMP scrollbar thumb (8x18 at normal x=52, pressed x=61, y=53..71)
            let thumb_y = playlist_thumb_y(st.playlist_rows.len(), st.playlist_scroll);
            let thumb_sx = if matches!(st.pressed, Some(ClassicHit::PlaylistScroll(_)))
                && self.pledit.width >= 69
            {
                61
            } else {
                52
            };
            if self.pledit.width >= 60 && self.pledit.height >= 71 {
                pl.blit_sub(&self.pledit, thumb_sx, 53, 8, 18, 260, thumb_y);
            }

            // Bottom bar
            pl.blit_sub(&self.pledit, 0, 72, 125, 38, 0, 107);
            pl.blit_sub(&self.pledit, 126, 72, 150, 38, 125, 107);

            // Track list area: x=12..255, y=20..107 (87px tall -> 8 rows of 10px)
            pl.fill_rect(12, 20, 243, 87, self.pledit_config.normal_bg);
            let mut total_pl_secs = 0u32;
            let mut current_row_secs = st.duration_secs;
            for row in &st.playlist_rows {
                let s = parse_duration_secs(&row.duration_text);
                total_pl_secs = total_pl_secs.saturating_add(s);
                if row.is_current && s > 0 {
                    current_row_secs = s;
                }
            }
            if total_pl_secs == 0 {
                total_pl_secs = st.duration_secs;
            }

            for vis_row in 0..8usize {
                let idx = st.playlist_scroll + vis_row;
                let Some(row) = st.playlist_rows.get(idx) else {
                    break;
                };
                let ry = 22 + (vis_row as i32) * 10;
                if row.is_current {
                    pl.fill_rect(12, ry - 1, 243, 10, self.pledit_config.selected_bg);
                }
                let col = if row.is_current {
                    self.pledit_config.current
                } else {
                    self.pledit_config.normal
                };
                let dur_w = measure_playlist_text(&row.duration_text);
                let dur_x = (252 - dur_w).max(200);
                let numbered = format!("{}. {}", idx + 1, row.label);
                draw_playlist_text_ellipsized(&mut pl, &numbered, 15, ry + 1, dur_x - 5, col);
                draw_playlist_text(&mut pl, &row.duration_text, dur_x, ry + 1, 254, col);
            }

            // Bottom total-time readout (`00:00/00:00`) inside top LCD box (130..221, 115..124)
            let total_readout = format!(
                "{}/{}",
                format_short_time(current_row_secs),
                format_short_time(total_pl_secs)
            );
            let readout_w = measure_playlist_text(&total_readout);
            let readout_x = (219 - readout_w).max(132);
            draw_playlist_text(
                &mut pl,
                &total_readout,
                readout_x,
                117,
                221,
                self.pledit_config.normal,
            );

            // Bottom mini-clock (`MM:SS`) inside (188..221, 129..136) using authentic TEXT.BMP
            // digits at (198, 130) and (211, 130), framing the baked-in colon at x=208..209.
            if st.time_remaining {
                draw_skin_text(&mut pl, &self.text, "-", 193, 130, 1);
            }
            let mm_str = format!("{mins:02}");
            let ss_str = format!("{secs:02}");
            let bg_sample = pl.get_pixel(207, 131);
            let has_baked_colon = pl.get_pixel(208, 131) != bg_sample
                || pl.get_pixel(209, 131) != bg_sample;
            draw_skin_text(&mut pl, &self.text, &mm_str, 198, 130, 2);
            if !has_baked_colon {
                draw_playlist_text(&mut pl, ":", 208, 130, 210, self.pledit_config.normal);
            }
            draw_skin_text(&mut pl, &self.text, &ss_str, 211, 130, 2);

            canvas.blit_sub(&pl, 0, 0, WINAMP_WIDTH, PL_HEIGHT, 0, y_cursor);
        }

        canvas
    }

    /// Maps a logical 1x Winamp pixel coordinate `(x, y)` to a clickable Classic control.
    pub fn hit_test(&self, st: &ClassicRenderState, x: f32, y: f32) -> Option<ClassicHit> {
        let xi = x as i32;
        let yi = y as i32;

        if st.shade_mode {
            if yi < 0 || yi >= SHADE_HEIGHT as i32 {
                return None;
            }
            if xi >= 6 && xi <= 15 && yi >= 2 && yi <= 12 {
                return Some(ClassicHit::MainMenu);
            }
            if xi >= 125 && xi <= 157 && yi >= 2 && yi <= 12 {
                return Some(ClassicHit::ToggleTimeMode);
            }
            if yi >= 2 && yi <= 12 {
                if xi >= 168 && xi < 176 {
                    return Some(ClassicHit::Prev);
                }
                if xi >= 176 && xi < 185 {
                    return Some(ClassicHit::Play);
                }
                if xi >= 185 && xi < 194 {
                    return Some(ClassicHit::Pause);
                }
                if xi >= 194 && xi < 203 {
                    return Some(ClassicHit::Stop);
                }
                if xi >= 203 && xi < 212 {
                    return Some(ClassicHit::Next);
                }
                if xi >= 212 && xi < 222 {
                    return Some(ClassicHit::Eject);
                }
            }
            if xi >= 244 && xi <= 253 && yi >= 2 && yi <= 12 {
                return Some(ClassicHit::MinimizeWindow);
            }
            if xi >= 254 && xi <= 263 && yi >= 2 && yi <= 12 {
                return Some(ClassicHit::ToggleShade);
            }
            if xi >= 264 && xi <= 273 && yi >= 2 && yi <= 12 {
                return Some(ClassicHit::CloseWindow);
            }
            return Some(ClassicHit::DragWindow);
        }

        // Main window (0..116)
        if yi >= 0 && yi < MAIN_HEIGHT as i32 {
            // Native Winamp TITLEBAR.BMP buttons & drag region (y = 0..14)
            if yi < 14 {
                if xi >= 6 && xi <= 15 && yi >= 3 && yi <= 11 {
                    return Some(ClassicHit::MainMenu);
                }
                if xi >= 244 && xi <= 253 && yi >= 2 && yi <= 11 {
                    return Some(ClassicHit::MinimizeWindow);
                }
                if xi >= 254 && xi <= 263 && yi >= 2 && yi <= 11 {
                    return Some(ClassicHit::ToggleShade);
                }
                if xi >= 264 && xi <= 273 && yi >= 2 && yi <= 11 {
                    return Some(ClassicHit::CloseWindow);
                }
                return Some(ClassicHit::DragWindow);
            }
            // Clutterbar O A I D V at (10..18, 22..65)
            if xi >= 10 && xi < 18 && yi >= 22 && yi < 65 {
                if yi < 31 {
                    return Some(ClassicHit::MainMenu);
                }
                if yi >= 47 && yi < 55 {
                    return Some(ClassicHit::ClutterDoubleSize);
                }
                if yi >= 55 {
                    return Some(ClassicHit::ToggleVis);
                }
                return None;
            }
            // LCD clock (36..99, 26..39) toggles elapsed vs remaining time
            if xi >= 36 && xi <= 99 && yi >= 26 && yi <= 39 {
                return Some(ClassicHit::ToggleTimeMode);
            }
            // Visualizer well (24..100, 43..59)
            if xi >= 24 && xi <= 100 && yi >= 43 && yi <= 59 {
                return Some(ClassicHit::ToggleVis);
            }
            // Volume (107..175, 57..70)
            if xi >= 107 && xi <= 175 && yi >= 56 && yi <= 70 {
                let frac = ((x - 107.0) / 68.0).clamp(0.0, 1.0);
                return Some(ClassicHit::Volume(frac));
            }
            // Balance (177..215, 57..70)
            if xi >= 177 && xi <= 215 && yi >= 56 && yi <= 70 {
                let frac = (((x - 177.0) / 38.0).clamp(0.0, 1.0) * 2.0) - 1.0;
                return Some(ClassicHit::Balance(frac));
            }
            // EQ / PL buttons
            if xi >= 219 && xi < 242 && yi >= 58 && yi <= 70 {
                return Some(ClassicHit::ToggleEq);
            }
            if xi >= 242 && xi < 265 && yi >= 58 && yi <= 70 {
                return Some(ClassicHit::TogglePl);
            }
            // Seekbar (16..264, 72..82)
            if xi >= 16 && xi <= 264 && yi >= 71 && yi <= 83 {
                let frac = ((x - 16.0) / 248.0).clamp(0.0, 1.0);
                return Some(ClassicHit::Seek(frac));
            }
            // Transport buttons & bottom-right logo (y=88..106)
            if yi >= 88 && yi <= 106 {
                if xi >= 16 && xi < 39 {
                    return Some(ClassicHit::Prev);
                }
                if xi >= 39 && xi < 62 {
                    return Some(ClassicHit::Play);
                }
                if xi >= 62 && xi < 85 {
                    return Some(ClassicHit::Pause);
                }
                if xi >= 85 && xi < 108 {
                    return Some(ClassicHit::Stop);
                }
                if xi >= 108 && xi < 130 {
                    return Some(ClassicHit::Next);
                }
                if xi >= 136 && xi < 158 {
                    return Some(ClassicHit::Eject);
                }
                if xi >= 164 && xi < 210 {
                    return Some(ClassicHit::Shuffle);
                }
                if xi >= 210 && xi < 238 {
                    return Some(ClassicHit::Repeat);
                }
                if xi >= 250 && xi <= 268 {
                    return Some(ClassicHit::MainMenu);
                }
            }
            return None;
        }

        let mut y_cursor = MAIN_HEIGHT as i32;

        // Equalizer window
        if st.show_eq {
            if yi >= y_cursor && yi < y_cursor + EQ_HEIGHT as i32 {
                let ey = yi - y_cursor;
                if xi >= 264 && xi <= 273 && ey >= 3 && ey <= 11 {
                    return Some(ClassicHit::ToggleEq);
                }
                if xi >= 14 && xi < 39 && ey >= 18 && ey <= 30 {
                    return Some(ClassicHit::EqToggleOn);
                }
                if xi >= 39 && xi < 72 && ey >= 18 && ey <= 30 {
                    return Some(ClassicHit::EqToggleAuto);
                }
                if xi >= 217 && xi < 261 && ey >= 18 && ey <= 30 {
                    return Some(ClassicHit::EqPresets);
                }
                if ey >= 38 && ey <= 101 {
                    let db = (1.0 - ((ey - 38) as f32 / 63.0).clamp(0.0, 1.0)) * 24.0 - 12.0;
                    if xi >= 20 && xi <= 36 {
                        return Some(ClassicHit::EqPreamp(db));
                    }
                    for band in 0..10 {
                        let bx = 78 + (band as i32) * 18;
                        if xi >= bx - 2 && xi <= bx + 15 {
                            return Some(ClassicHit::EqBand(band, db));
                        }
                    }
                }
                return None;
            }
            y_cursor += EQ_HEIGHT as i32;
        }

        // Playlist window
        if st.show_pl && yi >= y_cursor && yi < y_cursor + PL_HEIGHT as i32 {
            let py = yi - y_cursor;
            if xi >= 264 && xi <= 273 && py >= 3 && py <= 11 {
                return Some(ClassicHit::TogglePl);
            }
            // Playlist scrollbar track + thumb (x=258..270, y=20..107)
            if xi >= 258 && xi <= 270 && py >= 20 && py < 107 {
                let thumb_y = playlist_thumb_y(st.playlist_rows.len(), st.playlist_scroll);
                if py < thumb_y {
                    return Some(ClassicHit::PlaylistScroll(-3));
                } else if py >= thumb_y + 18 {
                    return Some(ClassicHit::PlaylistScroll(3));
                } else if py < thumb_y + 9 {
                    return Some(ClassicHit::PlaylistScroll(-1));
                } else {
                    return Some(ClassicHit::PlaylistScroll(1));
                }
            }
            // Playlist bottom-right scroll arrows (x=258..270, y=108..126)
            if xi >= 258 && xi <= 270 && py >= 108 && py <= 126 {
                return Some(ClassicHit::PlaylistScroll(if py <= 116 { -1 } else { 1 }));
            }
            // Playlist bottom ADD and LIST OPTS buttons open the menu
            if py >= 115 && py <= 136 && ((xi >= 11 && xi <= 37) || (xi >= 225 && xi <= 256)) {
                return Some(ClassicHit::MainMenu);
            }
            // Playlist bottom mini transport controls and mini-clock
            if py >= 127 && py <= 139 {
                if xi >= 133 && xi < 142 {
                    return Some(ClassicHit::Prev);
                }
                if xi >= 142 && xi < 151 {
                    return Some(ClassicHit::Play);
                }
                if xi >= 151 && xi < 160 {
                    return Some(ClassicHit::Pause);
                }
                if xi >= 160 && xi < 169 {
                    return Some(ClassicHit::Stop);
                }
                if xi >= 169 && xi < 178 {
                    return Some(ClassicHit::Next);
                }
                if xi >= 178 && xi < 187 {
                    return Some(ClassicHit::Eject);
                }
                if xi >= 188 && xi <= 222 {
                    return Some(ClassicHit::ToggleTimeMode);
                }
            }
            if xi >= 12 && xi <= 255 && py >= 21 && py < 107 {
                let vis_row = ((py - 21) / 10) as usize;
                let idx = st.playlist_scroll + vis_row;
                if idx < st.playlist_rows.len() {
                    return Some(ClassicHit::PlaylistRow(idx));
                }
            }
        }

        None
    }
}
