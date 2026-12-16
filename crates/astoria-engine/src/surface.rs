//! L1-cache-friendly dirty-rectangle `[u32]` BGRA software compositor surface.
//!
//! Pixel format is little-endian `0xAA_RR_GG_BB` (`[B, G, R, A]` in memory),
//! matching Win32 32bpp top-down `DIBSection`, macOS `kCGBitmapByteOrder32Little |
//! kCGImageAlphaPremultipliedFirst`, and Linux X11 `ZPixmap` BGRA32 directly
//! with zero channel swizzling at present time.

#![forbid(unsafe_code)]

use astoria_wsz::bmp::RgbaImage;

/// Packs 8-bit `R, G, B, A` channels into a little-endian BGRA `u32` (`0xAA_RR_GG_BB`).
#[inline]
pub const fn bgra(r: u8, g: u8, b: u8, a: u8) -> u32 {
    ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

/// Packs opaque 8-bit `R, G, B` channels (`A = 255`) into a BGRA `u32`.
#[inline]
pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    bgra(r, g, b, 255)
}

/// Converts an `[r, g, b, a]` byte array into a packed BGRA `u32`.
#[inline]
pub const fn rgba_to_bgra(rgba: [u8; 4]) -> u32 {
    bgra(rgba[0], rgba[1], rgba[2], rgba[3])
}

/// Unpacks a packed BGRA `u32` back into `[r, g, b, a]`.
#[inline]
pub const fn bgra_to_rgba(px: u32) -> [u8; 4] {
    [
        ((px >> 16) & 0xFF) as u8,
        ((px >> 8) & 0xFF) as u8,
        (px & 0xFF) as u8,
        ((px >> 24) & 0xFF) as u8,
    ]
}

/// Alpha-blends straight-alpha `src` over opaque/straight `dst` using integer math.
#[inline]
pub const fn blend_bgra(dst: u32, src: u32) -> u32 {
    let sa = (src >> 24) & 0xFF;
    if sa == 255 {
        return src;
    }
    if sa == 0 {
        return dst;
    }
    let inv = 255 - sa;
    let sr = (src >> 16) & 0xFF;
    let sg = (src >> 8) & 0xFF;
    let sb = src & 0xFF;
    let dr = (dst >> 16) & 0xFF;
    let dg = (dst >> 8) & 0xFF;
    let db = dst & 0xFF;
    let r = (sr * sa + dr * inv + 127) / 255;
    let g = (sg * sa + dg * inv + 127) / 255;
    let b = (sb * sa + db * inv + 127) / 255;
    (0xFFu32 << 24) | (r << 16) | (g << 8) | b
}

/// Unsigned pixel-space dirty bounding rectangle for partial surface updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DirtyRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl DirtyRect {
    pub const EMPTY: Self = Self {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    };

    #[inline]
    pub const fn new(x: u32, y: u32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    #[inline]
    pub const fn right(self) -> u32 {
        self.x.saturating_add(self.w)
    }

    #[inline]
    pub const fn bottom(self) -> u32 {
        self.y.saturating_add(self.h)
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// Returns the smallest rectangle enclosing both `self` and `other`.
    #[inline]
    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = self.right().max(other.right());
        let y1 = self.bottom().max(other.bottom());
        Self {
            x: x0,
            y: y0,
            w: x1.saturating_sub(x0),
            h: y1.saturating_sub(y0),
        }
    }

    /// Returns the overlapping region of `self` and `other`, or `DirtyRect::EMPTY`.
    #[inline]
    pub fn intersect(self, other: Self) -> Self {
        if self.is_empty() || other.is_empty() {
            return Self::EMPTY;
        }
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        if x1 <= x0 || y1 <= y0 {
            Self::EMPTY
        } else {
            Self {
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
            }
        }
    }
}

/// Reusable 1x logical BGRA framebuffer with automatic dirty-rectangle tracking.
#[derive(Debug, Clone)]
pub struct BgraSurface {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
    dirty: Option<DirtyRect>,
}

impl BgraSurface {
    /// Allocates a zero-initialized `w x h` BGRA surface and marks it dirty.
    pub fn new(w: u32, h: u32) -> Self {
        let len = (w as usize).saturating_mul(h as usize);
        let dirty = if w > 0 && h > 0 {
            Some(DirtyRect::new(0, 0, w, h))
        } else {
            None
        };
        Self {
            width: w,
            height: h,
            pixels: vec![0u32; len],
            dirty,
        }
    }

    /// Resizes the surface (reusing backing allocation capacity when possible),
    /// clears all pixels to `0`, and marks the full new bounds dirty.
    pub fn resize_clear(&mut self, w: u32, h: u32) {
        self.width = w;
        self.height = h;
        let len = (w as usize).saturating_mul(h as usize);
        self.pixels.clear();
        self.pixels.resize(len, 0);
        self.dirty = if w > 0 && h > 0 {
            Some(DirtyRect::new(0, 0, w, h))
        } else {
            None
        };
    }

    /// Fills the entire surface with a solid BGRA color and marks all pixels dirty.
    pub fn clear(&mut self, color: u32) {
        self.pixels.fill(color);
        self.mark_all_dirty();
    }

    /// Returns the full bounding `DirtyRect` of this surface.
    #[inline]
    pub const fn bounds(&self) -> DirtyRect {
        DirtyRect::new(0, 0, self.width, self.height)
    }

    /// Expands the pending dirty rectangle to include `rect` (clamped to surface bounds).
    #[inline]
    pub fn mark_dirty(&mut self, rect: DirtyRect) {
        let clipped = rect.intersect(self.bounds());
        if clipped.is_empty() {
            return;
        }
        self.dirty = Some(match self.dirty {
            Some(existing) => existing.union(clipped),
            None => clipped,
        });
    }

    /// Marks the entire surface dirty.
    #[inline]
    pub fn mark_all_dirty(&mut self) {
        if self.width > 0 && self.height > 0 {
            self.dirty = Some(self.bounds());
        }
    }

    /// Peeks at the current pending dirty rectangle without clearing it.
    #[inline]
    pub const fn dirty(&self) -> Option<DirtyRect> {
        self.dirty
    }

    /// Returns and clears the accumulated dirty rectangle.
    #[inline]
    pub fn take_dirty(&mut self) -> Option<DirtyRect> {
        self.dirty.take()
    }

    /// Reads a single pixel, returning `0` if out of bounds.
    #[inline]
    pub fn get_pixel(&self, x: u32, y: u32) -> u32 {
        if x < self.width && y < self.height {
            self.pixels[(y as usize) * (self.width as usize) + (x as usize)]
        } else {
            0
        }
    }

    /// Writes a single pixel without modifying the dirty rect (call `mark_dirty`
    /// once over the enclosing span after tight pixel loops).
    #[inline]
    pub fn set_pixel(&mut self, x: u32, y: u32, color: u32) {
        if x < self.width && y < self.height {
            let idx = (y as usize) * (self.width as usize) + (x as usize);
            self.pixels[idx] = color;
        }
    }

    /// Writes a single pixel and marks that 1x1 cell dirty.
    #[inline]
    pub fn set_pixel_dirty(&mut self, x: u32, y: u32, color: u32) {
        if x < self.width && y < self.height {
            let idx = (y as usize) * (self.width as usize) + (x as usize);
            self.pixels[idx] = color;
            self.mark_dirty(DirtyRect::new(x, y, 1, 1));
        }
    }

    /// Fills a clipped rectangle directly with `bgra` and marks the clipped region dirty.
    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, bgra_color: u32) {
        if w <= 0 || h <= 0 || self.width == 0 || self.height == 0 {
            return;
        }
        let x0 = x.max(0).min(self.width as i32) as u32;
        let y0 = y.max(0).min(self.height as i32) as u32;
        let x1 = x.saturating_add(w).max(0).min(self.width as i32) as u32;
        let y1 = y.saturating_add(h).max(0).min(self.height as i32) as u32;
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let stride = self.width as usize;
        let rx0 = x0 as usize;
        let rx1 = x1 as usize;
        for py in y0..y1 {
            let row = (py as usize) * stride;
            self.pixels[row + rx0..row + rx1].fill(bgra_color);
        }
        self.mark_dirty(DirtyRect::new(x0, y0, x1 - x0, y1 - y0));
    }

    /// Alpha-blends a clipped rectangle of `bgra_color` over the existing pixels.
    pub fn blend_rect(&mut self, x: i32, y: i32, w: i32, h: i32, bgra_color: u32) {
        let a = (bgra_color >> 24) & 0xFF;
        if a == 0 {
            return;
        }
        if a == 255 {
            self.fill_rect(x, y, w, h, bgra_color);
            return;
        }
        if w <= 0 || h <= 0 || self.width == 0 || self.height == 0 {
            return;
        }
        let x0 = x.max(0).min(self.width as i32) as u32;
        let y0 = y.max(0).min(self.height as i32) as u32;
        let x1 = x.saturating_add(w).max(0).min(self.width as i32) as u32;
        let y1 = y.saturating_add(h).max(0).min(self.height as i32) as u32;
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let stride = self.width as usize;
        let rx0 = x0 as usize;
        let rx1 = x1 as usize;
        for py in y0..y1 {
            let row = (py as usize) * stride;
            for px in &mut self.pixels[row + rx0..row + rx1] {
                *px = blend_bgra(*px, bgra_color);
            }
        }
        self.mark_dirty(DirtyRect::new(x0, y0, x1 - x0, y1 - y0));
    }

    /// Draws a crisp 1px rectangular outline and marks the affected region dirty.
    pub fn draw_rect_outline(&mut self, x: i32, y: i32, w: i32, h: i32, bgra_color: u32) {
        if w <= 0 || h <= 0 {
            return;
        }
        self.fill_rect(x, y, w, 1, bgra_color);
        if h > 1 {
            self.fill_rect(x, y + h - 1, w, 1, bgra_color);
        }
        if h > 2 {
            self.fill_rect(x, y + 1, 1, h - 2, bgra_color);
            if w > 1 {
                self.fill_rect(x + w - 1, y + 1, 1, h - 2, bgra_color);
            }
        }
    }

    /// Draws a filled rectangle with a crisp 1px 3D bevel (`light` top/left, `dark` bottom/right).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_bevel_rect(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        fill: u32,
        light: u32,
        dark: u32,
    ) {
        if w <= 0 || h <= 0 {
            return;
        }
        self.fill_rect(x, y, w, h, fill);
        if w == 1 || h == 1 {
            self.fill_rect(x, y, w, h, light);
            return;
        }
        // Top and left edges in `light`, bottom and right edges in `dark`
        self.fill_rect(x, y, w - 1, 1, light);
        self.fill_rect(x, y, 1, h - 1, light);
        self.fill_rect(x, y + h - 1, w, 1, dark);
        self.fill_rect(x + w - 1, y, 1, h, dark);
    }

    /// Blits an `astoria_wsz::bmp::RgbaImage` into this surface at `(dst_x, dst_y)`,
    /// converting RGBA -> BGRA with alpha compositing and zero heap allocations.
    pub fn blit_rgba_image(&mut self, src: &RgbaImage, dst_x: i32, dst_y: i32) {
        if src.width == 0 || src.height == 0 || self.width == 0 || self.height == 0 {
            return;
        }
        let start_col = (-dst_x).max(0);
        let end_col = (src.width as i32).min(self.width as i32 - dst_x);
        if start_col >= end_col {
            return;
        }
        let start_row = (-dst_y).max(0);
        let end_row = (src.height as i32).min(self.height as i32 - dst_y);
        if start_row >= end_row {
            return;
        }

        let span = (end_col - start_col) as usize;
        let src_stride = (src.width as usize) * 4;
        let dst_stride = self.width as usize;

        for row in start_row..end_row {
            let sy = row as usize;
            let dy = (dst_y + row) as usize;
            let s_off = sy * src_stride + (start_col as usize) * 4;
            let d_off = dy * dst_stride + (dst_x + start_col) as usize;
            let s_slice = &src.pixels[s_off..s_off + span * 4];
            let d_slice = &mut self.pixels[d_off..d_off + span];
            for (dst_px, src_px) in d_slice.iter_mut().zip(s_slice.chunks_exact(4)) {
                let a = src_px[3];
                if a == 255 {
                    *dst_px = bgra(src_px[0], src_px[1], src_px[2], 255);
                } else if a > 0 {
                    let s_bgra = bgra(src_px[0], src_px[1], src_px[2], a);
                    *dst_px = blend_bgra(*dst_px, s_bgra);
                }
            }
        }

        self.mark_dirty(DirtyRect::new(
            (dst_x + start_col) as u32,
            (dst_y + start_row) as u32,
            span as u32,
            (end_row - start_row) as u32,
        ));
    }

    /// Directly overwrites pixels from an `RgbaImage` at `(dst_x, dst_y)` without alpha
    /// blending (preserving source alpha verbatim, e.g. for full `.wsz` window frames).
    pub fn blit_rgba_image_replace(&mut self, src: &RgbaImage, dst_x: i32, dst_y: i32) {
        if src.width == 0 || src.height == 0 || self.width == 0 || self.height == 0 {
            return;
        }
        let start_col = (-dst_x).max(0);
        let end_col = (src.width as i32).min(self.width as i32 - dst_x);
        if start_col >= end_col {
            return;
        }
        let start_row = (-dst_y).max(0);
        let end_row = (src.height as i32).min(self.height as i32 - dst_y);
        if start_row >= end_row {
            return;
        }

        let span = (end_col - start_col) as usize;
        let src_stride = (src.width as usize) * 4;
        let dst_stride = self.width as usize;

        for row in start_row..end_row {
            let sy = row as usize;
            let dy = (dst_y + row) as usize;
            let s_off = sy * src_stride + (start_col as usize) * 4;
            let d_off = dy * dst_stride + (dst_x + start_col) as usize;
            let s_slice = &src.pixels[s_off..s_off + span * 4];
            let d_slice = &mut self.pixels[d_off..d_off + span];
            for (dst_px, src_px) in d_slice.iter_mut().zip(s_slice.chunks_exact(4)) {
                *dst_px = bgra(src_px[0], src_px[1], src_px[2], src_px[3]);
            }
        }

        self.mark_dirty(DirtyRect::new(
            (dst_x + start_col) as u32,
            (dst_y + start_row) as u32,
            span as u32,
            (end_row - start_row) as u32,
        ));
    }

    /// Blits a sub-rectangle `src_rect` from an external packed `[u32]` BGRA buffer
    /// (`src_w x src_h`) into `self` at `(dst_x, dst_y)` using direct row `memcpy`.
    pub fn blit_subrect_bgra(
        &mut self,
        src_pixels: &[u32],
        src_w: u32,
        src_h: u32,
        src_rect: DirtyRect,
        dst_x: i32,
        dst_y: i32,
    ) {
        if src_w == 0 || src_h == 0 || self.width == 0 || self.height == 0 {
            return;
        }
        let src_total = (src_w as usize).saturating_mul(src_h as usize);
        if src_pixels.len() < src_total {
            return;
        }
        let clamped = src_rect.intersect(DirtyRect::new(0, 0, src_w, src_h));
        if clamped.is_empty() {
            return;
        }

        let start_col = (-dst_x).max(0);
        let end_col = (clamped.w as i32).min(self.width as i32 - dst_x);
        if start_col >= end_col {
            return;
        }
        let start_row = (-dst_y).max(0);
        let end_row = (clamped.h as i32).min(self.height as i32 - dst_y);
        if start_row >= end_row {
            return;
        }

        let span = (end_col - start_col) as usize;
        let src_stride = src_w as usize;
        let dst_stride = self.width as usize;

        for row in start_row..end_row {
            let sy = clamped.y as usize + row as usize;
            let dy = (dst_y + row) as usize;
            let s_off = sy * src_stride + clamped.x as usize + start_col as usize;
            let d_off = dy * dst_stride + (dst_x + start_col) as usize;
            self.pixels[d_off..d_off + span].copy_from_slice(&src_pixels[s_off..s_off + span]);
        }

        self.mark_dirty(DirtyRect::new(
            (dst_x + start_col) as u32,
            (dst_y + start_row) as u32,
            span as u32,
            (end_row - start_row) as u32,
        ));
    }
}
