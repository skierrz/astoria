//! Original clean-room procedural default Classic Winamp-compatible skin for Audia.
//!
//! Generates every standard Winamp 2.x sprite sheet (`main`, `titlebar`, `cbuttons`,
//! `shufrep`, `volume`, `balance`, `posbar`, `monoster`, `playpaus`, `numbers`, `text`,
//! `eqmain`, `pledit`, `gen`) purely in code with zero third-party bitmap assets.

use crate::bmp::RgbaImage;
use crate::text_configs::{PleditConfig, RegionMasks, VisColors};
use crate::WszSkin;

const BG_MAIN: [u8; 4] = [30, 34, 42, 255];
const BG_DARK: [u8; 4] = [18, 21, 27, 255];
const BG_LCD: [u8; 4] = [8, 11, 13, 255];
const BEVEL_HI: [u8; 4] = [66, 74, 88, 255];
const BEVEL_LO: [u8; 4] = [12, 14, 18, 255];
const BTN_FACE: [u8; 4] = [52, 58, 70, 255];
const BTN_DOWN: [u8; 4] = [38, 43, 52, 255];
const ACCENT: [u8; 4] = [72, 232, 140, 255];
const ACCENT_DIM: [u8; 4] = [34, 72, 54, 255];
const AMBER: [u8; 4] = [232, 182, 68, 255];
const TEXT_HI: [u8; 4] = [226, 232, 240, 255];
const TEXT_DIM: [u8; 4] = [120, 132, 148, 255];

fn draw_3x5_char(img: &mut RgbaImage, ch: char, x0: i32, y0: i32, color: [u8; 4]) {
    let rows: [u8; 5] = match ch.to_ascii_uppercase() {
        'A' => [0b010, 0b101, 0b111, 0b101, 0b101],
        'B' => [0b110, 0b101, 0b110, 0b101, 0b110],
        'C' => [0b011, 0b100, 0b100, 0b100, 0b011],
        'D' => [0b110, 0b101, 0b101, 0b101, 0b110],
        'E' => [0b111, 0b100, 0b110, 0b100, 0b111],
        'F' => [0b111, 0b100, 0b110, 0b100, 0b100],
        'G' => [0b011, 0b100, 0b101, 0b101, 0b011],
        'H' => [0b101, 0b101, 0b111, 0b101, 0b101],
        'I' => [0b111, 0b010, 0b010, 0b010, 0b111],
        'J' => [0b001, 0b001, 0b001, 0b101, 0b010],
        'K' => [0b101, 0b101, 0b110, 0b101, 0b101],
        'L' => [0b100, 0b100, 0b100, 0b100, 0b111],
        'M' => [0b101, 0b111, 0b111, 0b101, 0b101],
        'N' => [0b110, 0b101, 0b101, 0b101, 0b101],
        'O' => [0b010, 0b101, 0b101, 0b101, 0b010],
        'P' => [0b110, 0b101, 0b110, 0b100, 0b100],
        'Q' => [0b010, 0b101, 0b101, 0b111, 0b011],
        'R' => [0b110, 0b101, 0b110, 0b101, 0b101],
        'S' => [0b011, 0b100, 0b010, 0b001, 0b110],
        'T' => [0b111, 0b010, 0b010, 0b010, 0b010],
        'U' => [0b101, 0b101, 0b101, 0b101, 0b111],
        'V' => [0b101, 0b101, 0b101, 0b101, 0b010],
        'W' => [0b101, 0b101, 0b111, 0b111, 0b101],
        'X' => [0b101, 0b101, 0b010, 0b101, 0b101],
        'Y' => [0b101, 0b101, 0b010, 0b010, 0b010],
        'Z' => [0b111, 0b001, 0b010, 0b100, 0b111],
        '0' => [0b111, 0b101, 0b101, 0b101, 0b111],
        '1' => [0b010, 0b110, 0b010, 0b010, 0b111],
        '2' => [0b111, 0b001, 0b111, 0b100, 0b111],
        '3' => [0b111, 0b001, 0b011, 0b001, 0b111],
        '4' => [0b101, 0b101, 0b111, 0b001, 0b001],
        '5' => [0b111, 0b100, 0b111, 0b001, 0b111],
        '6' => [0b111, 0b100, 0b111, 0b101, 0b111],
        '7' => [0b111, 0b001, 0b001, 0b010, 0b010],
        '8' => [0b111, 0b101, 0b111, 0b101, 0b111],
        '9' => [0b111, 0b101, 0b111, 0b001, 0b111],
        '-' => [0b000, 0b000, 0b111, 0b000, 0b000],
        ':' => [0b000, 0b010, 0b000, 0b010, 0b000],
        '.' => [0b000, 0b000, 0b000, 0b000, 0b010],
        '(' => [0b010, 0b100, 0b100, 0b100, 0b010],
        ')' => [0b010, 0b001, 0b001, 0b001, 0b010],
        '/' => [0b001, 0b001, 0b010, 0b100, 0b100],
        '+' => [0b000, 0b010, 0b111, 0b010, 0b000],
        '_' => [0b000, 0b000, 0b000, 0b000, 0b111],
        '!' => [0b010, 0b010, 0b010, 0b000, 0b010],
        '[' => [0b110, 0b100, 0b100, 0b100, 0b110],
        ']' => [0b011, 0b001, 0b001, 0b001, 0b011],
        _ => [0, 0, 0, 0, 0],
    };
    for (r, &bits) in rows.iter().enumerate() {
        for c in 0..3 {
            if (bits >> (2 - c)) & 1 == 1 {
                let x = x0 + c;
                let y = y0 + r as i32;
                if x >= 0 && y >= 0 {
                    img.set_pixel(x as u32, y as u32, color);
                }
            }
        }
    }
}

pub(crate) fn draw_mini_label(img: &mut RgbaImage, text: &str, x0: i32, y0: i32, color: [u8; 4]) {
    let mut x = x0;
    for ch in text.chars() {
        draw_3x5_char(img, ch, x, y0, color);
        x += 4;
    }
}

fn draw_seven_seg_digit(img: &mut RgbaImage, digit: Option<u8>, x0: i32, y0: i32, color: [u8; 4]) {
    // 7-segment bitmask: a(top) b(tr) c(br) d(bot) e(bl) f(tl) g(mid)
    let mask: u8 = match digit {
        Some(0) => 0b0111_111,
        Some(1) => 0b0000_110,
        Some(2) => 0b1011_011,
        Some(3) => 0b1001_111,
        Some(4) => 0b1100_110,
        Some(5) => 0b1101_101,
        Some(6) => 0b1111_101,
        Some(7) => 0b0000_111,
        Some(8) => 0b1111_111,
        Some(9) => 0b1101_111,
        Some(11) => 0b1000_000, // minus
        _ => 0,
    };
    // Subtle unlit segments
    let dim = [18, 28, 24, 255];
    let segs: [(u8, i32, i32, i32, i32); 7] = [
        (0, 2, 1, 5, 1),  // a
        (1, 7, 2, 1, 4),  // b
        (2, 7, 7, 1, 4),  // c
        (3, 2, 11, 5, 1), // d
        (4, 1, 7, 1, 4),  // e
        (5, 1, 2, 1, 4),  // f
        (6, 2, 6, 5, 1),  // g
    ];
    for (bit, sx, sy, sw, sh) in segs {
        let on = (mask >> bit) & 1 == 1;
        img.fill_rect(x0 + sx, y0 + sy, sw, sh, if on { color } else { dim });
    }
}

fn make_main() -> RgbaImage {
    let mut img = RgbaImage::new(275, 116, BG_MAIN);
    // Subtle brushed horizontal texture lines
    for y in (14..115).step_by(2) {
        img.fill_rect(1, y, 273, 1, [27, 31, 39, 255]);
    }
    img.draw_bevel(0, 0, 275, 116, BEVEL_HI, BEVEL_LO);
    // LCD visualizer & clock well
    img.fill_rect(10, 22, 92, 42, BG_LCD);
    img.draw_bevel(10, 22, 92, 42, BEVEL_LO, BEVEL_HI);
    // Marquee title well
    img.fill_rect(108, 23, 158, 13, BG_LCD);
    img.draw_bevel(108, 23, 158, 13, BEVEL_LO, BEVEL_HI);
    // Bitrate + sample rate wells
    img.fill_rect(108, 40, 20, 11, BG_LCD);
    img.draw_bevel(108, 40, 20, 11, BEVEL_LO, BEVEL_HI);
    draw_mini_label(&mut img, "KBPS", 131, 43, TEXT_DIM);
    img.fill_rect(153, 40, 15, 11, BG_LCD);
    img.draw_bevel(153, 40, 15, 11, BEVEL_LO, BEVEL_HI);
    draw_mini_label(&mut img, "KHZ", 171, 43, TEXT_DIM);
    // Seekbar groove
    img.fill_rect(15, 71, 250, 12, BG_DARK);
    img.draw_bevel(15, 71, 250, 12, BEVEL_LO, BEVEL_HI);
    // Small Audia badge on bottom right
    img.fill_rect(247, 89, 18, 16, BG_DARK);
    img.draw_bevel(247, 89, 18, 16, BEVEL_LO, BEVEL_HI);
    draw_mini_label(&mut img, "AU", 252, 94, AMBER);
    img
}

fn make_titlebar() -> RgbaImage {
    let mut img = RgbaImage::new(344, 87, BG_DARK);
    for (row, active) in [(0, true), (15, false)] {
        let bar_col = if active { [40, 46, 58, 255] } else { [28, 32, 40, 255] };
        let line_col = if active { AMBER } else { TEXT_DIM };
        img.fill_rect(27, row, 275, 14, bar_col);
        img.draw_bevel(27, row, 275, 14, BEVEL_HI, BEVEL_LO);
        img.fill_rect(38, row + 5, 66, 2, line_col);
        img.fill_rect(38, row + 8, 66, 1, BEVEL_LO);
        img.fill_rect(196, row + 5, 66, 2, line_col);
        img.fill_rect(196, row + 8, 66, 1, BEVEL_LO);
        draw_mini_label(&mut img, "AUDIA CLASSIC", 113, row + 4, TEXT_HI);
        // Window buttons (min, shade, close)
        for bx in [271, 281, 291] {
            img.fill_rect(bx, row + 3, 8, 8, BTN_FACE);
            img.draw_bevel(bx, row + 3, 8, 8, BEVEL_HI, BEVEL_LO);
        }
    }
    // Window shade strip at (27, 29)
    img.fill_rect(27, 29, 275, 14, [34, 40, 50, 255]);
    img.draw_bevel(27, 29, 275, 14, BEVEL_HI, BEVEL_LO);
    draw_mini_label(&mut img, "AUDIA", 33, 33, AMBER);
    img
}

fn make_cbuttons() -> RgbaImage {
    let mut img = RgbaImage::new(136, 36, BG_MAIN);
    let specs: [(i32, i32, i32, &str); 6] = [
        (0, 23, 18, "|<"),
        (23, 23, 18, ">"),
        (46, 23, 18, "||"),
        (69, 23, 18, "[]"),
        (92, 22, 18, ">|"),
        (114, 22, 16, "^"),
    ];
    for (y_off, pressed) in [(0, false), (18, true)] {
        for &(x, w, h, lbl) in &specs {
            let y = y_off;
            let face = if pressed { BTN_DOWN } else { BTN_FACE };
            img.fill_rect(x, y, w, h, face);
            if pressed {
                img.draw_bevel(x, y, w, h, BEVEL_LO, BEVEL_HI);
            } else {
                img.draw_bevel(x, y, w, h, BEVEL_HI, BEVEL_LO);
            }
            let lx = x + (w - (lbl.len() as i32 * 4)) / 2 + 1;
            let ly = y + (h - 5) / 2 + if pressed { 1 } else { 0 };
            draw_mini_label(&mut img, lbl, lx, ly, if pressed { ACCENT } else { TEXT_HI });
        }
    }
    img
}

fn make_shufrep() -> RgbaImage {
    let mut img = RgbaImage::new(92, 85, BG_MAIN);
    let draw_toggle = |img: &mut RgbaImage, x: i32, y: i32, w: i32, h: i32, lbl: &str, active: bool, down: bool| {
        img.fill_rect(x, y, w, h, if down { BTN_DOWN } else { BTN_FACE });
        if down {
            img.draw_bevel(x, y, w, h, BEVEL_LO, BEVEL_HI);
        } else {
            img.draw_bevel(x, y, w, h, BEVEL_HI, BEVEL_LO);
        }
        img.fill_rect(x + 3, y + 3, 3, h - 6, if active { ACCENT } else { ACCENT_DIM });
        draw_mini_label(img, lbl, x + 8, y + (h - 5) / 2, if active { ACCENT } else { TEXT_HI });
    };
    // Repeat (28x15) at x=0: y=0 off, y=15 off+down, y=30 on, y=45 on+down
    for (y, on, down) in [(0, false, false), (15, false, true), (30, true, false), (45, true, true)] {
        draw_toggle(&mut img, 0, y, 28, 15, "RPT", on, down);
        draw_toggle(&mut img, 28, y, 47, 15, "SHUFFLE", on, down);
    }
    // EQ (23x12) at x=0, PL (23x12) at x=23: y=61 off, y=73 on
    draw_toggle(&mut img, 0, 61, 23, 12, "EQ", false, false);
    draw_toggle(&mut img, 23, 61, 23, 12, "PL", false, false);
    draw_toggle(&mut img, 0, 73, 23, 12, "EQ", true, false);
    draw_toggle(&mut img, 23, 73, 23, 12, "PL", true, false);
    img
}

fn make_volume_or_balance(is_balance: bool) -> RgbaImage {
    let mut img = RgbaImage::new(68, 433, BG_DARK);
    for frame in 0..28 {
        let y = frame * 15;
        let t = frame as f32 / 27.0;
        let r = (34.0 + t * 200.0) as u8;
        let g = (210.0 - (t - 0.5).max(0.0) * 260.0).max(60.0) as u8;
        let b = (110.0 - t * 80.0) as u8;
        let (x0, w) = if is_balance { (9, 38) } else { (0, 68) };
        img.fill_rect(x0, y + 3, w, 7, BG_LCD);
        img.draw_bevel(x0, y + 3, w, 7, BEVEL_LO, BEVEL_HI);
        img.fill_rect(x0 + 2, y + 5, w - 4, 3, [r, g, b, 255]);
    }
    // Thumbs at y=422: pressed at x=0 (14x11), normal at x=15 (14x11)
    for (tx, down) in [(0, true), (15, false)] {
        img.fill_rect(tx, 422, 14, 11, if down { BTN_DOWN } else { BTN_FACE });
        img.draw_bevel(tx, 422, 14, 11, BEVEL_HI, BEVEL_LO);
        img.fill_rect(tx + 6, 425, 2, 5, TEXT_HI);
    }
    img
}

fn make_posbar() -> RgbaImage {
    let mut img = RgbaImage::new(307, 10, BG_LCD);
    img.draw_bevel(0, 0, 248, 10, BEVEL_LO, BEVEL_HI);
    img.fill_rect(2, 4, 244, 2, [34, 48, 44, 255]);
    // Normal thumb (29x10) at x=248, pressed at x=278
    for (tx, down) in [(248, false), (278, true)] {
        img.fill_rect(tx, 0, 29, 10, if down { BTN_DOWN } else { BTN_FACE });
        img.draw_bevel(tx, 0, 29, 10, BEVEL_HI, BEVEL_LO);
        img.fill_rect(tx + 12, 3, 5, 4, AMBER);
    }
    img
}

fn make_monoster() -> RgbaImage {
    let mut img = RgbaImage::new(58, 24, BG_MAIN);
    draw_mini_label(&mut img, "STEREO", 2, 3, ACCENT);
    draw_mini_label(&mut img, "STEREO", 2, 15, TEXT_DIM);
    draw_mini_label(&mut img, "MONO", 33, 3, ACCENT);
    draw_mini_label(&mut img, "MONO", 33, 15, TEXT_DIM);
    img
}

fn make_playpaus() -> RgbaImage {
    let mut img = RgbaImage::new(42, 9, BG_LCD);
    // Play triangle at x=0
    for row in 0..7 {
        let len = if row <= 3 { row + 1 } else { 7 - row };
        img.fill_rect(2, 1 + row, len, 1, ACCENT);
    }
    // Pause bars at x=9
    img.fill_rect(11, 1, 2, 7, AMBER);
    img.fill_rect(15, 1, 2, 7, AMBER);
    // Stop square at x=18
    img.fill_rect(20, 2, 5, 5, TEXT_DIM);
    img
}

fn make_numbers() -> RgbaImage {
    let mut img = RgbaImage::new(108, 13, BG_LCD);
    for d in 0..10u8 {
        draw_seven_seg_digit(&mut img, Some(d), (d as i32) * 9, 0, ACCENT);
    }
    draw_seven_seg_digit(&mut img, None, 90, 0, ACCENT);
    draw_seven_seg_digit(&mut img, Some(11), 99, 0, ACCENT);
    img
}

fn make_text_bmp() -> RgbaImage {
    let mut img = RgbaImage::new(155, 18, BG_LCD);
    let row0 = "ABCDEFGHIJKLMNOPQRSTUVWXYZ\"@   ";
    let row1 = "0123456789 :()-'!_+\\/[]^&%.=$# ";
    for (i, ch) in row0.chars().enumerate() {
        draw_3x5_char(&mut img, ch, (i as i32) * 5 + 1, 1, ACCENT);
    }
    for (i, ch) in row1.chars().enumerate() {
        draw_3x5_char(&mut img, ch, (i as i32) * 5 + 1, 7, ACCENT);
    }
    img
}

fn make_eqmain() -> RgbaImage {
    let mut img = RgbaImage::new(275, 315, BG_MAIN);
    // Main EQ background (0..116)
    img.draw_bevel(0, 0, 275, 116, BEVEL_HI, BEVEL_LO);
    // Spline graph window
    img.fill_rect(86, 17, 113, 19, BG_LCD);
    img.draw_bevel(86, 17, 113, 19, BEVEL_LO, BEVEL_HI);
    // Scale markers
    draw_mini_label(&mut img, "+12", 42, 39, TEXT_DIM);
    draw_mini_label(&mut img, " 0 ", 42, 65, TEXT_DIM);
    draw_mini_label(&mut img, "-12", 42, 91, TEXT_DIM);
    draw_mini_label(&mut img, "PRE", 20, 104, TEXT_DIM);
    let freq_labels = ["60", "170", "310", "600", "1K", "3K", "6K", "12K", "14K", "16K"];
    for (i, lbl) in freq_labels.iter().enumerate() {
        draw_mini_label(&mut img, lbl, 78 + (i as i32) * 18, 104, TEXT_DIM);
    }
    // Active EQ titlebar at y=134
    img.fill_rect(0, 134, 275, 14, [40, 46, 58, 255]);
    img.draw_bevel(0, 134, 275, 14, BEVEL_HI, BEVEL_LO);
    draw_mini_label(&mut img, "AUDIA EQUALIZER", 104, 138, TEXT_HI);
    // ON / AUTO / PRESETS buttons at y=119..131 (normal/on)
    let draw_btn = |img: &mut RgbaImage, x: i32, y: i32, w: i32, h: i32, lbl: &str, on: bool| {
        img.fill_rect(x, y, w, h, BTN_FACE);
        img.draw_bevel(x, y, w, h, BEVEL_HI, BEVEL_LO);
        draw_mini_label(img, lbl, x + 4, y + 3, if on { ACCENT } else { TEXT_HI });
    };
    draw_btn(&mut img, 10, 119, 25, 12, "ON", false);
    draw_btn(&mut img, 69, 119, 25, 12, "ON", true);
    draw_btn(&mut img, 35, 119, 33, 12, "AUTO", false);
    draw_btn(&mut img, 94, 119, 33, 12, "AUTO", true);
    draw_btn(&mut img, 224, 164, 44, 12, "PRESETS", false);

    // 28 vertical slider frames (14x63 each, 14 per row at y=164 and y=229)
    for frame in 0..28 {
        let col = frame % 14;
        let row = frame / 14;
        let sx = 13 + (col as i32) * 15;
        let sy = 164 + (row as i32) * 65;
        let t = frame as f32 / 27.0;
        let c = [
            (36.0 + t * 195.0) as u8,
            (215.0 - (t - 0.5).max(0.0) * 260.0).max(55.0) as u8,
            (110.0 - t * 80.0) as u8,
            255,
        ];
        img.fill_rect(sx, sy, 14, 63, BG_DARK);
        img.draw_bevel(sx, sy, 14, 63, BEVEL_LO, BEVEL_HI);
        img.fill_rect(sx + 5, sy + 2, 4, 59, c);
    }
    // EQ slider thumb at (0, 164) size 11x11
    img.fill_rect(0, 164, 11, 11, BTN_FACE);
    img.draw_bevel(0, 164, 11, 11, BEVEL_HI, BEVEL_LO);
    img.fill_rect(2, 169, 7, 1, TEXT_HI);
    img
}

fn make_pledit() -> RgbaImage {
    let mut img = RgbaImage::new(280, 186, BG_MAIN);
    // Top bar tiles (y=0..20)
    img.fill_rect(0, 0, 178, 20, [40, 46, 58, 255]);
    img.draw_bevel(0, 0, 25, 20, BEVEL_HI, BEVEL_LO);
    img.draw_bevel(26, 0, 100, 20, BEVEL_HI, BEVEL_LO);
    draw_mini_label(&mut img, "AUDIA PLAYLIST", 46, 7, TEXT_HI);
    img.draw_bevel(127, 0, 25, 20, BEVEL_HI, BEVEL_LO);
    img.draw_bevel(153, 0, 25, 20, BEVEL_HI, BEVEL_LO);
    // Side border tiles (y=42..71)
    img.fill_rect(0, 42, 12, 29, BG_MAIN);
    img.draw_bevel(0, 42, 12, 29, BEVEL_HI, BEVEL_LO);
    img.fill_rect(31, 42, 20, 29, BG_MAIN);
    img.draw_bevel(31, 42, 20, 29, BEVEL_HI, BEVEL_LO);
    img.fill_rect(36, 44, 8, 25, BG_DARK);
    // Bottom bar tiles (y=72..110)
    img.fill_rect(0, 72, 276, 38, BG_MAIN);
    img.draw_bevel(0, 72, 125, 38, BEVEL_HI, BEVEL_LO);
    img.draw_bevel(126, 72, 150, 38, BEVEL_HI, BEVEL_LO);
    for (bx, lbl) in [(12, "ADD"), (41, "REM"), (70, "SEL"), (99, "MISC")] {
        img.fill_rect(bx, 82, 24, 18, BTN_FACE);
        img.draw_bevel(bx, 82, 24, 18, BEVEL_HI, BEVEL_LO);
        draw_mini_label(&mut img, lbl, bx + 4, 88, TEXT_HI);
    }
    img.fill_rect(134, 82, 82, 14, BG_LCD);
    img.draw_bevel(134, 82, 82, 14, BEVEL_LO, BEVEL_HI);
    img.fill_rect(224, 82, 34, 18, BTN_FACE);
    img.draw_bevel(224, 82, 34, 18, BEVEL_HI, BEVEL_LO);
    draw_mini_label(&mut img, "LIST", 232, 88, TEXT_HI);
    img
}

pub fn build_clean_room_default() -> WszSkin {
    WszSkin {
        name: "Audia Slate (Built-In)".to_string(),
        main: make_main(),
        titlebar: make_titlebar(),
        cbuttons: make_cbuttons(),
        shufrep: make_shufrep(),
        volume: make_volume_or_balance(false),
        balance: make_volume_or_balance(true),
        posbar: make_posbar(),
        monoster: make_monoster(),
        playpaus: make_playpaus(),
        numbers: make_numbers(),
        text: make_text_bmp(),
        eqmain: make_eqmain(),
        pledit: make_pledit(),
        vis_colors: VisColors::default(),
        pledit_config: PleditConfig::default(),
        regions: RegionMasks::default(),
        region_mask_normal: None,
        region_mask_eq: None,
        warnings: Vec::new(),
    }
}
