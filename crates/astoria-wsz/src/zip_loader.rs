//! Loads standard Winamp Classic `.wsz` (ZIP) skin archives into `WszSkin`.
//!
//! Entries are matched case-insensitively by filename basename regardless of nested
//! folders inside the archive. Missing or malformed optional assets gracefully fall
//! back to Astoria's built-in clean-room skin while recording non-fatal warnings.

use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::path::Path;

use crate::bmp::{decode_bmp, RgbaImage};
use crate::clean_default::build_clean_room_default;
use crate::text_configs::{PleditConfig, RegionMasks, VisColors};
use crate::WszSkin;

#[derive(Debug)]
pub enum WszError {
    Io(std::io::Error),
    Zip(zip::result::ZipError),
    EmptyArchive,
}

impl std::fmt::Display for WszError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WszError::Io(e) => write!(f, "I/O error reading .wsz skin: {e}"),
            WszError::Zip(e) => write!(f, "invalid .wsz ZIP archive: {e}"),
            WszError::EmptyArchive => write!(f, ".wsz archive contains no recognizable skin assets"),
        }
    }
}

impl std::error::Error for WszError {}

impl From<std::io::Error> for WszError {
    fn from(e: std::io::Error) -> Self {
        WszError::Io(e)
    }
}

impl From<zip::result::ZipError> for WszError {
    fn from(e: zip::result::ZipError) -> Self {
        WszError::Zip(e)
    }
}

impl WszSkin {
    pub fn default_clean_room() -> Self {
        build_clean_room_default()
    }

    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, WszError> {
        let p = path.as_ref();
        let name = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Imported Skin")
            .to_string();
        let bytes = std::fs::read(p)?;
        Self::from_zip_bytes(&name, &bytes)
    }

    pub fn from_zip_bytes(name: &str, bytes: &[u8]) -> Result<Self, WszError> {
        let cursor = Cursor::new(bytes);
        let mut archive = zip::ZipArchive::new(cursor)?;

        let mut entries: HashMap<String, Vec<u8>> = HashMap::new();
        for idx in 0..archive.len() {
            let mut file = archive.by_index(idx)?;
            if file.is_dir() {
                continue;
            }
            let raw_name = file.name().replace('\\', "/");
            let base = raw_name
                .rsplit('/')
                .next()
                .unwrap_or(&raw_name)
                .to_ascii_lowercase();
            if base.is_empty() {
                continue;
            }
            let mut buf = Vec::with_capacity(file.size().min(16 * 1024 * 1024) as usize);
            file.read_to_end(&mut buf)?;
            entries.insert(base, buf);
        }

        let mut skin = build_clean_room_default();
        skin.name = name.to_string();
        let mut loaded_any_bmp = false;

        let try_bmp = |fname: &str, target: &mut RgbaImage, warnings: &mut Vec<String>| -> bool {
            if let Some(raw) = entries.get(fname) {
                match decode_bmp(raw) {
                    Ok(img) => {
                        *target = img;
                        true
                    }
                    Err(err) => {
                        warnings.push(format!("{fname}: {err}"));
                        false
                    }
                }
            } else {
                false
            }
        };

        let mut warnings = Vec::new();
        loaded_any_bmp |= try_bmp("main.bmp", &mut skin.main, &mut warnings);
        loaded_any_bmp |= try_bmp("titlebar.bmp", &mut skin.titlebar, &mut warnings);
        loaded_any_bmp |= try_bmp("cbuttons.bmp", &mut skin.cbuttons, &mut warnings);
        loaded_any_bmp |= try_bmp("shufrep.bmp", &mut skin.shufrep, &mut warnings);
        let has_vol = try_bmp("volume.bmp", &mut skin.volume, &mut warnings);
        loaded_any_bmp |= has_vol;
        let has_bal = try_bmp("balance.bmp", &mut skin.balance, &mut warnings);
        loaded_any_bmp |= has_bal;
        if !has_bal && has_vol {
            // Classic Winamp spec: balance falls back to volume.bmp when omitted
            skin.balance = skin.volume.clone();
        }
        loaded_any_bmp |= try_bmp("posbar.bmp", &mut skin.posbar, &mut warnings);
        loaded_any_bmp |= try_bmp("monoster.bmp", &mut skin.monoster, &mut warnings);
        loaded_any_bmp |= try_bmp("playpaus.bmp", &mut skin.playpaus, &mut warnings);
        // Prefer nums_ex.bmp (includes minus sign) when present; otherwise numbers.bmp
        if !try_bmp("nums_ex.bmp", &mut skin.numbers, &mut warnings) {
            loaded_any_bmp |= try_bmp("numbers.bmp", &mut skin.numbers, &mut warnings);
        } else {
            loaded_any_bmp = true;
        }
        loaded_any_bmp |= try_bmp("text.bmp", &mut skin.text, &mut warnings);
        loaded_any_bmp |= try_bmp("eqmain.bmp", &mut skin.eqmain, &mut warnings);
        loaded_any_bmp |= try_bmp("pledit.bmp", &mut skin.pledit, &mut warnings);
        if let Some(raw) = entries.get("eq_ex.bmp") {
            match decode_bmp(raw) {
                Ok(img) => {
                    skin.eq_ex = Some(img);
                    loaded_any_bmp = true;
                }
                Err(err) => warnings.push(format!("eq_ex.bmp: {err}")),
            }
        }
        if let Some(raw) = entries.get("gen.bmp") {
            match decode_bmp(raw) {
                Ok(img) => {
                    skin.gen = Some(img);
                    loaded_any_bmp = true;
                }
                Err(err) => warnings.push(format!("gen.bmp: {err}")),
            }
        }

        if let Some(raw) = entries.get("viscolor.txt") {
            let txt = String::from_utf8_lossy(raw);
            skin.vis_colors = VisColors::parse(&txt);
        }
        if let Some(raw) = entries.get("pledit.txt") {
            let txt = String::from_utf8_lossy(raw);
            skin.pledit_config = PleditConfig::parse(&txt);
        }
        if let Some(raw) = entries.get("region.txt") {
            let txt = String::from_utf8_lossy(raw);
            skin.regions = RegionMasks::parse(&txt);
            skin.region_mask_normal = skin
                .regions
                .normal
                .rasterize(crate::WINAMP_WIDTH, crate::MAIN_HEIGHT);
            skin.region_mask_shade = skin
                .regions
                .window_shade
                .rasterize(crate::WINAMP_WIDTH, crate::SHADE_HEIGHT);
            skin.region_mask_eq = skin
                .regions
                .equalizer
                .rasterize(crate::WINAMP_WIDTH, crate::EQ_HEIGHT);
        }

        if !loaded_any_bmp {
            return Err(WszError::EmptyArchive);
        }

        skin.warnings = warnings;
        Ok(skin)
    }
}
