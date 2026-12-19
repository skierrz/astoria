//! Original clean-room procedural default Classic Winamp-compatible skin for Astoria.
//!
//! Generates every standard Winamp 2.x sprite sheet (`main`, `titlebar`, `cbuttons`,
//! `shufrep`, `volume`, `balance`, `posbar`, `monoster`, `playpaus`, `numbers`, `text`,
//! `eqmain`, `pledit`) purely in code with zero third-party bitmap assets.

use crate::bmp::RgbaImage;
use crate::font::{
    draw_engraved_label, draw_micro_label, draw_text_bmp_glyph, measure_micro_label,
};
use crate::text_configs::{PleditConfig, RegionMasks, VisColors};
use crate::WszSkin;

// Palette: Brushed Gunmetal Slate, Smoked Obsidian LCD, Phosphor Emerald, Warm Brass
const CHASSIS_TOP: [u8; 3] = [56, 63, 76];
const CHASSIS_MID: [u8; 3] = [39, 44, 55];
const CHASSIS_BOT: [u8; 3] = [27, 31, 40];
const PANEL_DARK: [u8; 4] = [19, 22, 29, 255];
const BG_LCD: [u8; 4] = [7, 10, 13, 255];
const LCD_GRID: [u8; 4] = [15, 22, 26, 255];

const BEVEL_SPEC: [u8; 4] = [118, 129, 148, 255];
const BEVEL_HI: [u8; 4] = [78, 87, 104, 255];
const BEVEL_MID: [u8; 4] = [50, 56, 68, 255];
const BEVEL_LO: [u8; 4] = [13, 15, 20, 255];
const BEVEL_DEEP: [u8; 4] = [7, 8, 12, 255];

const ACCENT: [u8; 4] = [76, 240, 146, 255];
const ACCENT_GLOW: [u8; 4] = [26, 94, 58, 255];
const ACCENT_DIM: [u8; 4] = [22, 54, 40, 255];
const AMBER: [u8; 4] = [238, 188, 78, 255];
const BRASS_HI: [u8; 4] = [248, 226, 154, 255];
const BRASS_MID: [u8; 4] = [206, 162, 72, 255];
const BRASS_LO: [u8; 4] = [118, 86, 34, 255];
const PEWTER_HI: [u8; 4] = [126, 134, 148, 255];
const PEWTER_MID: [u8; 4] = [84, 90, 102, 255];
const PEWTER_LO: [u8; 4] = [48, 52, 62, 255];

const TEXT_HI: [u8; 4] = [230, 236, 244, 255];
const TEXT_SILVER: [u8; 4] = [184, 194, 208, 255];
const TEXT_DIM: [u8; 4] = [114, 126, 144, 255];
const INK_DARK: [u8; 4] = [20, 24, 32, 255];

#[inline]
fn lerp_rgb(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 4] {
    let t = t.clamp(0.0, 1.0);
    [
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t).round() as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t).round() as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t).round() as u8,
        255,
    ]
}

#[inline]
fn shift_luma(c: [u8; 4], delta: i16) -> [u8; 4] {
    [
        (c[0] as i16 + delta).clamp(0, 255) as u8,
        (c[1] as i16 + delta).clamp(0, 255) as u8,
        (c[2] as i16 + delta).clamp(0, 255) as u8,
        c[3],
    ]
}

/// Fills a rectangle with vertical metallic faceplate shading and subtle brushed grain.
fn fill_brushed_metal(img: &mut RgbaImage, x: i32, y: i32, w: i32, h: i32, top: [u8; 3], bot: [u8; 3]) {
    if w <= 0 || h <= 0 {
        return;
    }
    let denom = (h - 1).max(1) as f32;
    for row in 0..h {
        let base = lerp_rgb(top, bot, row as f32 / denom);
        let streak = match (y + row).rem_euclid(4) {
            0 => 3,
            2 => -2,
            _ => 0,
        };
        let col = shift_luma(base, streak);
        img.fill_rect(x, y + row, w, 1, col);
    }
}

/// Fills a 3-stop sculpted metallic surface (bright top catchlight -> mid -> darker lower body).
fn fill_chassis_surface(img: &mut RgbaImage, x: i32, y: i32, w: i32, h: i32) {
    if w <= 0 || h <= 0 {
        return;
    }
    let mid_y = (h / 3).max(1);
    fill_brushed_metal(img, x, y, w, mid_y, CHASSIS_TOP, CHASSIS_MID);
    fill_brushed_metal(img, x, y + mid_y, w, h - mid_y, CHASSIS_MID, CHASSIS_BOT);
}

/// Draws a two-layer chiseled recessed bezel (authentic sunken LCD or hardware bay).
fn draw_recessed_well(img: &mut RgbaImage, x: i32, y: i32, w: i32, h: i32, bg: [u8; 4], with_grid: bool) {
    img.fill_rect(x, y, w, h, bg);
    if with_grid && w > 4 && h > 4 {
        for gx in ((x + 2)..(x + w - 2)).step_by(2) {
            for gy in ((y + 2)..(y + h - 2)).step_by(2) {
                if gx >= 0 && gy >= 0 {
                    img.set_pixel(gx as u32, gy as u32, LCD_GRID);
                }
            }
        }
    }
    img.draw_bevel(x, y, w, h, BEVEL_LO, BEVEL_HI);
    if w > 3 && h > 3 {
        img.draw_bevel(x + 1, y + 1, w - 2, h - 2, BEVEL_DEEP, BEVEL_MID);
    }
}

/// Draws a recessed socket groove (1px sunken frame around button clusters).
fn draw_socket_bay(img: &mut RgbaImage, x: i32, y: i32, w: i32, h: i32) {
    img.fill_rect(x, y, w, h, PANEL_DARK);
    img.draw_bevel(x, y, w, h, BEVEL_DEEP, BEVEL_HI);
}

/// Draws a machined metallic pushbutton with vertical gradient, specular rim, and pressed state.
fn draw_machined_button(img: &mut RgbaImage, x: i32, y: i32, w: i32, h: i32, pressed: bool) {
    if w < 4 || h < 4 {
        return;
    }
    // Outer socket rim
    img.draw_rect_outline(x, y, w, h, BEVEL_DEEP);
    let ix = x + 1;
    let iy = y + 1;
    let iw = w - 2;
    let ih = h - 2;
    if pressed {
        fill_brushed_metal(img, ix, iy, iw, ih, [44, 50, 62], [68, 76, 90]);
        img.draw_bevel(ix, iy, iw, ih, BEVEL_LO, BEVEL_HI);
        if iw > 3 && ih > 3 {
            img.fill_rect(ix + 1, iy + 1, iw - 2, 1, [34, 39, 48, 255]);
        }
    } else {
        fill_brushed_metal(img, ix, iy, iw, ih, [122, 134, 152], [64, 72, 86]);
        img.draw_bevel(ix, iy, iw, ih, [168, 180, 198, 255], [34, 39, 49, 255]);
        if iw > 3 && ih > 3 {
            img.fill_rect(ix + 1, iy + 1, iw - 2, 1, [140, 152, 170, 255]);
        }
    }
}

/// Draws a warm brushed brass (active) or pewter (inactive) cylindrical titlebar rail.
/// `cap_left` / `cap_right` control whether dark end-caps are drawn (omitted on seamless tiled rails).
fn draw_title_rail_capped(
    img: &mut RgbaImage,
    x: i32,
    y: i32,
    w: i32,
    active: bool,
    cap_left: bool,
    cap_right: bool,
) {
    if w < 2 {
        return;
    }
    let (hi, mid, lo) = if active {
        (BRASS_HI, BRASS_MID, BRASS_LO)
    } else {
        (PEWTER_HI, PEWTER_MID, PEWTER_LO)
    };
    let lx = if cap_left { x + 1 } else { x };
    let rw = w - (if cap_left { 1 } else { 0 }) - (if cap_right { 1 } else { 0 });
    img.fill_rect(x, y, w, 1, BEVEL_DEEP);
    img.fill_rect(lx, y + 1, rw, 1, hi);
    img.fill_rect(lx, y + 2, rw, 1, mid);
    img.fill_rect(lx, y + 3, rw, 1, lo);
    img.fill_rect(x, y + 4, w, 1, BEVEL_HI);
    if cap_left {
        img.fill_rect(x, y + 1, 1, 3, BEVEL_DEEP);
    }
    if cap_right {
        img.fill_rect(x + w - 1, y + 1, 1, 3, BEVEL_DEEP);
    }
}

fn draw_title_rail(img: &mut RgbaImage, x: i32, y: i32, w: i32, active: bool) {
    draw_title_rail_capped(img, x, y, w, active, true, true);
}

/// Draws a recessed status LED pip (4x4 with bright specular highlight when lit).
fn draw_led_pip(img: &mut RgbaImage, x: i32, y: i32, lit: bool) {
    img.draw_bevel(x, y, 5, 5, BEVEL_DEEP, [136, 148, 166, 255]);
    if lit {
        img.fill_rect(x + 1, y + 1, 3, 3, ACCENT);
        img.set_pixel((x + 1) as u32, (y + 1) as u32, [196, 255, 220, 255]);
        img.set_pixel((x + 3) as u32, (y + 3) as u32, [34, 176, 98, 255]);
    } else {
        img.fill_rect(x + 1, y + 1, 3, 3, ACCENT_DIM);
        img.set_pixel((x + 1) as u32, (y + 1) as u32, [44, 86, 68, 255]);
    }
}

/// Draws a sculpted small titlebar button (9x9) with a crisp centered glyph.
fn draw_tb_mini_button(img: &mut RgbaImage, x: i32, y: i32, kind: u8, pressed: bool, active: bool) {
    img.draw_rect_outline(x, y, 9, 9, BEVEL_DEEP);
    if pressed {
        fill_brushed_metal(img, x + 1, y + 1, 7, 7, [40, 46, 58], [66, 74, 88]);
        img.draw_bevel(x + 1, y + 1, 7, 7, BEVEL_LO, BEVEL_HI);
    } else if active {
        fill_brushed_metal(img, x + 1, y + 1, 7, 7, [104, 114, 130], [54, 62, 74]);
        img.draw_bevel(x + 1, y + 1, 7, 7, [152, 164, 182, 255], [28, 32, 42, 255]);
    } else {
        fill_brushed_metal(img, x + 1, y + 1, 7, 7, [64, 70, 82], [40, 44, 54]);
        img.draw_bevel(x + 1, y + 1, 7, 7, [92, 100, 114, 255], [22, 25, 32, 255]);
    }
    let off = if pressed { 1 } else { 0 };
    let ink = if pressed {
        ACCENT
    } else if active {
        TEXT_HI
    } else {
        TEXT_DIM
    };
    let sh = BEVEL_DEEP;
    let put = |img: &mut RgbaImage, dx: i32, dy: i32| {
        if !pressed {
            img.set_pixel((x + dx + 1) as u32, (y + dy + 1) as u32, sh);
        }
        img.set_pixel((x + dx + off) as u32, (y + dy + off) as u32, ink);
    };
    match kind {
        // 0: Menu 'O' audio diamond
        0 => {
            let gold = if pressed { ACCENT } else if active { BRASS_HI } else { PEWTER_HI };
            let pts = [(4, 2), (3, 3), (5, 3), (2, 4), (6, 4), (3, 5), (5, 5), (4, 6)];
            for (dx, dy) in pts {
                img.set_pixel((x + dx + off) as u32, (y + dy + off) as u32, gold);
            }
            img.set_pixel((x + 4 + off) as u32, (y + 4 + off) as u32, if pressed { TEXT_HI } else { ACCENT });
        }
        // 1: Minimize '_'
        1 => {
            for dx in 2..=6 {
                put(img, dx, 6);
            }
        }
        // 2: Shade (horizontal top bar)
        2 => {
            for dx in 2..=6 {
                put(img, dx, 2);
                put(img, dx, 3);
            }
        }
        // 3: Unshade (expanded box)
        3 => {
            for dx in 2..=6 {
                put(img, dx, 2);
                put(img, dx, 6);
            }
            for dy in 3..=5 {
                put(img, 2, dy);
                put(img, 6, dy);
            }
        }
        // 4: Close 'X'
        _ => {
            for i in 0..5 {
                put(img, 2 + i, 2 + i);
                put(img, 6 - i, 2 + i);
            }
        }
    }
}

/// Draws a mitered 7-segment phosphor emerald LCD digit inside a 9x13 cell.
fn draw_seven_seg_digit(img: &mut RgbaImage, digit: Option<u8>, x0: i32, y0: i32) {
    // Dot-matrix LCD backdrop inside the 9x13 cell
    img.fill_rect(x0, y0, 9, 13, BG_LCD);
    for gx in (x0..x0 + 9).step_by(2) {
        for gy in (y0..y0 + 13).step_by(2) {
            img.set_pixel(gx as u32, gy as u32, LCD_GRID);
        }
    }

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

    let ghost = [15, 29, 23, 255];
    let core = [84, 248, 154, 255];

    let draw_hseg = |img: &mut RgbaImage, sx: i32, sy: i32, on: bool| {
        if on {
            img.fill_rect(x0 + sx, y0 + sy, 5, 1, core);
        } else if digit.is_some() && digit != Some(11) {
            img.fill_rect(x0 + sx + 1, y0 + sy, 3, 1, ghost);
        }
    };
    let draw_vseg = |img: &mut RgbaImage, sx: i32, sy: i32, on: bool| {
        if on {
            img.fill_rect(x0 + sx, y0 + sy, 1, 4, core);
        } else if digit.is_some() && digit != Some(11) {
            img.fill_rect(x0 + sx, y0 + sy + 1, 1, 2, ghost);
        }
    };

    draw_hseg(img, 2, 1, (mask & (1 << 0)) != 0); // a
    draw_vseg(img, 7, 2, (mask & (1 << 1)) != 0); // b
    draw_vseg(img, 7, 7, (mask & (1 << 2)) != 0); // c
    draw_hseg(img, 2, 11, (mask & (1 << 3)) != 0); // d
    draw_vseg(img, 1, 7, (mask & (1 << 4)) != 0); // e
    draw_vseg(img, 1, 2, (mask & (1 << 5)) != 0); // f
    draw_hseg(img, 2, 6, (mask & (1 << 6)) != 0); // g
}

/// Smooth audio meter color ramp from emerald (0.0) -> lime -> amber -> crimson (1.0).
fn meter_ramp(t: f32) -> [u8; 4] {
    let t = t.clamp(0.0, 1.0);
    if t < 0.45 {
        lerp_rgb([30, 196, 108], [164, 224, 62], t / 0.45)
    } else if t < 0.78 {
        lerp_rgb([164, 224, 62], [240, 184, 48], (t - 0.45) / 0.33)
    } else {
        lerp_rgb([240, 184, 48], [236, 68, 52], (t - 0.78) / 0.22)
    }
}

pub(crate) fn make_main() -> RgbaImage {
    let mut img = RgbaImage::new(275, 116, PANEL_DARK);
    fill_chassis_surface(&mut img, 0, 0, 275, 116);

    // Chiseled outer chassis rim + inner faceplate inset border
    img.draw_rect_outline(0, 0, 275, 116, BEVEL_DEEP);
    img.draw_bevel(1, 1, 273, 114, BEVEL_HI, BEVEL_LO);
    img.draw_bevel(4, 16, 267, 96, BEVEL_MID, BEVEL_LO);
    img.draw_bevel(5, 17, 265, 94, BEVEL_LO, BEVEL_HI);

    // Main LCD visualizer + clock housing (with subtle outer metallic flange)
    draw_recessed_well(&mut img, 9, 21, 95, 45, BG_LCD, true);
    // Glowing emerald colon between MM (48, 60) and SS (78, 90)
    for cy in [29, 35] {
        img.fill_rect(70, cy - 1, 4, 4, ACCENT_GLOW);
        img.fill_rect(71, cy, 2, 2, ACCENT);
    }

    // Marquee title LCD well
    draw_recessed_well(&mut img, 108, 22, 159, 15, BG_LCD, false);

    // Bitrate + sample rate LCD wells & engraved markings
    draw_recessed_well(&mut img, 108, 40, 20, 12, BG_LCD, false);
    draw_engraved_label(&mut img, "KBPS", 131, 44, TEXT_SILVER, BEVEL_DEEP);
    draw_recessed_well(&mut img, 153, 40, 15, 12, BG_LCD, false);
    draw_engraved_label(&mut img, "KHZ", 171, 44, TEXT_SILVER, BEVEL_DEEP);

    // Recessed control pockets for volume, balance, seekbar, transport, eject, shufrep
    draw_socket_bay(&mut img, 106, 56, 70, 15);
    draw_socket_bay(&mut img, 176, 56, 40, 15);
    draw_socket_bay(&mut img, 218, 57, 48, 14);
    draw_socket_bay(&mut img, 15, 71, 250, 12);
    draw_socket_bay(&mut img, 15, 87, 116, 20);
    draw_socket_bay(&mut img, 135, 88, 24, 18);
    draw_socket_bay(&mut img, 163, 88, 76, 17);

    // Sculpted bottom-right Astoria crest emblem (250..268, 88..106)
    draw_recessed_well(&mut img, 250, 88, 18, 18, [16, 20, 27, 255], false);
    // Brushed gold diamond with glowing emerald audio peak in center
    let cx = 259;
    let cy = 97;
    for r in 0..=5i32 {
        let span = 5 - r;
        img.set_pixel((cx - span) as u32, (cy - r) as u32, BRASS_HI);
        img.set_pixel((cx + span) as u32, (cy - r) as u32, BRASS_MID);
        img.set_pixel((cx - span) as u32, (cy + r) as u32, BRASS_MID);
        img.set_pixel((cx + span) as u32, (cy + r) as u32, BRASS_LO);
    }
    // Mini emerald equalizer waveform bars inside crest
    img.fill_rect(cx - 2, cy - 1, 1, 3, ACCENT);
    img.fill_rect(cx, cy - 3, 1, 6, [186, 255, 214, 255]);
    img.fill_rect(cx + 2, cy - 2, 1, 4, ACCENT);

    img
}

pub(crate) fn make_titlebar() -> RgbaImage {
    let mut img = RgbaImage::new(344, 87, PANEL_DARK);

    // Left-side 9x9 button sprite bank (x=0..27, y=0..36)
    draw_tb_mini_button(&mut img, 0, 0, 0, false, true);  // Menu O normal
    draw_tb_mini_button(&mut img, 0, 9, 0, true, true);   // Menu O pressed
    draw_tb_mini_button(&mut img, 9, 0, 1, false, true);  // Min normal
    draw_tb_mini_button(&mut img, 9, 9, 1, true, true);   // Min pressed
    draw_tb_mini_button(&mut img, 18, 0, 4, false, true); // Close normal
    draw_tb_mini_button(&mut img, 18, 9, 4, true, true);  // Close pressed
    draw_tb_mini_button(&mut img, 0, 18, 2, false, true); // Shade normal
    draw_tb_mini_button(&mut img, 9, 18, 2, true, true);  // Shade pressed
    draw_tb_mini_button(&mut img, 0, 27, 3, false, true); // Unshade normal
    draw_tb_mini_button(&mut img, 9, 27, 3, true, true);  // Unshade pressed

    // Normal titlebars: active at (27, 0), inactive at (27, 15)
    for (row, active) in [(0, true), (15, false)] {
        let (top, bot) = if active {
            ([64, 72, 86], [36, 41, 52])
        } else {
            ([42, 47, 56], [28, 32, 40])
        };
        fill_brushed_metal(&mut img, 27, row, 275, 14, top, bot);
        img.draw_rect_outline(27, row, 275, 14, BEVEL_DEEP);
        img.draw_bevel(28, row + 1, 273, 12, if active { BEVEL_SPEC } else { BEVEL_MID }, BEVEL_LO);

        // Brushed gold / pewter rails framing centered ASTORIA wordmark with clean breathing room
        let title = "ASTORIA";
        let tw = measure_micro_label(title);
        let tx = 27 + (275 - tw) / 2;
        draw_title_rail(&mut img, 46, row + 5, (tx - 6 - 46).max(8), active);
        draw_title_rail(&mut img, tx + tw + 6, row + 5, (27 + 240 - (tx + tw + 6)).max(8), active);
        draw_engraved_label(
            &mut img,
            title,
            tx,
            row + 5,
            if active { TEXT_HI } else { TEXT_DIM },
            BEVEL_DEEP,
        );

        // Titlebar buttons: Menu O (6), Min (244), Shade (254), Close (264)
        draw_tb_mini_button(&mut img, 27 + 6, row + 3, 0, false, active);
        draw_tb_mini_button(&mut img, 27 + 244, row + 3, 1, false, active);
        draw_tb_mini_button(&mut img, 27 + 254, row + 3, 2, false, active);
        draw_tb_mini_button(&mut img, 27 + 264, row + 3, 4, false, active);
    }

    // Windowshade strips: active at (27, 29), inactive at (27, 42)
    for (row, active) in [(29, true), (42, false)] {
        let (top, bot) = if active {
            ([60, 68, 82], [34, 39, 49])
        } else {
            ([40, 45, 54], [26, 30, 38])
        };
        fill_brushed_metal(&mut img, 27, row, 275, 14, top, bot);
        img.draw_rect_outline(27, row, 275, 14, BEVEL_DEEP);
        img.draw_bevel(28, row + 1, 273, 12, if active { BEVEL_HI } else { BEVEL_MID }, BEVEL_LO);

        draw_tb_mini_button(&mut img, 27 + 6, row + 3, 0, false, active);
        let shade_title = "ASTORIA";
        let stw = measure_micro_label(shade_title);
        draw_engraved_label(
            &mut img,
            shade_title,
            27 + 20,
            row + 5,
            if active { BRASS_HI } else { TEXT_DIM },
            BEVEL_DEEP,
        );
        let rail_x = 27 + 20 + stw + 5;
        let rail_w = (27 + 120 - rail_x).max(8);
        draw_title_rail(&mut img, rail_x, row + 5, rail_w, active);

        // Mini LCD clock well at main_x=125..158 with glowing emerald colon at main_x=144..145
        img.fill_rect(27 + 125, row + 2, 34, 10, BG_LCD);
        img.draw_bevel(27 + 125, row + 2, 34, 10, BEVEL_DEEP, BEVEL_HI);
        img.fill_rect(27 + 144, row + 5, 2, 1, ACCENT);
        img.fill_rect(27 + 144, row + 8, 2, 1, ACCENT);

        // Miniature transport icons at main_x=169..222
        let ic = if active { BRASS_HI } else { TEXT_DIM };
        // Prev
        img.fill_rect(27 + 170, row + 4, 1, 6, ic);
        img.fill_rect(27 + 172, row + 6, 1, 2, ic);
        img.fill_rect(27 + 173, row + 5, 1, 4, ic);
        img.fill_rect(27 + 174, row + 4, 1, 6, ic);
        // Play
        img.fill_rect(27 + 179, row + 4, 1, 6, ic);
        img.fill_rect(27 + 180, row + 5, 1, 4, ic);
        img.fill_rect(27 + 181, row + 6, 1, 2, ic);
        // Pause
        img.fill_rect(27 + 187, row + 4, 2, 6, ic);
        img.fill_rect(27 + 190, row + 4, 2, 6, ic);
        // Stop
        img.fill_rect(27 + 196, row + 4, 5, 6, ic);
        // Next
        img.fill_rect(27 + 205, row + 4, 1, 6, ic);
        img.fill_rect(27 + 206, row + 5, 1, 4, ic);
        img.fill_rect(27 + 207, row + 6, 1, 2, ic);
        img.fill_rect(27 + 209, row + 4, 1, 6, ic);
        // Eject
        img.fill_rect(27 + 216, row + 4, 1, 1, ic);
        img.fill_rect(27 + 215, row + 5, 3, 1, ic);
        img.fill_rect(27 + 214, row + 6, 5, 1, ic);
        img.fill_rect(27 + 214, row + 8, 5, 1, ic);

        draw_tb_mini_button(&mut img, 27 + 244, row + 3, 1, false, active);
        draw_tb_mini_button(&mut img, 27 + 254, row + 3, 3, false, active);
        draw_tb_mini_button(&mut img, 27 + 264, row + 3, 4, false, active);
    }

    // Clutterbar strips (8x43):
    // (304, 0) normal O A I D V, (312, 0) disabled dots,
    // (304 + i*8, 44) highlighted O, A, I, D, V
    let draw_clutter_strip = |img: &mut RgbaImage, x0: i32, y0: i32, lit_idx: Option<usize>, show_letters: bool| {
        img.fill_rect(x0, y0, 8, 43, BG_LCD);
        img.fill_rect(x0, y0, 1, 43, BEVEL_MID);
        for gx in (x0 + 2..x0 + 8).step_by(2) {
            for gy in (y0 + 1..y0 + 42).step_by(2) {
                img.set_pixel(gx as u32, gy as u32, LCD_GRID);
            }
        }
        if show_letters {
            let letters = ['O', 'A', 'I', 'D', 'V'];
            let ys = [3, 11, 19, 27, 34];
            for (idx, (&ch, &ry)) in letters.iter().zip(ys.iter()).enumerate() {
                let col = if lit_idx == Some(idx) {
                    ACCENT
                } else {
                    [58, 76, 82, 255]
                };
                draw_micro_label(img, &ch.to_string(), x0 + 3, y0 + ry, col);
            }
        }
    };
    draw_clutter_strip(&mut img, 304, 0, None, true);
    draw_clutter_strip(&mut img, 312, 0, None, false);
    for idx in 0..5usize {
        draw_clutter_strip(&mut img, 304 + (idx as i32) * 8, 44, Some(idx), true);
    }

    img
}

/// Draws a crisp filled pixel-art transport icon with embossed metallic highlight.
fn draw_transport_icon(img: &mut RgbaImage, kind: usize, cx: i32, cy: i32, pressed: bool) {
    let ox = if pressed { 1 } else { 0 };
    let oy = if pressed { 1 } else { 0 };
    let main_col = if pressed { ACCENT } else { INK_DARK };
    let hi_col = if pressed { ACCENT_GLOW } else { [152, 164, 182, 255] };

    let mut plot = |pts: &[(i32, i32)]| {
        for &(dx, dy) in pts {
            img.set_pixel((cx + dx + ox + 1) as u32, (cy + dy + oy + 1) as u32, hi_col);
        }
        for &(dx, dy) in pts {
            img.set_pixel((cx + dx + ox) as u32, (cy + dy + oy) as u32, main_col);
        }
    };

    let mut pts: Vec<(i32, i32)> = Vec::new();
    match kind {
        // 0: Prev (bar + left triangle)
        0 => {
            for dy in -3..=3 {
                pts.push((-4, dy));
                pts.push((-3, dy));
            }
            for col in 0..=4 {
                let half = (col * 3) / 4;
                for dy in -half..=half {
                    pts.push((-1 + col, dy));
                }
            }
        }
        // 1: Play (filled right triangle)
        1 => {
            for col in 0..=5 {
                let half = ((5 - col) * 4) / 5;
                for dy in -half..=half {
                    pts.push((-3 + col, dy));
                }
            }
        }
        // 2: Pause (two crisp vertical bars)
        2 => {
            for dy in -3..=3 {
                pts.push((-3, dy));
                pts.push((-2, dy));
                pts.push((1, dy));
                pts.push((2, dy));
            }
        }
        // 3: Stop (crisp 7x7 square)
        3 => {
            for dy in -3..=3 {
                for dx in -3..=3 {
                    pts.push((dx, dy));
                }
            }
        }
        // 4: Next (right triangle + bar)
        4 => {
            for col in 0..=4 {
                let half = ((4 - col) * 3) / 4;
                for dy in -half..=half {
                    pts.push((-4 + col, dy));
                }
            }
            for dy in -3..=3 {
                pts.push((2, dy));
                pts.push((3, dy));
            }
        }
        // 5: Eject (upward triangle + base bar)
        _ => {
            for row in 0..=3 {
                for dx in -row..=row {
                    pts.push((dx, -3 + row));
                }
            }
            for dx in -3..=3 {
                pts.push((dx, 2));
                pts.push((dx, 3));
            }
        }
    }
    plot(&pts);
}

pub(crate) fn make_cbuttons() -> RgbaImage {
    let mut img = RgbaImage::new(136, 36, PANEL_DARK);
    // Prev, Play, Pause, Stop, Next (height 18, normal y=0, pressed y=18)
    let main_specs: [(i32, i32, usize); 5] = [
        (0, 23, 0),
        (23, 23, 1),
        (46, 23, 2),
        (69, 23, 3),
        (92, 22, 4),
    ];
    for (y_off, pressed) in [(0, false), (18, true)] {
        for &(x, w, kind) in &main_specs {
            draw_machined_button(&mut img, x, y_off, w, 18, pressed);
            draw_transport_icon(&mut img, kind, x + w / 2, y_off + 9, pressed);
        }
    }
    // Eject (width 22, height 16, normal y=0, pressed y=16 matching Winamp 2.91 spec)
    for (y_off, pressed) in [(0, false), (16, true)] {
        draw_machined_button(&mut img, 114, y_off, 22, 16, pressed);
        draw_transport_icon(&mut img, 5, 114 + 11, y_off + 8, pressed);
    }
    img
}

/// Draws a crisp pixel-art repeat loop arrow inside the 28x15 Repeat button.
fn draw_repeat_icon(img: &mut RgbaImage, x: i32, y: i32, col: [u8; 4], sh: [u8; 4], pressed: bool) {
    let ox = if pressed { 1 } else { 0 };
    let oy = if pressed { 1 } else { 0 };
    let pts: [(i32, i32); 20] = [
        (1, 0), (2, 0), (3, 0), (4, 0), (5, 0), (6, 0), (7, 0),
        (8, 1), (8, 2), (8, 3),
        (1, 4), (2, 4), (3, 4), (4, 4), (5, 4), (6, 4), (7, 4),
        (0, 1), (0, 2), (1, 2),
    ];
    for &(dx, dy) in &pts {
        if !pressed {
            img.set_pixel((x + dx + 1) as u32, (y + dy + 1) as u32, sh);
        }
        img.set_pixel((x + dx + ox) as u32, (y + dy + oy) as u32, col);
    }
    // Small arrowhead on bottom-left corner
    img.set_pixel((x + 1 + ox) as u32, (y + 3 + oy) as u32, col);
    img.set_pixel((x + 2 + ox) as u32, (y + 3 + oy) as u32, col);
    img.set_pixel((x + 2 + ox) as u32, (y + 5 + oy) as u32, col);
}

pub(crate) fn make_shufrep() -> RgbaImage {
    let mut img = RgbaImage::new(92, 85, PANEL_DARK);

    let draw_shuf_btn = |img: &mut RgbaImage, y: i32, active: bool, pressed: bool| {
        draw_machined_button(img, 28, y, 47, 15, pressed);
        let o = if pressed { 1 } else { 0 };
        draw_led_pip(img, 32 + o, y + 5 + o, active);
        let col = if pressed { ACCENT } else { INK_DARK };
        let sh = [148, 160, 178, 255];
        if !pressed {
            draw_micro_label(img, "SHUFFLE", 41, y + 6, sh);
        }
        draw_micro_label(img, "SHUFFLE", 40 + o, y + 5 + o, col);
    };

    let draw_rep_btn = |img: &mut RgbaImage, y: i32, active: bool, pressed: bool| {
        draw_machined_button(img, 0, y, 28, 15, pressed);
        let o = if pressed { 1 } else { 0 };
        draw_led_pip(img, 4 + o, y + 5 + o, active);
        let col = if pressed { ACCENT } else { INK_DARK };
        draw_repeat_icon(img, 13, y + 5, col, [148, 160, 178, 255], pressed);
    };

    for (y, on, down) in [
        (0, false, false),
        (15, false, true),
        (30, true, false),
        (45, true, true),
    ] {
        draw_rep_btn(&mut img, y, on, down);
        draw_shuf_btn(&mut img, y, on, down);
    }

    let draw_eqpl = |img: &mut RgbaImage, x: i32, y: i32, lbl: &str, active: bool, pressed: bool| {
        draw_machined_button(img, x, y, 23, 12, pressed);
        let o = if pressed { 1 } else { 0 };
        // Compact 3x4 LED pip
        img.fill_rect(x + 3 + o, y + 4 + o, 3, 4, if active { ACCENT } else { ACCENT_DIM });
        img.set_pixel((x + 3 + o) as u32, (y + 4 + o) as u32, if active { [196, 255, 220, 255] } else { [46, 88, 70, 255] });
        let col = if pressed { ACCENT } else { INK_DARK };
        if !pressed {
            draw_micro_label(img, lbl, x + 10, y + 5, [148, 160, 178, 255]);
        }
        draw_micro_label(img, lbl, x + 9 + o, y + 4 + o, col);
    };

    // Unpressed EQ/PL at x=0, 23; Pressed EQ/PL at x=46, 69
    for (y, active) in [(61, false), (73, true)] {
        draw_eqpl(&mut img, 0, y, "EQ", active, false);
        draw_eqpl(&mut img, 23, y, "PL", active, false);
        draw_eqpl(&mut img, 46, y, "EQ", active, true);
        draw_eqpl(&mut img, 69, y, "PL", active, true);
    }

    img
}

pub(crate) fn make_volume_or_balance(is_balance: bool) -> RgbaImage {
    let mut img = RgbaImage::new(68, 433, PANEL_DARK);
    let (x0, w) = if is_balance { (9, 38) } else { (0, 68) };

    for frame in 0..28 {
        let y = frame * 15;
        let t = frame as f32 / 27.0;
        let col = meter_ramp(t);
        let col_hi = shift_luma(col, 32);
        let col_lo = shift_luma(col, -44);

        fill_brushed_metal(&mut img, x0, y, w, 13, [42, 48, 58], [30, 34, 44]);
        // Recessed horizontal meter groove
        img.fill_rect(x0 + 1, y + 3, w - 2, 7, BG_LCD);
        img.draw_bevel(x0 + 1, y + 3, w - 2, 7, BEVEL_DEEP, BEVEL_HI);
        // Smooth colored intensity bar with metallic top/bottom shading
        img.fill_rect(x0 + 3, y + 4, w - 6, 1, col_hi);
        img.fill_rect(x0 + 3, y + 5, w - 6, 2, col);
        img.fill_rect(x0 + 3, y + 7, w - 6, 1, col_lo);
        // Subtle scale ticks along the recessed track
        for tx in (x0 + 5..x0 + w - 5).step_by(6) {
            img.set_pixel(tx as u32, (y + 5) as u32, col_lo);
        }
    }

    // Machined slider thumbs at y=422: pressed at x=0 (14x11), normal at x=15 (14x11)
    for (tx, down) in [(0, true), (15, false)] {
        draw_machined_button(&mut img, tx, 422, 14, 11, down);
        // Fluted tactile grip ribs
        let grip_lo = if down { BEVEL_DEEP } else { [36, 42, 52, 255] };
        let grip_hi = if down { ACCENT } else { [176, 188, 206, 255] };
        for gx in [4, 7, 10] {
            img.fill_rect(tx + gx, 425, 1, 5, grip_lo);
            img.fill_rect(tx + gx + 1, 425, 1, 5, grip_hi);
        }
    }
    img
}

pub(crate) fn make_posbar() -> RgbaImage {
    let mut img = RgbaImage::new(307, 10, BG_LCD);
    // Recessed seekbar groove (248x10)
    fill_brushed_metal(&mut img, 0, 0, 248, 10, [18, 22, 28], [10, 13, 18]);
    img.draw_bevel(0, 0, 248, 10, BEVEL_DEEP, BEVEL_HI);
    img.fill_rect(3, 4, 242, 2, [28, 38, 44, 255]);
    img.fill_rect(3, 4, 242, 1, [14, 18, 24, 255]);
    for tick_x in (16..240).step_by(24) {
        img.set_pixel(tick_x as u32, 2, [44, 52, 64, 255]);
        img.set_pixel(tick_x as u32, 7, [44, 52, 64, 255]);
    }

    // Brushed gold & steel seek thumbs: normal (248, 0, 29x10), pressed (278, 0, 29x10)
    for (tx, down) in [(248, false), (278, true)] {
        img.draw_rect_outline(tx, 0, 29, 10, BEVEL_DEEP);
        if down {
            fill_brushed_metal(&mut img, tx + 1, 1, 27, 8, [126, 98, 44], [176, 140, 68]);
            img.draw_bevel(tx + 1, 1, 27, 8, BRASS_LO, BRASS_HI);
        } else {
            fill_brushed_metal(&mut img, tx + 1, 1, 27, 8, [238, 212, 138], [156, 118, 48]);
            img.draw_bevel(tx + 1, 1, 27, 8, [255, 244, 198, 255], [96, 70, 24, 255]);
        }
        // Tactile fluted center ribs
        for rx in [10, 14, 18] {
            img.fill_rect(tx + rx, 3, 1, 4, [82, 58, 20, 255]);
            img.fill_rect(tx + rx + 1, 3, 1, 4, if down { ACCENT } else { [255, 242, 194, 255] });
        }
    }
    img
}

pub(crate) fn make_monoster() -> RgbaImage {
    let mut img = RgbaImage::new(58, 24, [37, 42, 53, 255]);
    fill_brushed_metal(&mut img, 0, 0, 58, 12, [42, 47, 58], [34, 39, 49]);
    fill_brushed_metal(&mut img, 0, 12, 58, 12, [42, 47, 58], [34, 39, 49]);

    // Active STEREO (0, 0) & MONO (29, 0) with phosphor glow halo
    draw_micro_label(&mut img, "STEREO", 3, 4, ACCENT_GLOW);
    draw_micro_label(&mut img, "STEREO", 2, 3, ACCENT);
    draw_micro_label(&mut img, "MONO", 34, 4, ACCENT_GLOW);
    draw_micro_label(&mut img, "MONO", 33, 3, ACCENT);

    // Inactive STEREO (0, 12) & MONO (29, 12) engraved dim slate
    draw_engraved_label(&mut img, "STEREO", 2, 15, [82, 92, 108, 255], BEVEL_DEEP);
    draw_engraved_label(&mut img, "MONO", 33, 15, [82, 92, 108, 255], BEVEL_DEEP);
    img
}

pub(crate) fn make_playpaus() -> RgbaImage {
    let mut img = RgbaImage::new(42, 9, BG_LCD);
    for gx in (0..42).step_by(2) {
        for gy in (0..9).step_by(2) {
            img.set_pixel(gx, gy, LCD_GRID);
        }
    }
    // Play triangle at x=0 (9x9)
    for row in 0..7 {
        let len = if row <= 3 { row + 1 } else { 7 - row };
        img.fill_rect(2, 1 + row, len, 1, ACCENT);
        if len > 1 {
            img.set_pixel((2 + len) as u32, (1 + row) as u32, ACCENT_GLOW);
        }
    }
    // Pause bars at x=9 (9x9)
    img.fill_rect(11, 1, 2, 7, AMBER);
    img.fill_rect(15, 1, 2, 7, AMBER);
    // Stop square at x=18 (9x9)
    img.fill_rect(20, 2, 5, 5, [116, 132, 148, 255]);
    // Work LED at x=36 (3x9): active green top, dim red bottom
    img.fill_rect(36, 1, 2, 3, ACCENT);
    img.fill_rect(36, 5, 2, 3, [64, 24, 24, 255]);
    img.fill_rect(39, 1, 2, 3, ACCENT_DIM);
    img.fill_rect(39, 5, 2, 3, [236, 68, 52, 255]);
    img
}

pub(crate) fn make_numbers() -> RgbaImage {
    let mut img = RgbaImage::new(108, 13, BG_LCD);
    for d in 0..10u8 {
        draw_seven_seg_digit(&mut img, Some(d), (d as i32) * 9, 0);
    }
    draw_seven_seg_digit(&mut img, None, 90, 0);      // blank
    draw_seven_seg_digit(&mut img, Some(11), 99, 0);  // minus (NUMS_EX)
    img
}

pub(crate) fn make_text_bmp() -> RgbaImage {
    let mut img = RgbaImage::new(155, 18, BG_LCD);
    let row0 = "ABCDEFGHIJKLMNOPQRSTUVWXYZ\"@   ";
    let row1 = "0123456789\u{2026} :()-'!_+\\/[]^&%.=$#";
    let row2 = "\u{00C5}\u{00D6}\u{00C4}?*";

    for (i, ch) in row0.chars().enumerate() {
        if ch != ' ' {
            draw_text_bmp_glyph(&mut img, ch, (i as i32) * 5, 0, ACCENT);
        }
    }
    for (i, ch) in row1.chars().enumerate() {
        if ch != ' ' {
            draw_text_bmp_glyph(&mut img, ch, (i as i32) * 5, 6, ACCENT);
        }
    }
    for (i, ch) in row2.chars().enumerate() {
        draw_text_bmp_glyph(&mut img, ch, (i as i32) * 5, 12, ACCENT);
    }
    img
}

pub(crate) fn make_eqmain() -> RgbaImage {
    let mut img = RgbaImage::new(275, 315, PANEL_DARK);

    // 1. Main EQ panel background (0..116)
    fill_chassis_surface(&mut img, 0, 0, 275, 116);
    img.draw_rect_outline(0, 0, 275, 116, BEVEL_DEEP);
    img.draw_bevel(1, 1, 273, 114, BEVEL_HI, BEVEL_LO);
    img.draw_bevel(4, 16, 267, 96, BEVEL_MID, BEVEL_LO);
    img.draw_bevel(5, 17, 265, 94, BEVEL_LO, BEVEL_HI);

    // Recessed spline graph housing at (85, 16, 115x21)
    draw_recessed_well(&mut img, 85, 16, 115, 21, BG_LCD, false);

    // Subtle horizontal dB guide ticks across preamp + 10 bands
    for (gy, lbl) in [(40, "+12"), (68, " 0 "), (96, "-12")] {
        for bx in [16, 36, 73, 91, 109, 127, 145, 163, 181, 199, 217, 235, 253] {
            img.fill_rect(bx, gy, 3, 1, [82, 92, 108, 255]);
        }
        draw_engraved_label(&mut img, lbl, 42, gy - 2, AMBER, BEVEL_DEEP);
    }

    // Frequency labels along bottom strip
    draw_engraved_label(&mut img, "PREAMP", 14, 104, TEXT_SILVER, BEVEL_DEEP);
    let freq_labels = ["60", "170", "310", "600", "1K", "3K", "6K", "12K", "14K", "16K"];
    for (i, lbl) in freq_labels.iter().enumerate() {
        let bx = 78 + (i as i32) * 18;
        let lx = bx + (14 - measure_micro_label(lbl)) / 2;
        draw_engraved_label(&mut img, lbl, lx, 104, TEXT_SILVER, BEVEL_DEEP);
    }

    // 2. EQ Close button sprites: normal (0, 116) & pressed (0, 125)
    draw_tb_mini_button(&mut img, 0, 116, 4, false, true);
    draw_tb_mini_button(&mut img, 0, 125, 4, true, true);

    // 3. EQ Titlebars: active (0, 134) & inactive (0, 149)
    for (ty, active) in [(134, true), (149, false)] {
        let (top, bot) = if active {
            ([64, 72, 86], [36, 41, 52])
        } else {
            ([42, 47, 56], [28, 32, 40])
        };
        fill_brushed_metal(&mut img, 0, ty, 275, 14, top, bot);
        img.draw_rect_outline(0, ty, 275, 14, BEVEL_DEEP);
        img.draw_bevel(1, ty + 1, 273, 12, if active { BEVEL_SPEC } else { BEVEL_MID }, BEVEL_LO);
        let lbl = "ASTORIA EQUALIZER";
        let lw = measure_micro_label(lbl);
        let lx = (275 - lw) / 2;
        draw_title_rail(&mut img, 10, ty + 5, (lx - 6 - 10).max(8), active);
        draw_title_rail(&mut img, lx + lw + 6, ty + 5, (260 - (lx + lw + 6)).max(8), active);
        draw_engraved_label(&mut img, lbl, lx, ty + 5, if active { TEXT_HI } else { TEXT_DIM }, BEVEL_DEEP);
        draw_tb_mini_button(&mut img, 264, ty + 3, 4, false, active);
    }

    // 4. ON / AUTO buttons (y=119, height 12):
    // Unpressed: ON off (10), AUTO off (35), ON on (69), AUTO on (94)
    // Pressed:   ON off (128), AUTO off (153), ON on (187), AUTO on (212)
    let draw_eq_toggle = |img: &mut RgbaImage, x: i32, w: i32, lbl: &str, on: bool, pressed: bool| {
        draw_machined_button(img, x, 119, w, 12, pressed);
        let o = if pressed { 1 } else { 0 };
        img.fill_rect(x + 3 + o, 123 + o, 3, 4, if on { ACCENT } else { ACCENT_DIM });
        img.set_pixel((x + 3 + o) as u32, (123 + o) as u32, if on { [196, 255, 220, 255] } else { [46, 88, 70, 255] });
        let col = if pressed { ACCENT } else { INK_DARK };
        if !pressed {
            draw_micro_label(img, lbl, x + 9, 124, [148, 160, 178, 255]);
        }
        draw_micro_label(img, lbl, x + 8 + o, 123 + o, col);
    };
    draw_eq_toggle(&mut img, 10, 25, "ON", false, false);
    draw_eq_toggle(&mut img, 35, 33, "AUTO", false, false);
    draw_eq_toggle(&mut img, 69, 25, "ON", true, false);
    draw_eq_toggle(&mut img, 94, 33, "AUTO", true, false);
    draw_eq_toggle(&mut img, 128, 25, "ON", false, true);
    draw_eq_toggle(&mut img, 153, 33, "AUTO", false, true);
    draw_eq_toggle(&mut img, 187, 25, "ON", true, true);
    draw_eq_toggle(&mut img, 212, 33, "AUTO", true, true);

    // 5. PRESETS button: normal (224, 164, 44x12), pressed (224, 176, 44x12)
    for (py, pressed) in [(164, false), (176, true)] {
        draw_machined_button(&mut img, 224, py, 44, 12, pressed);
        let o = if pressed { 1 } else { 0 };
        let lbl = "PRESETS";
        let lx = 224 + (44 - measure_micro_label(lbl)) / 2;
        if !pressed {
            draw_micro_label(&mut img, lbl, lx + 1, py + 5, [148, 160, 178, 255]);
        }
        draw_micro_label(&mut img, lbl, lx + o, py + 4 + o, if pressed { ACCENT } else { INK_DARK });
    }

    // 6. 28 vertical EQ fader frames (14x63 each, 14 per row at y=164 and y=229)
    for frame in 0..28 {
        let col = frame % 14;
        let row = frame / 14;
        let sx = 13 + (col as i32) * 15;
        let sy = 164 + (row as i32) * 65;
        let t = frame as f32 / 27.0;
        let fill = meter_ramp(t);
        let fill_hi = shift_luma(fill, 28);
        let fill_lo = shift_luma(fill, -46);

        fill_brushed_metal(&mut img, sx, sy, 14, 63, [38, 43, 54], [28, 32, 41]);
        // Recessed vertical fader slot
        img.fill_rect(sx + 3, sy + 1, 8, 61, BG_LCD);
        img.draw_bevel(sx + 3, sy + 1, 8, 61, BEVEL_DEEP, BEVEL_HI);
        // Illuminated vertical track bar
        img.fill_rect(sx + 5, sy + 3, 1, 57, fill_lo);
        img.fill_rect(sx + 6, sy + 3, 2, 57, fill);
        img.fill_rect(sx + 8, sy + 3, 1, 57, fill_hi);
        // Center 0dB detent notch
        img.fill_rect(sx + 1, sy + 31, 2, 1, TEXT_DIM);
        img.fill_rect(sx + 11, sy + 31, 2, 1, TEXT_DIM);
    }

    // 7. Machined EQ slider thumbs (11x11): normal (0, 164), pressed (0, 176)
    for (ty, pressed) in [(164, false), (176, true)] {
        draw_machined_button(&mut img, 0, ty, 11, 11, pressed);
        img.fill_rect(2, ty + 4, 7, 1, BEVEL_DEEP);
        img.fill_rect(2, ty + 5, 7, 1, if pressed { ACCENT } else { BRASS_HI });
        img.fill_rect(2, ty + 6, 7, 1, BEVEL_DEEP);
    }

    // 8. Authentic EQ Spline Graph background (0, 294, 113x19), gradient column (115, 294..=312), 0dB line (0, 314)
    img.fill_rect(0, 294, 113, 19, BG_LCD);
    for gx in (0..113).step_by(12) {
        img.fill_rect(gx, 294, 1, 19, [18, 26, 32, 255]);
    }
    for gy in [298, 303, 308] {
        img.fill_rect(0, gy, 113, 1, [14, 21, 27, 255]);
    }
    // 19-row spline gradient column at x=115, y=294..=312 (top = +12dB hot crimson, bottom = -12dB emerald)
    for row in 0..19u32 {
        let t = 1.0 - (row as f32 / 18.0);
        img.set_pixel(115, 294 + row, meter_ramp(t));
    }
    // 0dB preamp reference line at (0, 314, 113x1)
    img.fill_rect(0, 314, 113, 1, [66, 92, 108, 255]);

    img
}

pub(crate) fn make_pledit() -> RgbaImage {
    let mut img = RgbaImage::new(280, 186, PANEL_DARK);

    // 1. Top chrome tiles: active at y=0, inactive at y=21 (height 20)
    for (ty, active) in [(0, true), (21, false)] {
        let (top, bot) = if active {
            ([64, 72, 86], [34, 39, 49])
        } else {
            ([42, 47, 56], [26, 30, 38])
        };
        // Left corner (0, ty, 25x20) - open right rail so it flows seamlessly into tiled spacer
        fill_brushed_metal(&mut img, 0, ty, 25, 20, top, bot);
        img.fill_rect(0, ty, 25, 1, BEVEL_DEEP);
        img.fill_rect(0, ty, 1, 20, BEVEL_DEEP);
        img.fill_rect(1, ty + 1, 24, 1, if active { BEVEL_SPEC } else { BEVEL_MID });
        img.fill_rect(1, ty + 1, 1, 18, if active { BEVEL_HI } else { BEVEL_MID });
        img.fill_rect(0, ty + 19, 25, 1, BEVEL_DEEP);
        draw_title_rail_capped(&mut img, 7, ty + 5, 18, active, true, false);

        // Center title (26, ty, 100x20) with short capped side rail ends flanking the wordmark
        fill_brushed_metal(&mut img, 26, ty, 100, 20, top, bot);
        img.fill_rect(26, ty, 100, 1, BEVEL_DEEP);
        img.fill_rect(26, ty + 1, 100, 1, if active { BEVEL_SPEC } else { BEVEL_MID });
        img.fill_rect(26, ty + 19, 100, 1, BEVEL_DEEP);
        let title = "ASTORIA PLAYLIST";
        let tw = measure_micro_label(title);
        let tx = 26 + (100 - tw) / 2;
        draw_title_rail_capped(&mut img, 26, ty + 5, (tx - 5 - 26).max(4), active, false, true);
        draw_title_rail_capped(
            &mut img,
            tx + tw + 5,
            ty + 5,
            (126 - (tx + tw + 5)).max(4),
            active,
            true,
            false,
        );
        draw_engraved_label(
            &mut img,
            title,
            tx,
            ty + 5,
            if active { TEXT_HI } else { TEXT_DIM },
            BEVEL_DEEP,
        );

        // Tiled spacer (127, ty, 25x20) - seamless uncapped brushed rail
        fill_brushed_metal(&mut img, 127, ty, 25, 20, top, bot);
        img.fill_rect(127, ty, 25, 1, BEVEL_DEEP);
        img.fill_rect(127, ty + 1, 25, 1, if active { BEVEL_SPEC } else { BEVEL_MID });
        img.fill_rect(127, ty + 19, 25, 1, BEVEL_DEEP);
        draw_title_rail_capped(&mut img, 127, ty + 5, 25, active, false, false);

        // Right corner (153, ty, 25x20) with rail end-cap + Shade & Close buttons
        fill_brushed_metal(&mut img, 153, ty, 25, 20, top, bot);
        img.fill_rect(153, ty, 25, 1, BEVEL_DEEP);
        img.fill_rect(177, ty, 1, 20, BEVEL_DEEP);
        img.fill_rect(153, ty + 1, 24, 1, if active { BEVEL_SPEC } else { BEVEL_MID });
        img.fill_rect(176, ty + 1, 1, 18, BEVEL_LO);
        img.fill_rect(153, ty + 19, 25, 1, BEVEL_DEEP);
        draw_title_rail_capped(&mut img, 153, ty + 5, 3, active, false, true);
        draw_tb_mini_button(&mut img, 157, ty + 3, 2, false, active);
        draw_tb_mini_button(&mut img, 167, ty + 3, 4, false, active);
    }

    // Pressed close (52, 42) & shade (62, 42) buttons
    draw_tb_mini_button(&mut img, 52, 42, 4, true, true);
    draw_tb_mini_button(&mut img, 62, 42, 2, true, true);

    // 2. Side border tiles (y=42..71, height 29)
    // Left border (0, 42, 12x29)
    fill_brushed_metal(&mut img, 0, 42, 12, 29, [44, 50, 62], [36, 41, 51]);
    img.fill_rect(0, 42, 1, 29, BEVEL_DEEP);
    img.fill_rect(1, 42, 1, 29, BEVEL_HI);
    img.fill_rect(10, 42, 1, 29, BEVEL_LO);
    img.fill_rect(11, 42, 1, 29, BEVEL_DEEP);

    // Right border + recessed scrollbar track (31, 42, 20x29 -> pl_x=255..275; track at src_x=36..44 -> pl_x=260..268)
    fill_brushed_metal(&mut img, 31, 42, 20, 29, [44, 50, 62], [36, 41, 51]);
    img.fill_rect(31, 42, 1, 29, BEVEL_DEEP);
    img.fill_rect(32, 42, 1, 29, BEVEL_HI);
    img.fill_rect(49, 42, 1, 29, BEVEL_LO);
    img.fill_rect(50, 42, 1, 29, BEVEL_DEEP);
    // Deep recessed scrollbar channel at src_x=36..44 (8px wide)
    img.fill_rect(35, 42, 1, 29, BEVEL_DEEP);
    img.fill_rect(36, 42, 8, 29, BG_LCD);
    img.fill_rect(39, 42, 2, 29, [14, 18, 24, 255]);
    img.fill_rect(44, 42, 1, 29, BEVEL_HI);

    // 3. Sculpted vertical scrollbar thumb (8x18): normal (52, 53), pressed (61, 53)
    for (tx, down) in [(52, false), (61, true)] {
        img.draw_rect_outline(tx, 53, 8, 18, BEVEL_DEEP);
        if down {
            fill_brushed_metal(&mut img, tx + 1, 54, 6, 16, [120, 92, 38], [176, 138, 64]);
            img.draw_bevel(tx + 1, 54, 6, 16, BRASS_LO, BRASS_HI);
        } else {
            fill_brushed_metal(&mut img, tx + 1, 54, 6, 16, [242, 218, 146], [150, 112, 44]);
            img.draw_bevel(tx + 1, 54, 6, 16, [255, 244, 198, 255], [96, 70, 24, 255]);
        }
        // Horizontal grip ribs
        for ry in [59, 62, 65] {
            img.fill_rect(tx + 2, ry, 4, 1, [82, 58, 20, 255]);
            img.fill_rect(tx + 2, ry + 1, 4, 1, if down { ACCENT } else { [255, 242, 194, 255] });
        }
    }

    // 4. Bottom bar tiles: left (0, 72, 125x38) + right (126, 72, 150x38)
    fill_chassis_surface(&mut img, 0, 72, 125, 38);
    img.fill_rect(0, 72, 1, 38, BEVEL_DEEP);
    img.fill_rect(1, 72, 1, 37, BEVEL_HI);
    img.fill_rect(0, 109, 125, 1, BEVEL_DEEP);
    img.fill_rect(1, 108, 124, 1, BEVEL_LO);
    img.fill_rect(12, 72, 113, 1, BEVEL_HI);

    fill_chassis_surface(&mut img, 126, 72, 150, 38);
    img.fill_rect(275, 72, 1, 38, BEVEL_DEEP);
    img.fill_rect(274, 72, 1, 37, BEVEL_LO);
    img.fill_rect(126, 109, 150, 1, BEVEL_DEEP);
    img.fill_rect(126, 108, 149, 1, BEVEL_LO);
    img.fill_rect(126, 72, 130, 1, BEVEL_HI);

    // Bottom-left machined buttons: ADD, REM, SEL, MISC
    for (bx, lbl) in [(12, "ADD"), (41, "REM"), (70, "SEL"), (99, "MISC")] {
        draw_machined_button(&mut img, bx, 82, 24, 18, false);
        let lx = bx + (24 - measure_micro_label(lbl)) / 2;
        draw_micro_label(&mut img, lbl, lx + 1, 90, [148, 160, 178, 255]);
        draw_micro_label(&mut img, lbl, lx, 89, INK_DARK);
    }

    // Bottom-right top LCD total-time box: pl_x=130..221 -> src_x=131..222, pl_y=115..124 -> src_y=80..89
    draw_recessed_well(&mut img, 130, 79, 94, 12, BG_LCD, false);

    // Bottom-right mini transport icons (src_x=134..185, src_y=95..101)
    let ic = BRASS_MID;
    img.fill_rect(136, 95, 1, 5, ic);
    img.fill_rect(138, 97, 1, 1, ic);
    img.fill_rect(139, 96, 1, 3, ic);
    img.fill_rect(140, 95, 1, 5, ic);
    img.fill_rect(146, 95, 1, 5, ic);
    img.fill_rect(147, 96, 1, 3, ic);
    img.fill_rect(148, 97, 1, 1, ic);
    img.fill_rect(155, 95, 2, 5, ic);
    img.fill_rect(158, 95, 2, 5, ic);
    img.fill_rect(164, 95, 5, 5, ic);
    img.fill_rect(173, 95, 1, 5, ic);
    img.fill_rect(174, 96, 1, 3, ic);
    img.fill_rect(175, 97, 1, 1, ic);
    img.fill_rect(177, 95, 1, 5, ic);
    img.fill_rect(182, 95, 3, 1, ic);
    img.fill_rect(181, 96, 5, 1, ic);
    img.fill_rect(181, 99, 5, 1, ic);

    // Bottom-right mini-clock LCD box: pl_x=188..221 -> src_x=189..222, pl_y=129..136 -> src_y=94..101
    draw_recessed_well(&mut img, 188, 93, 36, 10, BG_LCD, false);
    // Glowing emerald colon at pl_x=208..209 -> src_x=209..210, src_y=96 & 99
    img.fill_rect(209, 96, 2, 1, ACCENT);
    img.fill_rect(209, 99, 2, 1, ACCENT);

    // LIST button (src_x=229, src_y=82, 26x18)
    draw_machined_button(&mut img, 228, 82, 26, 18, false);
    let lx = 228 + (26 - measure_micro_label("LIST")) / 2;
    draw_micro_label(&mut img, "LIST", lx + 1, 90, [148, 160, 178, 255]);
    draw_micro_label(&mut img, "LIST", lx, 89, INK_DARK);

    // Scrollbar up/down micro-arrows at src_x=261..268 (pl_x=260..267), src_y=75..88
    for row in 0..3 {
        img.fill_rect(264 - row, 76 + row, row * 2 + 1, 1, TEXT_SILVER);
        img.fill_rect(264 - row, 86 - row, row * 2 + 1, 1, TEXT_SILVER);
    }

    // Knurled diagonal resize grip lines at bottom-right corner
    for k in 0..4 {
        let x0 = 262 + k * 3;
        for step in 0..(12 - k * 3) {
            img.set_pixel((x0 + step) as u32, (107 - step) as u32, BEVEL_HI);
            img.set_pixel((x0 + step) as u32, (108 - step).min(108) as u32, BEVEL_DEEP);
        }
    }

    // 5. Variable-width bottom bar spacer tile (179, 0, 25x38)
    fill_chassis_surface(&mut img, 179, 0, 25, 38);
    img.fill_rect(179, 0, 25, 1, BEVEL_HI);
    img.fill_rect(179, 36, 25, 1, BEVEL_LO);
    img.fill_rect(179, 37, 25, 1, BEVEL_DEEP);

    // 6. Playlist WindowShade tiles: left (72, 42, 25x14), mid spacer (72, 57, 25x14),
    // right active (99, 42, 50x14), right inactive (99, 57, 50x14)
    let (sh_top, sh_bot) = ([60, 68, 82], [34, 39, 49]);
    let (in_top, in_bot) = ([40, 45, 54], [26, 30, 38]);
    // Left cap (72, 42, 25x14)
    fill_brushed_metal(&mut img, 72, 42, 25, 14, sh_top, sh_bot);
    img.fill_rect(72, 42, 25, 1, BEVEL_DEEP);
    img.fill_rect(72, 55, 25, 1, BEVEL_DEEP);
    img.fill_rect(72, 42, 1, 14, BEVEL_DEEP);
    img.fill_rect(73, 43, 24, 1, BEVEL_HI);
    // Middle spacer tile (72, 57, 25x14)
    fill_brushed_metal(&mut img, 72, 57, 25, 14, sh_top, sh_bot);
    img.fill_rect(72, 57, 25, 1, BEVEL_DEEP);
    img.fill_rect(72, 70, 25, 1, BEVEL_DEEP);
    img.fill_rect(72, 58, 25, 1, BEVEL_HI);
    // Right caps active (99, 42) and inactive (99, 57), 50x14 with unshade + close buttons
    for (ry, active) in [(42, true), (57, false)] {
        let (t, b) = if active { (sh_top, sh_bot) } else { (in_top, in_bot) };
        fill_brushed_metal(&mut img, 99, ry, 50, 14, t, b);
        img.fill_rect(99, ry, 50, 1, BEVEL_DEEP);
        img.fill_rect(99, ry + 13, 50, 1, BEVEL_DEEP);
        img.fill_rect(148, ry, 1, 14, BEVEL_DEEP);
        img.fill_rect(99, ry + 1, 49, 1, if active { BEVEL_HI } else { BEVEL_MID });
        draw_tb_mini_button(&mut img, 99 + 29, ry + 3, 3, false, active);
        draw_tb_mini_button(&mut img, 99 + 39, ry + 3, 4, false, active);
    }

    img
}

pub fn build_clean_room_default() -> WszSkin {
    WszSkin {
        name: "Astoria Slate (Built-In)".to_string(),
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
        eq_ex: None,
        pledit: make_pledit(),
        gen: None,
        vis_colors: VisColors::default(),
        pledit_config: PleditConfig::default(),
        regions: RegionMasks::default(),
        region_mask_normal: None,
        region_mask_shade: None,
        region_mask_eq: None,
        warnings: Vec::new(),
    }
}
