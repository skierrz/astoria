//! Persistent user settings and local `.wsz` skin library storage for Audia.
//!
//! Settings live in `dirs::config_dir()/audia/settings.json`.
//! Imported and downloaded `.wsz` skins are cached in `dirs::data_local_dir()/audia/skins/`.

use std::fs;
use std::path::{Path, PathBuf};

use audia_providers::{is_wsz_path, QualityTier};
use audia_wsz::{PL_HEIGHT, PL_MAX_HEIGHT, PL_MIN_HEIGHT};
use serde::{Deserialize, Serialize};

pub const MIN_SCALE_PERCENT: u16 = 50;
pub const MAX_SCALE_PERCENT: u16 = 300;
pub const DEFAULT_SCALE_PERCENT: u16 = 100;
pub const SCALE_PRESETS: &[u16] = &[75, 100, 125, 150, 175, 200, 250, 300];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UiMode {
    Modernized,
    Classic,
}

impl Default for UiMode {
    fn default() -> Self {
        Self::Classic
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ResizeDragMode {
    #[serde(rename = "live_fast")]
    LiveFastPreview,
    #[default]
    #[serde(rename = "ghost_outline")]
    GhostOutline,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub ui_mode: UiMode,
    pub active_skin_path: Option<PathBuf>,
    pub prefer_builtin_skin: bool,
    /// Granular UI and Classic skin scaling percentage (`50..=300`, default `100`).
    pub scale_percent: u16,
    /// Scaling texture filter: `false` = Crisp (Nearest Neighbor), `true` = Smooth (Linear).
    pub smooth_filter: bool,
    /// Window move & drag-resize behavior: `GhostOutline` (default) or `LiveFastPreview`.
    #[serde(default)]
    pub resize_drag_mode: ResizeDragMode,
    pub classic_show_eq: bool,
    pub classic_show_pl: bool,
    /// Playlist window logical height (`PL_MIN_HEIGHT..=PL_MAX_HEIGHT`, default `PL_HEIGHT`).
    pub pl_height: u32,
    pub time_remaining: bool,
    pub volume: f32,
    pub balance: f32,
    pub mono: bool,
    pub normalize: bool,
    pub eq_enabled: bool,
    pub eq_preamp_db: f32,
    pub eq_bands_db: [f32; 10],
    pub quality: QualityTier,
    pub shuffle: bool,
    pub smart_shuffle: bool,
    pub repeat: bool,
    pub repeat_track: bool,
    pub autoplay: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            ui_mode: UiMode::Classic,
            active_skin_path: None,
            prefer_builtin_skin: false,
            scale_percent: DEFAULT_SCALE_PERCENT,
            smooth_filter: true,
            resize_drag_mode: ResizeDragMode::GhostOutline,
            classic_show_eq: true,
            classic_show_pl: true,
            pl_height: PL_HEIGHT,
            time_remaining: false,
            volume: 0.80,
            balance: 0.0,
            mono: false,
            normalize: true,
            eq_enabled: true,
            eq_preamp_db: 0.0,
            eq_bands_db: [0.0; 10],
            quality: QualityTier::Highest,
            shuffle: false,
            smart_shuffle: false,
            repeat: false,
            repeat_track: false,
            autoplay: true,
        }
    }
}

impl AppSettings {
    pub fn sanitized(mut self) -> Self {
        self.scale_percent = self
            .scale_percent
            .clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT);
        self.pl_height = self.pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT);
        self.volume = self.volume.clamp(0.0, 1.0);
        self.balance = self.balance.clamp(-1.0, 1.0);
        self.eq_preamp_db = self.eq_preamp_db.clamp(-12.0, 12.0);
        for band in &mut self.eq_bands_db {
            *band = band.clamp(-12.0, 12.0);
        }
        self
    }

    pub fn load() -> Self {
        Self::load_from(&settings_file_path())
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        let parsed_val = serde_json::from_str::<serde_json::Value>(&raw).ok();
        let has_scale_percent = parsed_val
            .as_ref()
            .and_then(|v| v.get("scale_percent"))
            .is_some();
        let legacy_scale = parsed_val
            .as_ref()
            .and_then(|v| v.get("classic_scale"))
            .and_then(|v| v.as_u64());

        let Ok(mut cfg) = serde_json::from_str::<Self>(&raw) else {
            return Self::default();
        };
        if !has_scale_percent {
            if let Some(legacy) = legacy_scale {
                cfg.scale_percent = if legacy >= 2 { 200 } else { 100 };
            }
        }
        cfg.sanitized()
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_to(&settings_file_path())
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create config dir: {e}"))?;
        }
        let body = serde_json::to_string_pretty(self)
            .map_err(|e| format!("serialize settings: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, &body).map_err(|e| format!("write temp settings: {e}"))?;
        if fs::rename(&tmp, path).is_err() {
            fs::write(path, &body).map_err(|e| format!("write settings: {e}"))?;
            let _ = fs::remove_file(&tmp);
        }
        Ok(())
    }
}

pub fn settings_file_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("audia")
        .join("settings.json")
}

pub fn skins_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("audia")
        .join("skins")
}

/// Sanitizes an arbitrary filename or skin title into a safe `.wsz` basename.
pub fn sanitize_skin_filename(raw: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(raw);

    let mut clean: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();

    clean = clean.trim().trim_matches('.').to_string();
    if clean.is_empty() {
        return "skin.wsz".to_string();
    }
    if !clean.to_ascii_lowercase().ends_with(".wsz") {
        if let Some(stem) = clean.strip_suffix(".zip").or_else(|| clean.strip_suffix(".ZIP")) {
            clean = format!("{stem}.wsz");
        } else {
            clean.push_str(".wsz");
        }
    }
    clean
}

/// Copies an external `.wsz` file into Audia's local skins cache so it persists across restarts.
pub fn cache_skin_file(src: &Path) -> Result<PathBuf, String> {
    cache_skin_file_in(src, &skins_dir())
}

pub fn cache_skin_file_in(src: &Path, dir: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| format!("create skins dir: {e}"))?;

    if let (Ok(canon_src), Ok(canon_dir)) = (fs::canonicalize(src), fs::canonicalize(dir)) {
        if canon_src.starts_with(&canon_dir) {
            return Ok(src.to_path_buf());
        }
    }

    let fname = src
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("skin.wsz");
    let dest = dir.join(sanitize_skin_filename(fname));
    fs::copy(src, &dest).map_err(|e| format!("cache skin file: {e}"))?;
    Ok(dest)
}

/// Lists all cached `.wsz` skins in `dirs::data_local_dir()/audia/skins/`.
pub fn discover_cached_skins() -> Vec<PathBuf> {
    discover_skins_in(&skins_dir())
}

pub fn discover_skins_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && is_wsz_path(p))
        .collect();
    paths.sort_by(|a, b| {
        let al = a
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let bl = b
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        al.cmp(&bl)
    });
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_roundtrip_and_sanitization() {
        let dir = std::env::temp_dir().join("audia_settings_unit_test");
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("settings.json");

        let mut cfg = AppSettings::default();
        assert_eq!(cfg.ui_mode, UiMode::Classic);
        assert_eq!(cfg.scale_percent, 100);
        assert!(cfg.smooth_filter);
        assert_eq!(cfg.resize_drag_mode, ResizeDragMode::GhostOutline);
        assert!(!cfg.mono);
        assert_eq!(cfg.pl_height, PL_HEIGHT);
        assert!(!cfg.repeat_track);
        assert!(!cfg.smart_shuffle);
        assert_eq!(cfg.quality, QualityTier::Highest);
        assert!(cfg.normalize);

        cfg.ui_mode = UiMode::Modernized;
        cfg.scale_percent = 137;
        cfg.smooth_filter = false;
        cfg.resize_drag_mode = ResizeDragMode::LiveFastPreview;
        cfg.mono = true;
        cfg.pl_height = 280;
        cfg.volume = 0.65;
        cfg.balance = -0.25;
        cfg.eq_preamp_db = 3.5;
        cfg.eq_bands_db[0] = 6.0;
        cfg.shuffle = true;
        cfg.smart_shuffle = true;
        cfg.repeat = true;
        cfg.repeat_track = true;
        cfg.save_to(&path).expect("save settings");

        let loaded = AppSettings::load_from(&path);
        assert_eq!(loaded.ui_mode, UiMode::Modernized);
        assert_eq!(loaded.scale_percent, 137);
        assert!(!loaded.smooth_filter);
        assert_eq!(loaded.resize_drag_mode, ResizeDragMode::LiveFastPreview);
        assert!(loaded.mono);
        assert_eq!(loaded.pl_height, 280);
        assert!((loaded.volume - 0.65).abs() < 1e-5);
        assert!((loaded.balance + 0.25).abs() < 1e-5);
        assert!((loaded.eq_preamp_db - 3.5).abs() < 1e-5);
        assert!((loaded.eq_bands_db[0] - 6.0).abs() < 1e-5);
        assert!(loaded.shuffle);
        assert!(loaded.smart_shuffle);
        assert!(loaded.repeat);
        assert!(loaded.repeat_track);

        // Legacy JSON missing new fields gets clean serde defaults
        let legacy_path = dir.join("legacy.json");
        fs::write(&legacy_path, r#"{ "classic_scale": 2, "ui_mode": "classic" }"#)
            .expect("write legacy");
        let migrated = AppSettings::load_from(&legacy_path);
        assert_eq!(migrated.scale_percent, 200);
        assert!(migrated.smooth_filter);
        assert_eq!(migrated.resize_drag_mode, ResizeDragMode::GhostOutline);
        assert!(!migrated.mono);
        assert_eq!(migrated.pl_height, PL_HEIGHT);
        assert!(!migrated.repeat_track);
        assert!(!migrated.smart_shuffle);

        let clamped_hi = AppSettings {
            scale_percent: 999,
            pl_height: 999,
            volume: 2.5,
            balance: -3.0,
            eq_preamp_db: 25.0,
            ..AppSettings::default()
        }
        .sanitized();
        assert_eq!(clamped_hi.scale_percent, MAX_SCALE_PERCENT);
        assert_eq!(clamped_hi.pl_height, PL_MAX_HEIGHT);
        assert_eq!(clamped_hi.volume, 1.0);
        assert_eq!(clamped_hi.balance, -1.0);
        assert_eq!(clamped_hi.eq_preamp_db, 12.0);

        let clamped_lo = AppSettings {
            scale_percent: 10,
            pl_height: 12,
            ..AppSettings::default()
        }
        .sanitized();
        assert_eq!(clamped_lo.scale_percent, MIN_SCALE_PERCENT);
        assert_eq!(clamped_lo.pl_height, PL_MIN_HEIGHT);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_skin_names_safely() {
        assert_eq!(sanitize_skin_filename("Pika_Amp.wsz"), "Pika_Amp.wsz");
        assert_eq!(
            sanitize_skin_filename("C:/evil/../../my:skin?.zip"),
            "my_skin_.wsz"
        );
        assert_eq!(sanitize_skin_filename("Cool Skin"), "Cool Skin.wsz");
        assert_eq!(sanitize_skin_filename("..."), "skin.wsz");
    }

    #[test]
    fn resize_drag_mode_default_and_serde_roundtrip() {
        assert_eq!(ResizeDragMode::default(), ResizeDragMode::GhostOutline);

        let ghost_json =
            serde_json::to_string(&ResizeDragMode::GhostOutline).expect("serialize ghost");
        assert_eq!(ghost_json, "\"ghost_outline\"");
        let ghost_back: ResizeDragMode =
            serde_json::from_str(&ghost_json).expect("deserialize ghost");
        assert_eq!(ghost_back, ResizeDragMode::GhostOutline);

        let live_json =
            serde_json::to_string(&ResizeDragMode::LiveFastPreview).expect("serialize live");
        assert_eq!(live_json, "\"live_fast\"");
        let live_back: ResizeDragMode = serde_json::from_str(&live_json).expect("deserialize live");
        assert_eq!(live_back, ResizeDragMode::LiveFastPreview);
    }
}
