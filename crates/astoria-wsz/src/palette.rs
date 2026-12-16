//! Authentic `.wsz` skin UI palette sampler and 1x pixel-art dialog frame renderer.
//!
//! Samples colors directly from loaded Winamp Classic skin bitmaps (`MAIN.BMP`,
//! `TITLEBAR.BMP`, `CBUTTONS.BMP`, `PLEDIT.TXT`, `VISCOLOR.TXT`) and guards every
//! text/accent pair with deterministic WCAG 2.1 relative-luminance contrast checks
//! so dark, light/platinum, yellow, neon, and metallic skins all stay native and legible.

use crate::bmp::RgbaImage;
use crate::font::{draw_playlist_text, measure_playlist_text};
use crate::render::draw_skin_text;
use crate::WszSkin;

pub const DIALOG_TITLE_HEIGHT: u32 = 14;
pub const DIALOG_BORDER_PAD: u32 = 4;

const PURE_WHITE: [u8; 4] = [255, 255, 255, 255];
const PURE_BLACK: [u8; 4] = [0, 0, 0, 255];
const LIGHT_INK: [u8; 4] = [244, 246, 250, 255];
const DARK_INK: [u8; 4] = [14, 16, 22, 255];

/// Complete contrast-guarded UI color palette sampled from a loaded `.wsz` skin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkinUiPalette {
    pub chassis: [u8; 4],
    pub panel: [u8; 4],
    pub chassis_text: [u8; 4],
    pub chassis_text_muted: [u8; 4],
    pub bevel_light: [u8; 4],
    pub bevel_dark: [u8; 4],
    pub button_bg: [u8; 4],
    pub button_hover: [u8; 4],
    pub button_down: [u8; 4],
    pub button_text: [u8; 4],
    pub well_bg: [u8; 4],
    pub well_text: [u8; 4],
    pub well_text_muted: [u8; 4],
    pub well_current: [u8; 4],
    pub selected_bg: [u8; 4],
    pub selected_text: [u8; 4],
    pub accent: [u8; 4],
    pub accent_alt: [u8; 4],
    pub titlebar_bg: [u8; 4],
    pub titlebar_text: [u8; 4],
}

#[inline]
fn opaque(c: [u8; 4]) -> [u8; 4] {
    [c[0], c[1], c[2], 255]
}

#[inline]
fn srgb_to_linear(channel: u8) -> f64 {
    let s = channel as f64 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

/// Computes WCAG 2.1 relative luminance in `0.0..=1.0`.
pub(crate) fn relative_luminance(rgba: [u8; 4]) -> f64 {
    0.2126 * srgb_to_linear(rgba[0])
        + 0.7152 * srgb_to_linear(rgba[1])
        + 0.0722 * srgb_to_linear(rgba[2])
}

/// Computes WCAG 2.1 contrast ratio in `1.0..=21.0`.
pub(crate) fn contrast_ratio(a: [u8; 4], b: [u8; 4]) -> f64 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

#[inline]
fn lerp_rgba(a: [u8; 4], b: [u8; 4], t: f64) -> [u8; 4] {
    let t = t.clamp(0.0, 1.0);
    [
        (a[0] as f64 + (b[0] as f64 - a[0] as f64) * t).round().clamp(0.0, 255.0) as u8,
        (a[1] as f64 + (b[1] as f64 - a[1] as f64) * t).round().clamp(0.0, 255.0) as u8,
        (a[2] as f64 + (b[2] as f64 - a[2] as f64) * t).round().clamp(0.0, 255.0) as u8,
        255,
    ]
}

#[inline]
fn shift_rgb(c: [u8; 4], delta: i16) -> [u8; 4] {
    [
        (c[0] as i16 + delta).clamp(0, 255) as u8,
        (c[1] as i16 + delta).clamp(0, 255) as u8,
        (c[2] as i16 + delta).clamp(0, 255) as u8,
        255,
    ]
}

#[inline]
fn chroma(c: [u8; 4]) -> u8 {
    let hi = c[0].max(c[1]).max(c[2]);
    let lo = c[0].min(c[1]).min(c[2]);
    hi.saturating_sub(lo)
}

#[inline]
fn saturation(c: [u8; 4]) -> f64 {
    let hi = c[0].max(c[1]).max(c[2]) as f64;
    if hi <= 0.0 {
        return 0.0;
    }
    let lo = c[0].min(c[1]).min(c[2]) as f64;
    (hi - lo) / hi
}

#[inline]
fn color_dist_sq(a: [u8; 4], b: [u8; 4]) -> u32 {
    let dr = a[0] as i32 - b[0] as i32;
    let dg = a[1] as i32 - b[1] as i32;
    let db = a[2] as i32 - b[2] as i32;
    (dr * dr + dg * dg + db * db) as u32
}

#[inline]
fn is_mask_or_transparent(px: [u8; 4]) -> bool {
    px[3] < 200 || (px[0] >= 245 && px[1] <= 10 && px[2] >= 245)
}

#[inline]
fn is_near_black(px: [u8; 4]) -> bool {
    px[0] <= 4 && px[1] <= 4 && px[2] <= 4
}

fn median_of_pixels(pixels: &[[u8; 4]]) -> Option<[u8; 4]> {
    if pixels.is_empty() {
        return None;
    }
    let mut rs: Vec<u8> = pixels.iter().map(|p| p[0]).collect();
    let mut gs: Vec<u8> = pixels.iter().map(|p| p[1]).collect();
    let mut bs: Vec<u8> = pixels.iter().map(|p| p[2]).collect();
    rs.sort_unstable();
    gs.sort_unstable();
    bs.sort_unstable();
    let mid = pixels.len() / 2;
    Some([rs[mid], gs[mid], bs[mid], 255])
}

fn sample_median_rects(
    img: &RgbaImage,
    rects: &[(u32, u32, u32, u32)],
    prefer_non_black: bool,
) -> Option<[u8; 4]> {
    let mut all = Vec::new();
    let mut non_black = Vec::new();
    for &(x0, y0, x1, y1) in rects {
        let rx0 = x0.min(img.width);
        let ry0 = y0.min(img.height);
        let rx1 = x1.min(img.width);
        let ry1 = y1.min(img.height);
        for y in ry0..ry1 {
            for x in rx0..rx1 {
                let px = img.get_pixel(x, y);
                if is_mask_or_transparent(px) {
                    continue;
                }
                let p = opaque(px);
                all.push(p);
                if !is_near_black(p) {
                    non_black.push(p);
                }
            }
        }
    }
    if prefer_non_black && !non_black.is_empty() {
        median_of_pixels(&non_black)
    } else {
        median_of_pixels(&all)
    }
}

/// Samples the most chromatic accent pixels from a sprite rectangle (e.g. active titlebar rails).
fn sample_chromatic_accent(img: &RgbaImage, rect: (u32, u32, u32, u32)) -> Option<[u8; 4]> {
    let (x0, y0, x1, y1) = rect;
    let rx0 = x0.min(img.width);
    let ry0 = y0.min(img.height);
    let rx1 = x1.min(img.width);
    let ry1 = y1.min(img.height);
    let mut scored: Vec<(u8, [u8; 4])> = Vec::new();
    for y in ry0..ry1 {
        for x in rx0..rx1 {
            let px = img.get_pixel(x, y);
            if is_mask_or_transparent(px) || is_near_black(px) {
                continue;
            }
            let p = opaque(px);
            let ch = chroma(p);
            if ch >= 28 {
                scored.push((ch, p));
            }
        }
    }
    if scored.is_empty() {
        return None;
    }
    scored.sort_by_key(|&(ch, _)| std::cmp::Reverse(ch));
    let keep = (scored.len() / 3).max(1);
    let top: Vec<[u8; 4]> = scored.into_iter().take(keep).map(|(_, p)| p).collect();
    median_of_pixels(&top)
}

/// Adjusts `preferred` toward the higher-contrast luminance pole until WCAG contrast >= `min_ratio`.
/// Preserves the preferred color's hue and saturation as closely as possible.
fn ensure_contrast(preferred: [u8; 4], bg: [u8; 4], min_ratio: f64) -> [u8; 4] {
    let base = opaque(preferred);
    if contrast_ratio(base, bg) >= min_ratio {
        return base;
    }
    let white_c = contrast_ratio(PURE_WHITE, bg);
    let black_c = contrast_ratio(PURE_BLACK, bg);
    let lighten = white_c >= black_c;
    let (soft_pole, hard_pole) = if lighten {
        (LIGHT_INK, PURE_WHITE)
    } else {
        (DARK_INK, PURE_BLACK)
    };

    // For chromatic colors needing higher luminance, boost brightness proportionally first
    // so neon greens, golds, and blues stay vivid instead of washing out to gray.
    let mut work = base;
    if lighten && chroma(base) >= 32 {
        let max_c = base[0].max(base[1]).max(base[2]) as f64;
        if max_c > 0.0 && max_c < 252.0 {
            let max_gain = 255.0 / max_c;
            for step in 1..=16 {
                let g = 1.0 + (max_gain - 1.0) * (step as f64 / 16.0);
                let cand = [
                    (base[0] as f64 * g).round().clamp(0.0, 255.0) as u8,
                    (base[1] as f64 * g).round().clamp(0.0, 255.0) as u8,
                    (base[2] as f64 * g).round().clamp(0.0, 255.0) as u8,
                    255,
                ];
                if contrast_ratio(cand, bg) >= min_ratio {
                    return cand;
                }
                work = cand;
            }
        }
    }

    // Next slide smoothly toward the soft ink pole to keep natural skin warmth/tint.
    if contrast_ratio(soft_pole, bg) >= min_ratio {
        for step in 1..=32 {
            let cand = lerp_rgba(work, soft_pole, step as f64 / 32.0);
            if contrast_ratio(cand, bg) >= min_ratio {
                return cand;
            }
        }
        return soft_pole;
    }

    // Mid-gray backgrounds may need pure white/black to achieve >= 4.5:1..5.0:1.
    for step in 1..=32 {
        let cand = lerp_rgba(work, hard_pole, step as f64 / 32.0);
        if contrast_ratio(cand, bg) >= min_ratio {
            return cand;
        }
    }
    hard_pole
}

/// Adjusts `preferred` so it meets `min_ratio` against both `bg_a` and `bg_b` when possible,
/// or otherwise maximizes `min(contrast(c, bg_a), contrast(c, bg_b))`.
fn ensure_contrast_pair(
    preferred: [u8; 4],
    bg_a: [u8; 4],
    bg_b: [u8; 4],
    min_ratio: f64,
) -> [u8; 4] {
    let base = opaque(preferred);
    let pair_score = |c: [u8; 4]| contrast_ratio(c, bg_a).min(contrast_ratio(c, bg_b));
    if pair_score(base) >= min_ratio {
        return base;
    }

    let mut best = base;
    let mut best_score = pair_score(base);

    for pole in [LIGHT_INK, DARK_INK, PURE_WHITE, PURE_BLACK] {
        for step in 1..=32 {
            let cand = lerp_rgba(base, pole, step as f64 / 32.0);
            let sc = pair_score(cand);
            if sc >= min_ratio {
                return cand;
            }
            if sc > best_score {
                best_score = sc;
                best = cand;
            }
        }
    }
    best
}

fn has_distinct_text_glyphs(text_bmp: &RgbaImage) -> bool {
    if text_bmp.width < 150 || text_bmp.height < 6 {
        return false;
    }
    let sp = text_bmp.get_pixel(29 * 5, 0);
    for y in 0..6u32 {
        for x in 0..5u32 {
            if text_bmp.get_pixel(x, y) != sp {
                return true;
            }
        }
    }
    false
}

impl WszSkin {
    /// Samples an authentic, WCAG contrast-guarded UI color palette from this `.wsz` skin.
    pub fn sample_ui_palette(&self) -> SkinUiPalette {
        // 1. Chassis faceplate body color from safe non-display regions of MAIN.BMP
        let chassis = sample_median_rects(
            &self.main,
            &[
                (12, 15, 263, 21),
                (16, 83, 250, 87),
                (16, 107, 250, 113),
                (185, 42, 210, 54),
                (2, 22, 8, 106),
                (268, 22, 273, 106),
            ],
            true,
        )
        .unwrap_or([40, 46, 58, 255]);
        let chassis_lum = relative_luminance(chassis);

        // 2. Secondary grouped panel surface subtly shifted from chassis
        let panel = if chassis_lum < 0.22 {
            shift_rgb(chassis, 12)
        } else {
            shift_rgb(chassis, -14)
        };

        // 3. Raised 3D bevel highlight & shadow sampled from CBUTTONS.BMP edges
        let sampled_light = sample_median_rects(
            &self.cbuttons,
            &[(1, 1, 20, 2), (24, 1, 43, 2)],
            true,
        );
        let sampled_dark = sample_median_rects(
            &self.cbuttons,
            &[(2, 16, 21, 17), (25, 16, 44, 17)],
            false,
        );
        let bevel_light = match sampled_light {
            Some(c) if relative_luminance(c) > chassis_lum + 0.04 => c,
            _ => lerp_rgba(chassis, PURE_WHITE, if chassis_lum < 0.5 { 0.30 } else { 0.55 }),
        };
        let bevel_dark = match sampled_dark {
            Some(c) if relative_luminance(c) + 0.02 < chassis_lum => c,
            _ => lerp_rgba(chassis, PURE_BLACK, if chassis_lum > 0.12 { 0.50 } else { 0.72 }),
        };

        // 4. Button face color sampled from CBUTTONS.BMP inner face margins (avoiding center icon)
        let button_bg = sample_median_rects(
            &self.cbuttons,
            &[
                (3, 3, 20, 5),
                (3, 13, 20, 15),
                (3, 5, 6, 13),
                (17, 5, 20, 13),
                (26, 3, 43, 5),
                (26, 13, 43, 15),
                (26, 5, 29, 13),
                (40, 5, 43, 13),
            ],
            true,
        )
        .unwrap_or_else(|| {
            if chassis_lum < 0.4 {
                shift_rgb(chassis, 18)
            } else {
                shift_rgb(chassis, -8)
            }
        });
        let btn_lum = relative_luminance(button_bg);
        let (button_hover, button_down) = if btn_lum < 0.1791 {
            // Keep hover on the dark side of the WCAG crossover so light button_text stays >= 4.5:1
            let lifted = shift_rgb(button_bg, 20);
            if relative_luminance(lifted) <= 0.175 {
                let down = if btn_lum < 0.04 {
                    shift_rgb(button_bg, 10)
                } else {
                    shift_rgb(button_bg, -20)
                };
                (lifted, down)
            } else {
                (shift_rgb(button_bg, -18), shift_rgb(button_bg, -34))
            }
        } else if btn_lum > 0.80 {
            (shift_rgb(button_bg, -16), shift_rgb(button_bg, -32))
        } else {
            (shift_rgb(button_bg, 18), shift_rgb(button_bg, -20))
        };

        // 5. Playlist / LCD sunken well colors from PLEDIT.TXT
        let well_bg = opaque(self.pledit_config.normal_bg);
        let well_text = ensure_contrast(self.pledit_config.normal, well_bg, 4.5);
        let well_text_muted = ensure_contrast(lerp_rgba(well_text, well_bg, 0.42), well_bg, 3.0);
        let well_current = ensure_contrast(self.pledit_config.current, well_bg, 5.0);

        // 6. Active titlebar background & text from TITLEBAR.BMP (active strip at x=27..302, y=0..14)
        let titlebar_bg = if self.titlebar.width >= 302 && self.titlebar.height >= 14 {
            sample_median_rects(
                &self.titlebar,
                &[(45, 1, 267, 4), (45, 10, 267, 13), (45, 4, 267, 10)],
                false,
            )
            .unwrap_or(chassis)
        } else {
            chassis
        };
        let tb_lum = relative_luminance(titlebar_bg);
        let titlebar_pref = if tb_lum < 0.25 {
            if contrast_ratio(self.pledit_config.current, titlebar_bg) >= 5.0 {
                self.pledit_config.current
            } else {
                LIGHT_INK
            }
        } else {
            DARK_INK
        };
        let titlebar_text = ensure_contrast(titlebar_pref, titlebar_bg, 5.0);

        // 7. Signature skin accent & secondary live indicator
        let tb_accent = if self.titlebar.width >= 302 && self.titlebar.height >= 14 {
            sample_chromatic_accent(&self.titlebar, (47, 4, 117, 10))
        } else {
            None
        };
        let vis_mid = opaque(self.vis_colors.colors[8]);
        let vis_alt = opaque(self.vis_colors.colors[12]);
        let pl_norm = opaque(self.pledit_config.normal);

        // Prefer the active titlebar's signature accent bar (Winamp gold, Astoria brass,
        // Windows Classic navy, Mac Aqua blue, Pikachu gold) when clearly chromatic;
        // otherwise pick the richest saturated color from VISCOLOR / PLEDIT.
        let best_raw_accent = if let Some(tb) = tb_accent {
            if chroma(tb) >= 42 && saturation(tb) >= 0.30 {
                tb
            } else {
                [tb, vis_mid, pl_norm]
                    .into_iter()
                    .max_by(|&ca, &cb| {
                        let sa =
                            saturation(ca) * (0.5 + contrast_ratio(ca, chassis).min(6.0) / 12.0);
                        let sb =
                            saturation(cb) * (0.5 + contrast_ratio(cb, chassis).min(6.0) / 12.0);
                        sa.partial_cmp(&sb).unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .unwrap_or([242, 183, 73, 255])
            }
        } else {
            [vis_mid, pl_norm]
                .into_iter()
                .max_by(|&ca, &cb| {
                    let sa = saturation(ca) * (0.5 + contrast_ratio(ca, chassis).min(6.0) / 12.0);
                    let sb = saturation(cb) * (0.5 + contrast_ratio(cb, chassis).min(6.0) / 12.0);
                    sa.partial_cmp(&sb).unwrap_or(std::cmp::Ordering::Equal)
                })
                .unwrap_or([242, 183, 73, 255])
        };
        let accent = ensure_contrast(best_raw_accent, chassis, 3.5);

        let alt_cand_a = ensure_contrast_pair(pl_norm, chassis, well_bg, 3.5);
        let alt_cand_b = ensure_contrast_pair(vis_alt, chassis, well_bg, 3.5);
        let score_a = contrast_ratio(alt_cand_a, chassis).min(contrast_ratio(alt_cand_a, well_bg));
        let score_b = contrast_ratio(alt_cand_b, chassis).min(contrast_ratio(alt_cand_b, well_bg));
        let accent_alt = if score_a >= 3.5 || score_a >= score_b {
            alt_cand_a
        } else {
            alt_cand_b
        };

        // 8. Selected row / active chip highlight from PLEDIT.TXT (fallback if indistinguishable from well_bg)
        let raw_sel = opaque(self.pledit_config.selected_bg);
        let selected_bg = if color_dist_sq(raw_sel, well_bg) < 900 {
            if relative_luminance(well_bg) < 0.25 {
                lerp_rgba(accent, well_bg, 0.45)
            } else {
                lerp_rgba(accent, PURE_BLACK, 0.35)
            }
        } else {
            raw_sel
        };
        let sel_lum = relative_luminance(selected_bg);
        let sel_pref = if contrast_ratio(self.pledit_config.current, selected_bg) >= 5.0 {
            self.pledit_config.current
        } else if sel_lum < 0.1791 {
            LIGHT_INK
        } else {
            DARK_INK
        };
        let selected_text = ensure_contrast(sel_pref, selected_bg, 5.0);

        // 9. Chassis & button text colors
        let chassis_pref = if chassis_lum < 0.25 {
            if contrast_ratio(self.pledit_config.current, chassis) >= 5.0 {
                self.pledit_config.current
            } else {
                LIGHT_INK
            }
        } else {
            DARK_INK
        };
        let chassis_text = ensure_contrast(chassis_pref, chassis, 5.0);
        let chassis_text_muted =
            ensure_contrast(lerp_rgba(chassis_text, chassis, 0.36), chassis, 3.2);

        let button_pref = if btn_lum < 0.25 {
            if contrast_ratio(self.pledit_config.current, button_bg) >= 5.0 {
                self.pledit_config.current
            } else {
                LIGHT_INK
            }
        } else {
            DARK_INK
        };
        let button_text = ensure_contrast_pair(button_pref, button_bg, button_hover, 5.0);

        SkinUiPalette {
            chassis,
            panel,
            chassis_text,
            chassis_text_muted,
            bevel_light,
            bevel_dark,
            button_bg,
            button_hover,
            button_down,
            button_text,
            well_bg,
            well_text,
            well_text_muted,
            well_current,
            selected_bg,
            selected_text,
            accent,
            accent_alt,
            titlebar_bg,
            titlebar_text,
        }
    }

    /// Renders an authentic 1x pixel-art Winamp Classic dialog frame (`width x height` RGBA)
    /// using this skin's own `TITLEBAR.BMP`, `TEXT.BMP`, and sampled `SkinUiPalette`.
    pub fn render_dialog_frame(&self, width: u32, height: u32, title: &str) -> RgbaImage {
        let pal = self.sample_ui_palette();
        let mut frame = RgbaImage::new(width, height, pal.chassis);
        if width == 0 || height == 0 {
            return frame;
        }

        let w_i = width as i32;
        let h_i = height as i32;
        let tb_h = DIALOG_TITLE_HEIGHT.min(height);

        // 1. Top 14px Winamp Classic active titlebar (y=0..14)
        if self.titlebar.width >= 302 && self.titlebar.height >= DIALOG_TITLE_HEIGHT {
            // Left cap (6px from active titlebar start x=27) without main-window menu button
            let left_w = 6u32.min(width);
            frame.blit_sub(&self.titlebar, 27, 0, left_w, tb_h, 0, 0);

            // Right corner + authentic 9x9 Close button (12px from active titlebar x=290..302)
            let right_w = 12u32.min(width.saturating_sub(left_w));
            let mid_end = width.saturating_sub(right_w);

            // Tile pure accent-bar segment (src_x=48..72, 24px wide, button-free & wordmark-free)
            let mut dx = left_w;
            while dx < mid_end {
                let seg_w = (mid_end - dx).min(24);
                frame.blit_sub(&self.titlebar, 48, 0, seg_w, tb_h, dx as i32, 0);
                dx += seg_w;
            }

            if right_w > 0 {
                let src_rx = 302 - right_w;
                frame.blit_sub(&self.titlebar, src_rx, 0, right_w, tb_h, mid_end as i32, 0);
            }
        } else {
            frame.fill_rect(0, 0, w_i, tb_h as i32, pal.titlebar_bg);
            frame.draw_rect_outline(0, 0, w_i, tb_h as i32, pal.bevel_dark);
            if width > 2 && tb_h > 2 {
                frame.draw_bevel(
                    1,
                    1,
                    w_i - 2,
                    tb_h as i32 - 2,
                    pal.bevel_light,
                    pal.bevel_dark,
                );
            }
            if width > 20 && tb_h >= 8 {
                frame.fill_rect(6, 5, w_i - 20, 1, pal.accent);
                frame.fill_rect(6, 7, w_i - 20, 1, pal.accent);
            }
            if width >= 14 && tb_h >= 12 {
                let cx = (width - 12) as i32;
                let cy = 2i32;
                frame.fill_rect(cx, cy, 9, 9, pal.button_bg);
                frame.draw_bevel(cx, cy, 9, 9, pal.bevel_light, pal.bevel_dark);
                for i in 0..5i32 {
                    frame.set_pixel((cx + 2 + i) as u32, (cy + 2 + i) as u32, pal.button_text);
                    frame.set_pixel((cx + 6 - i) as u32, (cy + 2 + i) as u32, pal.button_text);
                }
            }
        }

        // Centered title badge stamped over the tiled titlebar rails
        let clean_title = title.trim().to_ascii_uppercase();
        if !clean_title.is_empty() && width >= 32 && tb_h >= 12 {
            let max_pill_w = width.saturating_sub(24);
            if has_distinct_text_glyphs(&self.text) {
                let max_chars = (max_pill_w.saturating_sub(8) / 5) as usize;
                let char_count = clean_title.chars().count().min(max_chars);
                if char_count > 0 {
                    let text_w = (char_count as i32) * 5;
                    let pill_w = text_w + 8;
                    let pill_x = 8 + ((width as i32 - 22) - pill_w) / 2;
                    let text_bg = opaque(self.text.get_pixel(29 * 5, 0));
                    frame.fill_rect(pill_x, 2, pill_w, 10, text_bg);
                    frame.draw_bevel(pill_x, 2, pill_w, 10, pal.bevel_dark, pal.bevel_light);
                    draw_skin_text(&mut frame, &self.text, &clean_title, pill_x + 4, 4, char_count);
                }
            } else {
                let text_w = measure_playlist_text(&clean_title).min((max_pill_w as i32 - 8).max(0));
                if text_w > 0 {
                    let pill_w = text_w + 8;
                    let pill_x = 8 + ((width as i32 - 22) - pill_w) / 2;
                    frame.fill_rect(pill_x, 2, pill_w, 10, pal.titlebar_bg);
                    frame.draw_bevel(pill_x, 2, pill_w, 10, pal.bevel_dark, pal.bevel_light);
                    draw_playlist_text(
                        &mut frame,
                        &clean_title,
                        pill_x + 4,
                        4,
                        pill_x + pill_w - 3,
                        pal.titlebar_text,
                    );
                }
            }
        }

        // 2. Crisp 1x Winamp 3D beveled outer border around body (y=14..height)
        if height > DIALOG_TITLE_HEIGHT {
            let body_y = DIALOG_TITLE_HEIGHT as i32;
            let body_h = h_i - body_y;
            frame.fill_rect(0, body_y, w_i, body_h, pal.chassis);
            // Outer 1px hairline border
            frame.fill_rect(0, body_y, 1, body_h, pal.bevel_dark);
            frame.fill_rect(w_i - 1, body_y, 1, body_h, pal.bevel_dark);
            frame.fill_rect(0, h_i - 1, w_i, 1, pal.bevel_dark);
            // Inner 1px raised 3D bevel (light top/left, dark bottom/right)
            if width > 2 && body_h > 2 {
                frame.draw_bevel(
                    1,
                    body_y,
                    w_i - 2,
                    body_h - 1,
                    pal.bevel_light,
                    pal.bevel_dark,
                );
            }
        }

        // Ensure strict alpha = 255 across the entire dialog canvas
        for px in frame.pixels.chunks_exact_mut(4) {
            px[3] = 255;
        }
        frame
    }
}
