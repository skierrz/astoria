//! Tolerant BMP image decoder and RGBA pixel buffer for Winamp Classic `.wsz` skins.
//!
//! Classic `.wsz` archives from the late 1990s and 2000s frequently contain 8-bit `BI_RLE8`
//! bitmaps with inaccurate `biSizeImage` headers or omitted RLE EOF markers. This decoder
//! handles uncompressed `BI_RGB` (1/4/8/16/24/32 bpp), `BI_RLE8`, `BI_RLE4`, `BI_BITFIELDS`,
//! and OS/2 `BITMAPCOREHEADER` files without panicking on mildly malformed trailing bytes.

use std::fmt;

#[derive(Debug, Clone)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone)]
pub enum BmpError {
    TooShort,
    InvalidMagic,
    UnsupportedFormat(String),
    InvalidDimensions(i32, i32),
}

impl fmt::Display for BmpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BmpError::TooShort => write!(f, "BMP data is truncated"),
            BmpError::InvalidMagic => write!(f, "data does not start with BMP 'BM' signature"),
            BmpError::UnsupportedFormat(msg) => write!(f, "unsupported BMP format: {msg}"),
            BmpError::InvalidDimensions(w, h) => write!(f, "invalid BMP dimensions: {w}x{h}"),
        }
    }
}

impl std::error::Error for BmpError {}

impl RgbaImage {
    pub fn new(width: u32, height: u32, fill: [u8; 4]) -> Self {
        let count = (width as usize).saturating_mul(height as usize);
        let mut pixels = Vec::with_capacity(count * 4);
        for _ in 0..count {
            pixels.extend_from_slice(&fill);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    /// Trims any spare heap capacity in the underlying pixel buffer.
    pub fn shrink_to_fit(&mut self) {
        self.pixels.shrink_to_fit();
    }

    /// Returns the heap allocation capacity in bytes backing this RGBA pixel buffer.
    #[inline]
    pub fn heap_bytes(&self) -> usize {
        self.pixels.capacity()
    }

    #[inline]
    pub fn set_pixel(&mut self, x: u32, y: u32, rgba: [u8; 4]) {
        if x < self.width && y < self.height {
            let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
            self.pixels[idx..idx + 4].copy_from_slice(&rgba);
        }
    }

    #[inline]
    pub fn get_pixel(&self, x: u32, y: u32) -> [u8; 4] {
        if x < self.width && y < self.height {
            let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
            [
                self.pixels[idx],
                self.pixels[idx + 1],
                self.pixels[idx + 2],
                self.pixels[idx + 3],
            ]
        } else {
            [0, 0, 0, 0]
        }
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, rgba: [u8; 4]) {
        let x0 = x.max(0) as u32;
        let y0 = y.max(0) as u32;
        let x1 = (x + w).min(self.width as i32).max(0) as u32;
        let y1 = (y + h).min(self.height as i32).max(0) as u32;
        for py in y0..y1 {
            let row = (py as usize) * (self.width as usize) * 4;
            for px in x0..x1 {
                let idx = row + (px as usize) * 4;
                self.pixels[idx..idx + 4].copy_from_slice(&rgba);
            }
        }
    }

    pub fn draw_rect_outline(&mut self, x: i32, y: i32, w: i32, h: i32, rgba: [u8; 4]) {
        if w <= 0 || h <= 0 {
            return;
        }
        self.fill_rect(x, y, w, 1, rgba);
        self.fill_rect(x, y + h - 1, w, 1, rgba);
        self.fill_rect(x, y, 1, h, rgba);
        self.fill_rect(x + w - 1, y, 1, h, rgba);
    }

    pub fn draw_bevel(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        top_left: [u8; 4],
        bottom_right: [u8; 4],
    ) {
        if w <= 1 || h <= 1 {
            return;
        }
        self.fill_rect(x, y, w, 1, top_left);
        self.fill_rect(x, y, 1, h, top_left);
        self.fill_rect(x, y + h - 1, w, 1, bottom_right);
        self.fill_rect(x + w - 1, y, 1, h, bottom_right);
    }

    /// Blits a rectangle `(sx, sy, sw, sh)` from `src` into `self` at `(dx, dy)`.
    /// Clamps safely to both source and destination bounds.
    pub fn blit_sub(
        &mut self,
        src: &RgbaImage,
        sx: u32,
        sy: u32,
        sw: u32,
        sh: u32,
        dx: i32,
        dy: i32,
    ) {
        if sx >= src.width || sy >= src.height {
            return;
        }
        let copy_w = sw.min(src.width - sx) as i32;
        let copy_h = sh.min(src.height - sy) as i32;
        let start_col = (-dx).max(0);
        let end_col = copy_w.min(self.width as i32 - dx);
        if start_col >= end_col {
            return;
        }
        let start_row = (-dy).max(0);
        let end_row = copy_h.min(self.height as i32 - dy);
        if start_row >= end_row {
            return;
        }
        let span_px = (end_col - start_col) as usize;
        let dst_stride = self.width as usize * 4;
        let src_stride = src.width as usize * 4;
        for row in start_row..end_row {
            let sy_idx = (sy as i32 + row) as usize;
            let ty_idx = (dy + row) as usize;
            let s_off = sy_idx * src_stride + (sx as i32 + start_col) as usize * 4;
            let d_off = ty_idx * dst_stride + (dx + start_col) as usize * 4;
            let s_row = &src.pixels[s_off..s_off + span_px * 4];
            let d_row = &mut self.pixels[d_off..d_off + span_px * 4];
            for (dst_px, src_px) in d_row.chunks_exact_mut(4).zip(s_row.chunks_exact(4)) {
                let a = src_px[3];
                if a == 255 {
                    dst_px.copy_from_slice(src_px);
                } else if a > 0 {
                    let au = a as u32;
                    let inv = 255 - au;
                    dst_px[0] = ((src_px[0] as u32 * au + dst_px[0] as u32 * inv) / 255) as u8;
                    dst_px[1] = ((src_px[1] as u32 * au + dst_px[1] as u32 * inv) / 255) as u8;
                    dst_px[2] = ((src_px[2] as u32 * au + dst_px[2] as u32 * inv) / 255) as u8;
                    dst_px[3] = 255;
                }
            }
        }
    }

    /// Crisp nearest-neighbor integer upscale (1x, 2x, 3x).
    pub fn scale_nearest(&self, factor: u32) -> RgbaImage {
        let f = factor.max(1);
        if f == 1 {
            return self.clone();
        }
        let nw = self.width * f;
        let nh = self.height * f;
        let f_usize = f as usize;
        let src_w = self.width as usize;
        let dst_row_bytes = (nw as usize) * 4;
        let mut pixels = vec![0u8; dst_row_bytes * (nh as usize)];

        for y in 0..self.height as usize {
            let src_row_off = y * src_w * 4;
            let dst_first_row_off = (y * f_usize) * dst_row_bytes;
            let first_row = &mut pixels[dst_first_row_off..dst_first_row_off + dst_row_bytes];
            for x in 0..src_w {
                let s = src_row_off + x * 4;
                let px = [
                    self.pixels[s],
                    self.pixels[s + 1],
                    self.pixels[s + 2],
                    self.pixels[s + 3],
                ];
                let d_base = x * f_usize * 4;
                for dx in 0..f_usize {
                    let d = d_base + dx * 4;
                    first_row[d..d + 4].copy_from_slice(&px);
                }
            }
            for dy in 1..f_usize {
                let dst_dup_off = dst_first_row_off + dy * dst_row_bytes;
                pixels.copy_within(
                    dst_first_row_off..dst_first_row_off + dst_row_bytes,
                    dst_dup_off,
                );
            }
        }
        RgbaImage {
            width: nw,
            height: nh,
            pixels,
        }
    }
}

fn read_u16_le(data: &[u8], off: usize) -> Option<u16> {
    let b: [u8; 2] = data.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(b))
}

fn read_u32_le(data: &[u8], off: usize) -> Option<u32> {
    let b: [u8; 4] = data.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(b))
}

fn read_i32_le(data: &[u8], off: usize) -> Option<i32> {
    let b: [u8; 4] = data.get(off..off + 4)?.try_into().ok()?;
    Some(i32::from_le_bytes(b))
}

fn extract_masked(val: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max_val = mask >> shift;
    if max_val == 0 {
        return 0;
    }
    let comp = (val & mask) >> shift;
    ((comp as u64 * 255) / (max_val as u64)) as u8
}

pub fn decode_bmp(data: &[u8]) -> Result<RgbaImage, BmpError> {
    if data.len() < 26 {
        return Err(BmpError::TooShort);
    }
    if &data[0..2] != b"BM" {
        return Err(BmpError::InvalidMagic);
    }

    let pixel_offset = read_u32_le(data, 10).ok_or(BmpError::TooShort)? as usize;
    let dib_size = read_u32_le(data, 14).ok_or(BmpError::TooShort)? as usize;

    let (raw_w, raw_h, bpp, compression, colors_used, palette_stride) = if dib_size == 12 {
        // OS/2 BITMAPCOREHEADER
        let w = read_u16_le(data, 18).ok_or(BmpError::TooShort)? as i32;
        let h = read_u16_le(data, 20).ok_or(BmpError::TooShort)? as i32;
        let bpp = read_u16_le(data, 24).ok_or(BmpError::TooShort)?;
        (w, h, bpp, 0u32, 0u32, 3usize)
    } else if dib_size >= 40 {
        if data.len() < 14 + 40 {
            return Err(BmpError::TooShort);
        }
        let w = read_i32_le(data, 18).ok_or(BmpError::TooShort)?;
        let h = read_i32_le(data, 22).ok_or(BmpError::TooShort)?;
        let bpp = read_u16_le(data, 28).ok_or(BmpError::TooShort)?;
        let comp = read_u32_le(data, 30).ok_or(BmpError::TooShort)?;
        let clr_used = read_u32_le(data, 46).ok_or(BmpError::TooShort)?;
        (w, h, bpp, comp, clr_used, 4usize)
    } else {
        return Err(BmpError::UnsupportedFormat(format!("DIB header size {dib_size}")));
    };

    if raw_w <= 0 || raw_h == 0 || raw_w > 8192 || raw_h.abs() > 8192 {
        return Err(BmpError::InvalidDimensions(raw_w, raw_h));
    }

    let width = raw_w as u32;
    let height = raw_h.unsigned_abs();
    let top_down = raw_h < 0;

    // Parse palette for indexed formats (<= 8 bpp)
    let mut palette = [[0u8, 0, 0, 255]; 256];
    if bpp <= 8 {
        let pal_start = 14 + dib_size;
        let max_entries = if colors_used > 0 {
            (colors_used as usize).min(256)
        } else {
            (1usize << bpp).min(256)
        };
        let avail_bytes = pixel_offset.saturating_sub(pal_start);
        let avail_entries = (avail_bytes / palette_stride).min(max_entries);
        for (i, slot) in palette.iter_mut().enumerate().take(avail_entries) {
            let p = pal_start + i * palette_stride;
            if p + 3 <= data.len() {
                *slot = [data[p + 2], data[p + 1], data[p], 255];
            }
        }
    }

    let mut out = RgbaImage::new(width, height, [0, 0, 0, 255]);
    if pixel_offset >= data.len() {
        return Ok(out);
    }
    let src = &data[pixel_offset..];

    match (bpp, compression) {
        // 8-bit BI_RLE8 (common in official Winamp 2.x skins such as base-2.91.wsz)
        (8, 1) => {
            let mut x = 0usize;
            let mut y = 0usize;
            let mut i = 0usize;
            let w = width as usize;
            let h = height as usize;
            while i + 1 < src.len() && y < h {
                let count = src[i] as usize;
                let val = src[i + 1];
                i += 2;
                if count > 0 {
                    let color = palette[val as usize];
                    let dst_y = if top_down { y } else { h - 1 - y } as u32;
                    for _ in 0..count {
                        if x < w {
                            out.set_pixel(x as u32, dst_y, color);
                        }
                        x += 1;
                    }
                } else {
                    match val {
                        0 => {
                            x = 0;
                            y += 1;
                        }
                        1 => break,
                        2 => {
                            if i + 1 < src.len() {
                                x = x.saturating_add(src[i] as usize);
                                y = y.saturating_add(src[i + 1] as usize);
                                i += 2;
                            } else {
                                break;
                            }
                        }
                        abs_len => {
                            let n = abs_len as usize;
                            let dst_y = if top_down { y } else { h - 1 - y } as u32;
                            for _ in 0..n {
                                if i >= src.len() {
                                    break;
                                }
                                let color = palette[src[i] as usize];
                                if x < w && y < h {
                                    out.set_pixel(x as u32, dst_y, color);
                                }
                                x += 1;
                                i += 1;
                            }
                            if n & 1 == 1 && i < src.len() {
                                i += 1;
                            }
                        }
                    }
                }
            }
            Ok(out)
        }
        // 4-bit BI_RLE4
        (4, 2) => {
            let mut x = 0usize;
            let mut y = 0usize;
            let mut i = 0usize;
            let w = width as usize;
            let h = height as usize;
            while i + 1 < src.len() && y < h {
                let count = src[i] as usize;
                let val = src[i + 1];
                i += 2;
                if count > 0 {
                    let hi = palette[(val >> 4) as usize];
                    let lo = palette[(val & 0x0F) as usize];
                    let dst_y = if top_down { y } else { h - 1 - y } as u32;
                    for k in 0..count {
                        if x < w {
                            out.set_pixel(x as u32, dst_y, if k & 1 == 0 { hi } else { lo });
                        }
                        x += 1;
                    }
                } else {
                    match val {
                        0 => {
                            x = 0;
                            y += 1;
                        }
                        1 => break,
                        2 => {
                            if i + 1 < src.len() {
                                x = x.saturating_add(src[i] as usize);
                                y = y.saturating_add(src[i + 1] as usize);
                                i += 2;
                            } else {
                                break;
                            }
                        }
                        abs_len => {
                            let n = abs_len as usize;
                            let bytes_needed = (n + 1) / 2;
                            let dst_y = if top_down { y } else { h - 1 - y } as u32;
                            for k in 0..n {
                                let byte_idx = i + k / 2;
                                if byte_idx >= src.len() {
                                    break;
                                }
                                let b = src[byte_idx];
                                let nib = if k & 1 == 0 { b >> 4 } else { b & 0x0F };
                                if x < w && y < h {
                                    out.set_pixel(x as u32, dst_y, palette[nib as usize]);
                                }
                                x += 1;
                            }
                            i += bytes_needed;
                            if bytes_needed & 1 == 1 && i < src.len() {
                                i += 1;
                            }
                        }
                    }
                }
            }
            Ok(out)
        }
        // Uncompressed BI_RGB (0) or BI_BITFIELDS (3)
        (1 | 4 | 8 | 16 | 24 | 32, 0 | 3) => {
            let row_bits = (width as usize) * (bpp as usize);
            let row_stride = ((row_bits + 31) / 32) * 4;

            let (r_mask, g_mask, b_mask) = if compression == 3 {
                let m_off = if dib_size >= 52 { 14 + 40 } else { 14 + dib_size };
                (
                    read_u32_le(data, m_off).unwrap_or(0x00FF_0000),
                    read_u32_le(data, m_off + 4).unwrap_or(0x0000_FF00),
                    read_u32_le(data, m_off + 8).unwrap_or(0x0000_00FF),
                )
            } else if bpp == 16 {
                (0x7C00, 0x03E0, 0x001F)
            } else {
                (0x00FF_0000, 0x0000_FF00, 0x0000_00FF)
            };

            for y in 0..height as usize {
                let row_start = y * row_stride;
                if row_start >= src.len() {
                    break;
                }
                let dst_y = if top_down { y } else { height as usize - 1 - y } as u32;
                for x in 0..width as usize {
                    let rgba = match bpp {
                        1 => {
                            let idx = row_start + x / 8;
                            if idx < src.len() {
                                let bit = (src[idx] >> (7 - (x & 7))) & 1;
                                palette[bit as usize]
                            } else {
                                [0, 0, 0, 255]
                            }
                        }
                        4 => {
                            let idx = row_start + x / 2;
                            if idx < src.len() {
                                let nib = if x & 1 == 0 {
                                    src[idx] >> 4
                                } else {
                                    src[idx] & 0x0F
                                };
                                palette[nib as usize]
                            } else {
                                [0, 0, 0, 255]
                            }
                        }
                        8 => {
                            let idx = row_start + x;
                            if idx < src.len() {
                                palette[src[idx] as usize]
                            } else {
                                [0, 0, 0, 255]
                            }
                        }
                        16 => {
                            let idx = row_start + x * 2;
                            if idx + 1 < src.len() {
                                let v = u16::from_le_bytes([src[idx], src[idx + 1]]) as u32;
                                [
                                    extract_masked(v, r_mask),
                                    extract_masked(v, g_mask),
                                    extract_masked(v, b_mask),
                                    255,
                                ]
                            } else {
                                [0, 0, 0, 255]
                            }
                        }
                        24 => {
                            let idx = row_start + x * 3;
                            if idx + 2 < src.len() {
                                [src[idx + 2], src[idx + 1], src[idx], 255]
                            } else {
                                [0, 0, 0, 255]
                            }
                        }
                        32 => {
                            let idx = row_start + x * 4;
                            if idx + 3 < src.len() {
                                if compression == 3 {
                                    let v = u32::from_le_bytes([
                                        src[idx],
                                        src[idx + 1],
                                        src[idx + 2],
                                        src[idx + 3],
                                    ]);
                                    [
                                        extract_masked(v, r_mask),
                                        extract_masked(v, g_mask),
                                        extract_masked(v, b_mask),
                                        255,
                                    ]
                                } else {
                                    [src[idx + 2], src[idx + 1], src[idx], 255]
                                }
                            } else {
                                [0, 0, 0, 255]
                            }
                        }
                        _ => [0, 0, 0, 255],
                    };
                    out.set_pixel(x as u32, dst_y, rgba);
                }
            }
            Ok(out)
        }
        _ => Err(BmpError::UnsupportedFormat(format!(
            "bpp={bpp}, compression={compression}"
        ))),
    }
}
