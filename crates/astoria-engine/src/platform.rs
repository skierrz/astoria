//! Cross-platform native windowing & presentation contract (`PlatformHost`).
//!
//! Decouples Astoria's pure-Rust UI, docking, and dirty-rect compositor from OS-specific
//! backends (`win32_host.rs` on Windows, `macos_host.rs` on macOS AppKit/CALayer,
//! `linux_host.rs` on Linux X11/Wayland).

#![forbid(unsafe_code)]

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::dock::{DockWindowId, ScreenRect};
use crate::surface::DirtyRect;

/// Drag/resize interaction mode for moving or resizing the 3-window Winamp deck.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MoveResizeMode {
    /// Ultra-responsive Winamp ghost-outline preview while dragging/resizing, committing
    /// physical window bounds on pointer release with zero intermediate buffer reallocs.
    #[default]
    Ghost,
    /// Live continuous window repositioning/resizing on every pointer delta.
    FastLive,
}

/// Mouse button identifier for pointer events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

/// Keyboard modifier state accompanying pointer and key events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
}

/// OS-independent logical key codes for keyboard shortcuts and inline search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyCode {
    Escape,
    Enter,
    Space,
    Backspace,
    Delete,
    Tab,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    F(u8),
    Char(char),
    Unknown(u32),
}

/// Events delivered from the native OS host loop to Astoria's pure-Rust application controller.
#[derive(Debug, Clone, PartialEq)]
pub enum HostEvent {
    MouseDown {
        window: DockWindowId,
        x: i32,
        y: i32,
        button: MouseButton,
        modifiers: Modifiers,
    },
    MouseUp {
        window: DockWindowId,
        x: i32,
        y: i32,
        button: MouseButton,
        modifiers: Modifiers,
    },
    MouseMove {
        window: DockWindowId,
        x: i32,
        y: i32,
        modifiers: Modifiers,
    },
    MouseWheel {
        window: DockWindowId,
        x: i32,
        y: i32,
        delta_x: f32,
        delta_y: f32,
        modifiers: Modifiers,
    },
    MouseLeave {
        window: DockWindowId,
    },
    KeyDown {
        window: DockWindowId,
        key: KeyCode,
        modifiers: Modifiers,
    },
    Char {
        window: DockWindowId,
        ch: char,
    },
    WindowClose {
        window: DockWindowId,
    },
    FocusLost {
        window: DockWindowId,
    },
    /// Signals a skin or palette hot-swap request (e.g. file drop or external watcher).
    HotSwapRequested,
    /// Periodic animation/audio-telemetry frame tick with elapsed milliseconds.
    Tick {
        dt_ms: u32,
    },
    /// Reports finalized OS-level window geometry after a native drag or dock snap.
    DockMoved {
        positions: Vec<(DockWindowId, ScreenRect)>,
    },
    /// Files dropped onto a native window (e.g. `.wsz` skins or audio files).
    FilesDropped {
        window: DockWindowId,
        paths: Vec<PathBuf>,
    },
    /// OS released pointer capture (e.g. `WM_CAPTURECHANGED` on Alt-Tab).
    CaptureLost {
        window: DockWindowId,
    },
    /// Window gained or lost foreground activation.
    WindowActivated {
        window: DockWindowId,
        active: bool,
    },
}

/// Specification for rendering the translucent Winamp-style drag/resize ghost outline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GhostOutlineSpec {
    pub rects: Vec<ScreenRect>,
    pub label: String,
    pub accent_rgb: [u8; 3],
}

impl GhostOutlineSpec {
    /// Astoria warm amber `#F2B749` default accent for ghost outlines.
    pub const DEFAULT_ACCENT_RGB: [u8; 3] = [0xF2, 0xB7, 0x49];

    pub fn new(rects: Vec<ScreenRect>, label: impl Into<String>, accent_rgb: [u8; 3]) -> Self {
        Self {
            rects,
            label: label.into(),
            accent_rgb,
        }
    }
}

/// Creation descriptor for one of Astoria's three independent native windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowCreateConfig {
    pub id: DockWindowId,
    pub rect: ScreenRect,
    pub visible: bool,
    pub always_on_top: bool,
}

/// Loop continuation directive returned by `PlatformHost::run_event_loop` handlers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlFlow {
    Continue,
    Exit,
}

/// Error returned by native platform host operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostError(pub String);

impl HostError {
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HostError {}

/// Native OS host interface implemented per platform (`win32_host`, `macos_host`, `linux_host`).
///
/// All coordinates passed to `create_windows`, `defer_move_resize`, `show_ghost_outline`,
/// and returned by `monitor_work_areas` are physical virtual-desktop screen pixels.
/// `present_dirty_rect` accepts packed little-endian BGRA `u32` (`0xAA_RR_GG_BB`) buffers.
pub trait PlatformHost {
    /// Creates the native OS windows (`Main`, `Eq`, `Playlist`) with initial bounds and visibility.
    fn create_windows(&mut self, configs: &[WindowCreateConfig]) -> Result<(), HostError>;

    /// Presents only the `dirty` sub-rectangle of `pixels` (`surface_w x surface_h` packed BGRA)
    /// to the target native window's backing store with zero full-window redraws.
    fn present_dirty_rect(
        &mut self,
        window: DockWindowId,
        pixels: &[u32],
        surface_w: u32,
        surface_h: u32,
        dirty: DirtyRect,
    ) -> Result<(), HostError>;

    /// Applies an optional non-rectangular window region (`REGION.TXT` run-length rectangles
    /// in physical window-local pixels). Passing `None` restores the full rectangular region.
    fn set_window_region(
        &mut self,
        window: DockWindowId,
        rects: Option<&[ScreenRect]>,
    ) -> Result<(), HostError>;

    /// Atomically repositions, resizes, and optionally toggles visibility for one or more
    /// windows in a single compositor transaction (e.g. Win32 `BeginDeferWindowPos`).
    fn defer_move_resize(
        &mut self,
        updates: &[(DockWindowId, ScreenRect, Option<bool>)],
    ) -> Result<(), HostError>;

    /// Shows or updates the translucent ghost-outline overlay across `spec.rects`.
    fn show_ghost_outline(&mut self, spec: &GhostOutlineSpec) -> Result<(), HostError>;

    /// Hides the ghost-outline overlay and releases any temporary overlay buffers.
    fn hide_ghost_outline(&mut self) -> Result<(), HostError>;

    /// Returns the usable work-area rectangles (excluding taskbar/dock) of all active monitors.
    fn monitor_work_areas(&self) -> Vec<ScreenRect>;

    /// Updates the OS window / taskbar title for `window`.
    fn set_window_title(&mut self, window: DockWindowId, title: &str) -> Result<(), HostError>;

    /// Runs the native message loop, dispatching each `HostEvent` to `handler` until
    /// `ControlFlow::Exit` is returned or the OS terminates the loop.
    fn run_event_loop<F>(&mut self, handler: F) -> Result<(), HostError>
    where
        F: FnMut(&mut Self, HostEvent) -> ControlFlow;
}
