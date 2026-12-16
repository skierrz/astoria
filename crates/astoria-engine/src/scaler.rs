//! Zero-allocation fixed-point dirty-rectangle scaler and `REGION.TXT` RLE band builder.
//!
//! Fast paths:
//! 1. `1:1`: direct row `copy_from_slice` memcpy strictly over `src_dirty`.
//! 2. `Crisp`: 16.16 fixed-point DDA nearest-neighbor strictly over `dst_dirty`.
//! 3. `Smooth`: 16.16 fixed-point 4-tap bilinear filter using two-lane SWAR
//!    (`rb` + `ag` via `0x00FF_00FF`) strictly over `dst_dirty`.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

use crate::dock::ScreenRect;
use crate::surface::{BgraSurface, DirtyRect};

/// Resampling filter mode for scaling 1x logical surfaces onto the physical window buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ScaleQuality {
    /// 4-tap fixed-point bilinear interpolation (clean at fractional scales like 150% / 176%).
    #[default]
    Smooth,
    /// Pure pixel-art nearest-neighbor scaling (razor sharp at 100% / 200% / 300%).
    Crisp,
}

#[inline]
fn div_ceil_u64(num: u64, den: u64) -> u64 {
    (num + den - 1) / den
}

#[inline]
fn bilinear_pad(src_len: u32, dst_len: u32) -> u32 {
    if dst_len <= src_len.saturating_mul(3) {
        1
    } else {
        (dst_len.saturating_sub(src_len + 1)) / (2 * src_len) + 1
    }
}

/// Scales only the modified `src_dirty` rectangle of `src` into `dst_pixels` (`dst_w x dst_h`)
/// and returns the exact destination `DirtyRect` that was written.
///
/// Zero heap allocations; pixels outside the returned `DirtyRect` are never touched.
pub fn scale_dirty_rect(
    src: &BgraSurface,
    src_dirty: DirtyRect,
    dst_pixels: &mut [u32],
    dst_w: u32,
    dst_h: u32,
    quality: ScaleQuality,
) -> DirtyRect {
    if src.width == 0 || src.height == 0 || dst_w == 0 || dst_h == 0 {
        return DirtyRect::EMPTY;
    }
    let src_total = (src.width as usize).saturating_mul(src.height as usize);
    let dst_total = (dst_w as usize).saturating_mul(dst_h as usize);
    if src.pixels.len() < src_total || dst_pixels.len() < dst_total {
        return DirtyRect::EMPTY;
    }

    let clamped = src_dirty.intersect(src.bounds());
    if clamped.is_empty() {
        return DirtyRect::EMPTY;
    }

    // Fast path 1: 1:1 direct row memcpy (zero arithmetic)
    if src.width == dst_w && src.height == dst_h {
        let stride = dst_w as usize;
        let x0 = clamped.x as usize;
        let rw = clamped.w as usize;
        let y0 = clamped.y as usize;
        let y1 = clamped.bottom() as usize;
        for y in y0..y1 {
            let off = y * stride + x0;
            dst_pixels[off..off + rw].copy_from_slice(&src.pixels[off..off + rw]);
        }
        return clamped;
    }

    // Map source dirty bounds to destination dirty bounds.
    let raw_dx0 = ((clamped.x as u64 * dst_w as u64) / src.width as u64) as u32;
    let raw_dx1 = div_ceil_u64(clamped.right() as u64 * dst_w as u64, src.width as u64) as u32;
    let raw_dy0 = ((clamped.y as u64 * dst_h as u64) / src.height as u64) as u32;
    let raw_dy1 = div_ceil_u64(clamped.bottom() as u64 * dst_h as u64, src.height as u64) as u32;

    let (dx0, dx1, dy0, dy1) = match quality {
        ScaleQuality::Crisp => (
            raw_dx0.min(dst_w),
            raw_dx1.min(dst_w),
            raw_dy0.min(dst_h),
            raw_dy1.min(dst_h),
        ),
        ScaleQuality::Smooth => {
            let pad_x = bilinear_pad(src.width, dst_w);
            let pad_y = bilinear_pad(src.height, dst_h);
            (
                raw_dx0.saturating_sub(pad_x),
                raw_dx1.saturating_add(pad_x).min(dst_w),
                raw_dy0.saturating_sub(pad_y),
                raw_dy1.saturating_add(pad_y).min(dst_h),
            )
        }
    };

    if dx1 <= dx0 || dy1 <= dy0 {
        return DirtyRect::EMPTY;
    }

    let dst_dirty = DirtyRect::new(dx0, dy0, dx1 - dx0, dy1 - dy0);
    let src_w = src.width as usize;
    let src_h = src.height as usize;
    let dst_stride = dst_w as usize;

    match quality {
        ScaleQuality::Crisp => {
            // Fast path 2: pure integer 16.16 fixed-point DDA nearest neighbor
            let step_x: u64 = ((src.width as u64) << 16) / (dst_w as u64);
            let step_y: u64 = ((src.height as u64) << 16) / (dst_h as u64);
            let max_sx = src_w - 1;
            let max_sy = src_h - 1;

            let mut fy: u64 = ((dy0 as u64 * 2 + 1) * ((src.height as u64) << 16))
                / (2 * dst_h as u64);
            let fx_start: u64 =
                ((dx0 as u64 * 2 + 1) * ((src.width as u64) << 16)) / (2 * dst_w as u64);

            for dy in dy0 as usize..dy1 as usize {
                let sy = ((fy >> 16) as usize).min(max_sy);
                let src_row = &src.pixels[sy * src_w..(sy + 1) * src_w];
                let dst_row = &mut dst_pixels[dy * dst_stride + dx0 as usize..dy * dst_stride + dx1 as usize];

                let mut fx = fx_start;
                for dst_px in dst_row.iter_mut() {
                    let sx = ((fx >> 16) as usize).min(max_sx);
                    *dst_px = src_row[sx];
                    fx += step_x;
                }
                fy += step_y;
            }
        }
        ScaleQuality::Smooth => {
            // Fast path 3: pure integer 16.16 fixed-point 4-tap bilinear with SWAR rb/ag lanes
            let step_x: i64 = (((src.width as i64) << 16) + (dst_w as i64) / 2) / (dst_w as i64);
            let step_y: i64 = (((src.height as i64) << 16) + (dst_h as i64) / 2) / (dst_h as i64);
            let max_fx: i64 = ((src_w - 1) as i64) << 16;
            let max_fy: i64 = ((src_h - 1) as i64) << 16;
            let max_sx = src_w - 1;
            let max_sy = src_h - 1;

            let mut fy: i64 = (((dy0 as i64 * 2 + 1) * ((src.height as i64) << 16))
                / (2 * dst_h as i64))
                - 32768;
            let fx_start: i64 = (((dx0 as i64 * 2 + 1) * ((src.width as i64) << 16))
                / (2 * dst_w as i64))
                - 32768;

            for dy in dy0 as usize..dy1 as usize {
                let fy_c = fy.clamp(0, max_fy);
                let sy0 = (fy_c >> 16) as usize;
                let sy1 = (sy0 + 1).min(max_sy);
                let wy = (((fy_c & 0xFFFF) + 128) >> 8) as u32;
                let inv_wy = 256 - wy;

                let row0 = &src.pixels[sy0 * src_w..(sy0 + 1) * src_w];
                let row1 = &src.pixels[sy1 * src_w..(sy1 + 1) * src_w];
                let dst_row = &mut dst_pixels
                    [dy * dst_stride + dx0 as usize..dy * dst_stride + dx1 as usize];

                let mut fx = fx_start;
                for dst_px in dst_row.iter_mut() {
                    let fx_c = fx.clamp(0, max_fx);
                    let sx0 = (fx_c >> 16) as usize;
                    let sx1 = (sx0 + 1).min(max_sx);
                    let wx = (((fx_c & 0xFFFF) + 128) >> 8) as u32;
                    let inv_wx = 256 - wx;

                    let c00 = row0[sx0];
                    let c01 = row0[sx1];
                    let c10 = row1[sx0];
                    let c11 = row1[sx1];

                    // Horizontal blend (two 16-bit lanes in parallel: R+B and A+G)
                    let rb0 = (((c00 & 0x00FF_00FF) * inv_wx
                        + (c01 & 0x00FF_00FF) * wx
                        + 0x0080_0080)
                        >> 8)
                        & 0x00FF_00FF;
                    let ag0 = ((((c00 >> 8) & 0x00FF_00FF) * inv_wx
                        + ((c01 >> 8) & 0x00FF_00FF) * wx
                        + 0x0080_0080)
                        >> 8)
                        & 0x00FF_00FF;

                    let rb1 = (((c10 & 0x00FF_00FF) * inv_wx
                        + (c11 & 0x00FF_00FF) * wx
                        + 0x0080_0080)
                        >> 8)
                        & 0x00FF_00FF;
                    let ag1 = ((((c10 >> 8) & 0x00FF_00FF) * inv_wx
                        + ((c11 >> 8) & 0x00FF_00FF) * wx
                        + 0x0080_0080)
                        >> 8)
                        & 0x00FF_00FF;

                    // Vertical blend
                    let rb = ((rb0 * inv_wy + rb1 * wy + 0x0080_0080) >> 8) & 0x00FF_00FF;
                    let ag = ((ag0 * inv_wy + ag1 * wy + 0x0080_0080) >> 8) & 0x00FF_00FF;

                    *dst_px = rb | (ag << 8);
                    fx += step_x;
                }
                fy += step_y;
            }
        }
    }

    dst_dirty
}

/// Converts a `.wsz` `REGION.TXT` byte mask (`0` = transparent, nonzero = opaque) into
/// run-length encoded, band-merged opaque `ScreenRect`s scaled cleanly to `(dst_w, dst_h)`.
///
/// The returned rectangles are non-overlapping and ordered top-to-bottom, left-to-right,
/// ready for Win32 `ExtCreateRegion` / `SetWindowRgn` or X11 shape masks.
pub fn region_mask_to_rects(
    mask: &[u8],
    mask_w: u32,
    mask_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Vec<ScreenRect> {
    if mask_w == 0 || mask_h == 0 || dst_w == 0 || dst_h == 0 {
        return Vec::new();
    }
    let expected_len = (mask_w as usize).saturating_mul(mask_h as usize);
    if mask.len() < expected_len {
        return Vec::new();
    }

    let mut out: Vec<ScreenRect> = Vec::new();
    let mut prev_runs: Vec<(i32, i32)> = Vec::new();
    let mut cur_runs: Vec<(i32, i32)> = Vec::new();
    let mut prev_band_start: usize = 0;

    let mw = mask_w as usize;
    let max_sx = mw - 1;
    let max_sy = (mask_h as usize) - 1;

    for dy in 0..dst_h {
        let sy = (((dy as u64) * (mask_h as u64)) / (dst_h as u64)) as usize;
        let row = &mask[sy.min(max_sy) * mw..(sy.min(max_sy) + 1) * mw];

        cur_runs.clear();
        let mut run_start: Option<i32> = None;

        for dx in 0..dst_w {
            let sx = ((((dx as u64) * (mask_w as u64)) / (dst_w as u64)) as usize).min(max_sx);
            let opaque = row[sx] != 0;
            match (run_start, opaque) {
                (None, true) => run_start = Some(dx as i32),
                (Some(start), false) => {
                    cur_runs.push((start, dx as i32));
                    run_start = None;
                }
                _ => {}
            }
        }
        if let Some(start) = run_start {
            cur_runs.push((start, dst_w as i32));
        }

        if cur_runs.is_empty() {
            prev_runs.clear();
            continue;
        }

        if cur_runs == prev_runs {
            for rect in &mut out[prev_band_start..] {
                rect.h += 1;
            }
        } else {
            prev_band_start = out.len();
            for &(x0, x1) in &cur_runs {
                out.push(ScreenRect::new(x0, dy as i32, x1 - x0, 1));
            }
            std::mem::swap(&mut prev_runs, &mut cur_runs);
        }
    }

    out
}
