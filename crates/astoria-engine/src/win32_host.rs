//! Native Win32 multi-window host backend (`Main`, `Eq`, `Playlist`, and layered Ghost overlay).
//!
//! Uses direct Win32 `extern "system"` FFI (`user32`, `gdi32`, `shell32`, `kernel32`) with zero
//! external windowing crates:
//! - Persistent top-down 32bpp `DIBSection` per window with zero-allocation dirty-rect `BitBlt`.
//! - Authentic `REGION.TXT` non-rectangular cutouts via `ExtCreateRegion` + `SetWindowRgn`.
//! - Atomic multi-window repositioning via `BeginDeferWindowPos` / `DeferWindowPos` / `EndDeferWindowPos`.
//! - Multi-rect 240Hz/360Hz translucent ghost outline via `UpdateLayeredWindow` (`AC_SRC_ALPHA`),
//!   releasing its `DIBSection` immediately on `hide_ghost_outline()` for 0 MB idle RAM.
//! - Zero-busy-wait event loop via `MsgWaitForMultipleObjectsEx`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::bitmap_ui::{glyph_5x7, measure_text_5x7, GLYPH_5X7_ADVANCE, GLYPH_5X7_H, GLYPH_5X7_W};
use crate::dock::ScreenRect;
use crate::platform::GhostOutlineSpec;

/// Custom Win32 message (`WM_APP + 1`) used to wake `MsgWaitForMultipleObjectsEx` immediately.
pub const WM_APP_WAKE: u32 = 0x8001;

/// Thread-safe (`Send + Sync + Clone`) wakeup handle for unblocking the native OS event loop
/// from background audio, Spotify, YouTube, or download worker threads with 0% idle polling.
///
/// Holds the raw `Main` window handle plus an `Arc<AtomicBool>` liveness flag that
/// `Win32Host::drop` clears to `false` BEFORE calling `DestroyWindow`, preventing posts to
/// destroyed or recycled handles.
#[derive(Clone, Debug)]
pub struct HostWakeHandle {
    hwnd: isize,
    alive: Arc<AtomicBool>,
}

impl HostWakeHandle {
    /// Creates an inert wakeup handle (used by headless mocks and non-Windows stubs).
    pub fn noop() -> Self {
        Self {
            hwnd: 0,
            alive: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn from_raw(hwnd: isize, alive: Arc<AtomicBool>) -> Self {
        Self { hwnd, alive }
    }

    /// Returns `true` while the target native host window is still live.
    #[inline]
    pub fn is_alive(&self) -> bool {
        self.hwnd != 0 && self.alive.load(Ordering::Acquire)
    }

    /// Returns the underlying native window handle as `u64` (`0` when inert).
    #[inline]
    pub fn target_hwnd(&self) -> u64 {
        self.hwnd as usize as u64
    }

    /// Posts `WM_APP_WAKE` to the native host window if it is still live, immediately
    /// unblocking `MsgWaitForMultipleObjectsEx`.
    pub fn wake(&self) {
        if self.hwnd == 0 || !self.alive.load(Ordering::Acquire) {
            return;
        }
        #[cfg(target_os = "windows")]
        imp::post_wake_message(self.hwnd);
    }
}

/// Decodes a NUL-terminated UTF-16 slice (bounded by `units.len()`) into a Rust `String`.
pub fn decode_utf16_nul_terminated(units: &[u16]) -> String {
    let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

/// Hard upper bound on ghost overlay bounding-box width/height in physical pixels.
pub const MAX_GHOST_DIM: i32 = 8192;

/// Packs straight-alpha `[r, g, b, a]` into premultiplied little-endian BGRA `0xAA_RR_GG_BB`
/// as required by Win32 `UpdateLayeredWindow` with `AC_SRC_ALPHA`.
#[inline]
pub const fn premul_bgra(r: u8, g: u8, b: u8, a: u8) -> u32 {
    let a32 = a as u32;
    let pr = ((r as u32) * a32 + 127) / 255;
    let pg = ((g as u32) * a32 + 127) / 255;
    let pb = ((b as u32) * a32 + 127) / 255;
    (a32 << 24) | (pr << 16) | (pg << 8) | pb
}

/// Packs non-empty `ScreenRect`s into a 4-byte-aligned Win32 `RGNDATA` word buffer
/// (`RGNDATAHEADER` = 8 `u32` words = 32 bytes, followed by 4 `u32` words = 16 bytes per `RECT`).
pub fn pack_region_data_words(rects: &[ScreenRect]) -> Vec<u32> {
    let mut count: u32 = 0;
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;

    for &r in rects {
        if r.is_empty() {
            continue;
        }
        count = count.saturating_add(1);
        min_x = min_x.min(r.x);
        min_y = min_y.min(r.y);
        max_x = max_x.max(r.right());
        max_y = max_y.max(r.bottom());
    }

    if count == 0 {
        min_x = 0;
        min_y = 0;
        max_x = 0;
        max_y = 0;
    }

    let mut words = Vec::with_capacity(8 + (count as usize) * 4);
    // RGNDATAHEADER: dwSize (32), iType (RDH_RECTANGLES = 1), nCount, nRgnSize, rcBound
    words.push(32u32);
    words.push(1u32);
    words.push(count);
    words.push(count.saturating_mul(16));
    words.push(min_x as u32);
    words.push(min_y as u32);
    words.push(max_x as u32);
    words.push(max_y as u32);

    for &r in rects {
        if r.is_empty() {
            continue;
        }
        words.push(r.x as u32);
        words.push(r.y as u32);
        words.push(r.right() as u32);
        words.push(r.bottom() as u32);
    }

    words
}

/// Packs non-empty `ScreenRect`s into a little-endian Win32 `RGNDATA` byte buffer
/// (`32 + count * 16` bytes) for `ExtCreateRegion`.
pub fn pack_region_data(rects: &[ScreenRect]) -> Vec<u8> {
    let words = pack_region_data_words(rects);
    let mut bytes = Vec::with_capacity(words.len() * 4);
    for w in words {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    bytes
}

/// Computes the clamped virtual-desktop bounding box enclosing all non-empty rectangles in `rects`.
pub fn ghost_bounding_box(rects: &[ScreenRect]) -> Option<ScreenRect> {
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    let mut any = false;

    for &r in rects {
        if r.is_empty() {
            continue;
        }
        any = true;
        min_x = min_x.min(r.x);
        min_y = min_y.min(r.y);
        max_x = max_x.max(r.right());
        max_y = max_y.max(r.bottom());
    }

    if !any {
        return None;
    }

    let w = max_x.saturating_sub(min_x).clamp(1, MAX_GHOST_DIM);
    let h = max_y.saturating_sub(min_y).clamp(1, MAX_GHOST_DIM);
    Some(ScreenRect::new(min_x, min_y, w, h))
}

#[inline]
fn fill_premul_rect(dst: &mut [u32], bw: i32, bh: i32, x: i32, y: i32, w: i32, h: i32, px: u32) {
    if w <= 0 || h <= 0 || bw <= 0 || bh <= 0 {
        return;
    }
    let x0 = x.max(0).min(bw) as usize;
    let y0 = y.max(0).min(bh) as usize;
    let x1 = x.saturating_add(w).max(0).min(bw) as usize;
    let y1 = y.saturating_add(h).max(0).min(bh) as usize;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let stride = bw as usize;
    for row in y0..y1 {
        let base = row * stride;
        dst[base + x0..base + x1].fill(px);
    }
}

#[inline]
fn draw_premul_outline(
    dst: &mut [u32],
    bw: i32,
    bh: i32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    thickness: i32,
    px: u32,
) {
    if w <= 0 || h <= 0 || thickness <= 0 {
        return;
    }
    let t = thickness.min(w).min(h);
    let t2 = t.saturating_mul(2);
    fill_premul_rect(dst, bw, bh, x, y, w, t, px);
    fill_premul_rect(dst, bw, bh, x, y.saturating_add(h).saturating_sub(t), w, t, px);
    if h > t2 {
        let side_y = y.saturating_add(t);
        let side_h = h.saturating_sub(t2);
        fill_premul_rect(dst, bw, bh, x, side_y, t, side_h, px);
        fill_premul_rect(
            dst,
            bw,
            bh,
            x.saturating_add(w).saturating_sub(t),
            side_y,
            t,
            side_h,
            px,
        );
    }
}

fn draw_premul_text_5x7(
    dst: &mut [u32],
    bw: i32,
    bh: i32,
    x: i32,
    y: i32,
    max_x: i32,
    text: &str,
    color: u32,
    scale: u32,
) {
    if text.is_empty() || bw <= 0 || bh <= 0 {
        return;
    }
    let s = scale.max(1) as i32;
    let adv = (GLYPH_5X7_ADVANCE as i32) * s;
    let limit_x = bw.min(max_x);
    let stride = bw as usize;
    let mut cx = x;

    for ch in text.chars() {
        if cx >= limit_x {
            break;
        }
        let rows = glyph_5x7(ch);
        if cx + (GLYPH_5X7_W as i32) * s > 0 && y < bh && y + (GLYPH_5X7_H as i32) * s > 0 {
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
                            if py < 0 || py >= bh {
                                continue;
                            }
                            let row_off = (py as usize) * stride;
                            for dx in 0..s {
                                let px = px0 + dx;
                                if px >= 0 && px < limit_x {
                                    dst[row_off + px as usize] = color;
                                }
                            }
                        }
                    }
                }
            }
        }
        cx += adv;
    }
}

/// Rasterizes a multi-rectangle premultiplied BGRA ghost outline directly into `dst`
/// (`bbox.w * bbox.h` pixels) with zero heap allocations.
///
/// Draws a ~10% translucent tinted interior inside every rect in `spec.rects`, a crisp
/// DPI-scaled 2px outline around each rect, and a DPI-scaled `FONT_5X7` status pill label.
pub fn rasterize_ghost_outline_into(
    spec: &GhostOutlineSpec,
    bbox: ScreenRect,
    dpi_scale: f32,
    dst: &mut [u32],
) {
    let bw = bbox.w;
    let bh = bbox.h;
    if bw <= 0 || bh <= 0 {
        return;
    }
    let total = (bw as usize).saturating_mul(bh as usize);
    if dst.len() < total {
        return;
    }

    // Clear bounding box to 100% transparent so L-shaped or detached gaps stay invisible.
    dst[..total].fill(0);

    let dpi = if dpi_scale.is_finite() && dpi_scale > 0.0 {
        dpi_scale.clamp(0.5, 4.0)
    } else {
        1.0
    };
    let border = ((2.0 * dpi).round() as i32).clamp(2, 8);
    let text_scale = (dpi.round() as u32).clamp(1, 4);

    let [ar, ag, ab] = spec.accent_rgb;
    let fill_px = premul_bgra(ar, ag, ab, 26); // ~10% translucent tint
    let border_px = premul_bgra(ar, ag, ab, 248);
    let inner_halo = premul_bgra(10, 12, 16, 168);

    // Pass 1: ~10% translucent interior fill for every docked rect.
    for &r in &spec.rects {
        if r.is_empty() {
            continue;
        }
        let lx = r.x.saturating_sub(bbox.x);
        let ly = r.y.saturating_sub(bbox.y);
        fill_premul_rect(dst, bw, bh, lx, ly, r.w, r.h, fill_px);
    }

    // Pass 2: crisp DPI-scaled 2px borders + subtle 1px inner dark contrast hairline.
    for &r in &spec.rects {
        if r.is_empty() {
            continue;
        }
        let lx = r.x.saturating_sub(bbox.x);
        let ly = r.y.saturating_sub(bbox.y);
        if r.w > border * 2 + 2 && r.h > border * 2 + 2 {
            draw_premul_outline(
                dst,
                bw,
                bh,
                lx + border,
                ly + border,
                r.w - border * 2,
                r.h - border * 2,
                1,
                inner_halo,
            );
        }
        draw_premul_outline(dst, bw, bh, lx, ly, r.w, r.h, border, border_px);
    }

    // Pass 3: DPI-scaled FONT_5X7 pill label anchored centered on the primary rect.
    if !spec.label.is_empty() {
        let primary = spec
            .rects
            .iter()
            .copied()
            .find(|r| !r.is_empty())
            .unwrap_or(bbox);
        let (tw, th) = measure_text_5x7(&spec.label, text_scale);
        let pad_x = 5 * (text_scale as i32);
        let pad_y = 3 * (text_scale as i32);
        let pill_border = (text_scale as i32).clamp(1, 3);
        let pill_w = ((tw as i32) + pad_x * 2 + pill_border * 2).min(bw);
        let pill_h = ((th as i32) + pad_y * 2 + pill_border * 2).min(bh);

        let anchor_cx = primary.x.saturating_sub(bbox.x) + primary.w / 2;
        let anchor_cy = primary.y.saturating_sub(bbox.y) + primary.h / 2;
        let px = (anchor_cx - pill_w / 2).clamp(0, (bw - pill_w).max(0));
        let py = (anchor_cy - pill_h / 2).clamp(0, (bh - pill_h).max(0));

        let pill_bg = premul_bgra(16, 18, 22, 234);
        let pill_border_px = premul_bgra(ar, ag, ab, 255);
        let text_px = premul_bgra(248, 250, 252, 255);

        fill_premul_rect(dst, bw, bh, px, py, pill_w, pill_h, pill_bg);
        draw_premul_outline(dst, bw, bh, px, py, pill_w, pill_h, pill_border, pill_border_px);

        let tx = px + pill_border + pad_x;
        let ty = py + pill_border + pad_y;
        let max_tx = (px + pill_w - pill_border - 1).max(tx);
        draw_premul_text_5x7(dst, bw, bh, tx, ty, max_tx, &spec.label, text_px, text_scale);
    }
}

/// Owned premultiplied-BGRA ghost raster result (useful for unit tests and inspection).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GhostRaster {
    pub bounds: ScreenRect,
    pub pixels: Vec<u32>,
}

/// Allocates and rasterizes a `GhostOutlineSpec` into a `GhostRaster`.
pub fn rasterize_ghost_outline(spec: &GhostOutlineSpec, dpi_scale: f32) -> Option<GhostRaster> {
    let bounds = ghost_bounding_box(&spec.rects)?;
    let len = (bounds.w as usize).saturating_mul(bounds.h as usize);
    let mut pixels = vec![0u32; len];
    rasterize_ghost_outline_into(spec, bounds, dpi_scale, &mut pixels);
    Some(GhostRaster { bounds, pixels })
}

// ============================================================================
// Windows Native Implementation (100% direct Win32 FFI, zero external crates)
// ============================================================================

#[cfg(target_os = "windows")]
mod imp {
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::ffi::{c_void, OsString};
    use std::mem::{size_of, zeroed};
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Instant;

    use crate::dock::{DockWindowId, ScreenRect};
    use crate::platform::{
        ControlFlow, GhostOutlineSpec, HostError, HostEvent, KeyCode, Modifiers, MouseButton,
        PlatformHost, SurfaceTarget, WindowCreateConfig,
    };
    use crate::scaler::{scale_dirty_rect, ScaleQuality};
    use crate::surface::{BgraSurface, DirtyRect};

    use super::{
        decode_utf16_nul_terminated, ghost_bounding_box, pack_region_data_words,
        rasterize_ghost_outline_into, HostWakeHandle, WM_APP_WAKE,
    };

    type BOOL = i32;
    type BYTE = u8;
    type WORD = u16;
    type DWORD = u32;
    type UINT = u32;
    type LONG = i32;
    type SHORT = i16;
    type ATOM = u16;
    type COLORREF = u32;
    type WPARAM = usize;
    type LPARAM = isize;
    type LRESULT = isize;
    type HANDLE = *mut c_void;
    type HINSTANCE = *mut c_void;
    type HMODULE = *mut c_void;
    type HWND = *mut c_void;
    type HDC = *mut c_void;
    type HBITMAP = *mut c_void;
    type HGDIOBJ = *mut c_void;
    type HRGN = *mut c_void;
    type HMENU = *mut c_void;
    type HICON = *mut c_void;
    type HCURSOR = *mut c_void;
    type HBRUSH = *mut c_void;
    type HMONITOR = *mut c_void;
    type HDWP = *mut c_void;
    type HDROP = *mut c_void;

    type WndProc = unsafe extern "system" fn(HWND, UINT, WPARAM, LPARAM) -> LRESULT;
    type MonitorEnumProc = unsafe extern "system" fn(HMONITOR, HDC, *mut RECT, LPARAM) -> BOOL;

    const HGDI_ERROR: HGDIOBJ = (-1isize) as HGDIOBJ;
    const HWND_TOP: HWND = null_mut();
    const HWND_TOPMOST: HWND = (-1isize) as HWND;
    const GWLP_USERDATA: i32 = -21;

    const CF_UNICODETEXT: UINT = 13;
    const GMEM_MOVEABLE: UINT = 0x0002;

    const CS_DBLCLKS: UINT = 0x0008;

    const WS_POPUP: DWORD = 0x8000_0000;
    const WS_CLIPCHILDREN: DWORD = 0x0200_0000;
    const WS_MINIMIZEBOX: DWORD = 0x0002_0000;
    const WS_SYSMENU: DWORD = 0x0008_0000;

    const WS_EX_TOPMOST: DWORD = 0x0000_0008;
    const WS_EX_TRANSPARENT: DWORD = 0x0000_0020;
    const WS_EX_TOOLWINDOW: DWORD = 0x0000_0080;
    const WS_EX_APPWINDOW: DWORD = 0x0004_0000;
    const WS_EX_LAYERED: DWORD = 0x0008_0000;
    const WS_EX_NOACTIVATE: DWORD = 0x0800_0000;

    const SW_HIDE: i32 = 0;
    const SW_SHOWNORMAL: i32 = 1;
    const SW_SHOWNOACTIVATE: i32 = 4;
    const SW_MINIMIZE: i32 = 6;

    const SWP_NOSIZE: UINT = 0x0001;
    const SWP_NOMOVE: UINT = 0x0002;
    const SWP_NOZORDER: UINT = 0x0004;
    const SWP_NOACTIVATE: UINT = 0x0010;
    const SWP_SHOWWINDOW: UINT = 0x0040;
    const SWP_HIDEWINDOW: UINT = 0x0080;

    const BI_RGB: DWORD = 0;
    const DIB_RGB_COLORS: UINT = 0;
    const SRCCOPY: DWORD = 0x00CC_0020;
    const AC_SRC_OVER: BYTE = 0x00;
    const AC_SRC_ALPHA: BYTE = 0x01;
    const ULW_ALPHA: DWORD = 0x0000_0002;

    const PM_REMOVE: UINT = 0x0001;
    const QS_ALLINPUT: DWORD = 0x04FF;
    const MWMO_INPUTAVAILABLE: DWORD = 0x0004;
    const INFINITE: DWORD = 0xFFFF_FFFF;

    const SM_CXSCREEN: i32 = 0;
    const SM_CYSCREEN: i32 = 1;
    const SM_SWAPBUTTON: i32 = 23;

    const IDC_ARROW: *const u16 = 32512usize as *const u16;
    const TME_LEAVE: DWORD = 0x0000_0002;

    const HTCLIENT: usize = 1;
    const HTTRANSPARENT: LRESULT = -1;
    const MA_ACTIVATE: LRESULT = 1;
    const MA_ACTIVATEANDEAT: LRESULT = 2;
    const MA_NOACTIVATE: LRESULT = 3;
    const ERROR_CLASS_ALREADY_EXISTS: DWORD = 1410;

    const WM_ACTIVATE: UINT = 0x0006;
    const WM_KILLFOCUS: UINT = 0x0008;
    const WM_PAINT: UINT = 0x000F;
    const WM_CLOSE: UINT = 0x0010;
    const WM_QUIT: UINT = 0x0012;
    const WM_ERASEBKGND: UINT = 0x0014;
    const WM_SETCURSOR: UINT = 0x0020;
    const WM_MOUSEACTIVATE: UINT = 0x0021;
    const WM_NCCREATE: UINT = 0x0081;
    const WM_NCHITTEST: UINT = 0x0084;
    const WM_NCLBUTTONDOWN: UINT = 0x00A1;
    const WM_NCMBUTTONDOWN: UINT = 0x00A7;
    const WM_KEYDOWN: UINT = 0x0100;
    const WM_CHAR: UINT = 0x0102;
    const WM_SYSKEYDOWN: UINT = 0x0104;
    const WM_COMMAND: UINT = 0x0111;
    const WM_MOUSEMOVE: UINT = 0x0200;
    const WM_LBUTTONDOWN: UINT = 0x0201;
    const WM_LBUTTONUP: UINT = 0x0202;
    const WM_LBUTTONDBLCLK: UINT = 0x0203;
    const WM_RBUTTONDOWN: UINT = 0x0204;
    const WM_RBUTTONUP: UINT = 0x0205;
    const WM_MBUTTONDOWN: UINT = 0x0207;
    const WM_MBUTTONUP: UINT = 0x0208;
    const WM_MOUSEWHEEL: UINT = 0x020A;
    const WM_MOUSEHWHEEL: UINT = 0x020E;
    const WM_CAPTURECHANGED: UINT = 0x0215;
    const WM_DROPFILES: UINT = 0x0233;
    const WM_MOUSELEAVE: UINT = 0x02A3;
    const WM_DPICHANGED: UINT = 0x02E0;

    const VK_LBUTTON: i32 = 0x01;
    const VK_RBUTTON: i32 = 0x02;
    const VK_BACK: u32 = 0x08;
    const VK_TAB: u32 = 0x09;
    const VK_RETURN: u32 = 0x0D;
    const VK_SHIFT: i32 = 0x10;
    const VK_CONTROL: i32 = 0x11;
    const VK_MENU: i32 = 0x12;
    const VK_ESCAPE: u32 = 0x1B;
    const VK_SPACE: u32 = 0x20;
    const VK_PRIOR: u32 = 0x21;
    const VK_NEXT: u32 = 0x22;
    const VK_END: u32 = 0x23;
    const VK_HOME: u32 = 0x24;
    const VK_LEFT: u32 = 0x25;
    const VK_UP: u32 = 0x26;
    const VK_RIGHT: u32 = 0x27;
    const VK_DOWN: u32 = 0x28;
    const VK_DELETE: u32 = 0x2E;
    const VK_LWIN: i32 = 0x5B;
    const VK_RWIN: i32 = 0x5C;
    const VK_ADD: u32 = 0x6B;
    const VK_SUBTRACT: u32 = 0x6D;
    const VK_DIVIDE: u32 = 0x6F;
    const VK_F1: u32 = 0x70;
    const VK_F4: u32 = 0x73;
    const VK_F12: u32 = 0x7B;
    const VK_OEM_PLUS: u32 = 0xBB;
    const VK_OEM_MINUS: u32 = 0xBD;
    const VK_OEM_2: u32 = 0xBF;

    const CLASS_MAIN: &str = "AstoriaMainWnd";
    const CLASS_TOOL: &str = "AstoriaToolWnd";
    const CLASS_GHOST: &str = "AstoriaGhostWnd";

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct POINT {
        x: LONG,
        y: LONG,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SIZE {
        cx: LONG,
        cy: LONG,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RECT {
        left: LONG,
        top: LONG,
        right: LONG,
        bottom: LONG,
    }

    #[repr(C)]
    struct WNDCLASSEXW {
        cb_size: UINT,
        style: UINT,
        lpfn_wnd_proc: WndProc,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: HINSTANCE,
        h_icon: HICON,
        h_cursor: HCURSOR,
        hbr_background: HBRUSH,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
        h_icon_sm: HICON,
    }

    #[repr(C)]
    struct CREATESTRUCTW {
        lp_create_params: *mut c_void,
        h_instance: HINSTANCE,
        h_menu: HMENU,
        hwnd_parent: HWND,
        cy: i32,
        cx: i32,
        y: i32,
        x: i32,
        style: LONG,
        lpsz_name: *const u16,
        lpsz_class: *const u16,
        dw_ex_style: DWORD,
    }

    #[repr(C)]
    struct MSG {
        hwnd: HWND,
        message: UINT,
        w_param: WPARAM,
        l_param: LPARAM,
        time: DWORD,
        pt: POINT,
    }

    #[repr(C)]
    struct PAINTSTRUCT {
        hdc: HDC,
        f_erase: BOOL,
        rc_paint: RECT,
        f_restore: BOOL,
        f_inc_update: BOOL,
        rgb_reserved: [BYTE; 32],
    }

    #[repr(C)]
    struct BITMAPINFOHEADER {
        bi_size: DWORD,
        bi_width: LONG,
        bi_height: LONG,
        bi_planes: WORD,
        bi_bit_count: WORD,
        bi_compression: DWORD,
        bi_size_image: DWORD,
        bi_x_pels_per_meter: LONG,
        bi_y_pels_per_meter: LONG,
        bi_clr_used: DWORD,
        bi_clr_important: DWORD,
    }

    #[repr(C)]
    struct RGBQUAD {
        rgb_blue: BYTE,
        rgb_green: BYTE,
        rgb_red: BYTE,
        rgb_reserved: BYTE,
    }

    #[repr(C)]
    struct BITMAPINFO {
        bmi_header: BITMAPINFOHEADER,
        bmi_colors: [RGBQUAD; 1],
    }

    #[repr(C)]
    struct BLENDFUNCTION {
        blend_op: BYTE,
        blend_flags: BYTE,
        source_constant_alpha: BYTE,
        alpha_format: BYTE,
    }

    #[repr(C)]
    struct MONITORINFO {
        cb_size: DWORD,
        rc_monitor: RECT,
        rc_work: RECT,
        dw_flags: DWORD,
    }

    #[repr(C)]
    struct TRACKMOUSEEVENT {
        cb_size: DWORD,
        dw_flags: DWORD,
        hwnd_track: HWND,
        dw_hover_time: DWORD,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> HMODULE;
        fn GetProcAddress(h_module: HMODULE, lp_proc_name: *const u8) -> *const c_void;
        fn GetLastError() -> DWORD;
        fn GlobalAlloc(u_flags: UINT, dw_bytes: usize) -> HANDLE;
        fn GlobalLock(h_mem: HANDLE) -> *mut c_void;
        fn GlobalUnlock(h_mem: HANDLE) -> BOOL;
        fn GlobalFree(h_mem: HANDLE) -> HANDLE;
        fn GlobalSize(h_mem: HANDLE) -> usize;
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(lpwcx: *const WNDCLASSEXW) -> ATOM;
        fn UnregisterClassW(lp_class_name: *const u16, h_instance: HINSTANCE) -> BOOL;
        fn CreateWindowExW(
            dw_ex_style: DWORD,
            lp_class_name: *const u16,
            lp_window_name: *const u16,
            dw_style: DWORD,
            x: i32,
            y: i32,
            n_width: i32,
            n_height: i32,
            h_wnd_parent: HWND,
            h_menu: HMENU,
            h_instance: HINSTANCE,
            lp_param: *mut c_void,
        ) -> HWND;
        fn DestroyWindow(h_wnd: HWND) -> BOOL;
        fn DefWindowProcW(h_wnd: HWND, msg: UINT, w_param: WPARAM, l_param: LPARAM) -> LRESULT;
        fn ShowWindow(h_wnd: HWND, n_cmd_show: i32) -> BOOL;
        fn SetWindowPos(
            h_wnd: HWND,
            h_wnd_insert_after: HWND,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            u_flags: UINT,
        ) -> BOOL;
        fn BeginDeferWindowPos(n_num_windows: i32) -> HDWP;
        fn DeferWindowPos(
            h_win_pos_info: HDWP,
            h_wnd: HWND,
            h_wnd_insert_after: HWND,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            u_flags: UINT,
        ) -> HDWP;
        fn EndDeferWindowPos(h_win_pos_info: HDWP) -> BOOL;
        fn SetWindowRgn(h_wnd: HWND, h_rgn: HRGN, b_redraw: BOOL) -> i32;
        fn SetWindowTextW(h_wnd: HWND, lp_string: *const u16) -> BOOL;
        fn GetDC(h_wnd: HWND) -> HDC;
        fn ReleaseDC(h_wnd: HWND, h_dc: HDC) -> i32;
        fn BeginPaint(h_wnd: HWND, lp_paint: *mut PAINTSTRUCT) -> HDC;
        fn EndPaint(h_wnd: HWND, lp_paint: *const PAINTSTRUCT) -> BOOL;
        fn UpdateLayeredWindow(
            h_wnd: HWND,
            hdc_dst: HDC,
            ppt_dst: *const POINT,
            psize: *const SIZE,
            hdc_src: HDC,
            ppt_src: *const POINT,
            cr_key: COLORREF,
            pblend: *const BLENDFUNCTION,
            dw_flags: DWORD,
        ) -> BOOL;
        fn SetCapture(h_wnd: HWND) -> HWND;
        fn ReleaseCapture() -> BOOL;
        fn GetCursorPos(lp_point: *mut POINT) -> BOOL;
        fn ScreenToClient(h_wnd: HWND, lp_point: *mut POINT) -> BOOL;
        fn GetAsyncKeyState(v_key: i32) -> SHORT;
        fn GetKeyState(n_virt_key: i32) -> SHORT;
        fn GetSystemMetrics(n_index: i32) -> i32;
        fn PeekMessageW(
            lp_msg: *mut MSG,
            h_wnd: HWND,
            w_msg_filter_min: UINT,
            w_msg_filter_max: UINT,
            w_remove_msg: UINT,
        ) -> BOOL;
        fn TranslateMessage(lp_msg: *const MSG) -> BOOL;
        fn DispatchMessageW(lp_msg: *const MSG) -> LRESULT;
        fn PostMessageW(h_wnd: HWND, msg: UINT, w_param: WPARAM, l_param: LPARAM) -> BOOL;
        fn MsgWaitForMultipleObjectsEx(
            n_count: DWORD,
            p_handles: *const HANDLE,
            dw_milliseconds: DWORD,
            dw_wake_mask: DWORD,
            dw_flags: DWORD,
        ) -> DWORD;
        fn EnumDisplayMonitors(
            hdc: HDC,
            lprc_clip: *const RECT,
            lpfn_enum: MonitorEnumProc,
            dw_data: LPARAM,
        ) -> BOOL;
        fn GetMonitorInfoW(h_monitor: HMONITOR, lpmi: *mut MONITORINFO) -> BOOL;
        fn LoadCursorW(h_instance: HINSTANCE, lp_cursor_name: *const u16) -> HCURSOR;
        fn SetCursor(h_cursor: HCURSOR) -> HCURSOR;
        fn TrackMouseEvent(lp_event_track: *mut TRACKMOUSEEVENT) -> BOOL;
        fn RegisterWindowMessageW(lp_string: *const u16) -> UINT;
        fn SetFocus(h_wnd: HWND) -> HWND;
        fn OpenClipboard(h_wnd_new_owner: HWND) -> BOOL;
        fn EmptyClipboard() -> BOOL;
        fn GetClipboardData(u_format: UINT) -> HANDLE;
        fn SetClipboardData(u_format: UINT, h_mem: HANDLE) -> HANDLE;
        fn CloseClipboard() -> BOOL;

        #[cfg(target_pointer_width = "64")]
        fn GetWindowLongPtrW(h_wnd: HWND, n_index: i32) -> isize;
        #[cfg(target_pointer_width = "64")]
        fn SetWindowLongPtrW(h_wnd: HWND, n_index: i32, dw_new_long: isize) -> isize;
        #[cfg(target_pointer_width = "32")]
        fn GetWindowLongW(h_wnd: HWND, n_index: i32) -> isize;
        #[cfg(target_pointer_width = "32")]
        fn SetWindowLongW(h_wnd: HWND, n_index: i32, dw_new_long: isize) -> isize;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(hdc: HDC) -> HDC;
        fn DeleteDC(hdc: HDC) -> BOOL;
        fn CreateDIBSection(
            hdc: HDC,
            pbmi: *const BITMAPINFO,
            usage: UINT,
            ppv_bits: *mut *mut c_void,
            h_section: HANDLE,
            offset: DWORD,
        ) -> HBITMAP;
        fn SelectObject(hdc: HDC, h: HGDIOBJ) -> HGDIOBJ;
        fn DeleteObject(ho: HGDIOBJ) -> BOOL;
        fn BitBlt(
            hdc: HDC,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            hdc_src: HDC,
            x1: i32,
            y1: i32,
            rop: DWORD,
        ) -> BOOL;
        fn ExtCreateRegion(lpx: *const c_void, n_count: DWORD, lp_data: *const u8) -> HRGN;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn DragAcceptFiles(h_wnd: HWND, f_accept: BOOL);
        fn DragQueryFileW(h_drop: HDROP, i_file: UINT, lpsz_file: *mut u16, cch: UINT) -> UINT;
        fn DragFinish(h_drop: HDROP);
    }

    #[inline]
    unsafe fn get_window_userdata(hwnd: HWND) -> isize {
        #[cfg(target_pointer_width = "64")]
        {
            GetWindowLongPtrW(hwnd, GWLP_USERDATA)
        }
        #[cfg(target_pointer_width = "32")]
        {
            GetWindowLongW(hwnd, GWLP_USERDATA)
        }
    }

    #[inline]
    unsafe fn set_window_userdata(hwnd: HWND, value: isize) {
        #[cfg(target_pointer_width = "64")]
        {
            let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, value);
        }
        #[cfg(target_pointer_width = "32")]
        {
            let _ = SetWindowLongW(hwnd, GWLP_USERDATA, value);
        }
    }

    fn encode_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn enable_per_monitor_dpi_v2() {
        let user32_name = encode_wide("user32.dll");
        // SAFETY: `user32_name` is NUL-terminated UTF-16; dynamically resolving
        // `SetProcessDpiAwarenessContext` keeps older Windows versions working cleanly.
        unsafe {
            let hmod = GetModuleHandleW(user32_name.as_ptr());
            if hmod.is_null() {
                return;
            }
            let proc = GetProcAddress(hmod, b"SetProcessDpiAwarenessContext\0".as_ptr());
            if !proc.is_null() {
                type SetDpiFn = unsafe extern "system" fn(*mut c_void) -> BOOL;
                let func: SetDpiFn = std::mem::transmute(proc);
                let dpi_ctx_v2 = (-4isize) as *mut c_void;
                let _ = func(dpi_ctx_v2);
            }
        }
    }

    fn query_dpi_for_window(hwnd: HWND) -> f32 {
        if hwnd.is_null() {
            return 1.0;
        }
        let user32_name = encode_wide("user32.dll");
        // SAFETY: `user32_name` is NUL-terminated UTF-16; `GetDpiForWindow` returns UINT DPI.
        unsafe {
            let hmod = GetModuleHandleW(user32_name.as_ptr());
            if hmod.is_null() {
                return 1.0;
            }
            let proc = GetProcAddress(hmod, b"GetDpiForWindow\0".as_ptr());
            if proc.is_null() {
                return 1.0;
            }
            type GetDpiFn = unsafe extern "system" fn(HWND) -> UINT;
            let func: GetDpiFn = std::mem::transmute(proc);
            let dpi = func(hwnd);
            if dpi >= 48 && dpi <= 480 {
                (dpi as f32) / 96.0
            } else {
                1.0
            }
        }
    }

    #[inline]
    fn query_modifiers() -> Modifiers {
        // SAFETY: `GetKeyState` is thread-safe for querying modifier state during message dispatch.
        unsafe {
            Modifiers {
                shift: (GetKeyState(VK_SHIFT) as u16 & 0x8000) != 0,
                ctrl: (GetKeyState(VK_CONTROL) as u16 & 0x8000) != 0,
                alt: (GetKeyState(VK_MENU) as u16 & 0x8000) != 0,
                meta: ((GetKeyState(VK_LWIN) as u16 & 0x8000) != 0)
                    || ((GetKeyState(VK_RWIN) as u16 & 0x8000) != 0),
            }
        }
    }

    fn map_vk_to_keycode(vk: u32) -> KeyCode {
        match vk {
            VK_ESCAPE => KeyCode::Escape,
            VK_RETURN => KeyCode::Enter,
            VK_SPACE => KeyCode::Space,
            VK_BACK => KeyCode::Backspace,
            VK_DELETE => KeyCode::Delete,
            VK_TAB => KeyCode::Tab,
            VK_LEFT => KeyCode::Left,
            VK_RIGHT => KeyCode::Right,
            VK_UP => KeyCode::Up,
            VK_DOWN => KeyCode::Down,
            VK_HOME => KeyCode::Home,
            VK_END => KeyCode::End,
            VK_PRIOR => KeyCode::PageUp,
            VK_NEXT => KeyCode::PageDown,
            vk if vk == VK_MENU as u32 => KeyCode::Alt,
            VK_F1..=VK_F12 => KeyCode::F((vk - VK_F1 + 1) as u8),
            VK_OEM_PLUS | VK_ADD => KeyCode::Char('='),
            VK_OEM_MINUS | VK_SUBTRACT => KeyCode::Char('-'),
            VK_OEM_2 | VK_DIVIDE => KeyCode::Char('/'),
            0x30..=0x39 => KeyCode::Char(vk as u8 as char),
            0x41..=0x5A => KeyCode::Char((vk as u8 as char).to_ascii_lowercase()),
            other => KeyCode::Unknown(other),
        }
    }

    /// Persistent top-down 32bpp `DIBSection` backing a native Win32 window.
    struct DibBackbuffer {
        dc: HDC,
        bitmap: HBITMAP,
        old_obj: HGDIOBJ,
        bits: *mut u32,
        width: u32,
        height: u32,
    }

    impl DibBackbuffer {
        fn new(width: u32, height: u32) -> Result<Self, HostError> {
            let w = width.max(1);
            let h = height.max(1);
            let pixel_count = (w as usize)
                .checked_mul(h as usize)
                .ok_or_else(|| HostError::new("DIB dimensions overflow"))?;
            if pixel_count > (8192usize * 8192usize) {
                return Err(HostError::new("DIB dimensions exceed safety cap"));
            }

            // SAFETY: Valid Win32 GDI lifecycle with every handle error-checked and released on failure.
            unsafe {
                let dc = CreateCompatibleDC(null_mut());
                if dc.is_null() {
                    return Err(HostError::new("CreateCompatibleDC failed"));
                }

                let mut bmi: BITMAPINFO = zeroed();
                bmi.bmi_header.bi_size = size_of::<BITMAPINFOHEADER>() as DWORD;
                bmi.bmi_header.bi_width = w as LONG;
                // Negative height requests a top-down 32bpp BGRA DIBSection.
                bmi.bmi_header.bi_height = -(h as LONG);
                bmi.bmi_header.bi_planes = 1;
                bmi.bmi_header.bi_bit_count = 32;
                bmi.bmi_header.bi_compression = BI_RGB;

                let mut bits_ptr: *mut c_void = null_mut();
                let bitmap =
                    CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, null_mut(), 0);
                if bitmap.is_null() || bits_ptr.is_null() {
                    if !bitmap.is_null() {
                        let _ = DeleteObject(bitmap);
                    }
                    let _ = DeleteDC(dc);
                    return Err(HostError::new("CreateDIBSection failed"));
                }

                let old_obj = SelectObject(dc, bitmap);
                if old_obj.is_null() || old_obj == HGDI_ERROR {
                    let _ = DeleteObject(bitmap);
                    let _ = DeleteDC(dc);
                    return Err(HostError::new("SelectObject failed for DIBSection"));
                }

                Ok(Self {
                    dc,
                    bitmap,
                    old_obj,
                    bits: bits_ptr as *mut u32,
                    width: w,
                    height: h,
                })
            }
        }

        #[inline]
        fn as_mut_slice(&mut self) -> &mut [u32] {
            let len = (self.width as usize).saturating_mul(self.height as usize);
            // SAFETY: `self.bits` was allocated by `CreateDIBSection` for `width * height` 32bpp pixels
            // and lives until `Drop` deletes `self.bitmap`.
            unsafe { std::slice::from_raw_parts_mut(self.bits, len) }
        }
    }

    impl Drop for DibBackbuffer {
        fn drop(&mut self) {
            // SAFETY: Restore previous object before deleting bitmap and compatible DC.
            unsafe {
                if !self.dc.is_null() {
                    if !self.old_obj.is_null() && self.old_obj != HGDI_ERROR {
                        let _ = SelectObject(self.dc, self.old_obj);
                    }
                    if !self.bitmap.is_null() {
                        let _ = DeleteObject(self.bitmap);
                    }
                    let _ = DeleteDC(self.dc);
                }
            }
            self.dc = null_mut();
            self.bitmap = null_mut();
            self.old_obj = null_mut();
            self.bits = null_mut();
            self.width = 0;
            self.height = 0;
        }
    }

    struct WindowSlot {
        hwnd: HWND,
        dib: Option<DibBackbuffer>,
        width: u32,
        height: u32,
        visible: bool,
        tracking_mouse: bool,
    }

    impl Default for WindowSlot {
        fn default() -> Self {
            Self {
                hwnd: null_mut(),
                dib: None,
                width: 0,
                height: 0,
                visible: false,
                tracking_mouse: false,
            }
        }
    }

    pub(super) fn post_wake_message(hwnd_raw: isize) {
        let hwnd = hwnd_raw as HWND;
        if !hwnd.is_null() {
            // SAFETY: Caller verified `alive` flag prior to posting; Win32 `PostMessageW` is
            // thread-safe and returns FALSE harmlessly if the window was just destroyed.
            unsafe {
                let _ = PostMessageW(hwnd, WM_APP_WAKE, 0, 0);
            }
        }
    }

    struct ClipboardGuard;

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            // SAFETY: Paired with a successful `OpenClipboard` call on this thread.
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    struct SharedWndState {
        slots: [RefCell<WindowSlot>; DockWindowId::COUNT],
        popup_slot: RefCell<WindowSlot>,
        popup_transient: Cell<bool>,
        swallow_next_dock_left_up: Cell<bool>,
        events: RefCell<VecDeque<HostEvent>>,
        taskbar_created_msg: UINT,
        pending_high_surrogate: RefCell<Option<u16>>,
    }

    impl SharedWndState {
        #[inline]
        fn slot_cell(&self, target: SurfaceTarget) -> &RefCell<WindowSlot> {
            match target {
                SurfaceTarget::Dock(id) => &self.slots[id.index()],
                SurfaceTarget::Popup => &self.popup_slot,
            }
        }

        #[inline]
        fn is_transient_popup_visible(&self) -> bool {
            self.popup_transient.get()
                && self.popup_slot.try_borrow().map_or(false, |s| s.visible)
        }
    }

    struct WndTag {
        state: *const SharedWndState,
        target: SurfaceTarget,
    }

    unsafe extern "system" fn ghost_wnd_proc(
        hwnd: HWND,
        msg: UINT,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_NCHITTEST => HTTRANSPARENT,
            WM_MOUSEACTIVATE => MA_NOACTIVATE,
            WM_ERASEBKGND => 1,
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    unsafe extern "system" fn player_wnd_proc(
        hwnd: HWND,
        msg: UINT,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_NCCREATE {
            let cs = lparam as *const CREATESTRUCTW;
            if !cs.is_null() && !(*cs).lp_create_params.is_null() {
                set_window_userdata(hwnd, (*cs).lp_create_params as isize);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }

        if msg == WM_ERASEBKGND {
            return 1;
        }

        let tag_ptr = get_window_userdata(hwnd) as *const WndTag;
        if tag_ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let tag = &*tag_ptr;
        if tag.state.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let shared = &*tag.state;
        let target = tag.target;

        if shared.taskbar_created_msg != 0 && msg == shared.taskbar_created_msg {
            if target == SurfaceTarget::Dock(DockWindowId::Main) {
                if let Ok(mut q) = shared.events.try_borrow_mut() {
                    q.push_back(HostEvent::TaskbarCreated);
                }
            }
            return 0;
        }

        match msg {
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                if !hdc.is_null() {
                    if let Ok(slot) = shared.slot_cell(target).try_borrow() {
                        if let Some(ref dib) = slot.dib {
                            let rx = ps.rc_paint.left.max(0);
                            let ry = ps.rc_paint.top.max(0);
                            let rw = (ps.rc_paint.right - rx)
                                .min(dib.width as i32 - rx)
                                .max(0);
                            let rh = (ps.rc_paint.bottom - ry)
                                .min(dib.height as i32 - ry)
                                .max(0);
                            if rw > 0 && rh > 0 {
                                let _ = BitBlt(hdc, rx, ry, rw, rh, dib.dc, rx, ry, SRCCOPY);
                            }
                        }
                    }
                }
                let _ = EndPaint(hwnd, &ps);
                0
            }
            WM_MOUSEACTIVATE => {
                // Native Windows TrackPopupMenuEx click-swallow: when a transient context menu
                // is open and the user left/middle-clicks any dock window (including opener buttons
                // like O / LIST OPTS / ADD), activate the dock window (dismissing the menu) and
                // eat the triggering mouse-down so the button underneath does not re-open it.
                // Right-click returns MA_ACTIVATE without eating so the new context menu opens
                // immediately at the new cursor position.
                if matches!(target, SurfaceTarget::Dock(_)) && shared.is_transient_popup_visible() {
                    let mouse_msg = ((lparam >> 16) & 0xFFFF) as UINT;
                    if matches!(
                        mouse_msg,
                        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_MBUTTONDOWN | WM_NCLBUTTONDOWN | WM_NCMBUTTONDOWN
                    ) {
                        shared.swallow_next_dock_left_up.set(true);
                        if let Ok(mut q) = shared.events.try_borrow_mut() {
                            q.push_back(HostEvent::PopupFocusLost);
                        }
                        return MA_ACTIVATEANDEAT;
                    }
                    if mouse_msg == WM_RBUTTONDOWN {
                        if let Ok(mut q) = shared.events.try_borrow_mut() {
                            q.push_back(HostEvent::PopupFocusLost);
                        }
                        return MA_ACTIVATE;
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_LBUTTONDBLCLK => {
                let x = (lparam as i16) as i32;
                let y = ((lparam >> 16) as i16) as i32;
                if matches!(target, SurfaceTarget::Dock(_)) && shared.is_transient_popup_visible() {
                    shared.swallow_next_dock_left_up.set(true);
                    if let Ok(mut q) = shared.events.try_borrow_mut() {
                        q.push_back(HostEvent::PopupFocusLost);
                    }
                    return 0;
                }
                if let Ok(mut q) = shared.events.try_borrow_mut() {
                    let ev = match target {
                        SurfaceTarget::Dock(window) => HostEvent::MouseDoubleClick {
                            window,
                            x,
                            y,
                            button: MouseButton::Left,
                            modifiers: query_modifiers(),
                        },
                        SurfaceTarget::Popup => HostEvent::PopupMouseDown {
                            x,
                            y,
                            button: MouseButton::Left,
                            modifiers: query_modifiers(),
                        },
                    };
                    q.push_back(ev);
                }
                0
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
                let x = (lparam as i16) as i32;
                let y = ((lparam >> 16) as i16) as i32;
                let button = match msg {
                    WM_RBUTTONDOWN => MouseButton::Right,
                    WM_MBUTTONDOWN => MouseButton::Middle,
                    _ => MouseButton::Left,
                };
                if matches!(target, SurfaceTarget::Dock(_)) && shared.is_transient_popup_visible() {
                    if button != MouseButton::Right {
                        shared.swallow_next_dock_left_up.set(true);
                        if let Ok(mut q) = shared.events.try_borrow_mut() {
                            q.push_back(HostEvent::PopupFocusLost);
                        }
                        return 0;
                    }
                    if let Ok(mut q) = shared.events.try_borrow_mut() {
                        q.push_back(HostEvent::PopupFocusLost);
                    }
                } else if matches!(target, SurfaceTarget::Dock(_)) && button == MouseButton::Left {
                    shared.swallow_next_dock_left_up.set(false);
                }
                if let Ok(mut q) = shared.events.try_borrow_mut() {
                    let ev = match target {
                        SurfaceTarget::Dock(window) => HostEvent::MouseDown {
                            window,
                            x,
                            y,
                            button,
                            modifiers: query_modifiers(),
                        },
                        SurfaceTarget::Popup => HostEvent::PopupMouseDown {
                            x,
                            y,
                            button,
                            modifiers: query_modifiers(),
                        },
                    };
                    q.push_back(ev);
                }
                0
            }
            WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
                let x = (lparam as i16) as i32;
                let y = ((lparam >> 16) as i16) as i32;
                let button = match msg {
                    WM_RBUTTONUP => MouseButton::Right,
                    WM_MBUTTONUP => MouseButton::Middle,
                    _ => MouseButton::Left,
                };
                if matches!(target, SurfaceTarget::Dock(_))
                    && button == MouseButton::Left
                    && shared.swallow_next_dock_left_up.replace(false)
                {
                    return 0;
                }
                if let Ok(mut q) = shared.events.try_borrow_mut() {
                    let ev = match target {
                        SurfaceTarget::Dock(window) => HostEvent::MouseUp {
                            window,
                            x,
                            y,
                            button,
                            modifiers: query_modifiers(),
                        },
                        SurfaceTarget::Popup => HostEvent::PopupMouseUp {
                            x,
                            y,
                            button,
                            modifiers: query_modifiers(),
                        },
                    };
                    q.push_back(ev);
                }
                0
            }
            WM_MOUSEMOVE => {
                let x = (lparam as i16) as i32;
                let y = ((lparam >> 16) as i16) as i32;
                if let Ok(mut slot) = shared.slot_cell(target).try_borrow_mut() {
                    if !slot.tracking_mouse {
                        let mut tme = TRACKMOUSEEVENT {
                            cb_size: size_of::<TRACKMOUSEEVENT>() as DWORD,
                            dw_flags: TME_LEAVE,
                            hwnd_track: hwnd,
                            dw_hover_time: 0,
                        };
                        if TrackMouseEvent(&mut tme) != 0 {
                            slot.tracking_mouse = true;
                        }
                    }
                }
                if let Ok(mut q) = shared.events.try_borrow_mut() {
                    let ev = match target {
                        SurfaceTarget::Dock(window) => HostEvent::MouseMove {
                            window,
                            x,
                            y,
                            modifiers: query_modifiers(),
                        },
                        SurfaceTarget::Popup => HostEvent::PopupMouseMove {
                            x,
                            y,
                            modifiers: query_modifiers(),
                        },
                    };
                    q.push_back(ev);
                }
                0
            }
            WM_MOUSELEAVE => {
                if let Ok(mut slot) = shared.slot_cell(target).try_borrow_mut() {
                    slot.tracking_mouse = false;
                }
                if let Ok(mut q) = shared.events.try_borrow_mut() {
                    let ev = match target {
                        SurfaceTarget::Dock(window) => HostEvent::MouseLeave { window },
                        SurfaceTarget::Popup => HostEvent::PopupMouseLeave,
                    };
                    q.push_back(ev);
                }
                0
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let delta = (((wparam >> 16) as i16) as f32) / 120.0;
                let mut pt = POINT {
                    x: (lparam as i16) as i32,
                    y: ((lparam >> 16) as i16) as i32,
                };
                let _ = ScreenToClient(hwnd, &mut pt);
                let (delta_x, delta_y) = if msg == WM_MOUSEHWHEEL {
                    (delta, 0.0)
                } else {
                    (0.0, delta)
                };
                if let Ok(mut q) = shared.events.try_borrow_mut() {
                    let ev = match target {
                        SurfaceTarget::Dock(window) => HostEvent::MouseWheel {
                            window,
                            x: pt.x,
                            y: pt.y,
                            delta_x,
                            delta_y,
                            modifiers: query_modifiers(),
                        },
                        SurfaceTarget::Popup => HostEvent::PopupMouseWheel {
                            x: pt.x,
                            y: pt.y,
                            delta_x,
                            delta_y,
                            modifiers: query_modifiers(),
                        },
                    };
                    q.push_back(ev);
                }
                0
            }
            WM_CAPTURECHANGED => {
                if let Ok(mut q) = shared.events.try_borrow_mut() {
                    let ev = match target {
                        SurfaceTarget::Dock(window) => HostEvent::CaptureLost { window },
                        SurfaceTarget::Popup => HostEvent::PopupCaptureLost,
                    };
                    q.push_back(ev);
                }
                0
            }
            WM_DROPFILES => {
                let hdrop = wparam as HDROP;
                let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, null_mut(), 0);
                let mut paths = Vec::with_capacity(count as usize);
                for idx in 0..count {
                    let len = DragQueryFileW(hdrop, idx, null_mut(), 0);
                    if len > 0 {
                        let mut buf = vec![0u16; (len as usize) + 1];
                        let written = DragQueryFileW(hdrop, idx, buf.as_mut_ptr(), len + 1);
                        if written > 0 {
                            let os = OsString::from_wide(&buf[..written as usize]);
                            paths.push(PathBuf::from(os));
                        }
                    }
                }
                DragFinish(hdrop);
                if !paths.is_empty() {
                    let window = match target {
                        SurfaceTarget::Dock(id) => id,
                        SurfaceTarget::Popup => DockWindowId::Main,
                    };
                    if let Ok(mut q) = shared.events.try_borrow_mut() {
                        q.push_back(HostEvent::FilesDropped { window, paths });
                    }
                }
                0
            }
            WM_KEYDOWN => {
                let key = map_vk_to_keycode(wparam as u32);
                if let Ok(mut q) = shared.events.try_borrow_mut() {
                    let ev = match target {
                        SurfaceTarget::Dock(window) => HostEvent::KeyDown {
                            window,
                            key,
                            modifiers: query_modifiers(),
                        },
                        SurfaceTarget::Popup => HostEvent::PopupKeyDown {
                            key,
                            modifiers: query_modifiers(),
                        },
                    };
                    q.push_back(ev);
                }
                0
            }
            WM_SYSKEYDOWN => {
                let vk = wparam as u32;
                if vk == VK_F4 {
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                let key = map_vk_to_keycode(vk);
                if let Ok(mut q) = shared.events.try_borrow_mut() {
                    let ev = match target {
                        SurfaceTarget::Dock(window) => HostEvent::KeyDown {
                            window,
                            key,
                            modifiers: query_modifiers(),
                        },
                        SurfaceTarget::Popup => HostEvent::PopupKeyDown {
                            key,
                            modifiers: query_modifiers(),
                        },
                    };
                    q.push_back(ev);
                }
                0
            }
            WM_CHAR => {
                let unit = (wparam & 0xFFFF) as u16;
                let mut decoded: Option<char> = None;
                if (0xD800..=0xDBFF).contains(&unit) {
                    if let Ok(mut hi) = shared.pending_high_surrogate.try_borrow_mut() {
                        *hi = Some(unit);
                    }
                } else if (0xDC00..=0xDFFF).contains(&unit) {
                    let hi_opt = shared
                        .pending_high_surrogate
                        .try_borrow_mut()
                        .ok()
                        .and_then(|mut hi| hi.take());
                    if let Some(hi) = hi_opt {
                        let cp = 0x10000
                            + (((hi as u32 - 0xD800) << 10) | (unit as u32 - 0xDC00));
                        decoded = char::from_u32(cp);
                    }
                } else {
                    if let Ok(mut hi) = shared.pending_high_surrogate.try_borrow_mut() {
                        *hi = None;
                    }
                    let code = unit as u32;
                    if code >= 0x20 && code != 0x7F {
                        decoded = char::from_u32(code);
                    }
                }
                if let Some(ch) = decoded {
                    if let Ok(mut q) = shared.events.try_borrow_mut() {
                        q.push_back(HostEvent::CharInput(ch));
                    }
                }
                0
            }
            WM_COMMAND => {
                if target == SurfaceTarget::Dock(DockWindowId::Main) {
                    let cmd_id = (wparam & 0xFFFF) as u16;
                    if let Ok(mut q) = shared.events.try_borrow_mut() {
                        q.push_back(HostEvent::WindowCommand(cmd_id));
                    }
                    0
                } else {
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
            }
            WM_CLOSE => {
                if let Ok(mut q) = shared.events.try_borrow_mut() {
                    let ev = match target {
                        SurfaceTarget::Dock(window) => HostEvent::WindowClose { window },
                        SurfaceTarget::Popup => HostEvent::PopupClose,
                    };
                    q.push_back(ev);
                }
                0
            }
            WM_ACTIVATE => {
                let active = (wparam & 0xFFFF) != 0;
                match target {
                    SurfaceTarget::Dock(window) => {
                        if let Ok(mut q) = shared.events.try_borrow_mut() {
                            q.push_back(HostEvent::WindowActivated { window, active });
                        }
                    }
                    SurfaceTarget::Popup => {
                        if !active && shared.is_transient_popup_visible() {
                            if let Ok(mut q) = shared.events.try_borrow_mut() {
                                q.push_back(HostEvent::PopupFocusLost);
                            }
                        }
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_KILLFOCUS => {
                if let Ok(mut q) = shared.events.try_borrow_mut() {
                    let ev = match target {
                        SurfaceTarget::Dock(window) => HostEvent::FocusLost { window },
                        SurfaceTarget::Popup => HostEvent::PopupFocusLost,
                    };
                    q.push_back(ev);
                }
                0
            }
            WM_DPICHANGED => 0,
            WM_APP_WAKE => {
                // Push a zero-dt tick so idle hosts (tick_interval_ms == u32::MAX) immediately
                // wake from MsgWaitForMultipleObjectsEx and drain background controller events.
                if let Ok(mut q) = shared.events.try_borrow_mut() {
                    if !matches!(q.back(), Some(HostEvent::Tick { dt_ms: 0 })) {
                        q.push_back(HostEvent::Tick { dt_ms: 0 });
                    }
                }
                0
            }
            WM_SETCURSOR => {
                if (lparam as usize & 0xFFFF) == HTCLIENT {
                    let cur = LoadCursorW(null_mut(), IDC_ARROW);
                    if !cur.is_null() {
                        let _ = SetCursor(cur);
                        return 1;
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    unsafe extern "system" fn enum_monitor_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _lprc: *mut RECT,
        dw_data: LPARAM,
    ) -> BOOL {
        let out = &mut *(dw_data as *mut Vec<ScreenRect>);
        let mut info: MONITORINFO = zeroed();
        info.cb_size = size_of::<MONITORINFO>() as DWORD;
        if GetMonitorInfoW(hmon, &mut info) != 0 {
            let rc = info.rc_work;
            let w = rc.right - rc.left;
            let h = rc.bottom - rc.top;
            if w > 0 && h > 0 {
                out.push(ScreenRect::new(rc.left, rc.top, w, h));
            }
        }
        1
    }

    /// Native Win32 multi-window host managing `Main`, `Eq`, `Playlist`, and the Ghost overlay.
    ///
    /// Uses raw heap pointers (`Box::into_raw`) for `shared` and `tags` so synchronous re-entrant
    /// Win32 callbacks (`player_wnd_proc`) never alias a Rust `Box<T>` unique reference during
    /// `&mut self` Win32 calls.
    pub struct Win32Host {
        h_instance: HINSTANCE,
        shared: *mut SharedWndState,
        tags: [*mut WndTag; DockWindowId::COUNT],
        popup_tag: *mut WndTag,
        ghost_hwnd: HWND,
        ghost_dib: Option<DibBackbuffer>,
        ghost_visible: bool,
        main_always_on_top: bool,
        wake_alive: Arc<AtomicBool>,
        classes_registered: bool,
        tick_interval_ms: u32,
        tick_reset_needed: bool,
        trait_scale_quality: ScaleQuality,
        trait_scratch: BgraSurface,
    }

    impl Win32Host {
        /// Creates a new unmounted Win32 host (call `create_windows` to realize OS HWNDs).
        pub fn new() -> Self {
            enable_per_monitor_dpi_v2();
            // SAFETY: Passing NULL returns the module handle of the current executable.
            let h_instance = unsafe { GetModuleHandleW(null()) };
            let tb_name = encode_wide("TaskbarButtonCreated");
            // SAFETY: `tb_name` is NUL-terminated UTF-16.
            let taskbar_created_msg = unsafe { RegisterWindowMessageW(tb_name.as_ptr()) };
            let shared = Box::into_raw(Box::new(SharedWndState {
                slots: [
                    RefCell::new(WindowSlot::default()),
                    RefCell::new(WindowSlot::default()),
                    RefCell::new(WindowSlot::default()),
                    RefCell::new(WindowSlot::default()),
                    RefCell::new(WindowSlot::default()),
                ],
                popup_slot: RefCell::new(WindowSlot::default()),
                popup_transient: Cell::new(false),
                swallow_next_dock_left_up: Cell::new(false),
                events: RefCell::new(VecDeque::with_capacity(64)),
                taskbar_created_msg,
                pending_high_surrogate: RefCell::new(None),
            }));
            Self {
                h_instance,
                shared,
                tags: [null_mut(); DockWindowId::COUNT],
                popup_tag: null_mut(),
                ghost_hwnd: null_mut(),
                ghost_dib: None,
                ghost_visible: false,
                main_always_on_top: false,
                wake_alive: Arc::new(AtomicBool::new(false)),
                classes_registered: false,
                tick_interval_ms: 16,
                tick_reset_needed: false,
                trait_scale_quality: ScaleQuality::Smooth,
                trait_scratch: BgraSurface::new(0, 0),
            }
        }

        #[inline]
        fn shared(&self) -> &SharedWndState {
            // SAFETY: `self.shared` is allocated via `Box::into_raw` in `new()` and only freed
            // as the very last step of `Drop`; we exclusively create shared `&SharedWndState`
            // references (interior mutability via `RefCell`) so Win32 callbacks never alias `&mut`.
            unsafe { &*self.shared }
        }

        /// Returns the raw native `HWND` of the Main window as `u64` (e.g. for `ITaskbarList3`).
        pub fn main_hwnd(&self) -> u64 {
            let slot = self.shared().slots[DockWindowId::Main.index()].borrow();
            slot.hwnd as usize as u64
        }

        /// Returns `true` while the ghost overlay has a live `DIBSection` allocated.
        pub fn ghost_dib_allocated(&self) -> bool {
            self.ghost_dib.is_some()
        }

        /// Returns `true` while the owned Popup dialog/menu window has a live `DIBSection` allocated.
        pub fn popup_dib_allocated(&self) -> bool {
            self.shared().popup_slot.borrow().dib.is_some()
        }

        /// Returns `true` while dock window `win_id` has a live `DIBSection` allocated.
        pub fn window_dib_allocated(&self, win_id: DockWindowId) -> bool {
            self.shared().slots[win_id.index()].borrow().dib.is_some()
        }

        /// Returns the backing `DIBSection` byte size for dock window `win_id` (`0` when hidden/released).
        pub fn window_dib_bytes(&self, win_id: DockWindowId) -> usize {
            self.shared().slots[win_id.index()]
                .borrow()
                .dib
                .as_ref()
                .map_or(0, |d| (d.width as usize).saturating_mul(d.height as usize).saturating_mul(4))
        }

        /// Returns a thread-safe `Send + Sync + Clone` wakeup handle bound to `Main`.
        pub fn wake_handle(&self) -> HostWakeHandle {
            let hwnd = self.shared().slots[DockWindowId::Main.index()].borrow().hwnd;
            HostWakeHandle::from_raw(hwnd as isize, Arc::clone(&self.wake_alive))
        }

        /// Reads plain Unicode text (`CF_UNICODETEXT`) from the Win32 clipboard.
        pub fn get_clipboard_text(&self) -> Option<String> {
            let owner = self.shared().slots[DockWindowId::Main.index()].borrow().hwnd;
            // SAFETY: Paired OpenClipboard / CloseClipboard via ClipboardGuard; GlobalLock /
            // GlobalUnlock paired and bounded by GlobalSize.
            unsafe {
                if OpenClipboard(owner) == 0 {
                    return None;
                }
                let _guard = ClipboardGuard;
                let handle = GetClipboardData(CF_UNICODETEXT);
                if handle.is_null() {
                    return None;
                }
                let byte_len = GlobalSize(handle);
                let max_units = byte_len / 2;
                if max_units == 0 {
                    return None;
                }
                let ptr = GlobalLock(handle) as *const u16;
                if ptr.is_null() {
                    return None;
                }
                let slice = std::slice::from_raw_parts(ptr, max_units);
                let text = decode_utf16_nul_terminated(slice);
                let _ = GlobalUnlock(handle);
                Some(text)
            }
        }

        /// Writes plain Unicode text (`CF_UNICODETEXT`) to the Win32 clipboard, freeing the
        /// global buffer cleanly on any error path.
        pub fn set_clipboard_text(&mut self, text: &str) -> bool {
            let wide = encode_wide(text);
            let Some(byte_len) = wide.len().checked_mul(size_of::<u16>()) else {
                return false;
            };
            let owner = self.shared().slots[DockWindowId::Main.index()].borrow().hwnd;
            // SAFETY: Allocates GMEM_MOVEABLE memory, copies NUL-terminated UTF-16, unlocks,
            // transfers ownership to Windows on successful SetClipboardData, or frees on failure.
            unsafe {
                let h_mem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
                if h_mem.is_null() {
                    return false;
                }
                let ptr = GlobalLock(h_mem) as *mut u16;
                if ptr.is_null() {
                    let _ = GlobalFree(h_mem);
                    return false;
                }
                std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                let _ = GlobalUnlock(h_mem);

                if OpenClipboard(owner) == 0 {
                    let _ = GlobalFree(h_mem);
                    return false;
                }
                let _guard = ClipboardGuard;
                if EmptyClipboard() == 0 {
                    let _ = GlobalFree(h_mem);
                    return false;
                }
                if SetClipboardData(CF_UNICODETEXT, h_mem).is_null() {
                    let _ = GlobalFree(h_mem);
                    return false;
                }
                true
            }
        }

        /// Captures mouse input on the owned Popup window (e.g. while dragging a popup titlebar).
        pub fn set_popup_capture(&mut self) {
            let hwnd = self.shared().popup_slot.borrow().hwnd;
            if !hwnd.is_null() {
                // SAFETY: `hwnd` is owned by this thread.
                unsafe {
                    let _ = SetCapture(hwnd);
                }
            }
        }

        /// Marks whether the currently open Popup is a transient context menu (enables native
        /// Windows `MA_ACTIVATEANDEAT` click-swallow when dismissed by an outside left-click).
        pub fn set_popup_transient(&mut self, transient: bool) {
            self.shared().popup_transient.set(transient);
            if !transient {
                self.shared().swallow_next_dock_left_up.set(false);
            }
        }

        /// Moves keyboard focus to the owned Popup window if visible.
        pub fn focus_popup(&mut self) {
            let hwnd = self.shared().popup_slot.borrow().hwnd;
            if !hwnd.is_null() {
                // SAFETY: `hwnd` is a live window owned by this thread.
                unsafe {
                    let _ = SetFocus(hwnd);
                }
            }
        }

        fn ensure_popup_window(&mut self) -> Result<HWND, HostError> {
            {
                let existing = self.shared().popup_slot.borrow().hwnd;
                if !existing.is_null() {
                    return Ok(existing);
                }
            }
            self.register_classes()?;
            let main_owner = self.shared().slots[DockWindowId::Main.index()].borrow().hwnd;
            let cls = encode_wide(CLASS_TOOL);
            let title = encode_wide("Astoria Dialog");
            let mut ex_style = WS_EX_TOOLWINDOW;
            if self.main_always_on_top {
                ex_style |= WS_EX_TOPMOST;
            }
            let style = WS_POPUP | WS_CLIPCHILDREN;

            let tag_ptr = Box::into_raw(Box::new(WndTag {
                state: self.shared as *const SharedWndState,
                target: SurfaceTarget::Popup,
            }));
            self.popup_tag = tag_ptr;

            // SAFETY: `tag_ptr` was allocated via `Box::into_raw` and lives until `Drop`
            // destroys the HWND and reclaims `popup_tag`, or on immediate error cleanup below.
            let hwnd = unsafe {
                CreateWindowExW(
                    ex_style,
                    cls.as_ptr(),
                    title.as_ptr(),
                    style,
                    0,
                    0,
                    1,
                    1,
                    main_owner,
                    null_mut(),
                    self.h_instance,
                    tag_ptr as *mut c_void,
                )
            };
            if hwnd.is_null() {
                self.popup_tag = null_mut();
                // SAFETY: `CreateWindowExW` failed so no live HWND holds `tag_ptr`.
                unsafe {
                    drop(Box::from_raw(tag_ptr));
                }
                return Err(HostError::new(format!(
                    "CreateWindowExW failed for popup window (err={})",
                    unsafe { GetLastError() }
                )));
            }

            {
                let mut slot = self.shared().popup_slot.borrow_mut();
                slot.hwnd = hwnd;
                slot.dib = None;
                slot.width = 0;
                slot.height = 0;
                slot.visible = false;
                slot.tracking_mouse = false;
            }
            Ok(hwnd)
        }

        /// Shows or repositions the 4th owned Popup dialog/menu window and renders `surface`
        /// into its `DIBSection`.
        pub fn show_popup(
            &mut self,
            rect: ScreenRect,
            surface: &BgraSurface,
            quality: ScaleQuality,
        ) -> Result<(), HostError> {
            let hwnd = self.ensure_popup_window()?;
            let target_w = rect.w.max(1) as u32;
            let target_h = rect.h.max(1) as u32;

            // Phase 1: allocate/resize DIB and rasterize while releasing RefCell BEFORE Win32
            // window positioning calls (which may synchronously send WM_PAINT / WM_ACTIVATE).
            let (was_visible, mem_dc) = {
                let mut slot = self.shared().popup_slot.borrow_mut();
                if slot.width != target_w || slot.height != target_h || slot.dib.is_none() {
                    slot.dib = Some(DibBackbuffer::new(target_w, target_h)?);
                    slot.width = target_w;
                    slot.height = target_h;
                }
                let dc = {
                    let dib = slot
                        .dib
                        .as_mut()
                        .ok_or_else(|| HostError::new("popup DIBSection is not initialized"))?;
                    if surface.width > 0 && surface.height > 0 {
                        let _ = scale_dirty_rect(
                            surface,
                            surface.bounds(),
                            dib.as_mut_slice(),
                            target_w,
                            target_h,
                            quality,
                        );
                    } else {
                        dib.as_mut_slice().fill(0);
                    }
                    dib.dc
                };
                let prev_vis = slot.visible;
                slot.visible = true;
                (prev_vis, dc)
            };

            // Phase 2: position/show above Main/EQ/Playlist with zero RefCell borrows held.
            let insert_after = if self.main_always_on_top {
                HWND_TOPMOST
            } else {
                HWND_TOP
            };
            let flags = if was_visible {
                SWP_SHOWWINDOW | SWP_NOACTIVATE
            } else {
                SWP_SHOWWINDOW
            };
            // SAFETY: `hwnd` is a valid owned popup window; `mem_dc` owns its live DIBSection.
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    insert_after,
                    rect.x,
                    rect.y,
                    target_w as i32,
                    target_h as i32,
                    flags,
                );
                if !was_visible {
                    let _ = SetFocus(hwnd);
                }
                let win_dc = GetDC(hwnd);
                if !win_dc.is_null() {
                    let _ = BitBlt(
                        win_dc,
                        0,
                        0,
                        target_w as i32,
                        target_h as i32,
                        mem_dc,
                        0,
                        0,
                        SRCCOPY,
                    );
                    let _ = ReleaseDC(hwnd, win_dc);
                }
            }
            Ok(())
        }

        /// Presents ONLY `dirty` from `surface` into the active Popup window's `DIBSection`.
        pub fn present_popup_dirty(
            &mut self,
            surface: &BgraSurface,
            dirty: DirtyRect,
            quality: ScaleQuality,
        ) -> Result<(), HostError> {
            if dirty.is_empty() {
                return Ok(());
            }
            let mut slot = self.shared().popup_slot.borrow_mut();
            let hwnd = slot.hwnd;
            if hwnd.is_null() || !slot.visible {
                return Ok(());
            }
            let dib = slot
                .dib
                .as_mut()
                .ok_or_else(|| HostError::new("popup DIBSection is not initialized"))?;
            let dib_w = dib.width;
            let dib_h = dib.height;
            let mem_dc = dib.dc;

            let dst_dirty =
                scale_dirty_rect(surface, dirty, dib.as_mut_slice(), dib_w, dib_h, quality);
            if dst_dirty.is_empty() {
                return Ok(());
            }

            // SAFETY: Paired GetDC / ReleaseDC over live popup HWND and DIB DC.
            unsafe {
                let win_dc = GetDC(hwnd);
                if !win_dc.is_null() {
                    let _ = BitBlt(
                        win_dc,
                        dst_dirty.x as i32,
                        dst_dirty.y as i32,
                        dst_dirty.w as i32,
                        dst_dirty.h as i32,
                        mem_dc,
                        dst_dirty.x as i32,
                        dst_dirty.y as i32,
                        SRCCOPY,
                    );
                    let _ = ReleaseDC(hwnd, win_dc);
                }
            }
            Ok(())
        }

        /// Hides the owned Popup window and IMMEDIATELY frees its `DIBSection` (0 MB idle RAM).
        pub fn hide_popup(&mut self) {
            self.shared().popup_transient.set(false);
            let (hwnd, was_visible) = {
                let mut slot = self.shared().popup_slot.borrow_mut();
                let h = slot.hwnd;
                let vis = slot.visible;
                slot.visible = false;
                slot.tracking_mouse = false;
                slot.width = 0;
                slot.height = 0;
                // Immediately release the backing DIBSection for 0 MB idle memory.
                slot.dib = None;
                (h, vis)
            };
            if !hwnd.is_null() && was_visible {
                // SAFETY: `hwnd` is a live window owned by this host; no RefCell borrows held.
                unsafe {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
            }
        }

        /// Sets the `PlatformHost::present_dirty_rect` resampling quality.
        pub fn set_default_scale_quality(&mut self, quality: ScaleQuality) {
            self.trait_scale_quality = quality;
        }

        /// Sets the periodic `HostEvent::Tick` interval in milliseconds (`u32::MAX` sleeps
        /// indefinitely until OS input or `wake()`; finite values clamp to `>= 1` to avoid
        /// zero-timeout busy-spin).
        pub fn set_tick_interval_ms(&mut self, ms: u32) {
            let clamped = if ms == u32::MAX { u32::MAX } else { ms.max(1) };
            if self.tick_interval_ms == u32::MAX && clamped != u32::MAX {
                self.tick_reset_needed = true;
            }
            self.tick_interval_ms = clamped;
        }

        /// Returns the configured tick interval in milliseconds (`u32::MAX` when idle).
        pub fn tick_interval_ms(&self) -> u32 {
            self.tick_interval_ms
        }

        #[cfg(test)]
        pub(crate) fn tick_reset_needed(&self) -> bool {
            self.tick_reset_needed
        }

        /// Posts `WM_APP_WAKE` to `Main` to wake `MsgWaitForMultipleObjectsEx` immediately.
        pub fn wake(&self) {
            let hwnd = self.shared().slots[DockWindowId::Main.index()].borrow().hwnd;
            if !hwnd.is_null() {
                // SAFETY: `hwnd` is a live window owned by this host.
                unsafe {
                    let _ = PostMessageW(hwnd, WM_APP_WAKE, 0, 0);
                }
            }
        }

        /// Returns the per-monitor DPI scale factor for `win_id` (`1.0` at 96 DPI).
        pub fn dpi_scale_for(&self, win_id: DockWindowId) -> f32 {
            let hwnd = self.shared().slots[win_id.index()].borrow().hwnd;
            query_dpi_for_window(hwnd)
        }

        /// Returns `true` if the primary mouse button is currently depressed (honoring
        /// Windows left-handed `SM_SWAPBUTTON`).
        pub fn is_primary_mouse_down(&self) -> bool {
            // SAFETY: Win32 state query calls with no pointers.
            unsafe {
                let swapped = GetSystemMetrics(SM_SWAPBUTTON) != 0;
                let vk = if swapped { VK_RBUTTON } else { VK_LBUTTON };
                (GetAsyncKeyState(vk) as u16 & 0x8000) != 0
            }
        }

        /// Returns current ground-truth virtual-desktop cursor position via `GetCursorPos`.
        pub fn cursor_screen_pos(&self) -> Option<(i32, i32)> {
            let mut pt = POINT { x: 0, y: 0 };
            // SAFETY: `pt` is a valid writable stack struct.
            let ok = unsafe { GetCursorPos(&mut pt) };
            if ok != 0 {
                Some((pt.x, pt.y))
            } else {
                None
            }
        }

        /// Explicitly captures mouse input on `win_id`.
        pub fn set_capture(&mut self, win_id: DockWindowId) {
            let hwnd = self.shared().slots[win_id.index()].borrow().hwnd;
            if !hwnd.is_null() {
                // SAFETY: `hwnd` is owned by this thread.
                unsafe {
                    let _ = SetCapture(hwnd);
                }
            }
        }

        /// Releases any active Win32 mouse capture.
        pub fn release_capture(&mut self) {
            // SAFETY: Safe to call even when no window has capture.
            unsafe {
                let _ = ReleaseCapture();
            }
        }

        /// Minimizes `win_id` (minimizing `Main` automatically minimizes owned `Eq`/`Playlist`).
        pub fn minimize_window(&mut self, win_id: DockWindowId) {
            let hwnd = self.shared().slots[win_id.index()].borrow().hwnd;
            if !hwnd.is_null() {
                // SAFETY: `hwnd` is a live top-level window owned by this host.
                unsafe {
                    let _ = ShowWindow(hwnd, SW_MINIMIZE);
                }
            }
        }

        /// Scales ONLY `src_dirty` from `src_surface` directly into the window's persistent
        /// `DIBSection` (zero heap allocations) and blits ONLY `dst_dirty` to the window DC.
        pub fn present_dirty_rect(
            &mut self,
            win_id: DockWindowId,
            src_surface: &BgraSurface,
            src_dirty: DirtyRect,
            quality: ScaleQuality,
        ) -> Result<(), HostError> {
            if src_dirty.is_empty() {
                return Ok(());
            }
            let mut slot = self.shared().slots[win_id.index()].borrow_mut();
            let hwnd = slot.hwnd;
            if hwnd.is_null() {
                return Err(HostError::new("window has not been created"));
            }
            let target_w = slot.width.max(1);
            let target_h = slot.height.max(1);
            let need_dib = match slot.dib {
                Some(ref d) => d.width != target_w || d.height != target_h,
                None => true,
            };
            if need_dib {
                slot.dib = Some(DibBackbuffer::new(target_w, target_h)?);
            }
            let dib = slot
                .dib
                .as_mut()
                .ok_or_else(|| HostError::new("window DIBSection is not initialized"))?;
            let dib_w = dib.width;
            let dib_h = dib.height;
            let mem_dc = dib.dc;

            let dst_dirty =
                scale_dirty_rect(src_surface, src_dirty, dib.as_mut_slice(), dib_w, dib_h, quality);
            if dst_dirty.is_empty() {
                return Ok(());
            }

            // SAFETY: `GetDC` and `ReleaseDC` are strictly paired; `mem_dc` owns the active DIB.
            unsafe {
                let win_dc = GetDC(hwnd);
                if !win_dc.is_null() {
                    let _ = BitBlt(
                        win_dc,
                        dst_dirty.x as i32,
                        dst_dirty.y as i32,
                        dst_dirty.w as i32,
                        dst_dirty.h as i32,
                        mem_dc,
                        dst_dirty.x as i32,
                        dst_dirty.y as i32,
                        SRCCOPY,
                    );
                    let _ = ReleaseDC(hwnd, win_dc);
                }
            }
            Ok(())
        }

        /// Atomically resizes DIB backbuffers as needed and applies all position, size, and
        /// visibility updates in a single `BeginDeferWindowPos` transaction.
        pub fn defer_move_resize(
            &mut self,
            updates: &[(DockWindowId, ScreenRect, bool)],
        ) -> Result<(), HostError> {
            let mut mapped = [(DockWindowId::Main, ScreenRect::default(), None); DockWindowId::COUNT];
            let count = updates.len().min(DockWindowId::COUNT);
            for i in 0..count {
                let (id, rect, visible) = updates[i];
                mapped[i] = (id, rect, Some(visible));
            }
            self.apply_defer_move_resize(&mapped[..count])
        }

        /// Toggles OS always-on-top z-order across all five dock windows and any open popup.
        pub fn set_always_on_top(&mut self, on_top: bool) {
            self.main_always_on_top = on_top;
            let insert_after = if on_top {
                (-1isize) as HWND // HWND_TOPMOST
            } else {
                (-2isize) as HWND // HWND_NOTOPMOST
            };
            let mut hwnds: Vec<HWND> = DockWindowId::ALL
                .iter()
                .filter_map(|&id| {
                    let h = self.shared().slots[id.index()].borrow().hwnd;
                    if h.is_null() { None } else { Some(h) }
                })
                .collect();
            let pop_h = self.shared().popup_slot.borrow().hwnd;
            if !pop_h.is_null() {
                hwnds.push(pop_h);
            }
            for hwnd in hwnds {
                // SAFETY: Live top-level HWND owned by this host.
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        insert_after,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
            }
        }

        fn register_classes(&mut self) -> Result<(), HostError> {
            if self.classes_registered {
                return Ok(());
            }
            let register_one =
                |name: &str, style: UINT, proc: WndProc| -> Result<(), HostError> {
                    let wide = encode_wide(name);
                    // SAFETY: All pointers live through `RegisterClassExW`; `hbr_background` is NULL
                    // so Windows never erases the window with white flashes.
                    unsafe {
                        let cursor = LoadCursorW(null_mut(), IDC_ARROW);
                        let wc = WNDCLASSEXW {
                            cb_size: size_of::<WNDCLASSEXW>() as UINT,
                            style,
                            lpfn_wnd_proc: proc,
                            cb_cls_extra: 0,
                            cb_wnd_extra: 0,
                            h_instance: self.h_instance,
                            h_icon: null_mut(),
                            h_cursor: cursor,
                            hbr_background: null_mut(),
                            lpsz_menu_name: null(),
                            lpsz_class_name: wide.as_ptr(),
                            h_icon_sm: null_mut(),
                        };
                        let atom = RegisterClassExW(&wc);
                        if atom == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                            return Err(HostError::new(format!(
                                "RegisterClassExW failed for {name} (err={})",
                                GetLastError()
                            )));
                        }
                    }
                    Ok(())
                };

            register_one(CLASS_MAIN, CS_DBLCLKS, player_wnd_proc)?;
            register_one(CLASS_TOOL, CS_DBLCLKS, player_wnd_proc)?;
            register_one(CLASS_GHOST, 0, ghost_wnd_proc)?;
            self.classes_registered = true;
            Ok(())
        }

        fn apply_defer_move_resize(
            &mut self,
            updates: &[(DockWindowId, ScreenRect, Option<bool>)],
        ) -> Result<(), HostError> {
            if updates.is_empty() {
                return Ok(());
            }

            // Phase 1: resize DIB backbuffers for visible windows and collect Win32 parameters
            // while releasing all RefCell borrows BEFORE invoking DeferWindowPos/SetWindowPos
            // (which may synchronously deliver WM_PAINT to wnd_proc). Hidden windows immediately
            // release (or skip allocating) their DIBSection for 0 MB idle GDI memory.
            struct PendingMove {
                hwnd: HWND,
                rect: ScreenRect,
                flags: UINT,
            }
            let mut batch: Vec<PendingMove> = Vec::with_capacity(updates.len());
            let mut release_after_hide: Vec<DockWindowId> = Vec::new();

            for &(id, rect, vis_opt) in updates {
                let mut slot = self.shared().slots[id.index()].borrow_mut();
                if slot.hwnd.is_null() {
                    continue;
                }
                let target_w = rect.w.max(1) as u32;
                let target_h = rect.h.max(1) as u32;
                let was_visible = slot.visible;
                let next_visible = vis_opt.unwrap_or(was_visible);

                slot.width = target_w;
                slot.height = target_h;

                if next_visible {
                    let need_dib = match slot.dib {
                        Some(ref d) => d.width != target_w || d.height != target_h,
                        None => true,
                    };
                    if need_dib {
                        slot.dib = Some(DibBackbuffer::new(target_w, target_h)?);
                    }
                } else if !was_visible {
                    slot.dib = None;
                } else {
                    release_after_hide.push(id);
                }

                let mut flags = SWP_NOZORDER | SWP_NOACTIVATE;
                if let Some(vis) = vis_opt {
                    if vis && !was_visible {
                        flags |= SWP_SHOWWINDOW;
                        slot.visible = true;
                    } else if !vis && was_visible {
                        flags |= SWP_HIDEWINDOW;
                        slot.visible = false;
                    }
                }
                batch.push(PendingMove {
                    hwnd: slot.hwnd,
                    rect: ScreenRect::new(rect.x, rect.y, target_w as i32, target_h as i32),
                    flags,
                });
            }

            if batch.is_empty() {
                return Ok(());
            }

            // Phase 2: atomic multi-window transaction with zero RefCell borrows held.
            // SAFETY: Every HWND in `batch` is a live top-level popup window owned by this host.
            unsafe {
                let mut hdwp = BeginDeferWindowPos(batch.len() as i32);
                let mut ok = !hdwp.is_null();
                if ok {
                    for item in &batch {
                        hdwp = DeferWindowPos(
                            hdwp,
                            item.hwnd,
                            null_mut(),
                            item.rect.x,
                            item.rect.y,
                            item.rect.w,
                            item.rect.h,
                            item.flags,
                        );
                        if hdwp.is_null() {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok {
                    if EndDeferWindowPos(hdwp) == 0 {
                        ok = false;
                    }
                }
                if !ok {
                    for item in &batch {
                        let _ = SetWindowPos(
                            item.hwnd,
                            null_mut(),
                            item.rect.x,
                            item.rect.y,
                            item.rect.w,
                            item.rect.h,
                            item.flags,
                        );
                    }
                }
            }

            // Phase 3: drop DIBSections for newly hidden windows after SWP_HIDEWINDOW completes.
            for id in release_after_hide {
                let mut slot = self.shared().slots[id.index()].borrow_mut();
                if !slot.visible {
                    slot.dib = None;
                }
            }

            Ok(())
        }

        fn ensure_ghost_window(&mut self) -> Result<HWND, HostError> {
            if !self.ghost_hwnd.is_null() {
                return Ok(self.ghost_hwnd);
            }
            self.register_classes()?;
            let cls = encode_wide(CLASS_GHOST);
            let title = encode_wide("Astoria Ghost");
            let ex_style = WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE;
            // SAFETY: Class is registered; creates a hidden layered topmost click-through overlay.
            let hwnd = unsafe {
                CreateWindowExW(
                    ex_style,
                    cls.as_ptr(),
                    title.as_ptr(),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    null_mut(),
                    null_mut(),
                    self.h_instance,
                    null_mut(),
                )
            };
            if hwnd.is_null() {
                return Err(HostError::new("CreateWindowExW failed for ghost overlay"));
            }
            self.ghost_hwnd = hwnd;
            Ok(hwnd)
        }
    }

    impl Default for Win32Host {
        fn default() -> Self {
            Self::new()
        }
    }

    impl PlatformHost for Win32Host {
        fn create_windows(&mut self, configs: &[WindowCreateConfig]) -> Result<(), HostError> {
            self.register_classes()?;

            // Order Main first so Eq and Playlist can be owned by Main (zero duplicate taskbar icons).
            let mut ordered: Vec<WindowCreateConfig> = Vec::with_capacity(configs.len());
            for &cfg in configs {
                if cfg.id == DockWindowId::Main {
                    ordered.push(cfg);
                }
            }
            for &cfg in configs {
                if cfg.id != DockWindowId::Main {
                    ordered.push(cfg);
                }
            }

            for cfg in ordered {
                let idx = cfg.id.index();
                if !self.shared().slots[idx].borrow().hwnd.is_null() {
                    continue;
                }

                let w = cfg.rect.w.max(1) as u32;
                let h = cfg.rect.h.max(1) as u32;
                // Allocate DIBSection lazily: hidden windows keep 0 bytes of GDI memory until shown.
                let dib = if cfg.visible {
                    Some(DibBackbuffer::new(w, h)?)
                } else {
                    None
                };

                let main_owner = if cfg.id == DockWindowId::Main {
                    null_mut()
                } else {
                    self.shared().slots[DockWindowId::Main.index()].borrow().hwnd
                };

                let (cls_name, title_str, style, mut ex_style) = match cfg.id {
                    DockWindowId::Main => (
                        CLASS_MAIN,
                        "Astoria",
                        WS_POPUP | WS_CLIPCHILDREN | WS_MINIMIZEBOX | WS_SYSMENU,
                        WS_EX_APPWINDOW,
                    ),
                    DockWindowId::Eq => (
                        CLASS_TOOL,
                        "Astoria Equalizer",
                        WS_POPUP | WS_CLIPCHILDREN,
                        WS_EX_TOOLWINDOW,
                    ),
                    DockWindowId::Playlist => (
                        CLASS_TOOL,
                        "Astoria Playlist",
                        WS_POPUP | WS_CLIPCHILDREN,
                        WS_EX_TOOLWINDOW,
                    ),
                    DockWindowId::Lyrics => (
                        CLASS_TOOL,
                        "Astoria Lyrics",
                        WS_POPUP | WS_CLIPCHILDREN,
                        WS_EX_TOOLWINDOW,
                    ),
                    DockWindowId::Options => (
                        CLASS_TOOL,
                        "Astoria Options",
                        WS_POPUP | WS_CLIPCHILDREN,
                        WS_EX_TOOLWINDOW,
                    ),
                };
                if cfg.always_on_top {
                    ex_style |= WS_EX_TOPMOST;
                }

                // Allocate via `Box::into_raw` so no `Box` unique reference is ever moved or
                // retagged while Win32 holds the raw pointer in `GWLP_USERDATA`.
                let tag_ptr = Box::into_raw(Box::new(WndTag {
                    state: self.shared as *const SharedWndState,
                    target: SurfaceTarget::Dock(cfg.id),
                }));
                self.tags[idx] = tag_ptr;

                let cls_w = encode_wide(cls_name);
                let title_w = encode_wide(title_str);

                // SAFETY: `tag_ptr` was created with `Box::into_raw` and remains valid until
                // freed via `Box::from_raw` on failure here or in `Drop` after `DestroyWindow`.
                let hwnd = unsafe {
                    CreateWindowExW(
                        ex_style,
                        cls_w.as_ptr(),
                        title_w.as_ptr(),
                        style,
                        cfg.rect.x,
                        cfg.rect.y,
                        w as i32,
                        h as i32,
                        main_owner,
                        null_mut(),
                        self.h_instance,
                        tag_ptr as *mut c_void,
                    )
                };
                if hwnd.is_null() {
                    self.tags[idx] = null_mut();
                    // SAFETY: `CreateWindowExW` failed so no live HWND holds `tag_ptr`.
                    unsafe {
                        drop(Box::from_raw(tag_ptr));
                    }
                    return Err(HostError::new(format!(
                        "CreateWindowExW failed for {:?} (err={})",
                        cfg.id,
                        unsafe { GetLastError() }
                    )));
                }

                {
                    let mut slot = self.shared().slots[idx].borrow_mut();
                    slot.hwnd = hwnd;
                    slot.dib = dib;
                    slot.width = w;
                    slot.height = h;
                    slot.visible = cfg.visible;
                    slot.tracking_mouse = false;
                }
                if cfg.id == DockWindowId::Main {
                    self.main_always_on_top = cfg.always_on_top;
                    self.wake_alive.store(true, Ordering::Release);
                }

                // Enable drag-and-drop (.wsz skins + audio files) on all 3 windows.
                // SAFETY: `hwnd` is a valid live window.
                unsafe {
                    DragAcceptFiles(hwnd, 1);
                    if cfg.visible {
                        let cmd = if cfg.id == DockWindowId::Main {
                            SW_SHOWNORMAL
                        } else {
                            SW_SHOWNOACTIVATE
                        };
                        let _ = ShowWindow(hwnd, cmd);
                    }
                }
            }

            // Realize hidden layered ghost window (with 0-byte DIB until first drag).
            let _ = self.ensure_ghost_window()?;
            Ok(())
        }

        fn present_dirty_rect(
            &mut self,
            window: DockWindowId,
            pixels: &[u32],
            surface_w: u32,
            surface_h: u32,
            dirty: DirtyRect,
        ) -> Result<(), HostError> {
            if dirty.is_empty() || surface_w == 0 || surface_h == 0 {
                return Ok(());
            }
            let expected = (surface_w as usize).saturating_mul(surface_h as usize);
            if pixels.len() < expected {
                return Err(HostError::new("pixel buffer smaller than surface_w * surface_h"));
            }

            // Zero-allocation 1:1 fast path when source matches DIB dimensions.
            let same_size = {
                let slot = self.shared().slots[window.index()].borrow();
                slot.width == surface_w && slot.height == surface_h
            };
            if same_size {
                let mut slot = self.shared().slots[window.index()].borrow_mut();
                let hwnd = slot.hwnd;
                if hwnd.is_null() {
                    return Err(HostError::new("window has not been created"));
                }
                let need_dib = match slot.dib {
                    Some(ref d) => d.width != surface_w || d.height != surface_h,
                    None => true,
                };
                if need_dib {
                    slot.dib = Some(DibBackbuffer::new(surface_w, surface_h)?);
                }
                let dib = slot
                    .dib
                    .as_mut()
                    .ok_or_else(|| HostError::new("window DIBSection is not initialized"))?;
                let clamped = dirty.intersect(DirtyRect::new(0, 0, surface_w, surface_h));
                if clamped.is_empty() {
                    return Ok(());
                }
                let stride = surface_w as usize;
                let mem_dc = dib.dc;
                let dst = dib.as_mut_slice();
                let x0 = clamped.x as usize;
                let rw = clamped.w as usize;
                for y in clamped.y as usize..clamped.bottom() as usize {
                    let off = y * stride + x0;
                    dst[off..off + rw].copy_from_slice(&pixels[off..off + rw]);
                }
                // SAFETY: Paired GetDC / ReleaseDC over live window and DIB DC.
                unsafe {
                    let win_dc = GetDC(hwnd);
                    if !win_dc.is_null() {
                        let _ = BitBlt(
                            win_dc,
                            clamped.x as i32,
                            clamped.y as i32,
                            clamped.w as i32,
                            clamped.h as i32,
                            mem_dc,
                            clamped.x as i32,
                            clamped.y as i32,
                            SRCCOPY,
                        );
                        let _ = ReleaseDC(hwnd, win_dc);
                    }
                }
                return Ok(());
            }

            // Scaled trait fallback reusing `self.trait_scratch` capacity (shrinking on resize-down).
            if self.trait_scratch.width != surface_w || self.trait_scratch.height != surface_h {
                let old_cap = self.trait_scratch.pixels.capacity();
                self.trait_scratch.resize_clear(surface_w, surface_h);
                if old_cap > expected.saturating_add(expected / 4) {
                    self.trait_scratch.pixels.shrink_to_fit();
                }
            }
            self.trait_scratch.pixels[..expected].copy_from_slice(&pixels[..expected]);
            let mut slot = self.shared().slots[window.index()].borrow_mut();
            let hwnd = slot.hwnd;
            if hwnd.is_null() {
                return Err(HostError::new("window has not been created"));
            }
            let target_w = slot.width.max(1);
            let target_h = slot.height.max(1);
            let need_dib = match slot.dib {
                Some(ref d) => d.width != target_w || d.height != target_h,
                None => true,
            };
            if need_dib {
                slot.dib = Some(DibBackbuffer::new(target_w, target_h)?);
            }
            let dib = slot
                .dib
                .as_mut()
                .ok_or_else(|| HostError::new("window DIBSection is not initialized"))?;
            let dib_w = dib.width;
            let dib_h = dib.height;
            let mem_dc = dib.dc;
            let dst_dirty = scale_dirty_rect(
                &self.trait_scratch,
                dirty,
                dib.as_mut_slice(),
                dib_w,
                dib_h,
                self.trait_scale_quality,
            );
            if !dst_dirty.is_empty() {
                // SAFETY: Paired GetDC / ReleaseDC over live window and DIB DC.
                unsafe {
                    let win_dc = GetDC(hwnd);
                    if !win_dc.is_null() {
                        let _ = BitBlt(
                            win_dc,
                            dst_dirty.x as i32,
                            dst_dirty.y as i32,
                            dst_dirty.w as i32,
                            dst_dirty.h as i32,
                            mem_dc,
                            dst_dirty.x as i32,
                            dst_dirty.y as i32,
                            SRCCOPY,
                        );
                        let _ = ReleaseDC(hwnd, win_dc);
                    }
                }
            }
            Ok(())
        }

        fn set_window_region(
            &mut self,
            window: DockWindowId,
            rects: Option<&[ScreenRect]>,
        ) -> Result<(), HostError> {
            let hwnd = self.shared().slots[window.index()].borrow().hwnd;
            if hwnd.is_null() {
                return Err(HostError::new("window has not been created"));
            }

            let Some(rect_slice) = rects else {
                // SAFETY: Passing NULL resets the window to its full rectangular region.
                unsafe {
                    let _ = SetWindowRgn(hwnd, null_mut(), 1);
                }
                return Ok(());
            };

            let words = pack_region_data_words(rect_slice);
            let rect_count = words[2];
            if rect_count == 0 {
                // Guard against empty mask hiding the entire window: restore full rect.
                unsafe {
                    let _ = SetWindowRgn(hwnd, null_mut(), 1);
                }
                return Ok(());
            }

            let byte_len = (words.len() * size_of::<u32>()) as DWORD;
            // SAFETY: `words` is 4-byte aligned with exact `RGNDATAHEADER + RECT[]` layout.
            // If `SetWindowRgn` succeeds (nonzero), the OS assumes ownership of `hrgn`;
            // if it fails (0), we delete `hrgn` immediately to guarantee zero GDI leaks.
            unsafe {
                let hrgn = ExtCreateRegion(null(), byte_len, words.as_ptr() as *const u8);
                if hrgn.is_null() {
                    return Err(HostError::new("ExtCreateRegion returned null"));
                }
                if SetWindowRgn(hwnd, hrgn, 1) == 0 {
                    let _ = DeleteObject(hrgn);
                    return Err(HostError::new("SetWindowRgn failed"));
                }
            }
            Ok(())
        }

        fn defer_move_resize(
            &mut self,
            updates: &[(DockWindowId, ScreenRect, Option<bool>)],
        ) -> Result<(), HostError> {
            self.apply_defer_move_resize(updates)
        }

        fn show_ghost_outline(&mut self, spec: &GhostOutlineSpec) -> Result<(), HostError> {
            let Some(bbox) = ghost_bounding_box(&spec.rects) else {
                return self.hide_ghost_outline();
            };
            let ghost_hwnd = self.ensure_ghost_window()?;
            let bw = bbox.w as u32;
            let bh = bbox.h as u32;

            let need_realloc = match self.ghost_dib {
                Some(ref d) => d.width != bw || d.height != bh,
                None => true,
            };
            if need_realloc {
                self.ghost_dib = Some(DibBackbuffer::new(bw, bh)?);
            }

            let dpi = self.dpi_scale_for(DockWindowId::Main);
            let dib = self
                .ghost_dib
                .as_mut()
                .ok_or_else(|| HostError::new("ghost DIBSection allocation failed"))?;
            rasterize_ghost_outline_into(spec, bbox, dpi, dib.as_mut_slice());

            let pt_dst = POINT {
                x: bbox.x,
                y: bbox.y,
            };
            let size = SIZE {
                cx: bbox.w,
                cy: bbox.h,
            };
            let pt_src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                blend_op: AC_SRC_OVER,
                blend_flags: 0,
                source_constant_alpha: 255,
                alpha_format: AC_SRC_ALPHA,
            };

            // SAFETY: Paired GetDC(NULL) / ReleaseDC(NULL, screen_dc) with premultiplied 32bpp DIB.
            unsafe {
                let screen_dc = GetDC(null_mut());
                let _ = UpdateLayeredWindow(
                    ghost_hwnd,
                    screen_dc,
                    &pt_dst,
                    &size,
                    dib.dc,
                    &pt_src,
                    0,
                    &blend,
                    ULW_ALPHA,
                );
                if !screen_dc.is_null() {
                    let _ = ReleaseDC(null_mut(), screen_dc);
                }
                if !self.ghost_visible {
                    let _ = SetWindowPos(
                        ghost_hwnd,
                        HWND_TOPMOST,
                        bbox.x,
                        bbox.y,
                        bbox.w,
                        bbox.h,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                    self.ghost_visible = true;
                }
            }
            Ok(())
        }

        fn hide_ghost_outline(&mut self) -> Result<(), HostError> {
            if !self.ghost_hwnd.is_null() && self.ghost_visible {
                // SAFETY: `ghost_hwnd` is a live window owned by this host.
                unsafe {
                    let _ = ShowWindow(self.ghost_hwnd, SW_HIDE);
                }
                self.ghost_visible = false;
            }
            // Immediately drop the ghost DIBSection so 0 MB stays allocated when not dragging.
            self.ghost_dib = None;
            Ok(())
        }

        fn monitor_work_areas(&self) -> Vec<ScreenRect> {
            let mut out: Vec<ScreenRect> = Vec::with_capacity(4);
            // SAFETY: `enum_monitor_proc` pushes into `out` synchronously before returning.
            unsafe {
                let _ = EnumDisplayMonitors(
                    null_mut(),
                    null(),
                    enum_monitor_proc,
                    &mut out as *mut Vec<ScreenRect> as LPARAM,
                );
            }
            if out.is_empty() {
                // SAFETY: Fallback to primary desktop screen dimensions.
                let w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(640);
                let h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(480);
                out.push(ScreenRect::new(0, 0, w, h));
            }
            out
        }

        fn set_window_title(
            &mut self,
            window: DockWindowId,
            title: &str,
        ) -> Result<(), HostError> {
            let hwnd = self.shared().slots[window.index()].borrow().hwnd;
            if hwnd.is_null() {
                return Err(HostError::new("window has not been created"));
            }
            let wide = encode_wide(title);
            // SAFETY: `wide` is NUL-terminated UTF-16.
            unsafe {
                let _ = SetWindowTextW(hwnd, wide.as_ptr());
            }
            Ok(())
        }

        fn main_hwnd(&self) -> u64 {
            Win32Host::main_hwnd(self)
        }

        fn wake_handle(&self) -> HostWakeHandle {
            Win32Host::wake_handle(self)
        }

        fn show_popup(
            &mut self,
            rect: ScreenRect,
            surface: &BgraSurface,
            quality: ScaleQuality,
        ) -> Result<(), HostError> {
            Win32Host::show_popup(self, rect, surface, quality)
        }

        fn present_popup_dirty(
            &mut self,
            surface: &BgraSurface,
            dirty: DirtyRect,
            quality: ScaleQuality,
        ) -> Result<(), HostError> {
            Win32Host::present_popup_dirty(self, surface, dirty, quality)
        }

        fn hide_popup(&mut self) {
            Win32Host::hide_popup(self);
        }

        fn get_clipboard_text(&self) -> Option<String> {
            Win32Host::get_clipboard_text(self)
        }

        fn set_clipboard_text(&mut self, text: &str) -> bool {
            Win32Host::set_clipboard_text(self, text)
        }

        fn run_event_loop<F>(&mut self, mut handler: F) -> Result<(), HostError>
        where
            F: FnMut(&mut Self, HostEvent) -> ControlFlow,
        {
            let mut last_tick = Instant::now();
            let mut drained: Vec<HostEvent> = Vec::with_capacity(32);

            loop {
                // 1. Drain all queued OS messages non-blockingly.
                let mut msg: MSG = unsafe { zeroed() };
                // SAFETY: Standard Win32 non-blocking message pump.
                while unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) } != 0 {
                    if msg.message == WM_QUIT {
                        return Ok(());
                    }
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        let _ = DispatchMessageW(&msg);
                    }
                }

                // 2. Drain queued HostEvents with consecutive MouseMove / PopupMouseMove coalescing.
                drained.clear();
                {
                    let mut q = self.shared().events.borrow_mut();
                    while let Some(ev) = q.pop_front() {
                        match ev {
                            HostEvent::MouseMove { window, .. } => {
                                if let Some(HostEvent::MouseMove {
                                    window: prev_win, ..
                                }) = drained.last()
                                {
                                    if *prev_win == window {
                                        *drained.last_mut().expect("non-empty") = ev;
                                        continue;
                                    }
                                }
                            }
                            HostEvent::PopupMouseMove { .. } => {
                                if matches!(drained.last(), Some(HostEvent::PopupMouseMove { .. })) {
                                    *drained.last_mut().expect("non-empty") = ev;
                                    continue;
                                }
                            }
                            _ => {}
                        }
                        drained.push(ev);
                    }
                }

                for ev in drained.drain(..) {
                    if handler(self, ev) == ControlFlow::Exit {
                        return Ok(());
                    }
                }

                // 3. Fire periodic animation/marquee tick if due, resetting `last_tick` cleanly
                //    when resuming from idle (`u32::MAX`) so elapsed time never jumps.
                if self.tick_reset_needed {
                    last_tick = Instant::now();
                    self.tick_reset_needed = false;
                }
                let interval = self.tick_interval_ms;
                if interval != u32::MAX {
                    let elapsed_ms = last_tick.elapsed().as_millis().min(u32::MAX as u128) as u32;
                    if elapsed_ms >= interval.max(1) {
                        last_tick = Instant::now();
                        if handler(self, HostEvent::Tick { dt_ms: elapsed_ms }) == ControlFlow::Exit
                        {
                            return Ok(());
                        }
                        continue;
                    }
                }

                // If handler actions generated new Win32 callbacks, pump immediately without sleeping.
                if !self.shared().events.borrow().is_empty() {
                    continue;
                }

                // 4. Sleep cleanly at 0% CPU until the next input message, WM_APP_WAKE, or tick deadline.
                if self.tick_reset_needed {
                    last_tick = Instant::now();
                    self.tick_reset_needed = false;
                }
                let wait_ms = if self.tick_interval_ms == u32::MAX {
                    INFINITE
                } else {
                    let el = last_tick.elapsed().as_millis() as u64;
                    (self.tick_interval_ms.max(1) as u64)
                        .saturating_sub(el)
                        .min((INFINITE - 1) as u64) as DWORD
                };

                // SAFETY: Zero kernel handles; wakes immediately on any thread queue input or timeout.
                unsafe {
                    let _ = MsgWaitForMultipleObjectsEx(
                        0,
                        null(),
                        wait_ms,
                        QS_ALLINPUT,
                        MWMO_INPUTAVAILABLE,
                    );
                }
            }
        }
    }

    impl Drop for Win32Host {
        fn drop(&mut self) {
            // 0. Mark external wake handles dead BEFORE destroying any HWND.
            self.wake_alive.store(false, Ordering::Release);

            // 1. Release ghost DIB and destroy ghost HWND first.
            self.ghost_dib = None;
            if !self.ghost_hwnd.is_null() {
                // SAFETY: Live window owned by this host.
                unsafe {
                    let _ = DestroyWindow(self.ghost_hwnd);
                }
                self.ghost_hwnd = null_mut();
                self.ghost_visible = false;
            }

            // 2. Detach GWLP_USERDATA and destroy owned Popup HWND before Main.
            let popup_hwnd = {
                let mut slot = self.shared().popup_slot.borrow_mut();
                let h = slot.hwnd;
                slot.hwnd = null_mut();
                slot.dib = None;
                slot.visible = false;
                h
            };
            if !popup_hwnd.is_null() {
                // SAFETY: Detach userdata pointer prior to DestroyWindow.
                unsafe {
                    set_window_userdata(popup_hwnd, 0);
                    let _ = DestroyWindow(popup_hwnd);
                }
            }

            // 3. Detach GWLP_USERDATA and destroy owned tool windows before Main so
            //    teardown callbacks can never dereference tags or shared state.
            for id in [
                DockWindowId::Options,
                DockWindowId::Lyrics,
                DockWindowId::Playlist,
                DockWindowId::Eq,
                DockWindowId::Main,
            ] {
                let hwnd = {
                    let mut slot = self.shared().slots[id.index()].borrow_mut();
                    let h = slot.hwnd;
                    slot.hwnd = null_mut();
                    slot.dib = None;
                    slot.visible = false;
                    h
                };
                if !hwnd.is_null() {
                    // SAFETY: Detach userdata pointer prior to DestroyWindow.
                    unsafe {
                        set_window_userdata(hwnd, 0);
                        let _ = DestroyWindow(hwnd);
                    }
                }
            }

            // 4. All 4 HWNDs are destroyed; reclaim all allocated WndTag pointers.
            let popup_tag_ptr = self.popup_tag;
            self.popup_tag = null_mut();
            if !popup_tag_ptr.is_null() {
                // SAFETY: Created via `Box::into_raw`, no live HWND references `popup_tag_ptr`.
                unsafe {
                    drop(Box::from_raw(popup_tag_ptr));
                }
            }
            for slot in &mut self.tags {
                let ptr = *slot;
                *slot = null_mut();
                if !ptr.is_null() {
                    // SAFETY: Created via `Box::into_raw`, no live HWND references `ptr`.
                    unsafe {
                        drop(Box::from_raw(ptr));
                    }
                }
            }

            // 5. Unregister classes cleanly if no other host owns active windows.
            if self.classes_registered {
                for name in [CLASS_GHOST, CLASS_TOOL, CLASS_MAIN] {
                    let wide = encode_wide(name);
                    // SAFETY: All HWNDs belonging to this host have been destroyed.
                    unsafe {
                        let _ = UnregisterClassW(wide.as_ptr(), self.h_instance);
                    }
                }
                self.classes_registered = false;
            }

            // 6. Reclaim SharedWndState LAST after all HWNDs and WndTags are gone.
            let shared_ptr = self.shared;
            self.shared = null_mut();
            if !shared_ptr.is_null() {
                // SAFETY: Created via `Box::into_raw` in `new()`, zero live references remain.
                unsafe {
                    drop(Box::from_raw(shared_ptr));
                }
            }
        }
    }
}

// ============================================================================
// Non-Windows Zero-Warning Stub
// ============================================================================

#[cfg(not(target_os = "windows"))]
mod imp {
    use crate::dock::{DockWindowId, ScreenRect};
    use crate::platform::{
        ControlFlow, GhostOutlineSpec, HostError, HostEvent, PlatformHost, WindowCreateConfig,
    };
    use crate::scaler::ScaleQuality;
    use crate::surface::{BgraSurface, DirtyRect};

    use super::HostWakeHandle;

    /// Cross-platform stub for `Win32Host` on non-Windows targets.
    pub struct Win32Host {
        tick_interval_ms: u32,
        tick_reset_needed: bool,
        trait_scale_quality: ScaleQuality,
    }

    impl Win32Host {
        pub fn new() -> Self {
            Self {
                tick_interval_ms: 16,
                tick_reset_needed: false,
                trait_scale_quality: ScaleQuality::Smooth,
            }
        }

        pub fn main_hwnd(&self) -> u64 {
            0
        }

        pub fn wake_handle(&self) -> HostWakeHandle {
            HostWakeHandle::noop()
        }

        pub fn ghost_dib_allocated(&self) -> bool {
            false
        }

        pub fn popup_dib_allocated(&self) -> bool {
            false
        }

        pub fn window_dib_allocated(&self, _win_id: DockWindowId) -> bool {
            false
        }

        pub fn window_dib_bytes(&self, _win_id: DockWindowId) -> usize {
            0
        }

        pub fn show_popup(
            &mut self,
            _rect: ScreenRect,
            _surface: &BgraSurface,
            _quality: ScaleQuality,
        ) -> Result<(), HostError> {
            Err(HostError::new("Win32Host is only supported on Windows"))
        }

        pub fn present_popup_dirty(
            &mut self,
            _surface: &BgraSurface,
            _dirty: DirtyRect,
            _quality: ScaleQuality,
        ) -> Result<(), HostError> {
            Err(HostError::new("Win32Host is only supported on Windows"))
        }

        pub fn hide_popup(&mut self) {}

        pub fn set_popup_transient(&mut self, _transient: bool) {}

        pub fn set_popup_capture(&mut self) {}

        pub fn focus_popup(&mut self) {}

        pub fn get_clipboard_text(&self) -> Option<String> {
            None
        }

        pub fn set_clipboard_text(&mut self, _text: &str) -> bool {
            false
        }

        pub fn set_default_scale_quality(&mut self, quality: ScaleQuality) {
            self.trait_scale_quality = quality;
        }

        pub fn set_always_on_top(&mut self, _on_top: bool) {}

        pub fn set_tick_interval_ms(&mut self, ms: u32) {
            let clamped = if ms == u32::MAX { u32::MAX } else { ms.max(1) };
            if self.tick_interval_ms == u32::MAX && clamped != u32::MAX {
                self.tick_reset_needed = true;
            }
            self.tick_interval_ms = clamped;
        }

        pub fn tick_interval_ms(&self) -> u32 {
            self.tick_interval_ms
        }

        #[cfg(test)]
        pub(crate) fn tick_reset_needed(&self) -> bool {
            self.tick_reset_needed
        }

        pub fn wake(&self) {}

        pub fn dpi_scale_for(&self, _win_id: DockWindowId) -> f32 {
            1.0
        }

        pub fn is_primary_mouse_down(&self) -> bool {
            false
        }

        pub fn cursor_screen_pos(&self) -> Option<(i32, i32)> {
            None
        }

        pub fn set_capture(&mut self, _win_id: DockWindowId) {}

        pub fn release_capture(&mut self) {}

        pub fn minimize_window(&mut self, _win_id: DockWindowId) {}

        pub fn present_dirty_rect(
            &mut self,
            _win_id: DockWindowId,
            _src_surface: &BgraSurface,
            _src_dirty: DirtyRect,
            _quality: ScaleQuality,
        ) -> Result<(), HostError> {
            let _ = (
                self.tick_interval_ms,
                self.tick_reset_needed,
                self.trait_scale_quality,
            );
            Err(HostError::new("Win32Host is only supported on Windows"))
        }

        pub fn defer_move_resize(
            &mut self,
            _updates: &[(DockWindowId, ScreenRect, bool)],
        ) -> Result<(), HostError> {
            Err(HostError::new("Win32Host is only supported on Windows"))
        }
    }

    impl Default for Win32Host {
        fn default() -> Self {
            Self::new()
        }
    }

    impl PlatformHost for Win32Host {
        fn create_windows(&mut self, _configs: &[WindowCreateConfig]) -> Result<(), HostError> {
            Err(HostError::new("Win32Host is only supported on Windows"))
        }

        fn present_dirty_rect(
            &mut self,
            _window: DockWindowId,
            _pixels: &[u32],
            _surface_w: u32,
            _surface_h: u32,
            _dirty: DirtyRect,
        ) -> Result<(), HostError> {
            Err(HostError::new("Win32Host is only supported on Windows"))
        }

        fn set_window_region(
            &mut self,
            _window: DockWindowId,
            _rects: Option<&[ScreenRect]>,
        ) -> Result<(), HostError> {
            Err(HostError::new("Win32Host is only supported on Windows"))
        }

        fn defer_move_resize(
            &mut self,
            _updates: &[(DockWindowId, ScreenRect, Option<bool>)],
        ) -> Result<(), HostError> {
            Err(HostError::new("Win32Host is only supported on Windows"))
        }

        fn show_ghost_outline(&mut self, _spec: &GhostOutlineSpec) -> Result<(), HostError> {
            Err(HostError::new("Win32Host is only supported on Windows"))
        }

        fn hide_ghost_outline(&mut self) -> Result<(), HostError> {
            Ok(())
        }

        fn monitor_work_areas(&self) -> Vec<ScreenRect> {
            vec![ScreenRect::new(0, 0, 1920, 1080)]
        }

        fn set_window_title(
            &mut self,
            _window: DockWindowId,
            _title: &str,
        ) -> Result<(), HostError> {
            Err(HostError::new("Win32Host is only supported on Windows"))
        }

        fn run_event_loop<F>(&mut self, _handler: F) -> Result<(), HostError>
        where
            F: FnMut(&mut Self, HostEvent) -> ControlFlow,
        {
            Err(HostError::new("Win32Host is only supported on Windows"))
        }
    }
}

pub use imp::Win32Host;

#[cfg(test)]
mod tests {
    use super::*;

    fn read_u32_le(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
    }

    fn read_i32_le(buf: &[u8], off: usize) -> i32 {
        i32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
    }

    #[test]
    fn rgndata_packing_header_bounds_and_rect_payload() {
        // Empty input produces a valid 32-byte RGNDATAHEADER with zero counts.
        let empty = pack_region_data(&[]);
        assert_eq!(empty.len(), 32);
        assert_eq!(read_u32_le(&empty, 0), 32); // dwSize
        assert_eq!(read_u32_le(&empty, 4), 1); // RDH_RECTANGLES
        assert_eq!(read_u32_le(&empty, 8), 0); // nCount
        assert_eq!(read_u32_le(&empty, 12), 0); // nRgnSize

        // Multi-rect slice with an empty rect filtered out.
        let rects = [
            ScreenRect::new(4, 0, 267, 14),
            ScreenRect::new(0, 0, 0, 10), // empty -> skipped
            ScreenRect::new(0, 14, 275, 102),
        ];
        let packed = pack_region_data(&rects);
        assert_eq!(packed.len(), 32 + 2 * 16);
        assert_eq!(read_u32_le(&packed, 0), 32);
        assert_eq!(read_u32_le(&packed, 4), 1);
        assert_eq!(read_u32_le(&packed, 8), 2);
        assert_eq!(read_u32_le(&packed, 12), 32);
        // Bounding box rcBound = { 0, 0, 275, 116 }
        assert_eq!(read_i32_le(&packed, 16), 0);
        assert_eq!(read_i32_le(&packed, 20), 0);
        assert_eq!(read_i32_le(&packed, 24), 275);
        assert_eq!(read_i32_le(&packed, 28), 116);
        // Rect 0: { 4, 0, 271, 14 }
        assert_eq!(read_i32_le(&packed, 32), 4);
        assert_eq!(read_i32_le(&packed, 36), 0);
        assert_eq!(read_i32_le(&packed, 40), 271);
        assert_eq!(read_i32_le(&packed, 44), 14);
        // Rect 1: { 0, 14, 275, 116 }
        assert_eq!(read_i32_le(&packed, 48), 0);
        assert_eq!(read_i32_le(&packed, 52), 14);
        assert_eq!(read_i32_le(&packed, 56), 275);
        assert_eq!(read_i32_le(&packed, 60), 116);
    }

    #[test]
    fn ghost_rasterizer_multi_rect_l_shape_premul_and_label() {
        let main = ScreenRect::new(100, 200, 275, 116);
        let pl = ScreenRect::new(100, 55, 275, 145);
        let eq = ScreenRect::new(375, 55, 275, 116);
        let spec = GhostOutlineSpec::new(
            vec![main, pl, eq],
            "176%",
            GhostOutlineSpec::DEFAULT_ACCENT_RGB,
        );

        let raster = rasterize_ghost_outline(&spec, 1.5).expect("valid ghost raster");
        assert_eq!(raster.bounds, ScreenRect::new(100, 55, 550, 261));
        assert_eq!(raster.pixels.len(), 550 * 261);

        let bw = raster.bounds.w as usize;
        // 1. Empty bottom-right L-shape cutout must remain 100% transparent (0).
        let cutout_px = raster.pixels[210 * bw + 450];
        assert_eq!(cutout_px, 0, "outside L-shape must be transparent");

        // 2. Top-left corners of all 3 docked rects must carry high-alpha accent border.
        let expected_border = premul_bgra(0xF2, 0xB7, 0x49, 248);
        assert_eq!(raster.pixels[0], expected_border); // Playlist (0, 0)
        assert_eq!(raster.pixels[275], expected_border); // EQ (275, 0)
        assert_eq!(raster.pixels[145 * bw], expected_border); // Main (0, 145)

        // 3. Interior of EQ well away from border/label has ~10% translucent tint.
        let expected_tint = premul_bgra(0xF2, 0xB7, 0x49, 26);
        assert_eq!(raster.pixels[50 * bw + 450], expected_tint);

        // 4. Pill label rendered crisp opaque white pixels inside Main.
        let text_px = premul_bgra(248, 250, 252, 255);
        assert!(
            raster.pixels.iter().any(|&px| px == text_px),
            "expected FONT_5X7 label glyphs inside ghost pill"
        );

        // 5. Every pixel MUST obey Win32 AC_SRC_ALPHA premultiplied alpha invariant (R,G,B <= A).
        for (idx, &px) in raster.pixels.iter().enumerate() {
            let a = (px >> 24) & 0xFF;
            let r = (px >> 16) & 0xFF;
            let g = (px >> 8) & 0xFF;
            let b = px & 0xFF;
            assert!(
                r <= a && g <= a && b <= a,
                "invalid premultiplied pixel at idx {idx}: rgba=({r},{g},{b},{a})"
            );
        }
    }

    #[test]
    fn tick_interval_clamps_zero_and_resets_after_idle() {
        let mut host = Win32Host::new();
        assert_eq!(host.tick_interval_ms(), 16);
        assert!(!host.tick_reset_needed());

        // Zero interval must clamp to >= 1 to prevent busy-spin.
        host.set_tick_interval_ms(0);
        assert_eq!(host.tick_interval_ms(), 1);
        assert!(!host.tick_reset_needed());

        // Transitioning to idle (u32::MAX) keeps tick_reset_needed false.
        host.set_tick_interval_ms(u32::MAX);
        assert_eq!(host.tick_interval_ms(), u32::MAX);
        assert!(!host.tick_reset_needed());

        // Transitioning from idle (u32::MAX) to a finite interval arms tick_reset_needed.
        host.set_tick_interval_ms(16);
        assert_eq!(host.tick_interval_ms(), 16);
        assert!(host.tick_reset_needed());
    }

    #[test]
    fn ghost_bounding_box_clamps_extreme_dimensions() {
        let huge = [
            ScreenRect::new(0, 0, 100, 100),
            ScreenRect::new(50_000, 40_000, 100, 100),
        ];
        let bbox = ghost_bounding_box(&huge).expect("clamped bbox");
        assert_eq!(bbox.w, MAX_GHOST_DIM);
        assert_eq!(bbox.h, MAX_GHOST_DIM);
        assert!(ghost_bounding_box(&[]).is_none());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn win32_host_real_lifecycle_region_defer_and_ghost_dib_release() {
        use crate::dock::DockWindowId;
        use crate::platform::{PlatformHost, WindowCreateConfig};
        use crate::scaler::ScaleQuality;
        use crate::surface::{BgraSurface, DirtyRect};

        let mut host = Win32Host::new();
        let configs = [
            WindowCreateConfig {
                id: DockWindowId::Main,
                rect: ScreenRect::new(40, 40, 275, 116),
                visible: false,
                always_on_top: false,
            },
            WindowCreateConfig {
                id: DockWindowId::Eq,
                rect: ScreenRect::new(40, 156, 275, 116),
                visible: false,
                always_on_top: false,
            },
            WindowCreateConfig {
                id: DockWindowId::Playlist,
                rect: ScreenRect::new(40, 272, 275, 145),
                visible: false,
                always_on_top: false,
            },
        ];
        host.create_windows(&configs).expect("create 3 native HWNDs");
        assert_ne!(host.main_hwnd(), 0);
        assert!(!host.monitor_work_areas().is_empty());
        assert!(host.dpi_scale_for(DockWindowId::Main) >= 0.5);
        assert!(!host.ghost_dib_allocated());

        // Apply notched SetWindowRgn and restore to None cleanly.
        let notched = [
            ScreenRect::new(4, 0, 267, 14),
            ScreenRect::new(0, 14, 275, 102),
        ];
        host.set_window_region(DockWindowId::Main, Some(&notched))
            .expect("apply ExtCreateRegion + SetWindowRgn");
        host.set_window_region(DockWindowId::Main, None)
            .expect("restore full region");

        // Atomic BeginDeferWindowPos resize + move.
        host.defer_move_resize(&[
            (DockWindowId::Main, ScreenRect::new(80, 80, 412, 174), false),
            (DockWindowId::Eq, ScreenRect::new(80, 254, 412, 174), false),
            (DockWindowId::Playlist, ScreenRect::new(80, 428, 412, 218), false),
        ])
        .expect("atomic defer_move_resize");

        // Dirty-rect scaled present directly into persistent DIBSection.
        let mut surf = BgraSurface::new(275, 116);
        surf.fill_rect(24, 43, 76, 16, crate::surface::rgb(0x3F, 0xD8, 0x8A));
        host.present_dirty_rect(
            DockWindowId::Main,
            &surf,
            DirtyRect::new(24, 43, 76, 16),
            ScaleQuality::Smooth,
        )
        .expect("present dirty rect");

        // Ghost overlay allocates DIB on show and IMMEDIATELY releases on hide.
        let ghost = GhostOutlineSpec::new(
            vec![
                ScreenRect::new(80, 80, 412, 174),
                ScreenRect::new(80, 254, 412, 174),
            ],
            "150%",
            GhostOutlineSpec::DEFAULT_ACCENT_RGB,
        );
        host.show_ghost_outline(&ghost).expect("show ghost");
        assert!(host.ghost_dib_allocated());
        host.hide_ghost_outline().expect("hide ghost");
        assert!(!host.ghost_dib_allocated());

        // 4th owned Popup dialog window allocates DIB on show and IMMEDIATELY releases on hide.
        assert!(!host.popup_dib_allocated());
        let mut pop_surf = BgraSurface::new(220, 110);
        pop_surf.clear(crate::surface::rgb(0x1E, 0x21, 0x26));
        host.show_popup(
            ScreenRect::new(120, 120, 220, 110),
            &pop_surf,
            ScaleQuality::Smooth,
        )
        .expect("show owned popup");
        assert!(host.popup_dib_allocated());

        pop_surf.fill_rect(10, 10, 40, 12, crate::surface::rgb(0xF2, 0xB7, 0x49));
        host.present_popup_dirty(&pop_surf, DirtyRect::new(10, 10, 40, 12), ScaleQuality::Smooth)
            .expect("present popup dirty");
        assert!(host.popup_dib_allocated());

        host.hide_popup();
        assert!(!host.popup_dib_allocated());

        // External HostWakeHandle is Send + Sync + Clone, wakes from a worker thread, and
        // automatically becomes inert when Win32Host drops.
        fn assert_send_sync_clone<T: Send + Sync + Clone>() {}
        assert_send_sync_clone::<HostWakeHandle>();

        let wake = host.wake_handle();
        assert!(wake.is_alive());
        assert_eq!(wake.target_hwnd(), host.main_hwnd());
        let wake_clone = wake.clone();
        std::thread::spawn(move || {
            wake_clone.wake();
        })
        .join()
        .expect("worker thread wake");

        // Clipboard round-trip test (saves & restores any existing clipboard text cleanly).
        let previous_clip = host.get_clipboard_text();
        let probe = "astoria-clipboard-roundtrip-ok";
        if host.set_clipboard_text(probe) {
            assert_eq!(host.get_clipboard_text().as_deref(), Some(probe));
            if let Some(prev) = previous_clip {
                let _ = host.set_clipboard_text(&prev);
            }
        }

        drop(host);
        assert!(!wake.is_alive());
        // Safe no-op after host drop.
        wake.wake();
    }

    #[test]
    fn utf16_clipboard_decoder_handles_nul_truncation_and_bounded_buffers() {
        let mut units: Vec<u16> = "https://astoria.fm/?q=1".encode_utf16().collect();
        units.push(0);
        units.extend("TRAILING_GARBAGE".encode_utf16());
        assert_eq!(decode_utf16_nul_terminated(&units), "https://astoria.fm/?q=1");

        // Missing NUL terminator still stays strictly bounded by slice length.
        let unbounded: Vec<u16> = "NO_NUL".encode_utf16().collect();
        assert_eq!(decode_utf16_nul_terminated(&unbounded), "NO_NUL");
        assert_eq!(decode_utf16_nul_terminated(&[]), "");
        assert!(!HostWakeHandle::noop().is_alive());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn win32_host_lazy_window_dib_releases_on_hide_reallocates_on_show_and_shrinks() {
        use crate::dock::DockWindowId;
        use crate::platform::{PlatformHost, WindowCreateConfig};
        use crate::scaler::ScaleQuality;
        use crate::surface::{BgraSurface, DirtyRect};

        let mut host = Win32Host::new();
        let offscreen = ScreenRect::new(-30_000, -30_000, 320, 240);
        let configs = [
            WindowCreateConfig {
                id: DockWindowId::Main,
                rect: ScreenRect::new(-30_000, -30_000, 275, 116),
                visible: false,
                always_on_top: false,
            },
            WindowCreateConfig {
                id: DockWindowId::Options,
                rect: offscreen,
                visible: false,
                always_on_top: false,
            },
        ];
        host.create_windows(&configs).expect("create hidden windows");

        // Hidden windows must NOT pre-allocate GDI DIBSections.
        assert!(!host.window_dib_allocated(DockWindowId::Main));
        assert!(!host.window_dib_allocated(DockWindowId::Options));
        assert_eq!(host.window_dib_bytes(DockWindowId::Options), 0);

        // Moving/resizing a hidden window keeps its DIB unallocated (0 bytes).
        host.defer_move_resize(&[(
            DockWindowId::Options,
            ScreenRect::new(-30_000, -30_000, 500, 400),
            false,
        )])
        .expect("resize while hidden");
        assert!(!host.window_dib_allocated(DockWindowId::Options));

        // Showing allocates exact physical DIB dimensions (off-screen + SWP_NOACTIVATE).
        host.defer_move_resize(&[(
            DockWindowId::Options,
            ScreenRect::new(-30_000, -30_000, 500, 400),
            true,
        )])
        .expect("show options off-screen");
        assert!(host.window_dib_allocated(DockWindowId::Options));
        assert_eq!(host.window_dib_bytes(DockWindowId::Options), 500 * 400 * 4);

        let mut surf = BgraSurface::new(250, 200);
        surf.clear(crate::surface::rgb(0x20, 0x24, 0x2C));
        host.present_dirty_rect(
            DockWindowId::Options,
            &surf,
            DirtyRect::new(0, 0, 250, 200),
            ScaleQuality::Smooth,
        )
        .expect("present visible options");

        // Shrinking to WindowShade drops DIB size immediately.
        host.defer_move_resize(&[(
            DockWindowId::Options,
            ScreenRect::new(-30_000, -30_000, 275, 14),
            true,
        )])
        .expect("shrink options");
        assert_eq!(host.window_dib_bytes(DockWindowId::Options), 275 * 14 * 4);

        // Hiding IMMEDIATELY frees the Win32 HBITMAP DIBSection (0 bytes).
        host.defer_move_resize(&[(
            DockWindowId::Options,
            ScreenRect::new(-30_000, -30_000, 275, 14),
            false,
        )])
        .expect("hide options");
        assert!(!host.window_dib_allocated(DockWindowId::Options));
        assert_eq!(host.window_dib_bytes(DockWindowId::Options), 0);

        // Re-showing cleanly reallocates and paints with zero errors.
        host.defer_move_resize(&[(
            DockWindowId::Options,
            ScreenRect::new(-30_000, -30_000, 320, 200),
            true,
        )])
        .expect("re-show options");
        assert!(host.window_dib_allocated(DockWindowId::Options));
        assert_eq!(host.window_dib_bytes(DockWindowId::Options), 320 * 200 * 4);
        host.present_dirty_rect(
            DockWindowId::Options,
            &surf,
            DirtyRect::new(0, 0, 250, 200),
            ScaleQuality::Smooth,
        )
        .expect("re-present options");

        host.defer_move_resize(&[(
            DockWindowId::Options,
            ScreenRect::new(-30_000, -30_000, 320, 200),
            false,
        )])
        .expect("hide options before drop");
        assert!(!host.window_dib_allocated(DockWindowId::Options));
    }
}

