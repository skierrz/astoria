//! Pure-Rust, zero-framework core UI, dirty-rect compositor, fixed-point scaler,
//! Winamp 2.91 3-window magnetic docking engine, and native Win32 host for Astoria.
//!
//! All core UI, geometry, compositor, scaler, and session modules enforce
//! `#![forbid(unsafe_code)]`; only `win32_host` contains tightly audited Win32 FFI
//! linking `user32`, `gdi32`, `shell32`, and `kernel32` directly with zero external
//! windowing framework dependencies.

pub mod bitmap_ui;
pub mod controller;
pub mod dialog;
pub mod dock;
pub mod native_session;
pub mod platform;
pub mod scaler;
pub mod surface;
pub mod win32_host;

pub use bitmap_ui::{
    draw_bevel_button, draw_context_menu, draw_context_menu_at, draw_modern_eq_window,
    draw_modern_main_window, draw_modern_playlist_window, draw_text_5x7, draw_text_5x7_clipped,
    draw_tooltip_pill, glyph_5x7, measure_context_menu, measure_text_5x7, ButtonVisualState,
    ContextMenuItem, UiColors, FONT_5X7, GLYPH_5X7_ADVANCE, GLYPH_5X7_H, GLYPH_5X7_W,
};
pub use controller::{
    run_native_app, run_native_app_with_options, EngineAction, EngineContext, EngineRenderSnapshot,
    NativeAppController, NativeAppDriver,
};
pub use dialog::{DialogButton, DialogHit, DialogItem, DialogLayout, DialogSpec};
pub use dock::{
    are_flush_touching, scaled_dim, DockLayout, DockWindowId, DockWindowState, ScreenRect,
    DEFAULT_PL_HEIGHT, DEFAULT_SCALE_PERCENT, DEFAULT_SNAP_PX, MAX_SCALE_PERCENT,
    MIN_SCALE_PERCENT,
};
pub use native_session::{
    load_default_or_path_skin, NativeWinampSession, SessionConfig, SessionHost, MARQUEE_TICK_MS,
    TOOLTIP_DELAY_MS, VIS_TICK_MS,
};
pub use platform::{
    ControlFlow, GhostOutlineSpec, HostError, HostEvent, KeyCode, Modifiers, MouseButton,
    MoveResizeMode, PlatformHost, SurfaceTarget, WindowCreateConfig,
};
pub use scaler::{region_mask_to_rects, scale_dirty_rect, ScaleQuality};
pub use surface::{bgra, bgra_to_rgba, blend_bgra, rgb, rgba_to_bgra, BgraSurface, DirtyRect};
pub use win32_host::{
    decode_utf16_nul_terminated, ghost_bounding_box, pack_region_data, pack_region_data_words,
    premul_bgra, rasterize_ghost_outline, rasterize_ghost_outline_into, GhostRaster,
    HostWakeHandle, Win32Host, MAX_GHOST_DIM, WM_APP_WAKE,
};
