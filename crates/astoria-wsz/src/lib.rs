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
    balance_slider_from_x, eq_slider_db_from_y, pl_radio_chip_layout, pl_radio_chips_visible,
    pl_tab_layout, pl_tab_layout_for, playlist_visible_rows, playlist_visible_rows_for,
    playlist_visible_rows_for_state, rgba_to_bgra_u32, seek_slider_from_x, snap_options_height,
    snap_options_width, snap_pl_height, snap_pl_width, volume_slider_from_x, ClassicHit,
    ClassicPlTab, ClassicPlayState, ClassicRadioChip, ClassicRenderState, ClassicRepeatMode,
    ClassicShuffleMode, ClassicTrackRow, ClassicVisMode, WinampWindowKind, EQ_HEIGHT,
    LYRICS_DEFAULT_HEIGHT, LYRICS_MAX_HEIGHT, LYRICS_MAX_WIDTH, LYRICS_MIN_HEIGHT,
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

impl WszSkin {
    /// Trims spare capacity across every owned pixel buffer, region mask, polygon vector,
    /// warning list, and string in this skin.
    pub fn shrink_to_fit(&mut self) {
        self.name.shrink_to_fit();
        self.main.shrink_to_fit();
        self.titlebar.shrink_to_fit();
        self.cbuttons.shrink_to_fit();
        self.shufrep.shrink_to_fit();
        self.volume.shrink_to_fit();
        self.balance.shrink_to_fit();
        self.posbar.shrink_to_fit();
        self.monoster.shrink_to_fit();
        self.playpaus.shrink_to_fit();
        self.numbers.shrink_to_fit();
        self.text.shrink_to_fit();
        self.eqmain.shrink_to_fit();
        if let Some(ref mut img) = self.eq_ex {
            img.shrink_to_fit();
        }
        self.pledit.shrink_to_fit();
        if let Some(ref mut img) = self.gen {
            img.shrink_to_fit();
        }
        self.pledit_config.shrink_to_fit();
        self.regions.shrink_to_fit();
        if let Some(ref mut mask) = self.region_mask_normal {
            mask.shrink_to_fit();
        }
        if let Some(ref mut mask) = self.region_mask_shade {
            mask.shrink_to_fit();
        }
        if let Some(ref mut mask) = self.region_mask_eq {
            mask.shrink_to_fit();
        }
        for w in &mut self.warnings {
            w.shrink_to_fit();
        }
        self.warnings.shrink_to_fit();
    }

    /// Returns the total heap allocation capacity in bytes retained by this decoded skin.
    pub fn estimated_heap_bytes(&self) -> usize {
        let warnings_bytes = self.warnings.capacity() * std::mem::size_of::<String>()
            + self.warnings.iter().map(String::capacity).sum::<usize>();
        self.name.capacity()
            + self.main.heap_bytes()
            + self.titlebar.heap_bytes()
            + self.cbuttons.heap_bytes()
            + self.shufrep.heap_bytes()
            + self.volume.heap_bytes()
            + self.balance.heap_bytes()
            + self.posbar.heap_bytes()
            + self.monoster.heap_bytes()
            + self.playpaus.heap_bytes()
            + self.numbers.heap_bytes()
            + self.text.heap_bytes()
            + self.eqmain.heap_bytes()
            + self.eq_ex.as_ref().map_or(0, RgbaImage::heap_bytes)
            + self.pledit.heap_bytes()
            + self.gen.as_ref().map_or(0, RgbaImage::heap_bytes)
            + self.pledit_config.heap_bytes()
            + self.regions.heap_bytes()
            + self.region_mask_normal.as_ref().map_or(0, Vec::capacity)
            + self.region_mask_shade.as_ref().map_or(0, Vec::capacity)
            + self.region_mask_eq.as_ref().map_or(0, Vec::capacity)
            + warnings_bytes
    }
}
