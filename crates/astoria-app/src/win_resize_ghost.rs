//! High-refresh-rate native Win32 layered ghost-outline overlay for drag-resizing Astoria.
//!
//! Renders a crisp 2px warm amber (`#F2B749`) resize outline with a subtle 10% tinted
//! interior and live size pill (`"176%"`, `"14 ROWS"`) via `UpdateLayeredWindow` +
//! `CreateDIBSection`, avoiding `window::resize` / `softbuffer` reallocations during drag.
//! Compiles to zero-warning no-op stubs on macOS and Linux.

// Default warm amber #F2B749 (R=242, G=183, B=73) used in Modernized mode
pub const DEFAULT_AMBER_RGB: [u8; 3] = [0xF2, 0xB7, 0x49];

// Subtle 10% interior tint alpha (26 / 255 ~= 10.2%)
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const TINT_A: u8 = 26;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[inline]
fn premul_tint(rgb: [u8; 3]) -> [u8; 4] {
    [
        ((rgb[2] as u16 * TINT_A as u16 + 127) / 255) as u8,
        ((rgb[1] as u16 * TINT_A as u16 + 127) / 255) as u8,
        ((rgb[0] as u16 * TINT_A as u16 + 127) / 255) as u8,
        TINT_A,
    ]
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[inline]
fn pill_text_rgb(accent: [u8; 3]) -> [u8; 3] {
    let luma = (accent[0] as u32 * 299 + accent[1] as u32 * 587 + accent[2] as u32 * 114) / 1000;
    if luma >= 110 {
        accent
    } else {
        // Lift dark accents (e.g., Windows Classic navy) so 5x7 label text stays crisp on #17191D.
        [
            ((accent[0] as u32 * 45 + 244 * 55) / 100) as u8,
            ((accent[1] as u32 * 45 + 246 * 55) / 100) as u8,
            ((accent[2] as u32 * 45 + 250 * 55) / 100) as u8,
        ]
    }
}

// Dark inner hairline bevel (#17191D at ~70% alpha, premultiplied) for light/dark wallpaper contrast
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const BEVEL_A: u8 = 180;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const BEVEL_R: u8 = ((0x17u16 * BEVEL_A as u16 + 127) / 255) as u8;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const BEVEL_G: u8 = ((0x19u16 * BEVEL_A as u16 + 127) / 255) as u8;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const BEVEL_B: u8 = ((0x1Du16 * BEVEL_A as u16 + 127) / 255) as u8;

// Label pill background (#17191D at ~92% alpha, premultiplied)
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const PILL_BG_A: u8 = 236;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const PILL_BG_R: u8 = ((0x17u16 * PILL_BG_A as u16 + 127) / 255) as u8;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const PILL_BG_G: u8 = ((0x19u16 * PILL_BG_A as u16 + 127) / 255) as u8;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const PILL_BG_B: u8 = ((0x1Du16 * PILL_BG_A as u16 + 127) / 255) as u8;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const GLYPH_W: usize = 5;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const GLYPH_H: usize = 7;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const GLYPH_ADV: usize = 6;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '%' => [0x19, 0x19, 0x02, 0x04, 0x08, 0x13, 0x13],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        _ => [0x00; 7],
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[inline]
fn set_bgra(buf: &mut [u8], w: usize, x: usize, y: usize, b: u8, g: u8, r: u8, a: u8) {
    let idx = (y * w + x) * 4;
    buf[idx] = b;
    buf[idx + 1] = g;
    buf[idx + 2] = r;
    buf[idx + 3] = a;
}

/// Rasterizes the Winamp warm-amber ghost resize outline into a top-down premultiplied BGRA
/// buffer of length `w * h * 4`, scaled cleanly by integer DPI factor `dpi_scale` (`1..=3`).
///
/// Layout (multiplied by `dpi_scale`):
/// - Outer 2px border: crisp `#F2B749` warm amber (`a = 255`) with dashed inner accent on long runs.
/// - 1px inner dark contrast hairline inset inside the amber border.
/// - Interior: subtle 10% warm amber tint (`a = 26`, ~90% transparent so desktop shows cleanly).
/// - Bottom-right size pill (when bounds permit): dark graphite pill with 1px `#F2B749` border
///   and crisp 5x7 amber bitmap label (`"176%"`, `"14 ROWS"`).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn rasterize_outline_into_scaled(
    buf: &mut [u8],
    w: usize,
    h: usize,
    label: &str,
    dpi_scale: usize,
    accent_rgb: [u8; 3],
) {
    if w == 0 || h == 0 || buf.len() < w * h * 4 {
        return;
    }
    let s = dpi_scale.clamp(1, 3);
    let [ar, ag, ab] = accent_rgb;
    let [tb, tg, tr, ta] = premul_tint(accent_rgb);
    let [ptr, ptg, ptb] = pill_text_rgb(accent_rgb);

    // 1. Fill interior with subtle 10% accent tint.
    for px in buf[..w * h * 4].chunks_exact_mut(4) {
        px[0] = tb;
        px[1] = tg;
        px[2] = tr;
        px[3] = ta;
    }

    let border_w = (2 * s).min(w);
    let border_h = (2 * s).min(h);

    // 2. Inner s-px contrast hairline when dimensions allow.
    if w >= 6 * s && h >= 6 * s {
        let inset = 2 * s;
        for t in 0..s {
            let top_y = inset + t;
            let bot_y = h - 1 - inset - t;
            for x in inset..(w - inset) {
                set_bgra(buf, w, x, top_y, BEVEL_B, BEVEL_G, BEVEL_R, BEVEL_A);
                set_bgra(buf, w, x, bot_y, BEVEL_B, BEVEL_G, BEVEL_R, BEVEL_A);
            }
            let left_x = inset + t;
            let right_x = w - 1 - inset - t;
            for y in inset..(h - inset) {
                set_bgra(buf, w, left_x, y, BEVEL_B, BEVEL_G, BEVEL_R, BEVEL_A);
                set_bgra(buf, w, right_x, y, BEVEL_B, BEVEL_G, BEVEL_R, BEVEL_A);
            }
        }
    }

    // 3. Outer 2*s px accent border (solid outer s-px + dashed inner s-px Winamp accent).
    let corner_span = 8 * s;
    let dash_pitch = 6 * s;
    for y in 0..h {
        let on_top = y < border_h;
        let on_bot = y + border_h >= h;
        if on_top || on_bot {
            let is_outer = y < s || y + s >= h;
            for x in 0..w {
                let corner = x < corner_span || x + corner_span >= w;
                let dash_on = is_outer || corner || ((x / dash_pitch) % 2 == 0);
                if dash_on {
                    set_bgra(buf, w, x, y, ab, ag, ar, 255);
                }
            }
        } else {
            let corner_y = y < corner_span || y + corner_span >= h;
            let dash_y = corner_y || ((y / dash_pitch) % 2 == 0);
            for dx in 0..border_w {
                let is_outer = dx < s;
                if is_outer || dash_y {
                    set_bgra(buf, w, dx, y, ab, ag, ar, 255);
                    set_bgra(buf, w, w - 1 - dx, y, ab, ag, ar, 255);
                }
            }
        }
    }

    // 4. Crisp bottom-right size/move label pill (e.g. "176%", "14 ROWS", "MOVE").
    let clean_label: Vec<char> = label
        .trim()
        .chars()
        .filter(|c| c.is_ascii() && !c.is_ascii_control())
        .take(18)
        .collect();
    if clean_label.is_empty() {
        return;
    }

    let text_w = (clean_label.len() * GLYPH_ADV - 1) * s;
    let pad_x = 5 * s;
    let pad_y = 3 * s;
    let edge = s;
    let pill_w = text_w + pad_x * 2 + edge * 2;
    let pill_h = GLYPH_H * s + pad_y * 2 + edge * 2;
    let margin = 6 * s;

    if w < pill_w + margin + 4 * s || h < pill_h + margin + 4 * s {
        return;
    }

    let px0 = w - pill_w - margin;
    let py0 = h - pill_h - margin;

    for dy in 0..pill_h {
        let y = py0 + dy;
        for dx in 0..pill_w {
            let x = px0 + dx;
            let on_edge = dx < edge || dx + edge >= pill_w || dy < edge || dy + edge >= pill_h;
            if on_edge {
                set_bgra(buf, w, x, y, ab, ag, ar, 255);
            } else {
                set_bgra(buf, w, x, y, PILL_BG_B, PILL_BG_G, PILL_BG_R, PILL_BG_A);
            }
        }
    }

    let tx0 = px0 + edge + pad_x;
    let ty0 = py0 + edge + pad_y;
    for (ci, &ch) in clean_label.iter().enumerate() {
        let rows = glyph_5x7(ch);
        let gx0 = tx0 + ci * GLYPH_ADV * s;
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..GLYPH_W {
                if (bits & (1 << (4 - rx))) != 0 {
                    for sy in 0..s {
                        let y = ty0 + ry * s + sy;
                        for sx in 0..s {
                            set_bgra(buf, w, gx0 + rx * s + sx, y, ptb, ptg, ptr, 255);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn rasterize_outline_bgra(w: usize, h: usize, label: &str) -> Vec<u8> {
    let mut buf = vec![0u8; w.saturating_mul(h).saturating_mul(4)];
    rasterize_outline_into_scaled(&mut buf, w, h, label, 1, DEFAULT_AMBER_RGB);
    buf
}

#[cfg(test)]
pub(crate) fn rasterize_outline_bgra_scaled(
    w: usize,
    h: usize,
    label: &str,
    dpi_scale: usize,
) -> Vec<u8> {
    let mut buf = vec![0u8; w.saturating_mul(h).saturating_mul(4)];
    rasterize_outline_into_scaled(&mut buf, w, h, label, dpi_scale, DEFAULT_AMBER_RGB);
    buf
}

#[cfg(target_os = "windows")]
mod platform {
    use super::rasterize_outline_into_scaled;
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};

    type Hwnd = *mut c_void;
    type Hdc = *mut c_void;
    type Hbitmap = *mut c_void;
    type Hinstance = *mut c_void;
    type Hgdiobj = *mut c_void;
    type Handle = *mut c_void;
    type Lresult = isize;
    type Wparam = usize;
    type Lparam = isize;
    type WndProc = unsafe extern "system" fn(Hwnd, u32, Wparam, Lparam) -> Lresult;

    const WS_POPUP: u32 = 0x8000_0000;
    const WS_EX_TOPMOST: u32 = 0x0000_0008;
    const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_LAYERED: u32 = 0x0008_0000;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    const GHOST_EX_STYLE: u32 =
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;

    const WM_MOUSEACTIVATE: u32 = 0x0021;
    const WM_NCHITTEST: u32 = 0x0084;
    const HTTRANSPARENT: Lresult = -1;
    const MA_NOACTIVATE: Lresult = 3;
    const HGDI_ERROR: Hgdiobj = (-1isize) as Hgdiobj;

    const SW_HIDE: i32 = 0;
    const SW_SHOWNOACTIVATE: i32 = 4;
    const ULW_ALPHA: u32 = 0x0000_0002;
    const AC_SRC_OVER: u8 = 0x00;
    const AC_SRC_ALPHA: u8 = 0x01;
    const DIB_RGB_COLORS: u32 = 0;
    const BI_RGB: u32 = 0;
    const HWND_TOPMOST: Hwnd = (-1isize) as Hwnd;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_SHOWWINDOW: u32 = 0x0040;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct Point {
        pub x: i32,
        pub y: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct WinSize {
        pub cx: i32,
        pub cy: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct Rect {
        pub left: i32,
        pub top: i32,
        pub right: i32,
        pub bottom: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct BlendFunction {
        pub blend_op: u8,
        pub blend_flags: u8,
        pub source_constant_alpha: u8,
        pub alpha_format: u8,
    }

    #[repr(C)]
    struct WndClassExW {
        cb_size: u32,
        style: u32,
        lpfn_wnd_proc: Option<WndProc>,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: Hinstance,
        h_icon: Handle,
        h_cursor: Handle,
        hbr_background: Handle,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
        h_icon_sm: Handle,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct BitmapInfoHeader {
        pub bi_size: u32,
        pub bi_width: i32,
        pub bi_height: i32,
        pub bi_planes: u16,
        pub bi_bit_count: u16,
        pub bi_compression: u32,
        pub bi_size_image: u32,
        pub bi_x_pels_per_meter: i32,
        pub bi_y_pels_per_meter: i32,
        pub bi_clr_used: u32,
        pub bi_clr_important: u32,
    }

    #[repr(C)]
    struct BitmapInfo {
        bmi_header: BitmapInfoHeader,
        bmi_colors: [u8; 4],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> Hinstance;
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(lpwcx: *const WndClassExW) -> u16;
        fn CreateWindowExW(
            dw_ex_style: u32,
            lp_class_name: *const u16,
            lp_window_name: *const u16,
            dw_style: u32,
            x: i32,
            y: i32,
            n_width: i32,
            n_height: i32,
            h_wnd_parent: Hwnd,
            h_menu: Handle,
            h_instance: Hinstance,
            lp_param: *mut c_void,
        ) -> Hwnd;
        fn DestroyWindow(hwnd: Hwnd) -> i32;
        fn DefWindowProcW(hwnd: Hwnd, msg: u32, wparam: Wparam, lparam: Lparam) -> Lresult;
        fn ShowWindow(hwnd: Hwnd, n_cmd_show: i32) -> i32;
        fn SetWindowPos(
            hwnd: Hwnd,
            hwnd_insert_after: Hwnd,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            u_flags: u32,
        ) -> i32;
        fn UpdateLayeredWindow(
            hwnd: Hwnd,
            hdc_dst: Hdc,
            ppt_dst: *const Point,
            psize: *const WinSize,
            hdc_src: Hdc,
            ppt_src: *const Point,
            cr_key: u32,
            pblend: *const BlendFunction,
            dw_flags: u32,
        ) -> i32;
        fn GetDC(hwnd: Hwnd) -> Hdc;
        fn ReleaseDC(hwnd: Hwnd, hdc: Hdc) -> i32;
        fn GetWindowRect(hwnd: Hwnd, lp_rect: *mut Rect) -> i32;
        fn GetCursorPos(lp_point: *mut Point) -> i32;
        fn GetDpiForWindow(hwnd: Hwnd) -> u32;
        fn GetAsyncKeyState(vkey: i32) -> i16;
        fn GetSystemMetrics(n_index: i32) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(hdc: Hdc) -> Hdc;
        fn DeleteDC(hdc: Hdc) -> i32;
        fn SelectObject(hdc: Hdc, h: Hgdiobj) -> Hgdiobj;
        fn DeleteObject(ho: Hgdiobj) -> i32;
        fn CreateDIBSection(
            hdc: Hdc,
            lpbmi: *const BitmapInfo,
            usage: u32,
            ppv_bits: *mut *mut c_void,
            h_section: Handle,
            offset: u32,
        ) -> Hbitmap;
    }

    const CLASS_NAME_W: &[u16] = &[
        b'A' as u16, b's' as u16, b't' as u16, b'o' as u16, b'r' as u16, b'i' as u16, b'a' as u16,
        b'R' as u16, b'e' as u16, b's' as u16, b'i' as u16, b'z' as u16, b'e' as u16, b'G' as u16,
        b'h' as u16, b'o' as u16, b's' as u16, b't' as u16, 0,
    ];

    static CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

    unsafe extern "system" fn ghost_wnd_proc(
        hwnd: Hwnd,
        msg: u32,
        wparam: Wparam,
        lparam: Lparam,
    ) -> Lresult {
        match msg {
            WM_NCHITTEST => HTTRANSPARENT,
            WM_MOUSEACTIVATE => MA_NOACTIVATE,
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    struct GhostOverlay {
        hwnd: Hwnd,
        mem_dc: Hdc,
        dib: Hbitmap,
        old_obj: Hgdiobj,
        bits: *mut u8,
        dib_w: i32,
        dib_h: i32,
        visible: bool,
        last_rect: Option<(i32, i32, i32, i32)>,
        last_dpi_scale: usize,
        last_accent: [u8; 3],
        last_label: String,
    }

    impl GhostOverlay {
        fn create() -> Option<Self> {
            unsafe {
                let hinst = GetModuleHandleW(ptr::null());
                if !CLASS_REGISTERED.swap(true, Ordering::AcqRel) {
                    let wc = WndClassExW {
                        cb_size: size_of::<WndClassExW>() as u32,
                        style: 0,
                        lpfn_wnd_proc: Some(ghost_wnd_proc),
                        cb_cls_extra: 0,
                        cb_wnd_extra: 0,
                        h_instance: hinst,
                        h_icon: ptr::null_mut(),
                        h_cursor: ptr::null_mut(),
                        hbr_background: ptr::null_mut(),
                        lpsz_menu_name: ptr::null(),
                        lpsz_class_name: CLASS_NAME_W.as_ptr(),
                        h_icon_sm: ptr::null_mut(),
                    };
                    let _ = RegisterClassExW(&wc);
                }

                let hwnd = CreateWindowExW(
                    GHOST_EX_STYLE,
                    CLASS_NAME_W.as_ptr(),
                    ptr::null(),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    hinst,
                    ptr::null_mut(),
                );
                if hwnd.is_null() {
                    return None;
                }

                let screen_dc = GetDC(ptr::null_mut());
                let mem_dc = CreateCompatibleDC(screen_dc);
                if !screen_dc.is_null() {
                    ReleaseDC(ptr::null_mut(), screen_dc);
                }
                if mem_dc.is_null() {
                    DestroyWindow(hwnd);
                    return None;
                }

                Some(Self {
                    hwnd,
                    mem_dc,
                    dib: ptr::null_mut(),
                    old_obj: ptr::null_mut(),
                    bits: ptr::null_mut(),
                    dib_w: 0,
                    dib_h: 0,
                    visible: false,
                    last_rect: None,
                    last_dpi_scale: 1,
                    last_accent: super::DEFAULT_AMBER_RGB,
                    last_label: String::new(),
                })
            }
        }

        fn ensure_dib(&mut self, w: i32, h: i32) -> bool {
            if self.dib_w == w && self.dib_h == h && !self.dib.is_null() && !self.bits.is_null() {
                return true;
            }
            unsafe {
                self.release_dib();
                let bmi = BitmapInfo {
                    bmi_header: BitmapInfoHeader {
                        bi_size: size_of::<BitmapInfoHeader>() as u32,
                        bi_width: w,
                        bi_height: -h, // top-down DIB matching rasterizer y=0 at top
                        bi_planes: 1,
                        bi_bit_count: 32,
                        bi_compression: BI_RGB,
                        bi_size_image: 0,
                        bi_x_pels_per_meter: 0,
                        bi_y_pels_per_meter: 0,
                        bi_clr_used: 0,
                        bi_clr_important: 0,
                    },
                    bmi_colors: [0; 4],
                };
                let mut raw_bits: *mut c_void = ptr::null_mut();
                let dib = CreateDIBSection(
                    self.mem_dc,
                    &bmi,
                    DIB_RGB_COLORS,
                    &mut raw_bits,
                    ptr::null_mut(),
                    0,
                );
                if dib.is_null() || raw_bits.is_null() {
                    if !dib.is_null() {
                        DeleteObject(dib);
                    }
                    return false;
                }
                let old_obj = SelectObject(self.mem_dc, dib);
                if old_obj.is_null() || old_obj == HGDI_ERROR {
                    DeleteObject(dib);
                    return false;
                }
                self.dib = dib;
                self.old_obj = old_obj;
                self.bits = raw_bits as *mut u8;
                self.dib_w = w;
                self.dib_h = h;
                true
            }
        }

        unsafe fn release_dib(&mut self) {
            if !self.dib.is_null() {
                if !self.old_obj.is_null() && self.old_obj != HGDI_ERROR {
                    unsafe { SelectObject(self.mem_dc, self.old_obj) };
                    self.old_obj = ptr::null_mut();
                }
                unsafe { DeleteObject(self.dib) };
                self.dib = ptr::null_mut();
                self.bits = ptr::null_mut();
                self.dib_w = 0;
                self.dib_h = 0;
            }
        }

        fn current_dpi_scale(&self) -> usize {
            let dpi = unsafe { GetDpiForWindow(self.hwnd) };
            let effective = if dpi == 0 { 96 } else { dpi };
            ((effective + 48) / 96).clamp(1, 3) as usize
        }

        fn update(
            &mut self,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            label: &str,
            accent_rgb: [u8; 3],
        ) {
            let cw = w.clamp(4, 8192);
            let ch = h.clamp(4, 8192);
            let dpi_scale = self.current_dpi_scale();
            let key = (x, y, cw, ch);
            if self.visible
                && self.last_rect == Some(key)
                && self.last_dpi_scale == dpi_scale
                && self.last_accent == accent_rgb
                && self.last_label == label
            {
                return;
            }

            let content_dirty = !self.visible
                || self.dib_w != cw
                || self.dib_h != ch
                || self.last_dpi_scale != dpi_scale
                || self.last_accent != accent_rgb
                || self.last_label != label;

            if !self.ensure_dib(cw, ch) {
                return;
            }

            if content_dirty {
                let byte_len = (cw as usize) * (ch as usize) * 4;
                // SAFETY: `self.bits` points to a valid `cw * ch * 4` byte DIBSection buffer.
                let slice = unsafe { std::slice::from_raw_parts_mut(self.bits, byte_len) };
                rasterize_outline_into_scaled(
                    slice,
                    cw as usize,
                    ch as usize,
                    label,
                    dpi_scale,
                    accent_rgb,
                );
            }

            let dst_pt = Point { x, y };
            let src_pt = Point { x: 0, y: 0 };
            let size = WinSize { cx: cw, cy: ch };
            let blend = BlendFunction {
                blend_op: AC_SRC_OVER,
                blend_flags: 0,
                source_constant_alpha: 255,
                alpha_format: AC_SRC_ALPHA,
            };

            unsafe {
                let screen_dc = GetDC(ptr::null_mut());
                let _ = UpdateLayeredWindow(
                    self.hwnd,
                    screen_dc,
                    &dst_pt,
                    &size,
                    self.mem_dc,
                    &src_pt,
                    0,
                    &blend,
                    ULW_ALPHA,
                );
                if !screen_dc.is_null() {
                    ReleaseDC(ptr::null_mut(), screen_dc);
                }
                if !self.visible {
                    let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                    let _ = SetWindowPos(
                        self.hwnd,
                        HWND_TOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                    self.visible = true;
                }
            }

            self.last_rect = Some(key);
            self.last_dpi_scale = dpi_scale;
            self.last_accent = accent_rgb;
            self.last_label.clear();
            self.last_label.push_str(label);
        }

        fn hide(&mut self) {
            if self.visible {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                self.visible = false;
            }
            // Immediately release the backing DIBSection so multi-MB ghost buffers never linger in RAM.
            unsafe {
                self.release_dib();
            }
            self.last_rect = None;
            self.last_label.clear();
        }
    }

    impl Drop for GhostOverlay {
        fn drop(&mut self) {
            self.hide();
            unsafe {
                self.release_dib();
                if !self.mem_dc.is_null() {
                    DeleteDC(self.mem_dc);
                    self.mem_dc = ptr::null_mut();
                }
                if !self.hwnd.is_null() {
                    DestroyWindow(self.hwnd);
                    self.hwnd = ptr::null_mut();
                }
            }
        }
    }

    thread_local! {
        static OVERLAY: RefCell<Option<GhostOverlay>> = const { RefCell::new(None) };
    }

    pub fn update_outline(x: i32, y: i32, w: i32, h: i32, label: &str, accent_rgb: [u8; 3]) {
        OVERLAY.with(|slot| {
            let mut borrow = slot.borrow_mut();
            if borrow.is_none() {
                *borrow = GhostOverlay::create();
            }
            if let Some(ov) = borrow.as_mut() {
                ov.update(x, y, w, h, label, accent_rgb);
            }
        });
    }

    pub fn set_window_pos(raw_hwnd: u64, x: i32, y: i32) {
        if raw_hwnd == 0 {
            return;
        }
        unsafe {
            let _ = SetWindowPos(
                raw_hwnd as usize as Hwnd,
                ptr::null_mut(),
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    pub fn hide() {
        OVERLAY.with(|slot| {
            if let Some(ov) = slot.borrow_mut().as_mut() {
                ov.hide();
            }
        });
    }

    pub fn shutdown() {
        OVERLAY.with(|slot| {
            let _ = slot.borrow_mut().take();
        });
    }

    pub fn get_window_rect(raw_hwnd: u64) -> Option<(i32, i32, i32, i32)> {
        if raw_hwnd == 0 {
            return None;
        }
        let mut rect = Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let ok = unsafe { GetWindowRect(raw_hwnd as usize as Hwnd, &mut rect) };
        if ok == 0 {
            return None;
        }
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if w <= 0 || h <= 0 {
            return None;
        }
        Some((rect.left, rect.top, w, h))
    }

    pub fn get_cursor_pos() -> Option<(i32, i32)> {
        let mut pt = Point { x: 0, y: 0 };
        let ok = unsafe { GetCursorPos(&mut pt) };
        if ok == 0 {
            return None;
        }
        Some((pt.x, pt.y))
    }

    pub fn is_left_button_down() -> bool {
        const VK_LBUTTON: i32 = 0x01;
        const VK_RBUTTON: i32 = 0x02;
        const SM_SWAPBUTTON: i32 = 23;
        let vkey = unsafe {
            if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
                VK_RBUTTON
            } else {
                VK_LBUTTON
            }
        };
        (unsafe { GetAsyncKeyState(vkey) } as u16 & 0x8000) != 0
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    pub fn update_outline(_x: i32, _y: i32, _w: i32, _h: i32, _label: &str, _accent_rgb: [u8; 3]) {}
    pub fn hide() {}
    pub fn shutdown() {}
    pub fn set_window_pos(_raw_hwnd: u64, _x: i32, _y: i32) {}
    pub fn get_window_rect(_raw_hwnd: u64) -> Option<(i32, i32, i32, i32)> {
        None
    }
    pub fn get_cursor_pos() -> Option<(i32, i32)> {
        None
    }
    pub fn is_left_button_down() -> bool {
        true
    }
}

/// Shows or updates the native topmost ghost resize/move outline at exact screen pixels
/// `(x, y, w, h)` with a crisp pill label (e.g. `"176%"`, `"14 ROWS"`, `"MOVE"`) and skin accent.
pub fn update_outline(x: i32, y: i32, w: i32, h: i32, label: &str, accent_rgb: [u8; 3]) {
    platform::update_outline(x, y, w, h, label, accent_rgb);
}

/// Non-modally moves the given Win32 `HWND` to exact screen pixel `(x, y)` without entering
/// Win32's modal `SC_MOVE` loop so 30fps visualizer and marquee animation keep running smoothly.
pub fn set_window_pos(raw_hwnd: u64, x: i32, y: i32) {
    platform::set_window_pos(raw_hwnd, x, y);
}

/// Hides the ghost resize outline immediately without destroying the cached overlay window.
pub fn hide() {
    platform::hide();
}

/// Destroys the cached overlay window and GDI/DIB resources cleanly on app shutdown/drop.
pub fn shutdown() {
    platform::shutdown();
}

/// Returns `(left, top, width, height)` in OS screen pixels for the given Win32 `HWND`.
pub fn get_window_rect(raw_hwnd: u64) -> Option<(i32, i32, i32, i32)> {
    platform::get_window_rect(raw_hwnd)
}

/// Returns `(x, y)` cursor position in OS screen pixels via Win32 `GetCursorPos`.
pub fn get_cursor_pos() -> Option<(i32, i32)> {
    platform::get_cursor_pos()
}

/// Returns `true` while the primary mouse button is physically held down (Windows `GetAsyncKeyState`),
/// or `true` on non-Windows platforms. Used to guard non-modal window moves against missed releases.
pub fn is_left_button_down() -> bool {
    platform::is_left_button_down()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outline_rasterizer_draws_amber_border_and_transparent_center() {
        let [ar, ag, ab] = DEFAULT_AMBER_RGB;
        let tint = premul_tint(DEFAULT_AMBER_RGB);
        let w = 275usize;
        let h = 348usize;
        let buf = rasterize_outline_bgra(w, h, "176%");
        assert_eq!(buf.len(), w * h * 4);

        // Top-left, top-right, bottom-left, bottom-right outer corners must be opaque warm amber #F2B749.
        for &(x, y) in &[(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1), (1, 1)] {
            let idx = (y * w + x) * 4;
            assert_eq!(
                &buf[idx..idx + 4],
                &[ab, ag, ar, 255],
                "border pixel ({x}, {y}) must be opaque warm amber #F2B749"
            );
        }

        // Exact center pixel must have the subtle ~10% translucent tint (not opaque).
        let cidx = ((h / 2) * w + (w / 2)) * 4;
        assert_eq!(
            &buf[cidx..cidx + 4],
            &tint,
            "center pixel must remain subtly tinted / see-through"
        );
        assert!(buf[cidx + 3] < 40, "center alpha must stay near 10% tint");

        // Every pixel must satisfy premultiplied BGRA invariants (B, G, R <= A).
        for px in buf.chunks_exact(4) {
            assert!(px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3]);
        }
    }

    #[test]
    fn outline_rasterizer_renders_label_pill_and_handles_tiny_sizes() {
        let [ar, ag, ab] = DEFAULT_AMBER_RGB;
        let tint = premul_tint(DEFAULT_AMBER_RGB);
        let w = 240usize;
        let h = 180usize;
        let with_label = rasterize_outline_bgra(w, h, "14 ROWS");
        let without_label = rasterize_outline_bgra(w, h, "");
        assert_ne!(
            with_label, without_label,
            "non-empty label should draw bottom-right size pill"
        );

        // Tiny / degenerate dimensions must not panic.
        let tiny = rasterize_outline_bgra(4, 4, "100%");
        assert_eq!(tiny.len(), 64);
        assert_eq!(&tiny[0..4], &[ab, ag, ar, 255]);

        // HiDPI integer scaling (2x) thickens accent border to 4px and keeps center translucent.
        let hidpi = rasterize_outline_bgra_scaled(400, 320, "200%", 2);
        let border_px = (3 * 400 + 3) * 4;
        assert_eq!(&hidpi[border_px..border_px + 4], &[ab, ag, ar, 255]);
        let center_px = (160 * 400 + 200) * 4;
        assert_eq!(&hidpi[center_px..center_px + 4], &tint);

        // Extreme accent colors (white & dark navy) must never overflow and dark navy lifts cleanly.
        assert_eq!(pill_text_rgb([255, 255, 255]), [255, 255, 255]);
        let lifted_navy = pill_text_rgb([0x00, 0x00, 0x80]);
        assert!(lifted_navy[0] > 100 && lifted_navy[2] > 160);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn win32_abi_struct_sizes_match_spec() {
        assert_eq!(std::mem::size_of::<platform::BitmapInfoHeader>(), 40);
        assert_eq!(std::mem::size_of::<platform::BlendFunction>(), 4);
        assert_eq!(std::mem::size_of::<platform::Rect>(), 16);
        assert_eq!(std::mem::size_of::<platform::Point>(), 8);
        assert_eq!(std::mem::size_of::<platform::WinSize>(), 8);
    }
}
