//! Native Windows Taskbar Thumbnail Toolbar integration (`ITaskbarList3`) for Astoria.
//!
//! Exposes four media control buttons on the Windows taskbar hover preview card:
//! Like/Unlike (`1001`), Previous (`1002`), Play/Pause (`1003`), and Next (`1004`).
//! Compiles to zero-cost no-op stubs on macOS and Linux.

use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WinTaskbarCommand {
    ToggleLike,
    Prev,
    PlayPause,
    Next,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WinTaskbarState {
    pub is_playing: bool,
    pub is_liked: bool,
    pub like_enabled: bool,
}

struct TaskbarChannel {
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    tx: UnboundedSender<WinTaskbarCommand>,
    rx: Mutex<Option<UnboundedReceiver<WinTaskbarCommand>>>,
}

static CHANNEL: OnceLock<TaskbarChannel> = OnceLock::new();

fn channel() -> &'static TaskbarChannel {
    CHANNEL.get_or_init(|| {
        let (tx, rx) = mpsc::unbounded_channel();
        TaskbarChannel {
            tx,
            rx: Mutex::new(Some(rx)),
        }
    })
}

#[cfg(target_os = "windows")]
fn emit(cmd: WinTaskbarCommand) {
    let _ = channel().tx.send(cmd);
}

/// Takes the one-shot unbounded receiver so the iced subscription can wake immediately
/// on taskbar button clicks with zero polling timers.
pub fn take_receiver() -> Option<UnboundedReceiver<WinTaskbarCommand>> {
    channel().rx.lock().ok().and_then(|mut g| g.take())
}

// ---------- Shared Win32 ABI types, button specs, and SDF icon rasterizers ----------

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const ICON_SIZE: usize = 32;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const ICON_BYTES: usize = ICON_SIZE * ICON_SIZE * 4;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const BTN_ID_LIKE: u32 = 1001;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const BTN_ID_PREV: u32 = 1002;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const BTN_ID_PLAY_PAUSE: u32 = 1003;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const BTN_ID_NEXT: u32 = 1004;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const THB_ICON: u32 = 0x2;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const THB_TOOLTIP: u32 = 0x4;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const THB_FLAGS: u32 = 0x8;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const THB_ALL_ICON_BUTTON: u32 = THB_ICON | THB_TOOLTIP | THB_FLAGS;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const THBF_ENABLED: u32 = 0x0;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const THBF_DISABLED: u32 = 0x1;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const TIP_SAVE_LIKED: &str = "Save to Liked Songs";
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const TIP_REMOVE_LIKED: &str = "Remove from Liked Songs";
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const TIP_PREV: &str = "Previous";
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const TIP_PLAY: &str = "Play";
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const TIP_PAUSE: &str = "Pause";
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const TIP_NEXT: &str = "Next";

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
type Hicon = *mut c_void;

/// Exact Win32 `THUMBBUTTON` ABI layout (`ShObjIdl_core.h`, `#include <pshpack8.h>`).
///
/// On 64-bit targets: `dw_mask` @ 0, `i_id` @ 4, `i_bitmap` @ 8, `h_icon` @ 16,
/// `sz_tip` @ 24, `dw_flags` @ 544, total size 552 bytes (align 8).
#[repr(C)]
#[derive(Clone, Copy)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
struct ThumbButton {
    dw_mask: u32,
    i_id: u32,
    i_bitmap: u32,
    h_icon: Hicon,
    sz_tip: [u16; 260],
    dw_flags: u32,
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
impl ThumbButton {
    fn zeroed() -> Self {
        Self {
            dw_mask: 0,
            i_id: 0,
            i_bitmap: 0,
            h_icon: std::ptr::null_mut(),
            sz_tip: [0u16; 260],
            dw_flags: THBF_ENABLED,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
struct StateDiff {
    like_changed: bool,
    play_changed: bool,
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
impl StateDiff {
    fn compute(prev: WinTaskbarState, next: WinTaskbarState) -> Self {
        Self {
            like_changed: prev.is_liked != next.is_liked || prev.like_enabled != next.like_enabled,
            play_changed: prev.is_playing != next.is_playing,
        }
    }

    fn any_changed(self) -> bool {
        self.like_changed || self.play_changed
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const ADD_RETRY_BACKOFF: Duration = Duration::from_secs(2);

/// Returns true only when state actually changed and any previous failed
/// `ThumbBarAddButtons` attempt is older than `backoff` (preventing 30 Hz COM retries).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn should_retry_add(
    state_changed: bool,
    last_attempt: Option<Instant>,
    now: Instant,
    backoff: Duration,
) -> bool {
    if !state_changed {
        return false;
    }
    match last_attempt {
        None => true,
        Some(prev) => now.saturating_duration_since(prev) >= backoff,
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn command_from_button_id(id: u16) -> Option<WinTaskbarCommand> {
    match id as u32 {
        BTN_ID_LIKE => Some(WinTaskbarCommand::ToggleLike),
        BTN_ID_PREV => Some(WinTaskbarCommand::Prev),
        BTN_ID_PLAY_PAUSE => Some(WinTaskbarCommand::PlayPause),
        BTN_ID_NEXT => Some(WinTaskbarCommand::Next),
        _ => None,
    }
}

/// Encodes a tooltip string into a null-terminated 260-code-unit UTF-16 buffer
/// without splitting surrogate pairs.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn encode_tip_utf16(tip: &str) -> [u16; 260] {
    let mut buf = [0u16; 260];
    let mut len = 0usize;
    let mut tmp = [0u16; 2];
    for ch in tip.chars() {
        let units = ch.encode_utf16(&mut tmp);
        if len + units.len() >= buf.len() {
            break;
        }
        buf[len..len + units.len()].copy_from_slice(units);
        len += units.len();
    }
    buf[len] = 0;
    buf
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn build_like_button(state: WinTaskbarState, unliked_icon: Hicon, liked_icon: Hicon) -> ThumbButton {
    let (h_icon, tip) = if state.is_liked {
        (liked_icon, TIP_REMOVE_LIKED)
    } else {
        (unliked_icon, TIP_SAVE_LIKED)
    };
    let dw_flags = if state.like_enabled {
        THBF_ENABLED
    } else {
        THBF_DISABLED
    };
    ThumbButton {
        dw_mask: THB_ALL_ICON_BUTTON,
        i_id: BTN_ID_LIKE,
        i_bitmap: 0,
        h_icon,
        sz_tip: encode_tip_utf16(tip),
        dw_flags,
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn build_prev_button(prev_icon: Hicon) -> ThumbButton {
    ThumbButton {
        dw_mask: THB_ALL_ICON_BUTTON,
        i_id: BTN_ID_PREV,
        i_bitmap: 0,
        h_icon: prev_icon,
        sz_tip: encode_tip_utf16(TIP_PREV),
        dw_flags: THBF_ENABLED,
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn build_play_pause_button(state: WinTaskbarState, play_icon: Hicon, pause_icon: Hicon) -> ThumbButton {
    let (h_icon, tip) = if state.is_playing {
        (pause_icon, TIP_PAUSE)
    } else {
        (play_icon, TIP_PLAY)
    };
    ThumbButton {
        dw_mask: THB_ALL_ICON_BUTTON,
        i_id: BTN_ID_PLAY_PAUSE,
        i_bitmap: 0,
        h_icon,
        sz_tip: encode_tip_utf16(tip),
        dw_flags: THBF_ENABLED,
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn build_next_button(next_icon: Hicon) -> ThumbButton {
    ThumbButton {
        dw_mask: THB_ALL_ICON_BUTTON,
        i_id: BTN_ID_NEXT,
        i_bitmap: 0,
        h_icon: next_icon,
        sz_tip: encode_tip_utf16(TIP_NEXT),
        dw_flags: THBF_ENABLED,
    }
}

// ---------- Pure-Rust 32x32 anti-aliased SDF icon rasterizers (straight BGRA) ----------

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn sdf_to_alpha(sd: f32) -> u8 {
    let coverage = (0.5 - sd / 1.2).clamp(0.0, 1.0);
    let smooth = coverage * coverage * (3.0 - 2.0 * coverage);
    (smooth * 255.0).round() as u8
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn rasterize_sdf<F>(sdf: F) -> [u8; ICON_BYTES]
where
    F: Fn(f32, f32) -> f32,
{
    let mut buf = [0u8; ICON_BYTES];
    for y in 0..ICON_SIZE {
        let py = y as f32 + 0.5;
        for x in 0..ICON_SIZE {
            let px = x as f32 + 0.5;
            let a = sdf_to_alpha(sdf(px, py));
            if a > 0 {
                // Straight (non-premultiplied) white BGRA: Windows DrawIconEx
                // premultiplies 32bpp icon alpha during compositing.
                let idx = (y * ICON_SIZE + x) * 4;
                buf[idx] = 255;
                buf[idx + 1] = 255;
                buf[idx + 2] = 255;
                buf[idx + 3] = a;
            }
        }
    }
    buf
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = bax * bax + bay * bay;
    let h = if denom > 0.0 {
        ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (pax - bax * h).hypot(pay - bay * h)
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn sd_rounded_box(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    let out_d = qx.max(0.0).hypot(qy.max(0.0));
    let in_d = qx.max(qy).min(0.0);
    out_d + in_d - r
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn sd_triangle(px: f32, py: f32, p0: (f32, f32), p1: (f32, f32), p2: (f32, f32)) -> f32 {
    let e0 = (p1.0 - p0.0, p1.1 - p0.1);
    let e1 = (p2.0 - p1.0, p2.1 - p1.1);
    let e2 = (p0.0 - p2.0, p0.1 - p2.1);

    let v0 = (px - p0.0, py - p0.1);
    let v1 = (px - p1.0, py - p1.1);
    let v2 = (px - p2.0, py - p2.1);

    let dot = |a: (f32, f32), b: (f32, f32)| a.0 * b.0 + a.1 * b.1;
    let cross = |a: (f32, f32), b: (f32, f32)| a.0 * b.1 - a.1 * b.0;

    let k0 = (dot(v0, e0) / dot(e0, e0)).clamp(0.0, 1.0);
    let k1 = (dot(v1, e1) / dot(e1, e1)).clamp(0.0, 1.0);
    let k2 = (dot(v2, e2) / dot(e2, e2)).clamp(0.0, 1.0);

    let pq0 = (v0.0 - e0.0 * k0, v0.1 - e0.1 * k0);
    let pq1 = (v1.0 - e1.0 * k1, v1.1 - e1.1 * k1);
    let pq2 = (v2.0 - e2.0 * k2, v2.1 - e2.1 * k2);

    let s = cross(e0, e2).signum();
    let d2 = dot(pq0, pq0).min(dot(pq1, pq1)).min(dot(pq2, pq2));
    let inside = (s * cross(v0, e0))
        .min(s * cross(v1, e1))
        .min(s * cross(v2, e2));
    if inside >= 0.0 {
        -d2.sqrt()
    } else {
        d2.sqrt()
    }
}

/// Crisp white unfilled circle with a centered `+` inside ("Save to Liked Songs").
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn render_like_unliked() -> [u8; ICON_BYTES] {
    rasterize_sdf(|x, y| {
        let sd_ring = ((x - 16.0).hypot(y - 16.0) - 10.5).abs() - 1.2;
        let sd_h = sd_segment(x, y, 11.8, 16.0, 20.2, 16.0) - 1.2;
        let sd_v = sd_segment(x, y, 16.0, 11.8, 16.0, 20.2) - 1.2;
        sd_ring.min(sd_h).min(sd_v)
    })
}

/// Crisp filled white circle with a transparent checkmark cutout ("Remove from Liked Songs").
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn render_like_liked() -> [u8; ICON_BYTES] {
    rasterize_sdf(|x, y| {
        let sd_circle = (x - 16.0).hypot(y - 16.0) - 11.7;
        let leg1 = sd_segment(x, y, 10.6, 16.3, 14.4, 20.1);
        let leg2 = sd_segment(x, y, 14.4, 20.1, 21.6, 12.2);
        let sd_check = leg1.min(leg2) - 1.45;
        sd_circle.max(-sd_check)
    })
}

/// Crisp white `|<` previous-track glyph.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn render_prev() -> [u8; ICON_BYTES] {
    rasterize_sdf(|x, y| {
        let sd_bar = sd_rounded_box(x, y, 8.3, 16.0, 1.5, 8.5, 0.75);
        let sd_tri = sd_triangle(x, y, (11.5, 16.0), (24.5, 8.2), (24.5, 23.8)) - 0.7;
        sd_bar.min(sd_tri)
    })
}

/// Crisp white `>|` next-track glyph (exact horizontal mirror of Previous).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn render_next() -> [u8; ICON_BYTES] {
    rasterize_sdf(|x, y| {
        let mx = ICON_SIZE as f32 - x;
        let sd_bar = sd_rounded_box(mx, y, 8.3, 16.0, 1.5, 8.5, 0.75);
        let sd_tri = sd_triangle(mx, y, (11.5, 16.0), (24.5, 8.2), (24.5, 23.8)) - 0.7;
        sd_bar.min(sd_tri)
    })
}

/// Crisp white `>` play triangle, optically centered.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn render_play() -> [u8; ICON_BYTES] {
    rasterize_sdf(|x, y| {
        sd_triangle(x, y, (10.0, 6.8), (10.0, 25.2), (25.2, 16.0)) - 1.0
    })
}

/// Crisp white `||` pause bars.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn render_pause() -> [u8; ICON_BYTES] {
    rasterize_sdf(|x, y| {
        let left = sd_rounded_box(x, y, 11.0, 16.0, 2.5, 10.0, 1.2);
        let right = sd_rounded_box(x, y, 21.0, 16.0, 2.5, 10.0, 1.2);
        left.min(right)
    })
}

// ---------- Non-Windows zero-cost stubs ----------

#[cfg(not(target_os = "windows"))]
pub fn attach(_raw_hwnd: u64, _initial: WinTaskbarState) {}

#[cfg(not(target_os = "windows"))]
pub fn sync_state(_state: WinTaskbarState) {}

#[cfg(not(target_os = "windows"))]
pub fn detach() {}

// ---------- Windows native ITaskbarList3 implementation ----------

#[cfg(target_os = "windows")]
mod imp {
    use std::cell::{Cell, RefCell};
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Instant;

    use super::{
        build_like_button, build_next_button, build_play_pause_button, build_prev_button,
        command_from_button_id, emit, render_like_liked, render_like_unliked, render_next,
        render_pause, render_play, render_prev, should_retry_add, Hicon, StateDiff, ThumbButton,
        WinTaskbarState, ADD_RETRY_BACKOFF, ICON_BYTES, ICON_SIZE,
    };

    type Bool = i32;
    type Hresult = i32;
    type Hwnd = *mut c_void;
    type Hbitmap = *mut c_void;
    type Hdc = *mut c_void;
    type Handle = *mut c_void;
    type Hgdiobj = *mut c_void;
    type Wparam = usize;
    type Lparam = isize;
    type Lresult = isize;

    type SubclassProc = unsafe extern "system" fn(
        hwnd: Hwnd,
        u_msg: u32,
        w_param: Wparam,
        l_param: Lparam,
        u_id_subclass: usize,
        dw_ref_data: usize,
    ) -> Lresult;

    const SUBCLASS_ID: usize = 0x4155_4449;
    const WM_NCDESTROY: u32 = 0x0082;
    const WM_COMMAND: u32 = 0x0111;
    const THBN_CLICKED: u16 = 0x1800;
    const MSGFLT_ALLOW: u32 = 1;

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const CLSCTX_INPROC_SERVER: u32 = 0x1;
    const S_OK: Hresult = 0;
    const S_FALSE: Hresult = 1;
    const RPC_E_CHANGED_MODE: Hresult = 0x8001_0106u32 as i32;

    const BI_RGB: u32 = 0;
    const DIB_RGB_COLORS: u32 = 0;

    // "TaskbarButtonCreated\0" in UTF-16
    const TASKBAR_BUTTON_CREATED_W: [u16; 21] = [
        b'T' as u16,
        b'a' as u16,
        b's' as u16,
        b'k' as u16,
        b'b' as u16,
        b'a' as u16,
        b'r' as u16,
        b'B' as u16,
        b'u' as u16,
        b't' as u16,
        b't' as u16,
        b'o' as u16,
        b'n' as u16,
        b'C' as u16,
        b'r' as u16,
        b'e' as u16,
        b'a' as u16,
        b't' as u16,
        b'e' as u16,
        b'd' as u16,
        0,
    ];

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    // CLSID_TaskbarList: {56FDF344-FD6D-11d0-958A-006097C9A090}
    const CLSID_TASKBAR_LIST: Guid = Guid {
        data1: 0x56FD_F344,
        data2: 0xFD6D,
        data3: 0x11D0,
        data4: [0x95, 0x8A, 0x00, 0x60, 0x97, 0xC9, 0xA0, 0x90],
    };

    // IID_ITaskbarList3: {ea1afb91-9e28-4b86-90e9-9e9f8a5eefaf}
    const IID_ITASKBAR_LIST3: Guid = Guid {
        data1: 0xEA1A_FB91,
        data2: 0x9E28,
        data3: 0x4B86,
        data4: [0x90, 0xE9, 0x9E, 0x9F, 0x8A, 0x5E, 0xEF, 0xAF],
    };

    #[repr(C)]
    pub(super) struct ITaskbarList3 {
        lp_vtbl: *const ITaskbarList3Vtbl,
    }

    /// Exact COM vtable for `ITaskbarList3` (`ShObjIdl_core.h`), slots 0..=20.
    #[repr(C)]
    #[allow(dead_code)]
    pub(super) struct ITaskbarList3Vtbl {
        // IUnknown: 0..=2
        pub(super) query_interface: unsafe extern "system" fn(
            this: *mut ITaskbarList3,
            riid: *const Guid,
            ppv_object: *mut *mut c_void,
        ) -> Hresult,
        pub(super) add_ref: unsafe extern "system" fn(this: *mut ITaskbarList3) -> u32,
        pub(super) release: unsafe extern "system" fn(this: *mut ITaskbarList3) -> u32,
        // ITaskbarList: 3..=7
        pub(super) hr_init: unsafe extern "system" fn(this: *mut ITaskbarList3) -> Hresult,
        pub(super) add_tab:
            unsafe extern "system" fn(this: *mut ITaskbarList3, hwnd: Hwnd) -> Hresult,
        pub(super) delete_tab:
            unsafe extern "system" fn(this: *mut ITaskbarList3, hwnd: Hwnd) -> Hresult,
        pub(super) activate_tab:
            unsafe extern "system" fn(this: *mut ITaskbarList3, hwnd: Hwnd) -> Hresult,
        pub(super) set_active_alt:
            unsafe extern "system" fn(this: *mut ITaskbarList3, hwnd: Hwnd) -> Hresult,
        // ITaskbarList2: 8
        pub(super) mark_fullscreen_window: unsafe extern "system" fn(
            this: *mut ITaskbarList3,
            hwnd: Hwnd,
            f_fullscreen: Bool,
        ) -> Hresult,
        // ITaskbarList3: 9..=20
        pub(super) set_progress_value: unsafe extern "system" fn(
            this: *mut ITaskbarList3,
            hwnd: Hwnd,
            ull_completed: u64,
            ull_total: u64,
        ) -> Hresult,
        pub(super) set_progress_state: unsafe extern "system" fn(
            this: *mut ITaskbarList3,
            hwnd: Hwnd,
            tbp_flags: u32,
        ) -> Hresult,
        pub(super) register_tab: unsafe extern "system" fn(
            this: *mut ITaskbarList3,
            hwnd_tab: Hwnd,
            hwnd_mdi: Hwnd,
        ) -> Hresult,
        pub(super) unregister_tab:
            unsafe extern "system" fn(this: *mut ITaskbarList3, hwnd_tab: Hwnd) -> Hresult,
        pub(super) set_tab_order: unsafe extern "system" fn(
            this: *mut ITaskbarList3,
            hwnd_tab: Hwnd,
            hwnd_insert_before: Hwnd,
        ) -> Hresult,
        pub(super) set_tab_active: unsafe extern "system" fn(
            this: *mut ITaskbarList3,
            hwnd_tab: Hwnd,
            hwnd_mdi: Hwnd,
            dw_reserved: u32,
        ) -> Hresult,
        pub(super) thumb_bar_add_buttons: unsafe extern "system" fn(
            this: *mut ITaskbarList3,
            hwnd: Hwnd,
            c_buttons: u32,
            p_button: *mut ThumbButton,
        ) -> Hresult,
        pub(super) thumb_bar_update_buttons: unsafe extern "system" fn(
            this: *mut ITaskbarList3,
            hwnd: Hwnd,
            c_buttons: u32,
            p_button: *mut ThumbButton,
        ) -> Hresult,
        pub(super) thumb_bar_set_image_list: unsafe extern "system" fn(
            this: *mut ITaskbarList3,
            hwnd: Hwnd,
            himl: *mut c_void,
        ) -> Hresult,
        pub(super) set_overlay_icon: unsafe extern "system" fn(
            this: *mut ITaskbarList3,
            hwnd: Hwnd,
            h_icon: Hicon,
            psz_description: *const u16,
        ) -> Hresult,
        pub(super) set_thumbnail_tooltip: unsafe extern "system" fn(
            this: *mut ITaskbarList3,
            hwnd: Hwnd,
            psz_tip: *const u16,
        ) -> Hresult,
        pub(super) set_thumbnail_clip: unsafe extern "system" fn(
            this: *mut ITaskbarList3,
            hwnd: Hwnd,
            prc_clip: *const c_void,
        ) -> Hresult,
    }

    #[repr(C)]
    pub(super) struct BitmapInfoHeader {
        bi_size: u32,
        bi_width: i32,
        bi_height: i32,
        bi_planes: u16,
        bi_bit_count: u16,
        bi_compression: u32,
        bi_size_image: u32,
        bi_x_pels_per_meter: i32,
        bi_y_pels_per_meter: i32,
        bi_clr_used: u32,
        bi_clr_important: u32,
    }

    #[repr(C)]
    struct BitmapInfo {
        bmi_header: BitmapInfoHeader,
        bmi_colors: [u8; 4],
    }

    #[repr(C)]
    struct IconInfo {
        f_icon: Bool,
        x_hotspot: u32,
        y_hotspot: u32,
        hbm_mask: Hbitmap,
        hbm_color: Hbitmap,
    }

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> Hresult;
        fn CoUninitialize();
        fn CoCreateInstance(
            rclsid: *const Guid,
            p_unk_outer: *mut c_void,
            dw_cls_context: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> Hresult;
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterWindowMessageW(lp_string: *const u16) -> u32;
        fn ChangeWindowMessageFilterEx(
            hwnd: Hwnd,
            message: u32,
            action: u32,
            p_change_filter_struct: *mut c_void,
        ) -> Bool;
        fn CreateIconIndirect(piconinfo: *const IconInfo) -> Hicon;
        fn DestroyIcon(hicon: Hicon) -> Bool;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateDIBSection(
            hdc: Hdc,
            pbmi: *const BitmapInfo,
            usage: u32,
            ppv_bits: *mut *mut c_void,
            h_section: Handle,
            offset: u32,
        ) -> Hbitmap;
        fn CreateBitmap(
            n_width: i32,
            n_height: i32,
            n_planes: u32,
            n_bit_count: u32,
            lp_bits: *const c_void,
        ) -> Hbitmap;
        fn DeleteObject(ho: Hgdiobj) -> Bool;
    }

    #[link(name = "comctl32")]
    extern "system" {
        fn SetWindowSubclass(
            hwnd: Hwnd,
            pfn_subclass: Option<SubclassProc>,
            u_id_subclass: usize,
            dw_ref_data: usize,
        ) -> Bool;
        fn RemoveWindowSubclass(
            hwnd: Hwnd,
            pfn_subclass: Option<SubclassProc>,
            u_id_subclass: usize,
        ) -> Bool;
        fn DefSubclassProc(
            hwnd: Hwnd,
            u_msg: u32,
            w_param: Wparam,
            l_param: Lparam,
        ) -> Lresult;
    }

    static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);

    fn taskbar_created_msg() -> u32 {
        let cached = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
        if cached != 0 {
            return cached;
        }
        let msg = unsafe { RegisterWindowMessageW(TASKBAR_BUTTON_CREATED_W.as_ptr()) };
        if msg != 0 {
            TASKBAR_CREATED_MSG.store(msg, Ordering::Relaxed);
        }
        msg
    }

    #[derive(Clone, Copy)]
    pub(super) struct ButtonIcons {
        pub(super) like_unliked: Hicon,
        pub(super) like_liked: Hicon,
        pub(super) prev: Hicon,
        pub(super) play: Hicon,
        pub(super) pause: Hicon,
        pub(super) next: Hicon,
    }

    impl ButtonIcons {
        pub(super) fn create() -> Option<Self> {
            let mut created = [ptr::null_mut::<c_void>(); 6];
            let buffers = [
                render_like_unliked(),
                render_like_liked(),
                render_prev(),
                render_play(),
                render_pause(),
                render_next(),
            ];
            for (slot, pixels) in created.iter_mut().zip(buffers.iter()) {
                let hicon = create_hicon_from_bgra(pixels);
                if hicon.is_null() {
                    for h in created {
                        if !h.is_null() {
                            unsafe {
                                let _ = DestroyIcon(h);
                            }
                        }
                    }
                    return None;
                }
                *slot = hicon;
            }
            Some(Self {
                like_unliked: created[0],
                like_liked: created[1],
                prev: created[2],
                play: created[3],
                pause: created[4],
                next: created[5],
            })
        }

        pub(super) fn destroy(&mut self) {
            let handles = [
                &mut self.like_unliked,
                &mut self.like_liked,
                &mut self.prev,
                &mut self.play,
                &mut self.pause,
                &mut self.next,
            ];
            for h in handles {
                if !h.is_null() {
                    unsafe {
                        let _ = DestroyIcon(*h);
                    }
                    *h = ptr::null_mut();
                }
            }
        }
    }

    fn create_hicon_from_bgra(bgra: &[u8; ICON_BYTES]) -> Hicon {
        let bmi = BitmapInfo {
            bmi_header: BitmapInfoHeader {
                bi_size: size_of::<BitmapInfoHeader>() as u32,
                bi_width: ICON_SIZE as i32,
                bi_height: -(ICON_SIZE as i32), // top-down 32bpp DIB
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: BI_RGB,
                bi_size_image: 0,
                bi_x_pels_per_meter: 0,
                bi_y_pels_per_meter: 0,
                bi_clr_used: 0,
                bi_clr_important: 0,
            },
            bmi_colors: [0u8; 4],
        };

        unsafe {
            let mut bits_ptr: *mut c_void = ptr::null_mut();
            let hbm_color = CreateDIBSection(
                ptr::null_mut(),
                &bmi,
                DIB_RGB_COLORS,
                &mut bits_ptr,
                ptr::null_mut(),
                0,
            );
            if hbm_color.is_null() || bits_ptr.is_null() {
                if !hbm_color.is_null() {
                    let _ = DeleteObject(hbm_color);
                }
                return ptr::null_mut();
            }

            ptr::copy_nonoverlapping(bgra.as_ptr(), bits_ptr as *mut u8, ICON_BYTES);

            // 1-bit monochrome AND mask (32x32, 4 bytes per scanline, MSB-first).
            // Bit = 1 where transparent, 0 where opaque (fallback for non-alpha paths).
            let mut mask = [0u8; ICON_SIZE * (ICON_SIZE / 8)];
            for y in 0..ICON_SIZE {
                for x in 0..ICON_SIZE {
                    let alpha = bgra[(y * ICON_SIZE + x) * 4 + 3];
                    if alpha < 128 {
                        mask[y * (ICON_SIZE / 8) + (x / 8)] |= 0x80 >> (x % 8);
                    }
                }
            }

            let hbm_mask = CreateBitmap(
                ICON_SIZE as i32,
                ICON_SIZE as i32,
                1,
                1,
                mask.as_ptr() as *const c_void,
            );
            if hbm_mask.is_null() {
                let _ = DeleteObject(hbm_color);
                return ptr::null_mut();
            }

            let icon_info = IconInfo {
                f_icon: 1,
                x_hotspot: 0,
                y_hotspot: 0,
                hbm_mask,
                hbm_color,
            };
            let hicon = CreateIconIndirect(&icon_info);

            // CreateIconIndirect copies both bitmaps; free our temporary GDI objects immediately.
            let _ = DeleteObject(hbm_color);
            let _ = DeleteObject(hbm_mask);
            hicon
        }
    }

    pub(super) unsafe fn create_taskbar_list3() -> *mut ITaskbarList3 {
        let mut raw: *mut c_void = ptr::null_mut();
        let hr = CoCreateInstance(
            &CLSID_TASKBAR_LIST,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ITASKBAR_LIST3,
            &mut raw,
        );
        if hr < 0 || raw.is_null() {
            return ptr::null_mut();
        }
        let tbl = raw as *mut ITaskbarList3;
        let hr_init = ((*(*tbl).lp_vtbl).hr_init)(tbl);
        if hr_init < 0 {
            ((*(*tbl).lp_vtbl).release)(tbl);
            return ptr::null_mut();
        }
        tbl
    }

    pub(super) unsafe fn add_ref_taskbar(tbl: *mut ITaskbarList3) {
        if !tbl.is_null() {
            let _ = ((*(*tbl).lp_vtbl).add_ref)(tbl);
        }
    }

    pub(super) unsafe fn release_taskbar(tbl: *mut ITaskbarList3) {
        if !tbl.is_null() {
            let _ = ((*(*tbl).lp_vtbl).release)(tbl);
        }
    }

    pub(super) unsafe fn init_com_apartment() -> Option<bool> {
        let hr = CoInitializeEx(ptr::null_mut(), COINIT_APARTMENTTHREADED);
        if hr == S_OK || hr == S_FALSE {
            Some(true)
        } else if hr == RPC_E_CHANGED_MODE {
            // COM is already initialized in another concurrency model on this thread.
            Some(false)
        } else {
            None
        }
    }

    pub(super) unsafe fn uninit_com_if_needed(needs_uninit: bool) {
        if needs_uninit {
            CoUninitialize();
        }
    }

    struct TaskbarController {
        id: u64,
        hwnd: Hwnd,
        taskbar: *mut ITaskbarList3,
        com_needs_uninit: bool,
        icons: ButtonIcons,
        buttons_added: bool,
        last_add_attempt: Option<Instant>,
        state: WinTaskbarState,
        applied_state: Option<WinTaskbarState>,
        subclassed: bool,
        in_com_call: u32,
        destroy_pending: bool,
    }

    thread_local! {
        static NEXT_CONTROLLER_ID: Cell<u64> = const { Cell::new(1) };
        static CONTROLLER: RefCell<Option<TaskbarController>> = const { RefCell::new(None) };
        static DEFERRED_CLEANUP: RefCell<Vec<TaskbarController>> = const { RefCell::new(Vec::new()) };
    }

    fn next_controller_id() -> u64 {
        NEXT_CONTROLLER_ID.with(|cell| {
            let id = cell.get();
            cell.set(id.wrapping_add(1).max(1));
            id
        })
    }

    fn build_all_buttons(state: WinTaskbarState, icons: ButtonIcons) -> [ThumbButton; 4] {
        [
            build_like_button(state, icons.like_unliked, icons.like_liked),
            build_prev_button(icons.prev),
            build_play_pause_button(state, icons.play, icons.pause),
            build_next_button(icons.next),
        ]
    }

    fn cleanup_controller(mut ctrl: TaskbarController) {
        if ctrl.subclassed && !ctrl.hwnd.is_null() {
            unsafe {
                let _ = RemoveWindowSubclass(ctrl.hwnd, Some(subclass_proc), SUBCLASS_ID);
            }
        }
        if !ctrl.taskbar.is_null() {
            unsafe {
                release_taskbar(ctrl.taskbar);
            }
        }
        ctrl.icons.destroy();
        unsafe {
            uninit_com_if_needed(ctrl.com_needs_uninit);
        }
    }

    fn finish_com_call(ctrl_id: u64, tbl_ref: *mut ITaskbarList3) {
        unsafe {
            release_taskbar(tbl_ref);
        }
        let mut to_cleanup = CONTROLLER.with(|slot| {
            let mut borrow = slot.borrow_mut();
            if let Some(c) = borrow.as_mut() {
                if c.id == ctrl_id {
                    c.in_com_call = c.in_com_call.saturating_sub(1);
                    if c.destroy_pending && c.in_com_call == 0 {
                        return borrow.take();
                    }
                }
            }
            None
        });
        if to_cleanup.is_none() {
            to_cleanup = DEFERRED_CLEANUP.with(|slot| {
                let mut list = slot.borrow_mut();
                if let Some(pos) = list.iter().position(|c| c.id == ctrl_id) {
                    list[pos].in_com_call = list[pos].in_com_call.saturating_sub(1);
                    if list[pos].in_com_call == 0 {
                        return Some(list.swap_remove(pos));
                    }
                }
                None
            });
        }
        if let Some(ctrl) = to_cleanup {
            cleanup_controller(ctrl);
        }
    }

    fn try_add_buttons_for_current() {
        let prepared = CONTROLLER.with(|slot| {
            let mut borrow = slot.borrow_mut();
            let Some(c) = borrow.as_mut() else {
                return None;
            };
            if c.destroy_pending || c.taskbar.is_null() || c.buttons_added || c.in_com_call > 0 {
                return None;
            }
            c.in_com_call += 1;
            c.last_add_attempt = Some(Instant::now());
            let ctrl_id = c.id;
            let tbl = c.taskbar;
            unsafe {
                add_ref_taskbar(tbl);
            }
            let added_state = c.state;
            let buttons = build_all_buttons(added_state, c.icons);
            Some((ctrl_id, c.hwnd, tbl, added_state, buttons))
        });

        let Some((ctrl_id, hwnd, tbl, added_state, mut buttons)) = prepared else {
            return;
        };

        let hr = unsafe {
            ((*(*tbl).lp_vtbl).thumb_bar_add_buttons)(
                tbl,
                hwnd,
                buttons.len() as u32,
                buttons.as_mut_ptr(),
            )
        };

        if hr >= 0 {
            CONTROLLER.with(|slot| {
                if let Some(c) = slot.borrow_mut().as_mut() {
                    if c.id == ctrl_id && c.hwnd == hwnd && !c.destroy_pending {
                        c.buttons_added = true;
                        c.applied_state = Some(added_state);
                    }
                }
            });
        }

        finish_com_call(ctrl_id, tbl);
    }

    fn on_taskbar_button_created(hwnd: Hwnd) {
        let prepared = CONTROLLER.with(|slot| {
            let mut borrow = slot.borrow_mut();
            let Some(c) = borrow.as_mut() else {
                return None;
            };
            if c.hwnd != hwnd || c.destroy_pending || c.in_com_call > 0 {
                return None;
            }
            c.in_com_call += 1;
            c.buttons_added = false;
            c.applied_state = None;
            c.last_add_attempt = None;
            let old = c.taskbar;
            c.taskbar = ptr::null_mut();
            Some((c.id, old))
        });

        let Some((ctrl_id, old)) = prepared else {
            return;
        };

        // Recreate ITaskbarList3 so it binds to the new Shell_TrayWnd after Explorer restarts.
        let fresh = unsafe {
            release_taskbar(old);
            create_taskbar_list3()
        };

        let (matched_active, should_add, discard_fresh, mut to_cleanup) = CONTROLLER.with(|slot| {
            let mut borrow = slot.borrow_mut();
            if let Some(c) = borrow.as_mut() {
                if c.id == ctrl_id {
                    c.in_com_call = c.in_com_call.saturating_sub(1);
                    if c.destroy_pending || c.hwnd != hwnd {
                        let cleanup = if c.destroy_pending && c.in_com_call == 0 {
                            borrow.take()
                        } else {
                            None
                        };
                        return (true, false, true, cleanup);
                    }
                    c.taskbar = fresh;
                    return (true, !fresh.is_null(), false, None);
                }
            }
            (false, false, true, None)
        });

        if !matched_active {
            to_cleanup = DEFERRED_CLEANUP.with(|slot| {
                let mut list = slot.borrow_mut();
                if let Some(pos) = list.iter().position(|c| c.id == ctrl_id) {
                    list[pos].in_com_call = list[pos].in_com_call.saturating_sub(1);
                    if list[pos].in_com_call == 0 {
                        return Some(list.swap_remove(pos));
                    }
                }
                None
            });
        }

        if discard_fresh && !fresh.is_null() {
            unsafe {
                release_taskbar(fresh);
            }
        }
        if let Some(ctrl) = to_cleanup {
            cleanup_controller(ctrl);
            return;
        }
        if should_add {
            try_add_buttons_for_current();
        }
    }

    fn teardown_after_unsubclass(hwnd: Hwnd) {
        let to_cleanup = CONTROLLER.with(|slot| {
            let mut borrow = slot.borrow_mut();
            let Some(c) = borrow.as_mut() else {
                return None;
            };
            if c.hwnd != hwnd {
                return None;
            }
            c.subclassed = false;
            c.destroy_pending = true;
            if c.in_com_call == 0 {
                borrow.take()
            } else {
                None
            }
        });
        if let Some(ctrl) = to_cleanup {
            cleanup_controller(ctrl);
        }
    }

    unsafe extern "system" fn subclass_proc(
        hwnd: Hwnd,
        u_msg: u32,
        w_param: Wparam,
        l_param: Lparam,
        _u_id_subclass: usize,
        _dw_ref_data: usize,
    ) -> Lresult {
        if u_msg == WM_COMMAND {
            let notify_code = ((w_param >> 16) & 0xFFFF) as u16;
            let button_id = (w_param & 0xFFFF) as u16;
            if notify_code == THBN_CLICKED {
                if let Some(cmd) = command_from_button_id(button_id) {
                    emit(cmd);
                    return 0;
                }
            }
        } else if u_msg == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID);
            teardown_after_unsubclass(hwnd);
            return DefSubclassProc(hwnd, u_msg, w_param, l_param);
        } else {
            let created_msg = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
            if created_msg != 0 && u_msg == created_msg {
                on_taskbar_button_created(hwnd);
            }
        }
        DefSubclassProc(hwnd, u_msg, w_param, l_param)
    }

    pub fn attach(raw_hwnd: u64, initial: WinTaskbarState) {
        if raw_hwnd == 0 {
            return;
        }
        let hwnd = raw_hwnd as usize as Hwnd;

        let already_same = CONTROLLER.with(|slot| {
            slot.borrow()
                .as_ref()
                .map(|c| c.hwnd == hwnd && !c.destroy_pending)
                .unwrap_or(false)
        });
        if already_same {
            sync_state(initial);
            return;
        }

        let has_existing = CONTROLLER.with(|slot| slot.borrow().is_some());
        if has_existing {
            detach();
        }

        let created_msg = taskbar_created_msg();
        if created_msg != 0 {
            unsafe {
                let _ = ChangeWindowMessageFilterEx(
                    hwnd,
                    created_msg,
                    MSGFLT_ALLOW,
                    ptr::null_mut(),
                );
            }
        }

        let Some(com_needs_uninit) = (unsafe { init_com_apartment() }) else {
            return;
        };

        let Some(mut icons) = ButtonIcons::create() else {
            unsafe {
                uninit_com_if_needed(com_needs_uninit);
            }
            return;
        };

        let taskbar = unsafe { create_taskbar_list3() };

        let subclassed =
            unsafe { SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, 0) != 0 };
        if !subclassed {
            unsafe {
                release_taskbar(taskbar);
            }
            icons.destroy();
            unsafe {
                uninit_com_if_needed(com_needs_uninit);
            }
            return;
        }

        // Preserve any previous controller still unwinding an active COM call so its
        // HICONs and ITaskbarList3 are cleaned up cleanly by finish_com_call (zero leaks).
        let replaced = CONTROLLER.with(|slot| {
            slot.borrow_mut().replace(TaskbarController {
                id: next_controller_id(),
                hwnd,
                taskbar,
                com_needs_uninit,
                icons,
                buttons_added: false,
                last_add_attempt: None,
                state: initial,
                applied_state: None,
                subclassed: true,
                in_com_call: 0,
                destroy_pending: false,
            })
        });
        if let Some(mut old) = replaced {
            old.destroy_pending = true;
            if old.in_com_call == 0 {
                cleanup_controller(old);
            } else {
                DEFERRED_CLEANUP.with(|slot| slot.borrow_mut().push(old));
            }
        }

        try_add_buttons_for_current();
    }

    pub fn sync_state(state: WinTaskbarState) {
        enum Action {
            None,
            TryAdd,
            Update {
                ctrl_id: u64,
                hwnd: Hwnd,
                tbl: *mut ITaskbarList3,
                buttons: [ThumbButton; 2],
                count: u32,
            },
        }

        let action = CONTROLLER.with(|slot| {
            let mut borrow = slot.borrow_mut();
            let Some(c) = borrow.as_mut() else {
                return Action::None;
            };
            if c.destroy_pending {
                return Action::None;
            }
            let state_changed = c.state != state;
            c.state = state;

            if !c.buttons_added {
                if c.in_com_call == 0
                    && !c.taskbar.is_null()
                    && should_retry_add(
                        state_changed,
                        c.last_add_attempt,
                        Instant::now(),
                        ADD_RETRY_BACKOFF,
                    )
                {
                    return Action::TryAdd;
                }
                return Action::None;
            }
            if c.in_com_call > 0 || c.taskbar.is_null() {
                return Action::None;
            }

            let diff = match c.applied_state {
                Some(applied) => StateDiff::compute(applied, state),
                None => StateDiff {
                    like_changed: true,
                    play_changed: true,
                },
            };
            if !diff.any_changed() {
                return Action::None;
            }

            let mut buttons = [ThumbButton::zeroed(), ThumbButton::zeroed()];
            let mut count = 0usize;
            if diff.like_changed {
                buttons[count] =
                    build_like_button(state, c.icons.like_unliked, c.icons.like_liked);
                count += 1;
            }
            if diff.play_changed {
                buttons[count] = build_play_pause_button(state, c.icons.play, c.icons.pause);
                count += 1;
            }
            if count == 0 {
                return Action::None;
            }

            c.applied_state = Some(state);
            c.in_com_call += 1;
            let ctrl_id = c.id;
            let tbl = c.taskbar;
            unsafe {
                add_ref_taskbar(tbl);
            }
            Action::Update {
                ctrl_id,
                hwnd: c.hwnd,
                tbl,
                buttons,
                count: count as u32,
            }
        });

        match action {
            Action::None => {}
            Action::TryAdd => try_add_buttons_for_current(),
            Action::Update {
                ctrl_id,
                hwnd,
                tbl,
                mut buttons,
                count,
            } => {
                unsafe {
                    let _ = ((*(*tbl).lp_vtbl).thumb_bar_update_buttons)(
                        tbl,
                        hwnd,
                        count,
                        buttons.as_mut_ptr(),
                    );
                }
                finish_com_call(ctrl_id, tbl);
            }
        }
    }

    pub fn detach() {
        let (unsubclass_hwnd, to_cleanup) = CONTROLLER.with(|slot| {
            let mut borrow = slot.borrow_mut();
            let Some(c) = borrow.as_mut() else {
                return (ptr::null_mut(), None);
            };
            let hwnd = if c.subclassed {
                c.subclassed = false;
                c.hwnd
            } else {
                ptr::null_mut()
            };
            c.destroy_pending = true;
            if c.in_com_call == 0 {
                (hwnd, borrow.take())
            } else {
                (hwnd, None)
            }
        });

        if !unsubclass_hwnd.is_null() {
            unsafe {
                let _ = RemoveWindowSubclass(unsubclass_hwnd, Some(subclass_proc), SUBCLASS_ID);
            }
        }
        if let Some(ctrl) = to_cleanup {
            cleanup_controller(ctrl);
        }
    }

    #[cfg(test)]
    pub(super) fn debug_state_snapshot() -> (Option<(u64, bool, Option<Instant>, u32)>, usize) {
        let active = CONTROLLER.with(|slot| {
            slot.borrow()
                .as_ref()
                .map(|c| (c.id, c.buttons_added, c.last_add_attempt, c.in_com_call))
        });
        let deferred = DEFERRED_CLEANUP.with(|slot| slot.borrow().len());
        (active, deferred)
    }

    #[cfg(test)]
    pub(super) fn debug_begin_simulated_com_call() -> Option<(u64, *mut ITaskbarList3)> {
        CONTROLLER.with(|slot| {
            let mut borrow = slot.borrow_mut();
            let c = borrow.as_mut()?;
            c.in_com_call += 1;
            let tbl = c.taskbar;
            unsafe {
                add_ref_taskbar(tbl);
            }
            Some((c.id, tbl))
        })
    }

    #[cfg(test)]
    pub(super) fn debug_end_simulated_com_call(ctrl_id: u64, tbl: *mut ITaskbarList3) {
        finish_com_call(ctrl_id, tbl);
    }

    #[cfg(test)]
    pub(super) fn debug_try_add_buttons() {
        try_add_buttons_for_current();
    }
}

#[cfg(target_os = "windows")]
pub use imp::{attach, detach, sync_state};

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, offset_of, size_of};

    fn alpha_at(buf: &[u8; ICON_BYTES], x: usize, y: usize) -> u8 {
        buf[(y * ICON_SIZE + x) * 4 + 3]
    }

    fn verify_icon_invariants(name: &str, buf: &[u8; ICON_BYTES]) {
        let mut opaque_count = 0usize;
        let mut aa_count = 0usize;

        for y in 0..ICON_SIZE {
            for x in 0..ICON_SIZE {
                let idx = (y * ICON_SIZE + x) * 4;
                let (b, g, r, a) = (buf[idx], buf[idx + 1], buf[idx + 2], buf[idx + 3]);

                if a == 0 {
                    assert_eq!(
                        (b, g, r),
                        (0, 0, 0),
                        "{name}: transparent pixel ({x},{y}) must have zeroed RGB"
                    );
                } else {
                    assert_eq!(
                        (b, g, r),
                        (255, 255, 255),
                        "{name}: visible pixel ({x},{y}) must be straight white BGRA"
                    );
                    if a == 255 {
                        opaque_count += 1;
                    } else {
                        aa_count += 1;
                    }
                }

                // Ensure clean optical padding around the 1px outer canvas perimeter.
                if x == 0 || x == ICON_SIZE - 1 || y == 0 || y == ICON_SIZE - 1 {
                    assert_eq!(
                        a, 0,
                        "{name}: outer border pixel ({x},{y}) must remain transparent"
                    );
                }
            }
        }

        assert!(
            opaque_count >= 60,
            "{name}: expected substantial opaque glyph pixels, got {opaque_count}"
        );
        assert!(
            aa_count >= 16,
            "{name}: expected anti-aliased edge pixels, got {aa_count}"
        );
    }

    #[test]
    fn icon_rasterizers_produce_crisp_distinct_alpha_pixels() {
        let unliked = render_like_unliked();
        let liked = render_like_liked();
        let prev = render_prev();
        let play = render_play();
        let pause = render_pause();
        let next = render_next();

        verify_icon_invariants("like_unliked", &unliked);
        verify_icon_invariants("like_liked", &liked);
        verify_icon_invariants("prev", &prev);
        verify_icon_invariants("play", &play);
        verify_icon_invariants("pause", &pause);
        verify_icon_invariants("next", &next);

        assert_ne!(unliked, liked, "liked and unliked icons must differ");
        assert_ne!(play, pause, "play and pause icons must differ");
        assert_ne!(prev, next, "prev and next icons must differ");

        // Like (unliked): center '+' is opaque, gap between '+' and ring is transparent, ring is opaque.
        assert_eq!(alpha_at(&unliked, 16, 16), 255);
        assert_eq!(alpha_at(&unliked, 16, 8), 0);
        assert_eq!(alpha_at(&unliked, 16, 5), 255);

        // Like (liked): circle interior is opaque, checkmark cutout at vertex is transparent.
        assert_eq!(alpha_at(&liked, 16, 8), 255);
        assert!(
            alpha_at(&liked, 14, 20) < 32,
            "liked checkmark vertex should be cut out"
        );

        // Pause: transparent center channel between two opaque vertical bars.
        assert_eq!(alpha_at(&pause, 16, 16), 0);
        assert_eq!(alpha_at(&pause, 11, 16), 255);
        assert_eq!(alpha_at(&pause, 21, 16), 255);

        // Play: opaque interior around centroid, transparent at top-right corner outside triangle.
        assert_eq!(alpha_at(&play, 15, 16), 255);
        assert_eq!(alpha_at(&play, 24, 8), 0);

        // Prev and Next must be exact horizontal mirrors of each other.
        for y in 0..ICON_SIZE {
            for x in 0..ICON_SIZE {
                assert_eq!(
                    alpha_at(&prev, x, y),
                    alpha_at(&next, ICON_SIZE - 1 - x, y),
                    "prev and next must mirror horizontally at ({x},{y})"
                );
            }
        }
    }

    #[test]
    fn thumbbutton_abi_layout_matches_win32_spec() {
        assert_eq!(offset_of!(ThumbButton, dw_mask), 0);
        assert_eq!(offset_of!(ThumbButton, i_id), 4);
        assert_eq!(offset_of!(ThumbButton, i_bitmap), 8);

        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(offset_of!(ThumbButton, h_icon), 16);
            assert_eq!(offset_of!(ThumbButton, sz_tip), 24);
            assert_eq!(offset_of!(ThumbButton, dw_flags), 544);
            assert_eq!(size_of::<ThumbButton>(), 552);
            assert_eq!(align_of::<ThumbButton>(), 8);
        }

        #[cfg(target_pointer_width = "32")]
        {
            assert_eq!(offset_of!(ThumbButton, h_icon), 12);
            assert_eq!(offset_of!(ThumbButton, sz_tip), 16);
            assert_eq!(offset_of!(ThumbButton, dw_flags), 536);
            assert_eq!(size_of::<ThumbButton>(), 540);
            assert_eq!(align_of::<ThumbButton>(), 4);
        }
    }

    #[test]
    fn encode_tip_utf16_null_terminated_and_bounded() {
        for sample in [
            TIP_SAVE_LIKED,
            TIP_REMOVE_LIKED,
            TIP_PREV,
            TIP_PLAY,
            TIP_PAUSE,
            TIP_NEXT,
            "",
        ] {
            let encoded = encode_tip_utf16(sample);
            let nul_pos = encoded
                .iter()
                .position(|&u| u == 0)
                .expect("tooltip must be null-terminated");
            let decoded = String::from_utf16(&encoded[..nul_pos]).expect("valid UTF-16");
            assert_eq!(decoded, sample);
            assert_eq!(encoded[259], 0);
        }

        // Oversized ASCII string truncates cleanly at 259 units + NUL.
        let long_ascii = "A".repeat(400);
        let encoded_long = encode_tip_utf16(&long_ascii);
        assert_eq!(encoded_long[258], b'A' as u16);
        assert_eq!(encoded_long[259], 0);

        // Surrogate pair right at unit index 258 must not be split in half.
        let mut boundary = "x".repeat(258);
        boundary.push('\u{1F3B5}');
        let encoded_boundary = encode_tip_utf16(&boundary);
        let nul_pos = encoded_boundary.iter().position(|&u| u == 0).unwrap();
        assert_eq!(nul_pos, 258);
        assert_eq!(encoded_boundary[258], 0);
        assert_eq!(encoded_boundary[259], 0);
    }

    #[test]
    fn state_diff_buttons_and_command_mapping() {
        let s0 = WinTaskbarState::default();
        assert!(!StateDiff::compute(s0, s0).any_changed());

        let s_like = WinTaskbarState {
            is_liked: true,
            ..s0
        };
        let d_like = StateDiff::compute(s0, s_like);
        assert!(d_like.like_changed);
        assert!(!d_like.play_changed);

        let s_enable = WinTaskbarState {
            like_enabled: true,
            ..s0
        };
        let d_enable = StateDiff::compute(s0, s_enable);
        assert!(d_enable.like_changed);
        assert!(!d_enable.play_changed);

        let s_play = WinTaskbarState {
            is_playing: true,
            ..s0
        };
        let d_play = StateDiff::compute(s0, s_play);
        assert!(!d_play.like_changed);
        assert!(d_play.play_changed);

        let fake_a = 0x100usize as Hicon;
        let fake_b = 0x200usize as Hicon;

        let btn_disabled = build_like_button(s0, fake_a, fake_b);
        assert_eq!(btn_disabled.i_id, BTN_ID_LIKE);
        assert_eq!(btn_disabled.dw_mask, THB_ALL_ICON_BUTTON);
        assert_eq!(btn_disabled.h_icon, fake_a);
        assert_eq!(btn_disabled.dw_flags, THBF_DISABLED);
        let tip_nul = btn_disabled.sz_tip.iter().position(|&u| u == 0).unwrap();
        assert_eq!(
            String::from_utf16(&btn_disabled.sz_tip[..tip_nul]).unwrap(),
            TIP_SAVE_LIKED
        );

        let btn_liked = build_like_button(
            WinTaskbarState {
                is_playing: false,
                is_liked: true,
                like_enabled: true,
            },
            fake_a,
            fake_b,
        );
        assert_eq!(btn_liked.h_icon, fake_b);
        assert_eq!(btn_liked.dw_flags, THBF_ENABLED);
        let tip_nul = btn_liked.sz_tip.iter().position(|&u| u == 0).unwrap();
        assert_eq!(
            String::from_utf16(&btn_liked.sz_tip[..tip_nul]).unwrap(),
            TIP_REMOVE_LIKED
        );

        let btn_play = build_play_pause_button(s0, fake_a, fake_b);
        assert_eq!(btn_play.i_id, BTN_ID_PLAY_PAUSE);
        assert_eq!(btn_play.h_icon, fake_a);
        let tip_nul = btn_play.sz_tip.iter().position(|&u| u == 0).unwrap();
        assert_eq!(
            String::from_utf16(&btn_play.sz_tip[..tip_nul]).unwrap(),
            TIP_PLAY
        );

        let btn_pause = build_play_pause_button(s_play, fake_a, fake_b);
        assert_eq!(btn_pause.h_icon, fake_b);
        let tip_nul = btn_pause.sz_tip.iter().position(|&u| u == 0).unwrap();
        assert_eq!(
            String::from_utf16(&btn_pause.sz_tip[..tip_nul]).unwrap(),
            TIP_PAUSE
        );

        assert_eq!(command_from_button_id(1001), Some(WinTaskbarCommand::ToggleLike));
        assert_eq!(command_from_button_id(1002), Some(WinTaskbarCommand::Prev));
        assert_eq!(command_from_button_id(1003), Some(WinTaskbarCommand::PlayPause));
        assert_eq!(command_from_button_id(1004), Some(WinTaskbarCommand::Next));
        assert_eq!(command_from_button_id(9999), None);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_com_vtable_abi_and_live_hicon_creation() {
        let ptr_sz = size_of::<usize>();
        assert_eq!(size_of::<imp::Guid>(), 16);
        assert_eq!(size_of::<imp::BitmapInfoHeader>(), 40);
        assert_eq!(size_of::<imp::ITaskbarList3Vtbl>(), 21 * ptr_sz);
        assert_eq!(offset_of!(imp::ITaskbarList3Vtbl, release), 2 * ptr_sz);
        assert_eq!(offset_of!(imp::ITaskbarList3Vtbl, hr_init), 3 * ptr_sz);
        assert_eq!(
            offset_of!(imp::ITaskbarList3Vtbl, mark_fullscreen_window),
            8 * ptr_sz
        );
        assert_eq!(
            offset_of!(imp::ITaskbarList3Vtbl, thumb_bar_add_buttons),
            15 * ptr_sz
        );
        assert_eq!(
            offset_of!(imp::ITaskbarList3Vtbl, thumb_bar_update_buttons),
            16 * ptr_sz
        );
        assert_eq!(
            offset_of!(imp::ITaskbarList3Vtbl, set_thumbnail_clip),
            20 * ptr_sz
        );

        // Verify all 6 HICONs can be created and destroyed cleanly via GDI/User32.
        let mut icons = imp::ButtonIcons::create().expect("HICON creation should succeed");
        assert!(!icons.like_unliked.is_null());
        assert!(!icons.like_liked.is_null());
        assert!(!icons.prev.is_null());
        assert!(!icons.play.is_null());
        assert!(!icons.pause.is_null());
        assert!(!icons.next.is_null());
        icons.destroy();
        assert!(icons.like_unliked.is_null());

        // Verify live COM CoCreateInstance(CLSID_TaskbarList, IID_ITaskbarList3) + HrInit + Release.
        unsafe {
            let needs_uninit = imp::init_com_apartment().expect("COM apartment init should succeed");
            let tbl = imp::create_taskbar_list3();
            assert!(!tbl.is_null(), "ITaskbarList3 creation + HrInit should succeed");
            imp::release_taskbar(tbl);
            imp::uninit_com_if_needed(needs_uninit);
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_live_hwnd_subclass_dispatch_sync_and_cleanup() {
        #[link(name = "user32")]
        extern "system" {
            fn CreateWindowExW(
                dw_ex_style: u32,
                lp_class_name: *const u16,
                lp_window_name: *const u16,
                dw_style: u32,
                x: i32,
                y: i32,
                n_width: i32,
                n_height: i32,
                hwnd_parent: *mut c_void,
                h_menu: *mut c_void,
                h_instance: *mut c_void,
                lp_param: *mut c_void,
            ) -> *mut c_void;
            fn DestroyWindow(hwnd: *mut c_void) -> i32;
            fn SendMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
            fn RegisterWindowMessageW(lp_string: *const u16) -> u32;
        }

        const WS_POPUP: u32 = 0x8000_0000;
        const WM_COMMAND: u32 = 0x0111;
        const THBN_CLICKED: usize = 0x1800;

        let class_static: [u16; 7] = [
            b'S' as u16,
            b'T' as u16,
            b'A' as u16,
            b'T' as u16,
            b'I' as u16,
            b'C' as u16,
            0,
        ];
        let title_empty: [u16; 1] = [0];
        let msg_name: Vec<u16> = "TaskbarButtonCreated\0".encode_utf16().collect();

        // Guard zero HWND and idle detach no-ops.
        attach(0, WinTaskbarState::default());
        detach();

        let mut rx = take_receiver().expect("first take_receiver must return Some");
        assert!(
            take_receiver().is_none(),
            "second take_receiver must return None"
        );

        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_static.as_ptr(),
                title_empty.as_ptr(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert!(!hwnd.is_null(), "hidden test HWND creation must succeed");

        let raw_hwnd = hwnd as usize as u64;
        let initial = WinTaskbarState {
            is_playing: false,
            is_liked: false,
            like_enabled: true,
        };
        attach(raw_hwnd, initial);

        // Verify WM_COMMAND THBN_CLICKED dispatches all 4 button commands via subclass.
        unsafe {
            let _ = SendMessageW(hwnd, WM_COMMAND, (THBN_CLICKED << 16) | 1001, 0);
            let _ = SendMessageW(hwnd, WM_COMMAND, (THBN_CLICKED << 16) | 1002, 0);
            let _ = SendMessageW(hwnd, WM_COMMAND, (THBN_CLICKED << 16) | 1003, 0);
            let _ = SendMessageW(hwnd, WM_COMMAND, (THBN_CLICKED << 16) | 1004, 0);
            // Non-THBN_CLICKED WM_COMMAND must be ignored.
            let _ = SendMessageW(hwnd, WM_COMMAND, 1001, 0);
        }

        assert_eq!(rx.try_recv().ok(), Some(WinTaskbarCommand::ToggleLike));
        assert_eq!(rx.try_recv().ok(), Some(WinTaskbarCommand::Prev));
        assert_eq!(rx.try_recv().ok(), Some(WinTaskbarCommand::PlayPause));
        assert_eq!(rx.try_recv().ok(), Some(WinTaskbarCommand::Next));
        assert!(rx.try_recv().is_err(), "non-THBN command must not emit");

        // Exercise state sync (no-op + transitions) and simulated Explorer TaskbarButtonCreated.
        sync_state(initial);
        sync_state(WinTaskbarState {
            is_playing: true,
            is_liked: true,
            like_enabled: true,
        });
        sync_state(WinTaskbarState {
            is_playing: false,
            is_liked: false,
            like_enabled: false,
        });
        let created_msg = unsafe { RegisterWindowMessageW(msg_name.as_ptr()) };
        assert_ne!(created_msg, 0);
        unsafe {
            let _ = SendMessageW(hwnd, created_msg, 0, 0);
        }

        // Detach must remove subclass so subsequent THBN_CLICKED produces no events.
        detach();
        unsafe {
            let _ = SendMessageW(hwnd, WM_COMMAND, (THBN_CLICKED << 16) | 1003, 0);
        }
        assert!(
            rx.try_recv().is_err(),
            "clicks after detach must not emit commands"
        );

        // Re-attach and destroy window directly to verify WM_NCDESTROY auto-cleanup.
        attach(raw_hwnd, initial);
        unsafe {
            let _ = SendMessageW(hwnd, WM_COMMAND, (THBN_CLICKED << 16) | 1002, 0);
        }
        assert_eq!(rx.try_recv().ok(), Some(WinTaskbarCommand::Prev));
        unsafe {
            assert_ne!(DestroyWindow(hwnd), 0);
        }
        // Idempotent no-ops after WM_NCDESTROY cleanup.
        sync_state(initial);
        detach();
    }

    #[test]
    fn add_retry_backoff_prevents_30hz_hammering() {
        let t0 = Instant::now();
        let backoff = ADD_RETRY_BACKOFF;
        assert!(backoff >= Duration::from_secs(2));

        // Unchanged state never retries, even well past backoff.
        assert!(!should_retry_add(false, None, t0, backoff));
        assert!(!should_retry_add(false, Some(t0), t0 + Duration::from_secs(10), backoff));

        // First attempt with changed state is allowed when no prior attempt recorded.
        assert!(should_retry_add(true, None, t0, backoff));

        // Changed state within backoff window must not retry.
        assert!(!should_retry_add(
            true,
            Some(t0),
            t0 + Duration::from_millis(33),
            backoff
        ));
        assert!(!should_retry_add(
            true,
            Some(t0),
            t0 + Duration::from_millis(1999),
            backoff
        ));

        // Changed state at or past backoff boundary retries once.
        assert!(should_retry_add(true, Some(t0), t0 + backoff, backoff));
        assert!(should_retry_add(
            true,
            Some(t0),
            t0 + backoff + Duration::from_millis(500),
            backoff
        ));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_retry_backoff_and_deferred_cleanup_on_reentrant_attach() {
        #[link(name = "user32")]
        extern "system" {
            fn CreateWindowExW(
                dw_ex_style: u32,
                lp_class_name: *const u16,
                lp_window_name: *const u16,
                dw_style: u32,
                x: i32,
                y: i32,
                n_width: i32,
                n_height: i32,
                hwnd_parent: *mut c_void,
                h_menu: *mut c_void,
                h_instance: *mut c_void,
                lp_param: *mut c_void,
            ) -> *mut c_void;
            fn DestroyWindow(hwnd: *mut c_void) -> i32;
        }

        const WS_POPUP: u32 = 0x8000_0000;
        let class_static: [u16; 7] = [
            b'S' as u16,
            b'T' as u16,
            b'A' as u16,
            b'T' as u16,
            b'I' as u16,
            b'C' as u16,
            0,
        ];
        let title_empty: [u16; 1] = [0];

        let make_hwnd = || unsafe {
            let h = CreateWindowExW(
                0,
                class_static.as_ptr(),
                title_empty.as_ptr(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!h.is_null());
            h
        };

        let hwnd_a = make_hwnd();
        let hwnd_b = make_hwnd();

        let initial = WinTaskbarState {
            is_playing: false,
            is_liked: false,
            like_enabled: true,
        };
        attach(hwnd_a as usize as u64, initial);

        let (active_a, deferred_0) = imp::debug_state_snapshot();
        let (id_a, _added_a, attempt_0, in_call_0) = active_a.expect("controller A active");
        assert_eq!(deferred_0, 0);
        assert_eq!(in_call_0, 0);
        assert!(attempt_0.is_some(), "initial attach records attempt timestamp");

        // Unchanged 30 Hz ticks must not re-attempt ThumbBarAddButtons.
        for _ in 0..30 {
            sync_state(initial);
        }
        let (active_after_ticks, _) = imp::debug_state_snapshot();
        assert_eq!(active_after_ticks.unwrap().2, attempt_0);

        // State changes inside the 2s backoff must also not re-attempt ThumbBarAddButtons.
        sync_state(WinTaskbarState {
            is_playing: true,
            ..initial
        });
        let (active_after_change, _) = imp::debug_state_snapshot();
        assert_eq!(active_after_change.unwrap().2, attempt_0);

        // Simulate an in-flight COM call on controller A.
        let (sim_id, sim_tbl) =
            imp::debug_begin_simulated_com_call().expect("simulated COM call begins");
        assert_eq!(sim_id, id_a);

        // Re-entrant try_add_buttons while in_com_call > 0 must be a no-op.
        imp::debug_try_add_buttons();
        let (active_during_com, _) = imp::debug_state_snapshot();
        assert_eq!(active_during_com.unwrap().3, 1);
        assert_eq!(active_during_com.unwrap().2, attempt_0);

        // Re-entrant attach(hwnd_b) must defer controller A instead of overwriting/leaking it.
        attach(hwnd_b as usize as u64, initial);
        let (active_b, deferred_1) = imp::debug_state_snapshot();
        let (id_b, _, _, in_call_b) = active_b.expect("controller B active");
        assert_ne!(id_b, id_a);
        assert_eq!(in_call_b, 0);
        assert_eq!(deferred_1, 1, "controller A must be queued for deferred cleanup");

        // Finishing controller A's COM call must cleanly drain DEFERRED_CLEANUP without affecting B.
        imp::debug_end_simulated_com_call(sim_id, sim_tbl);
        let (active_b_after, deferred_2) = imp::debug_state_snapshot();
        assert_eq!(active_b_after.expect("controller B still active").0, id_b);
        assert_eq!(deferred_2, 0, "deferred controller A must be cleaned up on unwind");

        detach();
        let (active_none, deferred_final) = imp::debug_state_snapshot();
        assert!(active_none.is_none());
        assert_eq!(deferred_final, 0);

        unsafe {
            assert_ne!(DestroyWindow(hwnd_a), 0);
            assert_ne!(DestroyWindow(hwnd_b), 0);
        }
    }
}
