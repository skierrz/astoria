//! Clean-room Winamp Classic (`.wsz`) skin parser, renderer, and hit-tester for Astoria.

pub mod bmp;
pub mod clean_default;
pub(crate) mod font;
pub mod palette;
pub mod render;
pub mod text_configs;
pub mod zip_loader;

use bmp::RgbaImage;
use text_configs::{PleditConfig, RegionMasks, VisColors};

pub use palette::{SkinUiPalette, DIALOG_BORDER_PAD, DIALOG_TITLE_HEIGHT};
pub use render::{
    pl_radio_chip_layout, pl_radio_chips_visible, pl_tab_layout, pl_tab_layout_for,
    playlist_visible_rows, playlist_visible_rows_for, playlist_visible_rows_for_state,
    rgba_to_bgra_u32, snap_options_height, snap_options_width, snap_pl_height, snap_pl_width,
    ClassicHit, ClassicPlTab, ClassicPlayState, ClassicRadioChip, ClassicRenderState,
    ClassicRepeatMode, ClassicShuffleMode, ClassicTrackRow, ClassicVisMode, WinampWindowKind,
    EQ_HEIGHT, LYRICS_DEFAULT_HEIGHT, LYRICS_MAX_HEIGHT, LYRICS_MAX_WIDTH, LYRICS_MIN_HEIGHT,
    LYRICS_MIN_WIDTH, MAIN_HEIGHT, MARQUEE_HEIGHT, MARQUEE_WIDTH, MARQUEE_X, MARQUEE_Y,
    OPTIONS_DEFAULT_HEIGHT, OPTIONS_EXPANDED_WIDTH, OPTIONS_MAX_HEIGHT, OPTIONS_MAX_WIDTH,
    OPTIONS_MIN_HEIGHT, OPTIONS_MIN_WIDTH, PL_HEIGHT, PL_MAX_HEIGHT, PL_MAX_WIDTH, PL_MIN_HEIGHT,
    PL_MIN_WIDTH, PL_TILE_H, PL_TILE_W, SHADE_HEIGHT, VIS_HEIGHT, VIS_WIDTH, VIS_X, VIS_Y,
    WINAMP_WIDTH,
};
pub use zip_loader::WszError;

#[derive(Debug, Clone)]
pub struct WszSkin {
    pub name: String,
    pub main: RgbaImage,
    pub titlebar: RgbaImage,
    pub cbuttons: RgbaImage,
    pub shufrep: RgbaImage,
    pub volume: RgbaImage,
    pub balance: RgbaImage,
    pub posbar: RgbaImage,
    pub monoster: RgbaImage,
    pub playpaus: RgbaImage,
    pub numbers: RgbaImage,
    pub text: RgbaImage,
    pub eqmain: RgbaImage,
    pub eq_ex: Option<RgbaImage>,
    pub pledit: RgbaImage,
    pub gen: Option<RgbaImage>,
    pub vis_colors: VisColors,
    pub pledit_config: PleditConfig,
    pub regions: RegionMasks,
    pub region_mask_normal: Option<Vec<u8>>,
    pub region_mask_shade: Option<Vec<u8>>,
    pub region_mask_eq: Option<Vec<u8>>,
    pub warnings: Vec<String>,
}
