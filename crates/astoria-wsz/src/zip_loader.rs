//! Loads standard Winamp Classic `.wsz` (ZIP) skin archives into `WszSkin`.
//!
//! Entries are matched case-insensitively by filename basename regardless of nested
//! folders inside the archive. Missing or malformed optional assets gracefully fall
//! back to Astoria's built-in clean-room skin while recording non-fatal warnings.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek};
use std::path::Path;

use crate::bmp::{decode_bmp, RgbaImage};
use crate::clean_default::{
    self, build_clean_room_default,
};
use crate::text_configs::{PleditConfig, RegionMasks, VisColors};
use crate::WszSkin;

const MAX_ENTRY_BYTES: u64 = 16 * 1024 * 1024;

/// Matches recognized Winamp Classic `.wsz` entry basenames so unrecognized archive files
/// (cursors, screenshots, readmes, unused modern/video sheets) are never decompressed into RAM.
fn canonical_wsz_asset(lower_base: &str) -> Option<&'static str> {
    match lower_base {
        "main.bmp" => Some("main.bmp"),
        "titlebar.bmp" => Some("titlebar.bmp"),
        "cbuttons.bmp" => Some("cbuttons.bmp"),
        "shufrep.bmp" => Some("shufrep.bmp"),
        "volume.bmp" => Some("volume.bmp"),
        "balance.bmp" => Some("balance.bmp"),
        "posbar.bmp" => Some("posbar.bmp"),
        "monoster.bmp" => Some("monoster.bmp"),
        "playpaus.bmp" => Some("playpaus.bmp"),
        "nums_ex.bmp" => Some("nums_ex.bmp"),
        "numbers.bmp" => Some("numbers.bmp"),
        "text.bmp" => Some("text.bmp"),
        "eqmain.bmp" => Some("eqmain.bmp"),
        "pledit.bmp" => Some("pledit.bmp"),
        "eq_ex.bmp" => Some("eq_ex.bmp"),
        "gen.bmp" => Some("gen.bmp"),
        "viscolor.txt" => Some("viscolor.txt"),
        "pledit.txt" => Some("pledit.txt"),
        "region.txt" => Some("region.txt"),
        _ => None,
    }
}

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
        let mut skin = build_clean_room_default();
        skin.shrink_to_fit();
        skin
    }

    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, WszError> {
        let p = path.as_ref();
        let name = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Imported Skin")
            .to_string();
        let file = File::open(p)?;
        Self::from_zip_reader(&name, BufReader::new(file))
    }

    pub fn from_zip_bytes(name: &str, bytes: &[u8]) -> Result<Self, WszError> {
        Self::from_zip_reader(name, Cursor::new(bytes))
    }

    fn from_zip_reader<R: Read + Seek>(name: &str, reader: R) -> Result<Self, WszError> {
        let mut archive = zip::ZipArchive::new(reader)?;

        // Pass 1: inspect central directory without decompressing any files; record only
        // recognized Winamp Classic skin asset indices (last-write-wins for duplicates).
        let mut asset_indices: HashMap<&'static str, usize> = HashMap::with_capacity(19);
        for idx in 0..archive.len() {
            let entry = archive.by_index_raw(idx)?;
            if entry.is_dir() {
                continue;
            }
            let raw_name = entry.name();
            let base = raw_name
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(raw_name)
                .to_ascii_lowercase();
            if let Some(canon) = canonical_wsz_asset(&base) {
                asset_indices.insert(canon, idx);
            }
        }

        // Reuse a single temporary decode buffer across all recognized archive entries so raw
        // compressed/uncompressed bytes are never held concurrently in a HashMap.
        let mut scratch: Vec<u8> = Vec::new();
        let mut warnings: Vec<String> = Vec::new();

        let read_entry = |archive: &mut zip::ZipArchive<R>,
                          idx: usize,
                          buf: &mut Vec<u8>|
         -> Result<(), WszError> {
            buf.clear();
            let file = archive.by_index(idx)?;
            let reserve = file.size().min(MAX_ENTRY_BYTES) as usize;
            if buf.capacity() < reserve {
                buf.reserve(reserve - buf.capacity());
            }
            file.take(MAX_ENTRY_BYTES).read_to_end(buf)?;
            Ok(())
        };

        let try_bmp = |fname: &'static str,
                           archive: &mut zip::ZipArchive<R>,
                           scratch: &mut Vec<u8>,
                           warnings: &mut Vec<String>|
         -> Result<Option<RgbaImage>, WszError> {
            let Some(&idx) = asset_indices.get(fname) else {
                return Ok(None);
            };
            read_entry(archive, idx, scratch)?;
            match decode_bmp(scratch) {
                Ok(img) => Ok(Some(img)),
                Err(err) => {
                    warnings.push(format!("{fname}: {err}"));
                    Ok(None)
                }
            }
        };

        let main_opt = try_bmp("main.bmp", &mut archive, &mut scratch, &mut warnings)?;
        let titlebar_opt = try_bmp("titlebar.bmp", &mut archive, &mut scratch, &mut warnings)?;
        let cbuttons_opt = try_bmp("cbuttons.bmp", &mut archive, &mut scratch, &mut warnings)?;
        let shufrep_opt = try_bmp("shufrep.bmp", &mut archive, &mut scratch, &mut warnings)?;
        let volume_opt = try_bmp("volume.bmp", &mut archive, &mut scratch, &mut warnings)?;
        let balance_opt = try_bmp("balance.bmp", &mut archive, &mut scratch, &mut warnings)?;
        let posbar_opt = try_bmp("posbar.bmp", &mut archive, &mut scratch, &mut warnings)?;
        let monoster_opt = try_bmp("monoster.bmp", &mut archive, &mut scratch, &mut warnings)?;
        let playpaus_opt = try_bmp("playpaus.bmp", &mut archive, &mut scratch, &mut warnings)?;
        // Prefer nums_ex.bmp (includes minus sign) when present; otherwise numbers.bmp
        let nums_ex_opt = try_bmp("nums_ex.bmp", &mut archive, &mut scratch, &mut warnings)?;
        let numbers_opt = if nums_ex_opt.is_some() {
            nums_ex_opt
        } else {
            try_bmp("numbers.bmp", &mut archive, &mut scratch, &mut warnings)?
        };
        let text_opt = try_bmp("text.bmp", &mut archive, &mut scratch, &mut warnings)?;
        let eqmain_opt = try_bmp("eqmain.bmp", &mut archive, &mut scratch, &mut warnings)?;
        let pledit_opt = try_bmp("pledit.bmp", &mut archive, &mut scratch, &mut warnings)?;
        let eq_ex = try_bmp("eq_ex.bmp", &mut archive, &mut scratch, &mut warnings)?;
        let gen = try_bmp("gen.bmp", &mut archive, &mut scratch, &mut warnings)?;

        let loaded_any_bmp = main_opt.is_some()
            || titlebar_opt.is_some()
            || cbuttons_opt.is_some()
            || shufrep_opt.is_some()
            || volume_opt.is_some()
            || balance_opt.is_some()
            || posbar_opt.is_some()
            || monoster_opt.is_some()
            || playpaus_opt.is_some()
            || numbers_opt.is_some()
            || text_opt.is_some()
            || eqmain_opt.is_some()
            || pledit_opt.is_some()
            || eq_ex.is_some()
            || gen.is_some();

        if !loaded_any_bmp {
            return Err(WszError::EmptyArchive);
        }

        let vis_colors = if let Some(&idx) = asset_indices.get("viscolor.txt") {
            read_entry(&mut archive, idx, &mut scratch)?;
            let txt = String::from_utf8_lossy(&scratch);
            VisColors::parse(&txt)
        } else {
            VisColors::default()
        };

        let pledit_config = if let Some(&idx) = asset_indices.get("pledit.txt") {
            read_entry(&mut archive, idx, &mut scratch)?;
            let txt = String::from_utf8_lossy(&scratch);
            PleditConfig::parse(&txt)
        } else {
            PleditConfig::default()
        };

        let (regions, region_mask_normal, region_mask_shade, region_mask_eq) =
            if let Some(&idx) = asset_indices.get("region.txt") {
                read_entry(&mut archive, idx, &mut scratch)?;
                let txt = String::from_utf8_lossy(&scratch);
                let regions = RegionMasks::parse(&txt);
                let mask_normal = regions
                    .normal
                    .rasterize(crate::WINAMP_WIDTH, crate::MAIN_HEIGHT);
                let mask_shade = regions
                    .window_shade
                    .rasterize(crate::WINAMP_WIDTH, crate::SHADE_HEIGHT);
                let mask_eq = regions
                    .equalizer
                    .rasterize(crate::WINAMP_WIDTH, crate::EQ_HEIGHT);
                (regions, mask_normal, mask_shade, mask_eq)
            } else {
                (RegionMasks::default(), None, None, None)
            };

        // Drop temporary decode buffer and archive reader immediately before synthesizing any
        // missing fallback sheets so peak RAM stays minimal.
        drop(scratch);
        drop(archive);
        drop(asset_indices);

        let (volume, balance) = match (volume_opt, balance_opt) {
            (Some(v), Some(b)) => (v, b),
            (Some(v), None) => {
                // Classic Winamp spec: balance falls back to volume.bmp when omitted
                let b = v.clone();
                (v, b)
            }
            (None, Some(b)) => (clean_default::make_volume_or_balance(false), b),
            (None, None) => (
                clean_default::make_volume_or_balance(false),
                clean_default::make_volume_or_balance(true),
            ),
        };

        let mut skin = WszSkin {
            name: name.to_string(),
            main: main_opt.unwrap_or_else(clean_default::make_main),
            titlebar: titlebar_opt.unwrap_or_else(clean_default::make_titlebar),
            cbuttons: cbuttons_opt.unwrap_or_else(clean_default::make_cbuttons),
            shufrep: shufrep_opt.unwrap_or_else(clean_default::make_shufrep),
            volume,
            balance,
            posbar: posbar_opt.unwrap_or_else(clean_default::make_posbar),
            monoster: monoster_opt.unwrap_or_else(clean_default::make_monoster),
            playpaus: playpaus_opt.unwrap_or_else(clean_default::make_playpaus),
            numbers: numbers_opt.unwrap_or_else(clean_default::make_numbers),
            text: text_opt.unwrap_or_else(clean_default::make_text_bmp),
            eqmain: eqmain_opt.unwrap_or_else(clean_default::make_eqmain),
            eq_ex,
            pledit: pledit_opt.unwrap_or_else(clean_default::make_pledit),
            gen,
            vis_colors,
            pledit_config,
            regions,
            region_mask_normal,
            region_mask_shade,
            region_mask_eq,
            warnings,
        };
        skin.shrink_to_fit();
        Ok(skin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    /// Builds a minimal valid uncompressed 24bpp 2x2 BMP in memory.
    fn minimal_2x2_bmp(rgb: [u8; 3]) -> Vec<u8> {
        let row_stride = 8usize; // 2 px * 3 B = 6 -> padded to 8
        let pixel_bytes = row_stride * 2;
        let file_size = 54 + pixel_bytes;
        let mut out = Vec::with_capacity(file_size);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&(file_size as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&54u32.to_le_bytes()); // pixel offset
        out.extend_from_slice(&40u32.to_le_bytes()); // BITMAPINFOHEADER
        out.extend_from_slice(&2i32.to_le_bytes()); // width
        out.extend_from_slice(&2i32.to_le_bytes()); // height
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&24u16.to_le_bytes()); // bpp
        out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        out.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
        out.extend_from_slice(&0i32.to_le_bytes());
        out.extend_from_slice(&0i32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        for _ in 0..2 {
            for _ in 0..2 {
                out.extend_from_slice(&[rgb[2], rgb[1], rgb[0]]);
            }
            out.extend_from_slice(&[0u8, 0u8]);
        }
        out
    }

    fn build_test_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut buf);
            let opts = SimpleFileOptions::default();
            for (name, data) in files {
                zw.start_file(*name, opts).expect("start zip entry");
                zw.write_all(data).expect("write zip entry");
            }
            zw.finish().expect("finish zip");
        }
        buf.into_inner()
    }

    #[test]
    fn streaming_wsz_loader_ignores_unrecognized_entries_and_trims_capacities() {
        let bmp = minimal_2x2_bmp([0x12, 0xAB, 0x56]);
        let garbage = vec![0xDEu8; 64 * 1024];
        let region_txt = b"[Normal]\nNumPoints=4\nPointList=0,0, 275,0, 275,116, 0,116\n";
        let zip_bytes = build_test_zip(&[
            ("nested/MAIN.BMP", &bmp),
            ("nested/UNUSED_PREVIEW.PNG", &garbage),
            ("video.bmp", &garbage),
            ("readme.txt", b"ignored archive note"),
            ("nested/REGION.TXT", region_txt),
        ]);

        let skin = WszSkin::from_zip_bytes("CompactSkin", &zip_bytes).expect("load compact skin");
        assert_eq!(skin.name, "CompactSkin");
        assert!(skin.warnings.is_empty());
        assert_eq!(skin.main.width, 2);
        assert_eq!(skin.main.height, 2);
        assert_eq!(skin.main.get_pixel(0, 0), [0x12, 0xAB, 0x56, 255]);
        assert!(skin.region_mask_normal.is_some());

        // Verify zero spare capacity across all decoded pixel buffers and region masks.
        for img in [
            &skin.main,
            &skin.titlebar,
            &skin.cbuttons,
            &skin.shufrep,
            &skin.volume,
            &skin.balance,
            &skin.posbar,
            &skin.monoster,
            &skin.playpaus,
            &skin.numbers,
            &skin.text,
            &skin.eqmain,
            &skin.pledit,
        ] {
            assert_eq!(img.pixels.capacity(), img.pixels.len());
        }
        if let Some(ref mask) = skin.region_mask_normal {
            assert_eq!(mask.capacity(), mask.len());
        }
        assert!(skin.estimated_heap_bytes() > 0);

        // Verify streaming from_path matches from_zip_bytes identically.
        let tmp_path = std::env::temp_dir().join(format!(
            "astoria_wsz_stream_test_{}.wsz",
            std::process::id()
        ));
        std::fs::write(&tmp_path, &zip_bytes).expect("write temp wsz");
        let disk_skin = WszSkin::from_path(&tmp_path).expect("load streaming from disk");
        let _ = std::fs::remove_file(&tmp_path);
        assert_eq!(disk_skin.main.pixels, skin.main.pixels);
        assert_eq!(
            disk_skin.estimated_heap_bytes() - disk_skin.name.capacity(),
            skin.estimated_heap_bytes() - skin.name.capacity()
        );

        // Archive containing only unrecognized entries must fail with EmptyArchive.
        let empty_zip = build_test_zip(&[("readme.txt", b"hello"), ("video.bmp", &bmp)]);
        assert!(matches!(
            WszSkin::from_zip_bytes("NoAssets", &empty_zip),
            Err(WszError::EmptyArchive)
        ));
    }

    #[test]
    fn wsz_skin_shrink_to_fit_releases_excess_capacity() {
        let mut skin = WszSkin::default_clean_room();
        let baseline = skin.estimated_heap_bytes();
        skin.main.pixels.reserve(128 * 1024);
        skin.warnings.reserve(64);
        skin.name.reserve(4096);
        let inflated = skin.estimated_heap_bytes();
        assert!(inflated >= baseline + 128 * 1024);

        skin.shrink_to_fit();
        let compacted = skin.estimated_heap_bytes();
        assert!(compacted <= baseline);
        assert_eq!(skin.main.pixels.capacity(), skin.main.pixels.len());
    }
}
