//! Persistent user settings and local `.wsz` skin library storage for Audia.
//!
//! Settings live in `dirs::config_dir()/audia/settings.json`.
//! Imported and downloaded `.wsz` skins are cached in `dirs::data_local_dir()/audia/skins/`.

use std::fs;
use std::path::{Path, PathBuf};

use audia_providers::{is_wsz_path, QualityTier};
use serde::{Deserialize, Serialize};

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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub ui_mode: UiMode,
    pub active_skin_path: Option<PathBuf>,
    pub prefer_builtin_skin: bool,
    pub classic_scale: u32,
    pub smooth_filter: bool,
    pub classic_show_eq: bool,
    pub classic_show_pl: bool,
    pub time_remaining: bool,
    pub volume: f32,
    pub balance: f32,
    pub normalize: bool,
    pub eq_enabled: bool,
    pub eq_preamp_db: f32,
    pub eq_bands_db: [f32; 10],
    pub quality: QualityTier,
    pub shuffle: bool,
    pub repeat: bool,
    pub autoplay: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            ui_mode: UiMode::Classic,
            active_skin_path: None,
            prefer_builtin_skin: false,
            classic_scale: 1,
            smooth_filter: false,
            classic_show_eq: true,
            classic_show_pl: true,
            time_remaining: false,
            volume: 0.80,
            balance: 0.0,
            normalize: true,
            eq_enabled: true,
            eq_preamp_db: 0.0,
            eq_bands_db: [0.0; 10],
            quality: QualityTier::Highest,
            shuffle: false,
            repeat: false,
            autoplay: true,
        }
    }
}

impl AppSettings {
    pub fn sanitized(mut self) -> Self {
        self.classic_scale = if self.classic_scale >= 2 { 2 } else { 1 };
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
        serde_json::from_str::<Self>(&raw)
            .map(Self::sanitized)
            .unwrap_or_default()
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
        assert_eq!(cfg.classic_scale, 1);
        assert_eq!(cfg.quality, QualityTier::Highest);
        assert!(cfg.normalize);

        cfg.ui_mode = UiMode::Modernized;
        cfg.classic_scale = 2;
        cfg.smooth_filter = true;
        cfg.volume = 0.65;
        cfg.balance = -0.25;
        cfg.eq_preamp_db = 3.5;
        cfg.eq_bands_db[0] = 6.0;
        cfg.shuffle = true;
        cfg.repeat = true;
        cfg.save_to(&path).expect("save settings");

        let loaded = AppSettings::load_from(&path);
        assert_eq!(loaded.ui_mode, UiMode::Modernized);
        assert_eq!(loaded.classic_scale, 2);
        assert!(loaded.smooth_filter);
        assert!((loaded.volume - 0.65).abs() < 1e-5);
        assert!((loaded.balance + 0.25).abs() < 1e-5);
        assert!((loaded.eq_preamp_db - 3.5).abs() < 1e-5);
        assert!((loaded.eq_bands_db[0] - 6.0).abs() < 1e-5);
        assert!(loaded.shuffle);
        assert!(loaded.repeat);

        let clamped = AppSettings {
            classic_scale: 99,
            volume: 2.5,
            balance: -3.0,
            eq_preamp_db: 25.0,
            ..AppSettings::default()
        }
        .sanitized();
        assert_eq!(clamped.classic_scale, 2);
        assert_eq!(clamped.volume, 1.0);
        assert_eq!(clamped.balance, -1.0);
        assert_eq!(clamped.eq_preamp_db, 12.0);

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
}
