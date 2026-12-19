//! Zero-fontdb pixel UI primitives and Modernized 275px precision deck renderers.
//!
//! Includes:
//! - Clean-room static `5x7` printable ASCII bitmap font (`FONT_5X7`, 95 glyphs,
//!   665 bytes, zero heap allocations, zero external font database).
//! - Unified packed-BGRA `UiColors` palette constructible from `astoria_wsz::SkinUiPalette`
//!   or `UiColors::modern()`.
//! - Zero-allocation bevel buttons, clamped tooltip pills, Winamp-styled context menus,
//!   and complete 275px Modernized `Main`, `Eq`, and `Playlist` renderers.

#![forbid(unsafe_code)]

use astoria_wsz::{
    ClassicHit, ClassicPlTab, ClassicPlayState, ClassicRenderState, ClassicRepeatMode,
    ClassicShuffleMode, ClassicVisMode, SkinUiPalette, EQ_HEIGHT, MAIN_HEIGHT, PL_MIN_HEIGHT,
    SHADE_HEIGHT, WINAMP_WIDTH,
};

use crate::dock::ScreenRect;
use crate::surface::{bgra, blend_bgra, rgb, rgba_to_bgra, BgraSurface, DirtyRect};

/// Glyph width in 1x pixels for `FONT_5X7`.
pub const GLYPH_5X7_W: u32 = 5;
/// Glyph height in 1x pixels for `FONT_5X7`.
pub const GLYPH_5X7_H: u32 = 7;
/// Horizontal character advance in 1x pixels (`5px` glyph + `1px` spacing).
pub const GLYPH_5X7_ADVANCE: u32 = 6;

/// Clean-room static `5x7` ASCII pixel font for printable ASCII `32..=126` (95 glyphs).
///
/// Each glyph is 7 rows; bit 4 (`0x10`) is the leftmost pixel and bit 0 (`0x01`) is
/// the rightmost pixel.
pub const FONT_5X7: [[u8; 7]; 95] = [
    // 32 ' '
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
    // 33 '!'
    [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
    // 34 '"'
    [0x0A, 0x0A, 0x0A, 0x00, 0x00, 0x00, 0x00],
    // 35 '#'
    [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
    // 36 '$'
    [0x04, 0x0F, 0x14, 0x0E, 0x05, 0x1E, 0x04],
    // 37 '%'
    [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
    // 38 '&'
    [0x0C, 0x12, 0x14, 0x08, 0x15, 0x12, 0x0D],
    // 39 '\''
    [0x04, 0x04, 0x08, 0x00, 0x00, 0x00, 0x00],
    // 40 '('
    [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
    // 41 ')'
    [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
    // 42 '*'
    [0x00, 0x04, 0x15, 0x0E, 0x15, 0x04, 0x00],
    // 43 '+'
    [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
    // 44 ','
    [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
    // 45 '-'
    [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
    // 46 '.'
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
    // 47 '/'
    [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
    // 48 '0'
    [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
    // 49 '1'
    [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
    // 50 '2'
    [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
    // 51 '3'
    [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
    // 52 '4'
    [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
    // 53 '5'
    [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
    // 54 '6'
    [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
    // 55 '7'
    [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
    // 56 '8'
    [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
    // 57 '9'
    [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
    // 58 ':'
    [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
    // 59 ';'
    [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x04, 0x08],
    // 60 '<'
    [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
    // 61 '='
    [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
    // 62 '>'
    [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08],
    // 63 '?'
    [0x0E, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04],
    // 64 '@'
    [0x0E, 0x11, 0x17, 0x15, 0x17, 0x10, 0x0E],
    // 65 'A'
    [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
    // 66 'B'
    [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
    // 67 'C'
    [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
    // 68 'D'
    [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
    // 69 'E'
    [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
    // 70 'F'
    [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
    // 71 'G'
    [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
    // 72 'H'
    [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
    // 73 'I'
    [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
    // 74 'J'
    [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
    // 75 'K'
    [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
    // 76 'L'
    [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
    // 77 'M'
    [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
    // 78 'N'
    [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
    // 79 'O'
    [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
    // 80 'P'
    [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
    // 81 'Q'
    [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
    // 82 'R'
    [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
    // 83 'S'
    [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
    // 84 'T'
    [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
    // 85 'U'
    [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
    // 86 'V'
    [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
    // 87 'W'
    [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
    // 88 'X'
    [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
    // 89 'Y'
    [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
    // 90 'Z'
    [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
    // 91 '['
    [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
    // 92 '\\'
    [0x10, 0x10, 0x08, 0x04, 0x02, 0x01, 0x01],
    // 93 ']'
    [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
    // 94 '^'
    [0x04, 0x0A, 0x11, 0x00, 0x00, 0x00, 0x00],
    // 95 '_'
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
    // 96 '`'
    [0x08, 0x04, 0x02, 0x00, 0x00, 0x00, 0x00],
    // 97 'a'
    [0x00, 0x00, 0x0E, 0x01, 0x0F, 0x11, 0x0F],
    // 98 'b'
    [0x10, 0x10, 0x16, 0x19, 0x11, 0x11, 0x1E],
    // 99 'c'
    [0x00, 0x00, 0x0E, 0x10, 0x10, 0x11, 0x0E],
    // 100 'd'
    [0x01, 0x01, 0x0D, 0x13, 0x11, 0x11, 0x0F],
    // 101 'e'
    [0x00, 0x00, 0x0E, 0x11, 0x1F, 0x10, 0x0E],
    // 102 'f'
    [0x06, 0x09, 0x08, 0x1C, 0x08, 0x08, 0x08],
    // 103 'g'
    [0x00, 0x0F, 0x11, 0x11, 0x0F, 0x01, 0x0E],
    // 104 'h'
    [0x10, 0x10, 0x16, 0x19, 0x11, 0x11, 0x11],
    // 105 'i'
    [0x04, 0x00, 0x0C, 0x04, 0x04, 0x04, 0x0E],
    // 106 'j'
    [0x02, 0x00, 0x06, 0x02, 0x02, 0x12, 0x0C],
    // 107 'k'
    [0x10, 0x10, 0x12, 0x14, 0x18, 0x14, 0x12],
    // 108 'l'
    [0x0C, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
    // 109 'm'
    [0x00, 0x00, 0x1A, 0x15, 0x15, 0x11, 0x11],
    // 110 'n'
    [0x00, 0x00, 0x16, 0x19, 0x11, 0x11, 0x11],
    // 111 'o'
    [0x00, 0x00, 0x0E, 0x11, 0x11, 0x11, 0x0E],
    // 112 'p'
    [0x00, 0x00, 0x1E, 0x11, 0x1E, 0x10, 0x10],
    // 113 'q'
    [0x00, 0x00, 0x0D, 0x13, 0x0F, 0x01, 0x01],
    // 114 'r'
    [0x00, 0x00, 0x16, 0x19, 0x10, 0x10, 0x10],
    // 115 's'
    [0x00, 0x00, 0x0E, 0x10, 0x0E, 0x01, 0x1E],
    // 116 't'
    [0x08, 0x08, 0x1C, 0x08, 0x08, 0x09, 0x06],
    // 117 'u'
    [0x00, 0x00, 0x11, 0x11, 0x11, 0x13, 0x0D],
    // 118 'v'
    [0x00, 0x00, 0x11, 0x11, 0x11, 0x0A, 0x04],
    // 119 'w'
    [0x00, 0x00, 0x11, 0x11, 0x15, 0x15, 0x0A],
    // 120 'x'
    [0x00, 0x00, 0x11, 0x0A, 0x04, 0x0A, 0x11],
    // 121 'y'
    [0x00, 0x00, 0x11, 0x11, 0x0F, 0x01, 0x0E],
    // 122 'z'
    [0x00, 0x00, 0x1F, 0x02, 0x04, 0x08, 0x1F],
    // 123 '{'
    [0x02, 0x04, 0x04, 0x08, 0x04, 0x04, 0x02],
    // 124 '|'
    [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
    // 125 '}'
    [0x08, 0x04, 0x04, 0x02, 0x04, 0x04, 0x08],
    // 126 '~'
    [0x00, 0x08, 0x15, 0x02, 0x00, 0x00, 0x00],
];

/// Maps a Unicode scalar to its `5x7` bitmap rows (printable ASCII `32..=126`,
/// falling back cleanly to `?` for unknown printable characters or blank for control chars).
#[inline]
pub fn glyph_5x7(ch: char) -> [u8; 7] {
    let code = ch as u32;
    if (32..=126).contains(&code) {
        FONT_5X7[(code - 32) as usize]
    } else if ch.is_control() {
        FONT_5X7[0]
    } else {
        FONT_5X7[(b'?' - 32) as usize]
    }
}

/// Measures the pixel `(width, height)` of `text` rendered with `FONT_5X7` at integer `scale`.
pub fn measure_text_5x7(text: &str, scale: u32) -> (u32, u32) {
    if text.is_empty() {
        return (0, 0);
    }
    let s = scale.max(1);
    let mut max_cols = 0u32;
    let mut lines = 0u32;
    for line in text.split('\n') {
        lines += 1;
        let cols = line.chars().count() as u32;
        if cols > max_cols {
            max_cols = cols;
        }
    }
    let w = if max_cols == 0 {
        0
    } else {
        (max_cols * GLYPH_5X7_ADVANCE - 1) * s
    };
    let h = if lines == 0 {
        0
    } else {
        (lines * (GLYPH_5X7_H + 1) - 1) * s
    };
    (w, h)
}

/// Draws crisp `5x7` ASCII pixel text into `surf` at `(x, y)` scaled by `scale` (`>= 1`).
/// Zero heap allocations; updates `surf`'s dirty rect once for the enclosing span.
pub fn draw_text_5x7(
    surf: &mut BgraSurface,
    x: i32,
    y: i32,
    text: &str,
    color: u32,
    scale: u32,
) {
    if text.is_empty() || surf.width == 0 || surf.height == 0 {
        return;
    }
    let s = scale.max(1) as i32;
    let adv = (GLYPH_5X7_ADVANCE as i32) * s;
    let line_step = ((GLYPH_5X7_H + 1) as i32) * s;
    let sw = surf.width as i32;
    let sh = surf.height as i32;

    let mut min_x = sw;
    let mut min_y = sh;
    let mut max_x = 0i32;
    let mut max_y = 0i32;

    let mut cx = x;
    let mut cy = y;

    for ch in text.chars() {
        if ch == '\n' {
            cx = x;
            cy += line_step;
            continue;
        }
        let rows = glyph_5x7(ch);
        if cx < sw && cx + (GLYPH_5X7_W as i32) * s > 0 && cy < sh && cy + (GLYPH_5X7_H as i32) * s > 0 {
            for (ry, &bits) in rows.iter().enumerate() {
                if bits == 0 {
                    continue;
                }
                for rx in 0..5 {
                    if (bits & (1 << (4 - rx))) != 0 {
                        let px0 = cx + rx * s;
                        let py0 = cy + (ry as i32) * s;
                        for dy in 0..s {
                            let py = py0 + dy;
                            if py < 0 || py >= sh {
                                continue;
                            }
                            let row_off = (py as usize) * (surf.width as usize);
                            for dx in 0..s {
                                let px = px0 + dx;
                                if px >= 0 && px < sw {
                                    surf.pixels[row_off + px as usize] = color;
                                    min_x = min_x.min(px);
                                    min_y = min_y.min(py);
                                    max_x = max_x.max(px + 1);
                                    max_y = max_y.max(py + 1);
                                }
                            }
                        }
                    }
                }
            }
        }
        cx += adv;
    }

    if max_x > min_x && max_y > min_y {
        surf.mark_dirty(DirtyRect::new(
            min_x as u32,
            min_y as u32,
            (max_x - min_x) as u32,
            (max_y - min_y) as u32,
        ));
    }
}

/// Draws single-line `5x7` text clipped cleanly at `max_x` (exclusive) without heap allocations.
pub fn draw_text_5x7_clipped(
    surf: &mut BgraSurface,
    x: i32,
    y: i32,
    max_x: i32,
    text: &str,
    color: u32,
    scale: u32,
) {
    if text.is_empty() || x >= max_x || surf.width == 0 || surf.height == 0 {
        return;
    }
    let s = scale.max(1) as i32;
    let adv = (GLYPH_5X7_ADVANCE as i32) * s;
    let sw = (surf.width as i32).min(max_x);
    let sh = surf.height as i32;

    let mut min_x = sw;
    let mut min_y = sh;
    let mut written_max_x = 0i32;
    let mut written_max_y = 0i32;
    let mut cx = x;

    for ch in text.chars() {
        if cx >= sw {
            break;
        }
        let rows = glyph_5x7(ch);
        if cx + (GLYPH_5X7_W as i32) * s > 0 && y < sh && y + (GLYPH_5X7_H as i32) * s > 0 {
            for (ry, &bits) in rows.iter().enumerate() {
                if bits == 0 {
                    continue;
                }
                for rx in 0..5 {
                    if (bits & (1 << (4 - rx))) != 0 {
                        let px0 = cx + rx * s;
                        let py0 = y + (ry as i32) * s;
                        for dy in 0..s {
                            let py = py0 + dy;
                            if py < 0 || py >= sh {
                                continue;
                            }
                            let row_off = (py as usize) * (surf.width as usize);
                            for dx in 0..s {
                                let px = px0 + dx;
                                if px >= 0 && px < sw {
                                    surf.pixels[row_off + px as usize] = color;
                                    min_x = min_x.min(px);
                                    min_y = min_y.min(py);
                                    written_max_x = written_max_x.max(px + 1);
                                    written_max_y = written_max_y.max(py + 1);
                                }
                            }
                        }
                    }
                }
            }
        }
        cx += adv;
    }

    if written_max_x > min_x && written_max_y > min_y {
        surf.mark_dirty(DirtyRect::new(
            min_x as u32,
            min_y as u32,
            (written_max_x - min_x) as u32,
            (written_max_y - min_y) as u32,
        ));
    }
}

/// Packed-BGRA UI color palette supporting both Astoria's bespoke Modernized graphite deck
/// and `.wsz`-sampled Winamp Classic dialogs, menus, and tooltips.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiColors {
    pub is_classic_wsz: bool,
    pub chassis: u32,
    pub panel: u32,
    pub well_bg: u32,
    pub bevel_light: u32,
    pub bevel_dark: u32,
    pub button_bg: u32,
    pub button_hover: u32,
    pub button_down: u32,
    pub button_text: u32,
    pub text_primary: u32,
    pub text_muted: u32,
    pub well_text: u32,
    pub well_text_muted: u32,
    pub well_current: u32,
    pub selected_bg: u32,
    pub selected_text: u32,
    pub accent: u32,
    pub accent_alt: u32,
    pub peak_red: u32,
    pub titlebar_bg: u32,
    pub titlebar_text: u32,
}

impl UiColors {
    /// Astoria's bespoke dark-graphite audio-instrument palette:
    /// `#17191D` chassis, `#1E2126` panel, `#0A0C0B` recessed OLED well,
    /// `#F2B749` warm amber, `#3FD88A` phosphor mint, `#E05246` peak red.
    pub const fn modern() -> Self {
        Self {
            is_classic_wsz: false,
            chassis: rgb(0x17, 0x19, 0x1D),
            panel: rgb(0x1E, 0x21, 0x26),
            well_bg: rgb(0x0A, 0x0C, 0x0B),
            bevel_light: rgb(0x3B, 0x40, 0x4B),
            bevel_dark: rgb(0x0D, 0x0F, 0x12),
            button_bg: rgb(0x26, 0x2A, 0x31),
            button_hover: rgb(0x32, 0x37, 0x40),
            button_down: rgb(0x1B, 0x1E, 0x23),
            button_text: rgb(0xE4, 0xE8, 0xEE),
            text_primary: rgb(0xE4, 0xE8, 0xEE),
            text_muted: rgb(0x8B, 0x94, 0xA2),
            well_text: rgb(0xE4, 0xE8, 0xEE),
            well_text_muted: rgb(0x7B, 0x84, 0x92),
            well_current: rgb(0xF2, 0xB7, 0x49),
            selected_bg: rgb(0x2E, 0x29, 0x1C),
            selected_text: rgb(0xF2, 0xB7, 0x49),
            accent: rgb(0xF2, 0xB7, 0x49),
            accent_alt: rgb(0x3F, 0xD8, 0x8A),
            peak_red: rgb(0xE0, 0x52, 0x46),
            titlebar_bg: rgb(0x1B, 0x1E, 0x24),
            titlebar_text: rgb(0xE4, 0xE8, 0xEE),
        }
    }

    /// Constructs a `.wsz`-matched packed-BGRA UI palette from `SkinUiPalette`.
    pub const fn from_wsz(p: &SkinUiPalette) -> Self {
        Self {
            is_classic_wsz: true,
            chassis: rgba_to_bgra(p.chassis),
            panel: rgba_to_bgra(p.panel),
            well_bg: rgba_to_bgra(p.well_bg),
            bevel_light: rgba_to_bgra(p.bevel_light),
            bevel_dark: rgba_to_bgra(p.bevel_dark),
            button_bg: rgba_to_bgra(p.button_bg),
            button_hover: rgba_to_bgra(p.button_hover),
            button_down: rgba_to_bgra(p.button_down),
            button_text: rgba_to_bgra(p.button_text),
            text_primary: rgba_to_bgra(p.chassis_text),
            text_muted: rgba_to_bgra(p.chassis_text_muted),
            well_text: rgba_to_bgra(p.well_text),
            well_text_muted: rgba_to_bgra(p.well_text_muted),
            well_current: rgba_to_bgra(p.well_current),
            selected_bg: rgba_to_bgra(p.selected_bg),
            selected_text: rgba_to_bgra(p.selected_text),
            accent: rgba_to_bgra(p.accent),
            accent_alt: rgba_to_bgra(p.accent_alt),
            peak_red: rgb(0xE0, 0x52, 0x46),
            titlebar_bg: rgba_to_bgra(p.titlebar_bg),
            titlebar_text: rgba_to_bgra(p.titlebar_text),
        }
    }
}

impl Default for UiColors {
    fn default() -> Self {
        Self::modern()
    }
}

impl From<SkinUiPalette> for UiColors {
    fn from(palette: SkinUiPalette) -> Self {
        Self::from_wsz(&palette)
    }
}

impl From<&SkinUiPalette> for UiColors {
    fn from(palette: &SkinUiPalette) -> Self {
        Self::from_wsz(palette)
    }
}

/// Visual interaction state for `draw_bevel_button`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ButtonVisualState {
    #[default]
    Normal,
    Hovered,
    Pressed,
    Active,
}

/// Draws a crisp 3D-beveled hardware keycap button with centered `5x7` label.
pub fn draw_bevel_button(
    surf: &mut BgraSurface,
    rect: ScreenRect,
    label: &str,
    state: ButtonVisualState,
    colors: &UiColors,
) {
    if rect.is_empty() {
        return;
    }
    let (fill, light, dark, text_col, press_off) = match state {
        ButtonVisualState::Normal => (
            colors.button_bg,
            colors.bevel_light,
            colors.bevel_dark,
            colors.button_text,
            0,
        ),
        ButtonVisualState::Hovered => (
            colors.button_hover,
            colors.accent,
            colors.bevel_dark,
            colors.button_text,
            0,
        ),
        ButtonVisualState::Pressed => (
            colors.button_down,
            colors.bevel_dark,
            colors.bevel_light,
            colors.accent,
            1,
        ),
        ButtonVisualState::Active => (
            colors.selected_bg,
            colors.accent,
            colors.bevel_dark,
            colors.selected_text,
            0,
        ),
    };

    surf.draw_bevel_rect(rect.x, rect.y, rect.w, rect.h, fill, light, dark);

    if !label.is_empty() {
        let (tw, th) = measure_text_5x7(label, 1);
        let tx = rect.x + (rect.w - tw as i32) / 2 + press_off;
        let ty = rect.y + (rect.h - th as i32) / 2 + press_off;
        draw_text_5x7_clipped(
            surf,
            tx.max(rect.x + 1),
            ty,
            rect.right() - 1,
            label,
            text_col,
            1,
        );
    }
}

/// Draws a compact, contrast-framed tooltip pill anchored to `anchor_rect`, strictly
/// clamped inside `surf`'s bounds (`0..surf.width x 0..surf.height`).
///
/// Returns the exact `ScreenRect` where the pill was drawn.
pub fn draw_tooltip_pill(
    surf: &mut BgraSurface,
    anchor_rect: ScreenRect,
    text: &str,
    colors: &UiColors,
) -> ScreenRect {
    if text.is_empty() || surf.width == 0 || surf.height == 0 {
        return ScreenRect::default();
    }
    let pad_x = 4i32;
    let pad_y = 2i32;
    let border = 1i32;

    let (tw, th) = measure_text_5x7(text, 1);
    let raw_w = (tw as i32) + pad_x * 2 + border * 2;
    let raw_h = (th as i32) + pad_y * 2 + border * 2;

    let sw = surf.width as i32;
    let sh = surf.height as i32;
    let pill_w = raw_w.min(sw);
    let pill_h = raw_h.min(sh);

    let anchor_cx = anchor_rect.x + anchor_rect.w / 2;
    let max_x = (sw - pill_w).max(0);
    let px = (anchor_cx - pill_w / 2).clamp(0, max_x);

    let max_y = (sh - pill_h).max(0);
    let py = if anchor_rect.y - pill_h - 2 >= 0 {
        anchor_rect.y - pill_h - 2
    } else if anchor_rect.bottom() + 2 + pill_h <= sh {
        anchor_rect.bottom() + 2
    } else {
        (anchor_rect.y - pill_h - 2).clamp(0, max_y)
    };

    let pill = ScreenRect::new(px, py, pill_w, pill_h);
    surf.fill_rect(pill.x, pill.y, pill.w, pill.h, colors.well_bg);
    surf.draw_rect_outline(pill.x, pill.y, pill.w, pill.h, colors.accent);

    let tx = pill.x + border + pad_x;
    let ty = pill.y + border + pad_y;
    draw_text_5x7_clipped(
        surf,
        tx,
        ty,
        (pill.right() - border - 1).max(tx),
        text,
        colors.well_current,
        1,
    );

    pill
}

/// Entry definition for `draw_context_menu`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMenuItem {
    pub label: String,
    pub shortcut: Option<String>,
    pub enabled: bool,
    pub checked: bool,
    pub separator_after: bool,
}

impl ContextMenuItem {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            shortcut: None,
            enabled: true,
            checked: false,
            separator_after: false,
        }
    }

    pub fn with_shortcut(mut self, shortcut: impl Into<String>) -> Self {
        self.shortcut = Some(shortcut.into());
        self
    }

    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn with_checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn with_separator_after(mut self, sep: bool) -> Self {
        self.separator_after = sep;
        self
    }
}

const MENU_PAD_X: i32 = 6;
const MENU_ROW_H: i32 = 13;
const MENU_HEADER_H: i32 = 14;
const MENU_SUBTITLE_H: i32 = 11;
const MENU_SEP_H: i32 = 4;

/// Computes the natural `(width, height)` in 1x pixels for a context menu popup.
pub fn measure_context_menu(
    title: &str,
    subtitle: Option<&str>,
    items: &[ContextMenuItem],
) -> (u32, u32) {
    let (title_w, _) = measure_text_5x7(title, 1);
    let mut max_w = title_w + (MENU_PAD_X as u32) * 2 + 4;
    if let Some(sub) = subtitle {
        let (sw, _) = measure_text_5x7(sub, 1);
        max_w = max_w.max(sw + (MENU_PAD_X as u32) * 2 + 4);
    }

    let mut total_h = 2 + MENU_HEADER_H;
    if subtitle.is_some() {
        total_h += MENU_SUBTITLE_H;
    }
    total_h += 2;

    for item in items {
        let (lw, _) = measure_text_5x7(&item.label, 1);
        let sw = item
            .shortcut
            .as_deref()
            .map_or(0, |s| measure_text_5x7(s, 1).0 + 10);
        // Reserve 10px left gutter for checkmarks
        let row_w = 10 + lw + sw + (MENU_PAD_X as u32) * 2 + 4;
        max_w = max_w.max(row_w);
        total_h += MENU_ROW_H;
        if item.separator_after {
            total_h += MENU_SEP_H;
        }
    }
    total_h += 3;

    (max_w.max(96), total_h as u32)
}

/// Draws a crisp pixel-art context menu anchored at `(0, 0)` in `surf`.
///
/// Use `draw_context_menu_at` to position the popup at a non-zero offset inside a larger canvas.
pub fn draw_context_menu(
    surf: &mut BgraSurface,
    title: &str,
    subtitle: Option<&str>,
    items: &[ContextMenuItem],
    hovered_idx: Option<usize>,
    colors: &UiColors,
) -> ScreenRect {
    draw_context_menu_at(surf, 0, 0, title, subtitle, items, hovered_idx, colors)
}

/// Draws a crisp pixel-art context menu at `(origin_x, origin_y)` clamped to `surf`.
#[allow(clippy::too_many_arguments)]
pub fn draw_context_menu_at(
    surf: &mut BgraSurface,
    origin_x: i32,
    origin_y: i32,
    title: &str,
    subtitle: Option<&str>,
    items: &[ContextMenuItem],
    hovered_idx: Option<usize>,
    colors: &UiColors,
) -> ScreenRect {
    if surf.width == 0 || surf.height == 0 {
        return ScreenRect::default();
    }
    let (nat_w, nat_h) = measure_context_menu(title, subtitle, items);
    let sw = surf.width as i32;
    let sh = surf.height as i32;
    let w = (nat_w as i32).min(sw);
    let h = (nat_h as i32).min(sh);
    let x = origin_x.clamp(0, (sw - w).max(0));
    let y = origin_y.clamp(0, (sh - h).max(0));
    let rect = ScreenRect::new(x, y, w, h);

    // Outer frame + 1px raised bevel
    surf.draw_bevel_rect(
        rect.x,
        rect.y,
        rect.w,
        rect.h,
        colors.chassis,
        colors.bevel_light,
        colors.bevel_dark,
    );
    // Crisp accent outer hairline on top
    surf.fill_rect(rect.x + 1, rect.y + 1, (rect.w - 2).max(0), 1, colors.accent);

    // Header title bar
    let mut cur_y = rect.y + 2;
    surf.fill_rect(
        rect.x + 2,
        cur_y,
        (rect.w - 4).max(0),
        MENU_HEADER_H - 1,
        colors.titlebar_bg,
    );
    draw_text_5x7_clipped(
        surf,
        rect.x + MENU_PAD_X,
        cur_y + 3,
        rect.right() - MENU_PAD_X,
        title,
        colors.titlebar_text,
        1,
    );
    cur_y += MENU_HEADER_H;

    if let Some(sub) = subtitle {
        surf.fill_rect(
            rect.x + 2,
            cur_y,
            (rect.w - 4).max(0),
            MENU_SUBTITLE_H,
            colors.panel,
        );
        draw_text_5x7_clipped(
            surf,
            rect.x + MENU_PAD_X,
            cur_y + 2,
            rect.right() - MENU_PAD_X,
            sub,
            colors.text_muted,
            1,
        );
        cur_y += MENU_SUBTITLE_H;
    }

    // Divider below header
    surf.fill_rect(rect.x + 2, cur_y, (rect.w - 4).max(0), 1, colors.bevel_dark);
    cur_y += 2;

    for (idx, item) in items.iter().enumerate() {
        if cur_y + MENU_ROW_H > rect.bottom() - 1 {
            break;
        }
        let is_hovered = hovered_idx == Some(idx) && item.enabled;
        if is_hovered {
            surf.fill_rect(
                rect.x + 2,
                cur_y,
                (rect.w - 4).max(0),
                MENU_ROW_H,
                colors.selected_bg,
            );
            surf.fill_rect(rect.x + 2, cur_y, 2, MENU_ROW_H, colors.accent);
        }

        let fg = if !item.enabled {
            colors.text_muted
        } else if is_hovered {
            colors.selected_text
        } else {
            colors.text_primary
        };

        if item.checked {
            // Crisp 3x3 LED check pip in left gutter
            let cx = rect.x + MENU_PAD_X;
            let cy = cur_y + 5;
            surf.fill_rect(cx, cy, 3, 3, colors.accent_alt);
        }

        let label_x = rect.x + MENU_PAD_X + 8;
        let mut label_max_x = rect.right() - MENU_PAD_X;
        if let Some(sc) = item.shortcut.as_deref() {
            let (sc_w, _) = measure_text_5x7(sc, 1);
            let sc_x = (rect.right() - MENU_PAD_X - sc_w as i32).max(label_x + 12);
            let sc_col = if is_hovered {
                colors.selected_text
            } else {
                colors.text_muted
            };
            draw_text_5x7_clipped(surf, sc_x, cur_y + 3, rect.right() - 2, sc, sc_col, 1);
            label_max_x = (sc_x - 4).max(label_x);
        }

        draw_text_5x7_clipped(surf, label_x, cur_y + 3, label_max_x, &item.label, fg, 1);
        cur_y += MENU_ROW_H;

        if item.separator_after && cur_y + MENU_SEP_H < rect.bottom() {
            surf.fill_rect(
                rect.x + 4,
                cur_y + 1,
                (rect.w - 8).max(0),
                1,
                colors.bevel_dark,
            );
            surf.fill_rect(
                rect.x + 4,
                cur_y + 2,
                (rect.w - 8).max(0),
                1,
                colors.bevel_light,
            );
            cur_y += MENU_SEP_H;
        }
    }

    rect
}

// ---------------------------------------------------------------------------
// Stack-only ASCII formatting helpers (zero heap allocations in deck renderers)
// ---------------------------------------------------------------------------

#[inline]
fn fmt_u32_buf(mut val: u32, buf: &mut [u8; 10]) -> &str {
    if val == 0 {
        buf[9] = b'0';
        return std::str::from_utf8(&buf[9..]).unwrap_or("0");
    }
    let mut pos = 10usize;
    while val > 0 && pos > 0 {
        pos -= 1;
        buf[pos] = b'0' + (val % 10) as u8;
        val /= 10;
    }
    std::str::from_utf8(&buf[pos..]).unwrap_or("")
}

#[inline]
fn fmt_mm_ss_buf(secs: u32, negative: bool, buf: &mut [u8; 6]) -> &str {
    let mins = (secs / 60).min(99);
    let rem = secs % 60;
    let start = if negative {
        buf[0] = b'-';
        0
    } else {
        1
    };
    buf[1] = b'0' + (mins / 10) as u8;
    buf[2] = b'0' + (mins % 10) as u8;
    buf[3] = b':';
    buf[4] = b'0' + (rem / 10) as u8;
    buf[5] = b'0' + (rem % 10) as u8;
    std::str::from_utf8(&buf[start..6]).unwrap_or("00:00")
}

/// Draws the shared 14px Modernized brushed-graphite titlebar with active amber pinstripes.
fn draw_modern_titlebar(
    surf: &mut BgraSurface,
    title: &str,
    active: bool,
    show_menu_btn: bool,
    show_min_shade: bool,
    close_hit: ClassicHit,
    pressed: Option<ClassicHit>,
    colors: &UiColors,
) {
    let w = surf.width as i32;
    surf.fill_rect(0, 0, w, 14, colors.titlebar_bg);
    surf.fill_rect(0, 0, w, 1, colors.bevel_light);
    surf.fill_rect(0, 13, w, 1, colors.bevel_dark);

    let rail_col = if active { colors.accent } else { rgb(0x3E, 0x44, 0x50) };
    let rail_dim = if active {
        rgb(0x7A, 0x5C, 0x24)
    } else {
        rgb(0x2A, 0x2E, 0x36)
    };

    let left_start = if show_menu_btn { 18 } else { 6 };
    let right_end = if show_min_shade { w - 34 } else { w - 16 };
    let (tw, _) = measure_text_5x7(title, 1);
    let badge_w = (tw as i32) + 10;
    let badge_x = ((w - badge_w) / 2).max(left_start);

    // Left and right twin horizontal hardware pinstripe rails
    if badge_x > left_start + 2 {
        surf.fill_rect(left_start, 5, badge_x - left_start - 3, 1, rail_col);
        surf.fill_rect(left_start, 8, badge_x - left_start - 3, 1, rail_dim);
    }
    let right_rail_x = badge_x + badge_w + 3;
    if right_end > right_rail_x {
        surf.fill_rect(right_rail_x, 5, right_end - right_rail_x, 1, rail_col);
        surf.fill_rect(right_rail_x, 8, right_end - right_rail_x, 1, rail_dim);
    }

    // Centered engraved title badge
    surf.draw_bevel_rect(
        badge_x,
        2,
        badge_w,
        10,
        colors.well_bg,
        colors.bevel_dark,
        colors.bevel_light,
    );
    draw_text_5x7_clipped(
        surf,
        badge_x + 5,
        4,
        badge_x + badge_w - 2,
        title,
        if active { colors.accent } else { colors.text_muted },
        1,
    );

    // Left menu button [O] at (6, 3, 9, 9)
    if show_menu_btn {
        let st = if pressed == Some(ClassicHit::MainMenu) {
            ButtonVisualState::Pressed
        } else {
            ButtonVisualState::Normal
        };
        draw_bevel_button(surf, ScreenRect::new(6, 3, 9, 9), "", st, colors);
        surf.fill_rect(8, 6, 5, 1, colors.accent);
        surf.fill_rect(8, 8, 5, 1, colors.text_muted);
    }

    // Right window buttons: Minimize (244,3), Shade (254,3), Close (264,3)
    if show_min_shade && w >= 275 {
        let min_st = if pressed == Some(ClassicHit::MinimizeWindow) {
            ButtonVisualState::Pressed
        } else {
            ButtonVisualState::Normal
        };
        draw_bevel_button(surf, ScreenRect::new(244, 3, 9, 9), "", min_st, colors);
        surf.fill_rect(246, 9, 5, 1, colors.text_primary);

        let shade_st = if pressed == Some(ClassicHit::ToggleShade) {
            ButtonVisualState::Pressed
        } else {
            ButtonVisualState::Normal
        };
        draw_bevel_button(surf, ScreenRect::new(254, 3, 9, 9), "", shade_st, colors);
        surf.fill_rect(256, 5, 5, 1, colors.text_primary);
        surf.fill_rect(256, 8, 5, 1, colors.text_muted);
    }

    if w >= 14 {
        let cx = w - 11;
        let close_st = if pressed == Some(close_hit) {
            ButtonVisualState::Pressed
        } else {
            ButtonVisualState::Normal
        };
        draw_bevel_button(surf, ScreenRect::new(cx, 3, 9, 9), "", close_st, colors);
        for i in 0..5 {
            surf.set_pixel((cx + 2 + i) as u32, (5 + i) as u32, colors.text_primary);
            surf.set_pixel((cx + 6 - i) as u32, (5 + i) as u32, colors.text_primary);
        }
    }
}

/// Draws the 76x16 live spectrum analyzer or oscilloscope into the Modernized OLED well.
fn draw_modern_visualizer(
    surf: &mut BgraSurface,
    state: &ClassicRenderState,
    vx: i32,
    vy: i32,
    colors: &UiColors,
) {
    let vw = 76i32;
    let vh = 16i32;
    surf.fill_rect(vx, vy, vw, vh, colors.well_bg);

    // Subtle recessed instrument grid dots every 2px
    let grid = rgb(0x16, 0x1E, 0x1B);
    for gy in (0..vh).step_by(2) {
        for gx in (0..vw).step_by(2) {
            surf.set_pixel((vx + gx) as u32, (vy + gy) as u32, grid);
        }
    }

    match state.vis_mode {
        ClassicVisMode::Spectrum => {
            for i in 0..19 {
                let bx = vx + (i as i32) * 4;
                let level = state.spectrum_bars[i].clamp(0.0, 1.0);
                let bar_h = (level * (vh as f32)).round() as i32;
                for row in 0..bar_h.min(vh) {
                    let py = vy + vh - 1 - row;
                    let col = if row >= 13 {
                        colors.peak_red
                    } else if row >= 9 {
                        colors.accent
                    } else {
                        colors.accent_alt
                    };
                    surf.fill_rect(bx, py, 3, 1, col);
                }

                let peak = state.spectrum_peaks[i].clamp(0.0, 1.0);
                if peak > 0.02 {
                    let peak_row = ((peak * ((vh - 1) as f32)).round() as i32).clamp(0, vh - 1);
                    let py = vy + vh - 1 - peak_row;
                    surf.fill_rect(bx, py, 3, 1, colors.peak_red);
                }
            }
        }
        ClassicVisMode::Oscilloscope => {
            let mid = vy + vh / 2;
            let mut prev_y = mid;
            for x in 0..76 {
                let sample = state.oscilloscope[x].clamp(-1.0, 1.0);
                let y = (mid - (sample * 7.0).round() as i32).clamp(vy, vy + vh - 1);
                let y0 = y.min(prev_y);
                let y1 = y.max(prev_y);
                for py in y0..=y1 {
                    surf.set_pixel((vx + x as i32) as u32, py as u32, colors.accent_alt);
                }
                prev_y = y;
            }
        }
        ClassicVisMode::Off => {}
    }
    surf.mark_dirty(DirtyRect::new(vx as u32, vy as u32, vw as u32, vh as u32));
}

/// Evaluates a smooth Catmull-Rom spline across the 10 EQ bands at `pos in 0.0..=9.0`.
fn eval_eq_spline(bands: &[f32; 10], pos: f32) -> f32 {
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

/// Renders Astoria's Modernized 275px Main Player window (`275x116` normal or `275x14` shaded)
/// directly into `surf` with zero heap allocations.
pub fn draw_modern_main_window(surf: &mut BgraSurface, state: &ClassicRenderState) {
    let colors = UiColors::modern();
    let expected_h = if state.shade_mode {
        SHADE_HEIGHT
    } else {
        MAIN_HEIGHT
    };
    if surf.width < WINAMP_WIDTH || surf.height < expected_h {
        surf.resize_clear(WINAMP_WIDTH, expected_h);
    }

    let disp_secs = if state.time_remaining {
        state.duration_secs.saturating_sub(state.elapsed_secs)
    } else {
        state.elapsed_secs
    };
    let mut time_buf = [0u8; 6];
    let time_str = fmt_mm_ss_buf(disp_secs, state.time_remaining, &mut time_buf);

    if state.shade_mode {
        draw_modern_titlebar(
            surf,
            "ASTORIA",
            state.window_active,
            true,
            true,
            ClassicHit::CloseWindow,
            state.pressed,
            &colors,
        );
        // Compact OLED time readout in the WindowShade strip
        surf.draw_bevel_rect(124, 2, 42, 10, colors.well_bg, colors.bevel_dark, colors.bevel_light);
        draw_text_5x7_clipped(surf, 128, 4, 164, time_str, colors.accent, 1);
        return;
    }

    // 1. Anodized dark graphite chassis + crisp 3D hardware bevel
    surf.draw_bevel_rect(
        0,
        0,
        WINAMP_WIDTH as i32,
        MAIN_HEIGHT as i32,
        colors.chassis,
        colors.bevel_light,
        colors.bevel_dark,
    );

    // 2. Top 14px titlebar
    draw_modern_titlebar(
        surf,
        "ASTORIA",
        state.window_active,
        true,
        true,
        ClassicHit::CloseWindow,
        state.pressed,
        &colors,
    );

    // 3. Left clutterbar strip (O A I D V) at (10, 22, 8, 43)
    surf.draw_bevel_rect(10, 22, 8, 43, colors.panel, colors.bevel_dark, colors.bevel_light);
    for idx in 0..5 {
        let dot_col = if idx == 3 { colors.accent } else { colors.text_muted };
        surf.fill_rect(13, 25 + idx * 8, 2, 2, dot_col);
    }

    // 4. Left OLED instrument well (clock + status LED + 76x16 live visualizer)
    surf.draw_bevel_rect(21, 22, 82, 40, colors.well_bg, colors.bevel_dark, colors.bevel_light);

    // Play / Pause / Stop hardware indicator icon
    match state.play_state {
        ClassicPlayState::Playing => {
            for dy in 0..7i32 {
                let span = (4 - (dy - 3).abs()).max(1);
                surf.fill_rect(25, 26 + dy, span, 1, colors.accent_alt);
            }
        }
        ClassicPlayState::Paused => {
            surf.fill_rect(25, 26, 2, 7, colors.accent);
            surf.fill_rect(29, 26, 2, 7, colors.accent);
        }
        ClassicPlayState::Stopped => {
            surf.fill_rect(25, 26, 6, 6, colors.text_muted);
        }
    }

    // Large crisp amber digital clock (2x scale for MM:SS, or 1x with minus sign when negative)
    if state.time_remaining {
        draw_text_5x7_clipped(surf, 34, 29, 41, "-", colors.accent, 1);
        let mut pos_buf = [0u8; 6];
        let pos_str = fmt_mm_ss_buf(disp_secs, false, &mut pos_buf);
        draw_text_5x7_clipped(surf, 41, 25, 101, pos_str, colors.accent, 2);
    } else {
        draw_text_5x7_clipped(surf, 38, 25, 101, time_str, colors.accent, 2);
    }

    // Live 76x16 visualizer at Winamp exact (24, 43)
    draw_modern_visualizer(surf, state, 24, 43, &colors);

    // 5. Right OLED readout cluster (track marquee + kbps/kHz + mono/stereo)
    surf.draw_bevel_rect(108, 22, 159, 15, colors.well_bg, colors.bevel_dark, colors.bevel_light);
    // Horizontal marquee scroll (zero alloc by slicing char offset)
    let title = if state.track_marquee.is_empty() {
        "ASTORIA PRECISION DECK"
    } else {
        state.track_marquee.as_str()
    };
    let char_count = title.chars().count();
    let max_visible_chars = 25usize;
    if char_count <= max_visible_chars {
        draw_text_5x7_clipped(surf, 111, 26, 264, title, colors.accent, 1);
    } else {
        let char_off = (state.marquee_offset / 6) % (char_count + 4);
        let start_byte = title
            .char_indices()
            .nth(char_off.min(char_count))
            .map_or(title.len(), |(b, _)| b);
        draw_text_5x7_clipped(surf, 111, 26, 264, &title[start_byte..], colors.accent, 1);
    }

    // Bitrate / Sample rate recessed wells
    surf.draw_bevel_rect(108, 40, 38, 13, colors.well_bg, colors.bevel_dark, colors.bevel_light);
    let mut br_buf = [0u8; 10];
    let br_str = fmt_u32_buf(state.bitrate_kbps, &mut br_buf);
    draw_text_5x7_clipped(surf, 111, 43, 144, br_str, colors.accent_alt, 1);

    surf.draw_bevel_rect(152, 40, 28, 13, colors.well_bg, colors.bevel_dark, colors.bevel_light);
    let mut sr_buf = [0u8; 10];
    let sr_str = fmt_u32_buf(state.sample_rate_khz, &mut sr_buf);
    draw_text_5x7_clipped(surf, 155, 43, 178, sr_str, colors.accent_alt, 1);

    // Mono / Stereo badges
    let mono_col = if !state.stereo {
        colors.accent_alt
    } else {
        rgb(0x3D, 0x43, 0x4E)
    };
    let stereo_col = if state.stereo {
        colors.accent_alt
    } else {
        rgb(0x3D, 0x43, 0x4E)
    };
    draw_text_5x7_clipped(surf, 186, 43, 214, "MONO", mono_col, 1);
    draw_text_5x7_clipped(surf, 224, 43, 266, "STEREO", stereo_col, 1);

    // 6. Volume slider (107, 57, 68, 13) + Balance slider (177, 57, 38, 13)
    surf.draw_bevel_rect(107, 59, 68, 9, colors.well_bg, colors.bevel_dark, colors.bevel_light);
    let vol_fill = (state.volume.clamp(0.0, 1.0) * 64.0).round() as i32;
    let vol_col = if state.volume > 0.85 {
        colors.peak_red
    } else if state.volume > 0.60 {
        colors.accent
    } else {
        colors.accent_alt
    };
    if vol_fill > 0 {
        surf.fill_rect(109, 62, vol_fill, 3, vol_col);
    }
    let vol_thumb_x = 108 + (state.volume.clamp(0.0, 1.0) * 54.0).round() as i32;
    surf.draw_bevel_rect(
        vol_thumb_x,
        58,
        12,
        11,
        colors.button_bg,
        colors.bevel_light,
        colors.bevel_dark,
    );
    surf.fill_rect(vol_thumb_x + 5, 60, 2, 7, colors.accent);

    surf.draw_bevel_rect(177, 59, 38, 9, colors.well_bg, colors.bevel_dark, colors.bevel_light);
    surf.fill_rect(196, 61, 1, 5, colors.text_muted);
    let bal_norm = (state.balance.clamp(-1.0, 1.0) + 1.0) * 0.5;
    let bal_thumb_x = 178 + (bal_norm * 26.0).round() as i32;
    surf.draw_bevel_rect(
        bal_thumb_x,
        58,
        10,
        11,
        colors.button_bg,
        colors.bevel_light,
        colors.bevel_dark,
    );

    // EQ & PL toggle keycaps
    let eq_st = if state.pressed == Some(ClassicHit::ToggleEq) {
        ButtonVisualState::Pressed
    } else if state.show_eq {
        ButtonVisualState::Active
    } else {
        ButtonVisualState::Normal
    };
    draw_bevel_button(surf, ScreenRect::new(219, 58, 23, 12), "EQ", eq_st, &colors);

    let pl_st = if state.pressed == Some(ClassicHit::TogglePl) {
        ButtonVisualState::Pressed
    } else if state.show_pl {
        ButtonVisualState::Active
    } else {
        ButtonVisualState::Normal
    };
    draw_bevel_button(surf, ScreenRect::new(242, 58, 23, 12), "PL", pl_st, &colors);

    // 7. Seek / position scrubber (16, 72, 248, 10)
    surf.draw_bevel_rect(16, 73, 248, 8, colors.well_bg, colors.bevel_dark, colors.bevel_light);
    let frac = if state.duration_secs > 0 {
        (state.elapsed_secs as f32 / state.duration_secs as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let prog_w = (frac * 244.0).round() as i32;
    if prog_w > 0 {
        surf.fill_rect(18, 76, prog_w, 2, colors.accent_alt);
    }
    let thumb_x = 17 + (frac * 220.0).round() as i32;
    surf.draw_bevel_rect(
        thumb_x,
        72,
        26,
        10,
        colors.button_bg,
        colors.bevel_light,
        colors.bevel_dark,
    );
    surf.fill_rect(thumb_x + 12, 74, 2, 6, colors.accent);

    // 8. Transport keycaps + Eject + Shuffle + Repeat
    let transport: [(i32, i32, &str, ClassicHit); 5] = [
        (16, 23, "|<", ClassicHit::Prev),
        (39, 23, ">", ClassicHit::Play),
        (62, 23, "||", ClassicHit::Pause),
        (85, 23, "[]", ClassicHit::Stop),
        (108, 22, ">|", ClassicHit::Next),
    ];
    for (bx, bw, lbl, hit) in transport {
        let st = if state.pressed == Some(hit) {
            ButtonVisualState::Pressed
        } else if (hit == ClassicHit::Play && state.play_state == ClassicPlayState::Playing)
            || (hit == ClassicHit::Pause && state.play_state == ClassicPlayState::Paused)
        {
            ButtonVisualState::Active
        } else {
            ButtonVisualState::Normal
        };
        draw_bevel_button(surf, ScreenRect::new(bx, 88, bw, 18), lbl, st, &colors);
    }

    let eject_st = if state.pressed == Some(ClassicHit::Eject) {
        ButtonVisualState::Pressed
    } else {
        ButtonVisualState::Normal
    };
    draw_bevel_button(surf, ScreenRect::new(136, 89, 22, 16), "^", eject_st, &colors);

    let shuf_st = if state.pressed == Some(ClassicHit::Shuffle) {
        ButtonVisualState::Pressed
    } else if state.shuffle != ClassicShuffleMode::Off {
        ButtonVisualState::Active
    } else {
        ButtonVisualState::Normal
    };
    let shuf_lbl = match state.shuffle {
        ClassicShuffleMode::Smart => "SMRT",
        _ => "SHUF",
    };
    draw_bevel_button(surf, ScreenRect::new(164, 89, 46, 15), shuf_lbl, shuf_st, &colors);
    if state.shuffle != ClassicShuffleMode::Off {
        let led = if state.shuffle == ClassicShuffleMode::Smart {
            colors.accent
        } else {
            colors.accent_alt
        };
        surf.fill_rect(167, 92, 3, 3, led);
    }

    let rep_st = if state.pressed == Some(ClassicHit::Repeat) {
        ButtonVisualState::Pressed
    } else if state.repeat != ClassicRepeatMode::Off {
        ButtonVisualState::Active
    } else {
        ButtonVisualState::Normal
    };
    let rep_lbl = match state.repeat {
        ClassicRepeatMode::One => "R1",
        _ => "REP",
    };
    draw_bevel_button(surf, ScreenRect::new(210, 89, 28, 15), rep_lbl, rep_st, &colors);

    // Subtle acoustic badge + bottom-right scale grip dots
    surf.draw_bevel_rect(244, 89, 22, 16, colors.panel, colors.bevel_dark, colors.bevel_light);
    surf.fill_rect(248, 95, 3, 5, colors.accent_alt);
    surf.fill_rect(253, 92, 3, 8, colors.accent);
    surf.fill_rect(258, 94, 3, 6, colors.accent_alt);

    surf.mark_all_dirty();
}

/// Renders Astoria's Modernized 275x116 10-band Equalizer window into `surf` (zero heap allocs).
pub fn draw_modern_eq_window(surf: &mut BgraSurface, state: &ClassicRenderState) {
    let colors = UiColors::modern();
    if surf.width < WINAMP_WIDTH || surf.height < EQ_HEIGHT {
        surf.resize_clear(WINAMP_WIDTH, EQ_HEIGHT);
    }

    // Outer chassis
    surf.draw_bevel_rect(
        0,
        0,
        WINAMP_WIDTH as i32,
        EQ_HEIGHT as i32,
        colors.chassis,
        colors.bevel_light,
        colors.bevel_dark,
    );

    draw_modern_titlebar(
        surf,
        "EQUALIZER",
        state.window_active,
        false,
        false,
        ClassicHit::ToggleEq,
        state.pressed,
        &colors,
    );

    // Top toggle strip: ON (14, 18, 25, 12), AUTO (39, 18, 33, 12), PRESETS (217, 18, 44, 12)
    let on_st = if state.pressed == Some(ClassicHit::EqToggleOn) {
        ButtonVisualState::Pressed
    } else if state.eq_enabled {
        ButtonVisualState::Active
    } else {
        ButtonVisualState::Normal
    };
    draw_bevel_button(surf, ScreenRect::new(14, 18, 25, 12), "ON", on_st, &colors);

    let auto_st = if state.pressed == Some(ClassicHit::EqToggleAuto) {
        ButtonVisualState::Pressed
    } else if state.eq_auto {
        ButtonVisualState::Active
    } else {
        ButtonVisualState::Normal
    };
    draw_bevel_button(surf, ScreenRect::new(39, 18, 33, 12), "AUTO", auto_st, &colors);

    let presets_st = if state.pressed == Some(ClassicHit::EqPresets) {
        ButtonVisualState::Pressed
    } else {
        ButtonVisualState::Normal
    };
    draw_bevel_button(surf, ScreenRect::new(217, 18, 44, 12), "PRESET", presets_st, &colors);

    // Live EQ frequency-response Catmull-Rom spline OLED well (86, 17, 113, 19)
    let gx = 86i32;
    let gy = 17i32;
    let gw = 113i32;
    let gh = 19i32;
    surf.draw_bevel_rect(gx, gy, gw, gh, colors.well_bg, colors.bevel_dark, colors.bevel_light);

    let mid_y = gy + gh / 2;
    let zero_line = rgb(0x28, 0x30, 0x38);
    for x in (gx + 2..gx + gw - 2).step_by(2) {
        surf.set_pixel(x as u32, mid_y as u32, zero_line);
    }

    let curve_col = if state.eq_enabled {
        colors.accent_alt
    } else {
        colors.text_muted
    };
    let mut prev_cy = mid_y;
    for dx in 0..(gw - 4) {
        let pos = (dx as f32) * 9.0 / ((gw - 5).max(1) as f32);
        let db = eval_eq_spline(&state.eq_bands_db, pos);
        let cy = (mid_y - ((db / 12.0) * 7.0).round() as i32).clamp(gy + 2, gy + gh - 3);
        let y0 = cy.min(prev_cy);
        let y1 = cy.max(prev_cy);
        let col = if state.eq_enabled && db.abs() > 8.5 {
            colors.accent
        } else {
            curve_col
        };
        for py in y0..=y1 {
            surf.set_pixel((gx + 2 + dx) as u32, py as u32, col);
        }
        prev_cy = cy;
    }

    // Helper closure for vertical hardware faders
    let draw_fader = |surf: &mut BgraSurface, fx: i32, db: f32, enabled: bool| {
        let fy = 38i32;
        let fh = 63i32;
        let rail_x = fx + 5;
        surf.draw_bevel_rect(rail_x, fy, 4, fh, colors.well_bg, colors.bevel_dark, colors.bevel_light);
        let center_y = fy + fh / 2;
        surf.fill_rect(fx + 1, center_y, 3, 1, colors.text_muted);
        surf.fill_rect(fx + 10, center_y, 3, 1, colors.text_muted);

        let norm = (db.clamp(-12.0, 12.0) + 12.0) / 24.0;
        let thumb_y = fy + ((1.0 - norm) * ((fh - 11) as f32)).round() as i32;
        let fill_col = if !enabled {
            colors.text_muted
        } else if db > 6.0 {
            colors.accent
        } else {
            colors.accent_alt
        };
        if thumb_y + 5 < center_y {
            surf.fill_rect(rail_x + 1, thumb_y + 5, 2, center_y - (thumb_y + 5), fill_col);
        } else if thumb_y + 5 > center_y {
            surf.fill_rect(rail_x + 1, center_y, 2, (thumb_y + 5) - center_y, fill_col);
        }

        surf.draw_bevel_rect(
            fx + 1,
            thumb_y,
            12,
            11,
            colors.button_bg,
            colors.bevel_light,
            colors.bevel_dark,
        );
        surf.fill_rect(fx + 3, thumb_y + 5, 8, 1, if enabled { colors.accent } else { colors.text_muted });
    };

    // Preamp fader at x=21 + 10 frequency bands at x=78 + i*18
    draw_fader(surf, 21, state.eq_preamp_db, state.eq_enabled);
    draw_text_5x7_clipped(surf, 16, 104, 48, "PRE", colors.text_muted, 1);

    const BAND_TAGS: [&str; 10] = ["60", "170", "310", "600", "1K", "3K", "6K", "12K", "14K", "16K"];
    for (i, &tag) in BAND_TAGS.iter().enumerate() {
        let fx = 78 + (i as i32) * 18;
        draw_fader(surf, fx, state.eq_bands_db[i], state.eq_enabled);
        draw_text_5x7_clipped(surf, fx - 1, 104, fx + 18, tag, colors.text_muted, 1);
    }

    surf.mark_all_dirty();
}

/// Renders Astoria's Modernized 275px Playlist window into `surf` with zero heap allocations.
pub fn draw_modern_playlist_window(surf: &mut BgraSurface, state: &ClassicRenderState) {
    let colors = UiColors::modern();
    let target_h = state.pl_height.max(PL_MIN_HEIGHT);
    if surf.width < WINAMP_WIDTH || surf.height < target_h {
        surf.resize_clear(WINAMP_WIDTH, target_h);
    }
    let h = surf.height as i32;

    // Outer chassis
    surf.draw_bevel_rect(
        0,
        0,
        WINAMP_WIDTH as i32,
        h,
        colors.chassis,
        colors.bevel_light,
        colors.bevel_dark,
    );

    draw_modern_titlebar(
        surf,
        "PLAYLIST",
        state.window_active,
        false,
        false,
        ClassicHit::TogglePl,
        state.pressed,
        &colors,
    );

    let mut well_top = 18i32;

    // Optional navigation tabs / breadcrumb strip
    if state.pl_nav_enabled {
        if let Some(crumb) = state.pl_breadcrumb.as_deref() {
            draw_bevel_button(surf, ScreenRect::new(10, 17, 16, 12), "<", ButtonVisualState::Normal, &colors);
            surf.draw_bevel_rect(28, 17, 198, 12, colors.well_bg, colors.bevel_dark, colors.bevel_light);
            draw_text_5x7_clipped(surf, 32, 20, 223, crumb, colors.accent, 1);
            draw_bevel_button(surf, ScreenRect::new(228, 17, 36, 12), "PLAY", ButtonVisualState::Active, &colors);
        } else {
            const TABS: [(ClassicPlTab, &str, i32, i32); 6] = [
                (ClassicPlTab::Queue, "Q", 12, 40),
                (ClassicPlTab::Playlists, "PL", 52, 41),
                (ClassicPlTab::Liked, "LIKE", 93, 40),
                (ClassicPlTab::Recent, "REC", 133, 41),
                (ClassicPlTab::Dj, "DJ", 174, 40),
                (ClassicPlTab::Devices, "DEV", 214, 41),
            ];
            for (tab, lbl, tx, tw) in TABS {
                let st = if state.pl_active_tab == tab {
                    ButtonVisualState::Active
                } else {
                    ButtonVisualState::Normal
                };
                draw_bevel_button(surf, ScreenRect::new(tx, 17, tw, 12), lbl, st, &colors);
            }
        }
        well_top = 32;
    }

    let search_h = if state.pl_nav_enabled { 15 } else { 0 };
    let footer_h = 24i32;
    let well_bottom = (h - footer_h - search_h - 4).max(well_top + 20);
    let well_h = well_bottom - well_top;

    // Recessed playlist tracklist OLED viewport
    surf.draw_bevel_rect(10, well_top, 246, well_h, colors.well_bg, colors.bevel_dark, colors.bevel_light);

    let row_h = 10i32;
    let visible_rows = ((well_h - 4) / row_h).max(1) as usize;
    let row_alt_bg = blend_bgra(colors.well_bg, bgra(0xFF, 0xFF, 0xFF, 10));

    for vis_i in 0..visible_rows {
        let row_idx = state.playlist_scroll + vis_i;
        let Some(row) = state.playlist_rows.get(row_idx) else {
            break;
        };
        let ry = well_top + 2 + (vis_i as i32) * row_h;
        if row.is_current {
            surf.fill_rect(11, ry, 244, row_h, colors.selected_bg);
            surf.fill_rect(11, ry, 2, row_h, colors.accent);
        } else if vis_i & 1 == 1 {
            surf.fill_rect(11, ry, 244, row_h, row_alt_bg);
        }

        let fg = if row.is_current {
            colors.well_current
        } else {
            colors.well_text
        };

        let (dur_w, _) = measure_text_5x7(&row.duration_text, 1);
        let dur_x = (252 - dur_w as i32).max(180);
        if !row.duration_text.is_empty() {
            draw_text_5x7_clipped(
                surf,
                dur_x,
                ry + 2,
                254,
                &row.duration_text,
                if row.is_current {
                    colors.accent
                } else {
                    colors.well_text_muted
                },
                1,
            );
        }
        draw_text_5x7_clipped(surf, 15, ry + 2, dur_x - 4, &row.label, fg, 1);
    }

    // Vertical scrollbar track + thumb
    surf.draw_bevel_rect(
        259,
        well_top,
        8,
        well_h,
        colors.well_bg,
        colors.bevel_dark,
        colors.bevel_light,
    );
    let total_rows = state.playlist_rows.len();
    let max_scroll = total_rows.saturating_sub(visible_rows);
    let thumb_h = if total_rows <= visible_rows || total_rows == 0 {
        (well_h - 4).max(8)
    } else {
        (((visible_rows as i32) * (well_h - 4)) / (total_rows as i32)).clamp(10, well_h - 4)
    };
    let travel = (well_h - 4 - thumb_h).max(0);
    let thumb_y = well_top
        + 2
        + if max_scroll == 0 {
            0
        } else {
            ((state.playlist_scroll.min(max_scroll) as i32) * travel) / (max_scroll as i32)
        };
    surf.draw_bevel_rect(
        260,
        thumb_y,
        6,
        thumb_h,
        colors.button_bg,
        colors.bevel_light,
        colors.bevel_dark,
    );

    // Optional inline search box
    if state.pl_nav_enabled {
        let sy = well_bottom + 2;
        surf.fill_rect(10, sy, 224, 13, colors.well_bg);
        surf.draw_rect_outline(
            10,
            sy,
            224,
            13,
            if state.pl_search_focused {
                colors.accent
            } else {
                colors.bevel_dark
            },
        );
        if state.pl_search_text.is_empty() {
            draw_text_5x7_clipped(surf, 14, sy + 3, 230, "FIND TRACK OR ARTIST...", colors.well_text_muted, 1);
        } else {
            draw_text_5x7_clipped(surf, 14, sy + 3, 230, &state.pl_search_text, colors.well_text, 1);
        }
        draw_bevel_button(surf, ScreenRect::new(236, sy, 31, 13), "GO", ButtonVisualState::Normal, &colors);
    }

    // Bottom control strip + count readout + corner resize grip
    let fy = h - footer_h;
    draw_bevel_button(surf, ScreenRect::new(10, fy + 4, 28, 14), "ADD", ButtonVisualState::Normal, &colors);
    draw_bevel_button(surf, ScreenRect::new(40, fy + 4, 28, 14), "REM", ButtonVisualState::Normal, &colors);
    draw_bevel_button(surf, ScreenRect::new(70, fy + 4, 28, 14), "SEL", ButtonVisualState::Normal, &colors);
    draw_bevel_button(surf, ScreenRect::new(100, fy + 4, 34, 14), "MISC", ButtonVisualState::Normal, &colors);

    surf.draw_bevel_rect(142, fy + 4, 96, 14, colors.well_bg, colors.bevel_dark, colors.bevel_light);
    let mut cnt_buf = [0u8; 10];
    let cnt_str = fmt_u32_buf(total_rows as u32, &mut cnt_buf);
    draw_text_5x7_clipped(surf, 146, fy + 8, 180, cnt_str, colors.accent_alt, 1);
    draw_text_5x7_clipped(surf, 174, fy + 8, 234, "TRACKS", colors.well_text_muted, 1);

    // 3 diagonal etched corner resize grip lines at bottom-right
    for k in 0..3 {
        let len = 4 + k * 3;
        for step in 0..len {
            let gx = (WINAMP_WIDTH as i32 - 3 - step) as u32;
            let gy = (h - 3 - (len - 1 - step)) as u32;
            surf.set_pixel(gx, gy, colors.accent);
        }
    }

    surf.mark_all_dirty();
}
