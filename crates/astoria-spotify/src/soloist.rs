//! Official Spotify Soloist headless playback engine integration (24-bit/44.1 kHz Lossless FLAC).
//!
//! Manages:
//! - Safe local storage of the user's personal Soloist API key and binary path in OS local app data
//!   (never logged, never committed to git)
//! - Official binary download & validation from `soloist-builds.spotifycdn.com` (explicit user action)
//! - Atomic desktop-client audio prefs updates (`audio.play_bitrate_enumeration=5` for Lossless FLAC)
//! - Supervised child process lifecycle (with `CREATE_NO_WINDOW` on Windows, clean kill on drop)
//! - Local loopback WebSocket JSON API (`ws.addr` / `ws.port`) for playback commands & real-time events

use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use astoria_audio::PlayState;
use astoria_providers::{ProviderId, QualityTier, Track, TrackSource};
use flate2::read::GzDecoder;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::process::{Child, Command};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::tungstenite::Message as WsMessage;

pub const SOLOIST_DOCS_URL: &str = "https://developer.spotify.com/documentation/soloist";

pub fn open_soloist_docs() {
    let _ = open::that(SOLOIST_DOCS_URL);
}
pub const SOLOIST_EXIT_BUILD_EXPIRED: i32 = 10;
pub const WS_ADDR_FILE: &str = "ws.addr";
pub const WS_PORT_FILE: &str = "ws.port";
pub const SOLOIST_PID_FILE: &str = "soloist.pid";

const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
const MAX_BINARY_BYTES: usize = 96 * 1024 * 1024;
const MAX_TAR_BYTES: usize = MAX_BINARY_BYTES + 16 * 1024 * 1024;
const PREF_CROSSFADE: &str = "audio.crossfade_v2";
const PREF_CROSSFADE_TIME: &str = "audio.crossfade.time_v2";
const PREF_NORMALIZE: &str = "audio.normalize_v2";
const PREF_QUALITY: &str = "audio.play_bitrate_enumeration";
const PREF_QUALITY_NON_METERED: &str = "audio.play_bitrate_non_metered_enumeration";
const PREF_QUALITY_MIGRATED: &str = "audio.play_bitrate_non_metered_migrated";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SoloistStatus {
    NotConfigured,
    Stopped,
    Downloading,
    Starting,
    NeedsPairing,
    Ready,
    BuildExpired,
    Error(String),
}

impl Default for SoloistStatus {
    fn default() -> Self {
        Self::NotConfigured
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoloistConfigInfo {
    pub binary_path: Option<PathBuf>,
    pub has_api_key: bool,
    pub supported_platform: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SoloistTrackMeta {
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: f64,
    pub cover_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SoloistQueueEntry {
    pub uid: String,
    pub source: String,
    pub track: SoloistTrackMeta,
}

impl SoloistQueueEntry {
    pub fn to_track(&self) -> Track {
        let duration_secs = if self.track.duration_secs.is_finite() && self.track.duration_secs > 0.0
        {
            Some(self.track.duration_secs.round() as u32)
        } else {
            None
        };
        Track {
            id: self.track.uri.clone(),
            title: self.track.title.clone(),
            artist: self.track.artist.clone(),
            album: self.track.album.clone(),
            duration_secs,
            provider: ProviderId::Spotify,
            source: TrackSource::RemoteUri {
                provider: ProviderId::Spotify,
                uri: self.track.uri.clone(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SoloistPosition {
    pub position_ms: u64,
    pub timestamp_ms: u64,
    pub speed: f64,
}

impl SoloistPosition {
    /// Returns `true` when Soloist reports an actively advancing playhead (`speed > 0.0`).
    /// Soloist explicitly reports `speed: 0` while paused or buffering.
    pub fn is_advancing(&self) -> bool {
        self.speed.is_finite() && self.speed > 0.0
    }

    pub fn interpolated_secs(&self, playing: bool) -> f64 {
        let base = self.position_ms as f64 / 1000.0;
        if !playing || self.timestamp_ms == 0 || !self.is_advancing() {
            return base.max(0.0);
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(self.timestamp_ms);
        let delta_secs = now_ms.saturating_sub(self.timestamp_ms) as f64 / 1000.0;
        (base + delta_secs * self.speed).max(0.0)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SoloistEvent {
    AuthState {
        logged_in: bool,
        is_active: bool,
        device_name: Option<String>,
    },
    PlaybackState {
        play_state: PlayState,
        buffering: bool,
        item: Option<SoloistTrackMeta>,
        context_uri: Option<Option<String>>,
        position: Option<SoloistPosition>,
        volume_pct: Option<u8>,
        is_active: Option<bool>,
        shuffle: Option<bool>,
        smart_shuffle: Option<bool>,
        repeat_context: Option<bool>,
        repeat_track: Option<bool>,
    },
    TrackChanged {
        item: Option<SoloistTrackMeta>,
    },
    ContextChanged {
        context_uri: Option<String>,
    },
    PositionSync(SoloistPosition),
    VolumeChanged(u8),
    DeviceChanged {
        is_active: bool,
    },
    OptionsChanged {
        shuffle: bool,
        smart_shuffle: Option<bool>,
        repeat_context: bool,
        repeat_track: bool,
    },
    QueueChanged {
        previous: Vec<SoloistQueueEntry>,
        upcoming: Vec<SoloistQueueEntry>,
    },
    CommandResult(String),
    Error(String),
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SoloistWsCmd {
    Activate,
    Play { uri: Option<String> },
    Pause,
    SkipNext,
    SkipPrev,
    SeekMs(u32),
    SetVolume(u8),
    SetShuffle(bool),
    SetRepeatContext(bool),
    SetRepeatTrack(bool),
    AddToQueue(String),
    GetState,
    GetAuthState,
    GetQueue,
}

/// Returns the ordered Soloist WebSocket commands for 3-state Repeat (Off / Context / Track).
/// Track repeat sends only `SetRepeatTrack(true)` so Soloist does not clear track repeat.
pub fn repeat_commands_for_soloist(context: bool, track: bool) -> Vec<SoloistWsCmd> {
    if track {
        vec![SoloistWsCmd::SetRepeatTrack(true)]
    } else if context {
        vec![
            SoloistWsCmd::SetRepeatTrack(false),
            SoloistWsCmd::SetRepeatContext(true),
        ]
    } else {
        vec![
            SoloistWsCmd::SetRepeatTrack(false),
            SoloistWsCmd::SetRepeatContext(false),
        ]
    }
}

pub fn soloist_root_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("astoria")
        .join("soloist")
}

pub fn soloist_bin_dir() -> PathBuf {
    soloist_root_dir().join("bin")
}

pub fn soloist_data_dir() -> PathBuf {
    soloist_root_dir().join("data")
}

pub fn soloist_cache_dir() -> PathBuf {
    soloist_root_dir().join("cache")
}

pub fn soloist_api_key_path() -> PathBuf {
    soloist_root_dir().join("api_key")
}

pub fn soloist_custom_binary_path_file() -> PathBuf {
    soloist_root_dir().join("binary_path")
}

pub fn managed_binary_path() -> PathBuf {
    let name = if cfg!(target_os = "windows") {
        "soloist.exe"
    } else {
        "soloist"
    };
    soloist_bin_dir().join(name)
}

/// Official Spotify Soloist CDN URL and archive kind for the current OS and CPU architecture.
pub fn official_cdn_asset_for(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    match (os, arch) {
        ("macos", "aarch64") => Some((
            "https://soloist-builds.spotifycdn.com/soloist_release_osx_arm64.tar.gz",
            "tar.gz",
        )),
        ("windows", "x86_64") => Some((
            "https://soloist-builds.spotifycdn.com/soloist_release_windows_x86_64.zip",
            "zip",
        )),
        ("linux", "x86_64") => Some((
            "https://soloist-builds.spotifycdn.com/soloist_release_x86_64.tar.gz",
            "tar.gz",
        )),
        ("linux", "aarch64") => Some((
            "https://soloist-builds.spotifycdn.com/soloist_release_arm64.tar.gz",
            "tar.gz",
        )),
        ("linux", "arm") => Some((
            "https://soloist-builds.spotifycdn.com/soloist_release_arm32.tar.gz",
            "tar.gz",
        )),
        _ => None,
    }
}

pub fn official_cdn_asset() -> Option<(&'static str, &'static str)> {
    official_cdn_asset_for(std::env::consts::OS, std::env::consts::ARCH)
}

pub fn load_api_key() -> Option<String> {
    let raw = fs::read_to_string(soloist_api_key_path()).ok()?;
    let trimmed = raw.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

pub fn save_api_key(key: &str) -> Result<(), String> {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return Err("Soloist API key cannot be empty.".to_string());
    }
    let root = soloist_root_dir();
    fs::create_dir_all(&root).map_err(|e| format!("create soloist dir: {e}"))?;
    let path = soloist_api_key_path();
    let payload = format!("{trimmed}\n");
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| format!("save API key: {e}"))?;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        file.write_all(payload.as_bytes())
            .map_err(|e| format!("save API key: {e}"))?;
    }
    #[cfg(not(unix))]
    {
        fs::write(&path, payload).map_err(|e| format!("save API key: {e}"))?;
    }
    Ok(())
}

pub fn clear_api_key() {
    let _ = fs::remove_file(soloist_api_key_path());
}

pub fn save_custom_binary_path(path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Err("Selected Soloist file does not exist.".to_string());
    }
    let root = soloist_root_dir();
    fs::create_dir_all(&root).map_err(|e| format!("create soloist dir: {e}"))?;
    fs::write(
        soloist_custom_binary_path_file(),
        path.to_string_lossy().as_bytes(),
    )
    .map_err(|e| format!("save binary path: {e}"))
}

pub fn resolve_binary_path() -> Option<PathBuf> {
    if let Ok(raw) = fs::read_to_string(soloist_custom_binary_path_file()) {
        let p = PathBuf::from(raw.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    let managed = managed_binary_path();
    if managed.is_file() {
        return Some(managed);
    }
    // Check PATH for an existing `soloist` / `soloist.exe` install
    let exe_name = if cfg!(target_os = "windows") {
        "soloist.exe"
    } else {
        "soloist"
    };
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn inspect_config() -> SoloistConfigInfo {
    SoloistConfigInfo {
        binary_path: resolve_binary_path(),
        has_api_key: load_api_key().is_some(),
        supported_platform: official_cdn_asset().is_some(),
    }
}

/// Maps Astoria's unified [`QualityTier`] to Spotify Soloist's engine bitrate enumeration:
/// `5` = Lossless 24-bit/44.1 kHz FLAC, `4` = 320 kbps, `3` = 160 kbps, `2` = 96 kbps.
pub fn quality_tier_to_soloist_enum(tier: QualityTier) -> u8 {
    match tier {
        QualityTier::Highest => 5,
        QualityTier::High => 4,
        QualityTier::Medium => 3,
        QualityTier::DataSaver => 2,
    }
}

pub fn quality_tier_to_soloist_telemetry(tier: QualityTier) -> (&'static str, u32) {
    match tier {
        QualityTier::Highest => ("FLAC", 1411),
        QualityTier::High => ("OGG", 320),
        QualityTier::Medium => ("OGG", 160),
        QualityTier::DataSaver => ("OGG", 96),
    }
}

/// Atomically updates Soloist's global and per-user `prefs` files inside `data_dir/settings/`
/// so the engine picks up Lossless FLAC / quality tier and loudness normalization on startup.
pub fn write_audio_prefs(
    data_dir: &Path,
    tier: QualityTier,
    normalize: bool,
) -> Result<(), String> {
    let quality_num = quality_tier_to_soloist_enum(tier);
    let managed_lines = [
        format!("{PREF_CROSSFADE}=false"),
        format!("{PREF_NORMALIZE}={}", if normalize { "true" } else { "false" }),
        format!("{PREF_QUALITY}={quality_num}"),
        format!("{PREF_QUALITY_NON_METERED}={quality_num}"),
        format!("{PREF_QUALITY_MIGRATED}=true"),
    ];
    let managed_keys = [
        PREF_CROSSFADE,
        PREF_CROSSFADE_TIME,
        PREF_NORMALIZE,
        PREF_QUALITY,
        PREF_QUALITY_NON_METERED,
        PREF_QUALITY_MIGRATED,
    ];

    let settings_dir = data_dir.join("settings");
    let mut prefs_files = vec![settings_dir.join("prefs")];
    let users_dir = settings_dir.join("Users");
    if let Ok(entries) = fs::read_dir(&users_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                prefs_files.push(p.join("prefs"));
            }
        }
    }

    for prefs_file in prefs_files {
        let mut kept: Vec<String> = Vec::new();
        if let Ok(existing) = fs::read_to_string(&prefs_file) {
            for line in existing.lines() {
                let key = line.split('=').next().unwrap_or("");
                if !managed_keys.contains(&key) {
                    kept.push(line.to_string());
                }
            }
        }
        for ml in &managed_lines {
            kept.push(ml.clone());
        }
        if let Some(parent) = prefs_file.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create prefs dir: {e}"))?;
        }
        let body = format!("{}\n", kept.join("\n"));
        let tmp = prefs_file.with_extension("tmp");
        fs::write(&tmp, &body).map_err(|e| format!("write temp prefs: {e}"))?;
        if fs::rename(&tmp, &prefs_file).is_err() {
            fs::write(&prefs_file, &body).map_err(|e| format!("write prefs: {e}"))?;
            let _ = fs::remove_file(&tmp);
        }
    }
    Ok(())
}

/// Validates binary executable magic header for the target OS.
pub fn validate_binary_magic(bytes: &[u8], os: &str) -> Result<(), String> {
    if bytes.len() < 4 {
        return Err("Soloist binary is unexpectedly truncated.".to_string());
    }
    match os {
        "windows" => {
            if &bytes[0..2] != b"MZ" {
                return Err("Downloaded Windows Soloist binary is not a valid PE executable.".to_string());
            }
        }
        "linux" => {
            if &bytes[0..4] != b"\x7FELF" {
                return Err("Downloaded Linux Soloist binary is not a valid ELF executable.".to_string());
            }
        }
        "macos" => {
            let magic = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            let valid = matches!(
                magic,
                0xFEED_FACF | 0xCFFAEDFE | 0xFEED_FACE | 0xCEFAEDFE | 0xCAFE_BABE | 0xBEBAFECA
            );
            if !valid {
                return Err("Downloaded macOS Soloist binary is not a valid Mach-O executable.".to_string());
            }
        }
        _ => {}
    }
    Ok(())
}

/// Extracts `soloist` from a POSIX ustar `.tar` byte stream without external tar crate dependencies.
pub fn extract_soloist_from_tar_bytes(tar_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut offset = 0usize;
    while offset + 512 <= tar_bytes.len() {
        let header = &tar_bytes[offset..offset + 512];
        if header.iter().all(|&b| b == 0) {
            break;
        }
        let name_end = header[0..100]
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(100);
        let raw_name = std::str::from_utf8(&header[0..name_end]).unwrap_or("");
        let size_field = std::str::from_utf8(&header[124..136])
            .unwrap_or("")
            .trim_matches(|c: char| c == '\0' || c == ' ');
        let file_size = usize::from_str_radix(size_field, 8).unwrap_or(0);
        let typeflag = header[156];

        let data_start = offset + 512;
        let data_end = data_start
            .checked_add(file_size)
            .ok_or_else(|| "tar entry size overflow".to_string())?;
        if data_end > tar_bytes.len() {
            return Err("truncated tar archive".to_string());
        }

        let is_regular = typeflag == b'0' || typeflag == 0;
        let basename = Path::new(raw_name)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if is_regular && basename == "soloist" {
            if file_size > MAX_BINARY_BYTES {
                return Err("Soloist binary exceeds safety size cap.".to_string());
            }
            return Ok(tar_bytes[data_start..data_end].to_vec());
        }

        let blocks = (file_size + 511) / 512;
        offset = data_start + blocks * 512;
    }
    Err("soloist executable not found inside tar.gz archive.".to_string())
}

pub fn extract_soloist_from_zip_bytes(zip_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let cursor = Cursor::new(zip_bytes);
    let mut archive =
        zip::ZipArchive::new(cursor).map_err(|e| format!("open Soloist zip archive: {e}"))?;
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("read zip entry: {e}"))?;
        if !entry.is_file() {
            continue;
        }
        let name = entry.name().to_string();
        let basename = Path::new(&name)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if basename.eq_ignore_ascii_case("soloist.exe") || basename == "soloist" {
            if entry.size() > MAX_BINARY_BYTES as u64 {
                return Err("Soloist binary exceeds safety size cap.".to_string());
            }
            let mut out = Vec::with_capacity((entry.size() as usize).min(MAX_BINARY_BYTES));
            entry
                .take(MAX_BINARY_BYTES as u64 + 1)
                .read_to_end(&mut out)
                .map_err(|e| format!("extract soloist from zip: {e}"))?;
            if out.len() > MAX_BINARY_BYTES {
                return Err("Soloist binary exceeds safety size cap.".to_string());
            }
            return Ok(out);
        }
    }
    Err("soloist.exe not found inside zip archive.".to_string())
}

/// Downloads and validates the official Spotify Soloist binary for this platform directly from
/// `soloist-builds.spotifycdn.com` into Astoria's local data directory.
pub async fn download_official_soloist() -> Result<PathBuf, String> {
    let (url, kind) = official_cdn_asset().ok_or_else(|| {
        format!(
            "No official Spotify Soloist build exists for {}/{}.",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })?;

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .pool_max_idle_per_host(0)
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;

    let resp = http
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Failed to reach Spotify Soloist CDN: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!(
            "Spotify Soloist download failed (HTTP {})",
            resp.status()
        ));
    }

    if let Some(len) = resp.content_length() {
        if len as usize > MAX_ARCHIVE_BYTES {
            return Err("Soloist archive exceeds safety size cap.".to_string());
        }
    }

    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("Failed downloading Soloist archive: {e}"))?;
    if bytes.len() > MAX_ARCHIVE_BYTES {
        return Err("Soloist archive exceeds safety size cap.".to_string());
    }

    let bin_bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
        let extracted = match kind {
            "zip" => extract_soloist_from_zip_bytes(&bytes)?,
            "tar.gz" => {
                let dec = GzDecoder::new(&bytes[..]);
                let mut tar_buf = Vec::new();
                dec.take(MAX_TAR_BYTES as u64 + 1)
                    .read_to_end(&mut tar_buf)
                    .map_err(|e| format!("decompress tar.gz: {e}"))?;
                if tar_buf.len() > MAX_TAR_BYTES {
                    return Err("Decompressed Soloist tar archive exceeds safety size cap.".to_string());
                }
                extract_soloist_from_tar_bytes(&tar_buf)?
            }
            other => return Err(format!("Unsupported archive type: {other}")),
        };
        validate_binary_magic(&extracted, std::env::consts::OS)?;
        Ok(extracted)
    })
    .await
    .map_err(|e| format!("Extract task error: {e}"))??;

    let dest = managed_binary_path();
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create bin dir: {e}"))?;
    }
    let tmp = dest.with_extension("tmp");
    fs::write(&tmp, &bin_bytes).map_err(|e| format!("write Soloist binary: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("chmod Soloist binary: {e}"))?;
    }
    if fs::rename(&tmp, &dest).is_err() {
        fs::write(&dest, &bin_bytes).map_err(|e| format!("install Soloist binary: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dest, fs::Permissions::from_mode(0o755))
                .map_err(|e| format!("chmod Soloist binary: {e}"))?;
        }
        let _ = fs::remove_file(&tmp);
    }
    // Clear any stale custom path override so the freshly downloaded managed binary is used
    let _ = fs::remove_file(soloist_custom_binary_path_file());
    Ok(dest)
}

/// Builds a documented Spotify Soloist JSON WebSocket command frame.
pub fn build_command_json(cmd: &SoloistWsCmd) -> String {
    let val = match cmd {
        SoloistWsCmd::Activate => json!({ "type": "command", "command": "activate" }),
        SoloistWsCmd::Play { uri: Some(u) } => {
            json!({ "type": "command", "command": "play", "uri": u })
        }
        SoloistWsCmd::Play { uri: None } => json!({ "type": "command", "command": "play" }),
        SoloistWsCmd::Pause => json!({ "type": "command", "command": "pause" }),
        SoloistWsCmd::SkipNext => json!({ "type": "command", "command": "skip_next" }),
        SoloistWsCmd::SkipPrev => json!({ "type": "command", "command": "skip_prev" }),
        SoloistWsCmd::SeekMs(ms) => {
            json!({ "type": "command", "command": "seek", "position_ms": ms })
        }
        SoloistWsCmd::SetVolume(vol) => {
            json!({ "type": "command", "command": "set_volume", "volume": (*vol).min(100) })
        }
        SoloistWsCmd::SetShuffle(enabled) => {
            json!({ "type": "command", "command": "set_shuffle", "enabled": enabled })
        }
        SoloistWsCmd::SetRepeatContext(enabled) => {
            json!({ "type": "command", "command": "set_repeat_context", "enabled": enabled })
        }
        SoloistWsCmd::SetRepeatTrack(enabled) => {
            json!({ "type": "command", "command": "set_repeat_track", "enabled": enabled })
        }
        SoloistWsCmd::AddToQueue(uri) => {
            json!({ "type": "command", "command": "add_to_queue", "uri": uri })
        }
        SoloistWsCmd::GetState => json!({ "type": "command", "command": "get_state" }),
        SoloistWsCmd::GetAuthState => json!({ "type": "command", "command": "get_auth_state" }),
        SoloistWsCmd::GetQueue => json!({ "type": "command", "command": "get_queue" }),
    };
    val.to_string()
}

fn non_empty_str(v: Option<&Value>) -> Option<String> {
    v.and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Normalizes a Spotify cover image URI (`spotify:image:<hex>`) or HTTP(S) CDN URL into a compact
/// `https://` URL suitable for OS media overlays (Windows SMTC, macOS Now Playing, Linux MPRIS2).
pub fn normalize_spotify_image_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return None;
    }
    if let Some(id) = trimmed.strip_prefix("spotify:image:") {
        if !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Some(format!("https://i.scdn.co/image/{id}"));
        }
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("http://i.scdn.co/") {
        if !rest.is_empty() {
            return Some(format!("https://i.scdn.co/{rest}"));
        }
        return None;
    }
    if trimmed.starts_with("https://") && trimmed.len() > "https://".len() {
        return Some(trimmed.to_string());
    }
    if trimmed.starts_with("http://") && trimmed.len() > "http://".len() {
        return Some(trimmed.to_string());
    }
    None
}

fn cover_size_priority(entry: &Value) -> u8 {
    if let Some(size) = entry.get("size").and_then(|v| v.as_str()) {
        if size.eq_ignore_ascii_case("default") {
            return 0;
        }
        if size.eq_ignore_ascii_case("medium") {
            return 1;
        }
        if size.eq_ignore_ascii_case("large") {
            return 2;
        }
        if size.eq_ignore_ascii_case("small") {
            return 3;
        }
        if size.eq_ignore_ascii_case("xlarge") {
            return 4;
        }
    }
    if let Some(w) = entry.get("width").and_then(|v| v.as_u64()) {
        return match w {
            240..=360 => 0,
            160..=480 => 1,
            481..=700 => 2,
            48..=159 => 3,
            _ => 4,
        };
    }
    4
}

fn pick_compact_cover_from_value(val: &Value) -> Option<String> {
    if let Some(s) = val.as_str() {
        return normalize_spotify_image_url(s);
    }
    let arr = val.as_array()?;
    let mut best: Option<(u8, String)> = None;
    for entry in arr {
        let raw_url = entry
            .as_str()
            .or_else(|| entry.get("url").and_then(|v| v.as_str()))
            .or_else(|| entry.get("uri").and_then(|v| v.as_str()));
        let Some(norm) = raw_url.and_then(normalize_spotify_image_url) else {
            continue;
        };
        let prio = cover_size_priority(entry);
        let replace = match best {
            None => true,
            Some((best_prio, _)) => prio < best_prio,
        };
        if replace {
            best = Some((prio, norm));
            if prio == 0 {
                break;
            }
        }
    }
    best.map(|(_, url)| url)
}

fn extract_entity_cover_url(item: &Value, dec: &Value) -> Option<String> {
    for candidate in [
        dec.pointer("/visual_identity/cover"),
        dec.pointer("/visual_identity/image"),
        dec.pointer("/parent/entity/decorations/visual_identity/cover"),
        dec.pointer("/parent/entity/decorations/visual_identity/image"),
        item.pointer("/album/images"),
        item.get("cover_url"),
        item.get("image_url"),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(url) = pick_compact_cover_from_value(candidate) {
            return Some(url);
        }
    }
    None
}

fn entity_display_name(entity: &Value) -> Option<String> {
    non_empty_str(entity.get("name"))
        .or_else(|| non_empty_str(entity.pointer("/identity/name")))
        .or_else(|| non_empty_str(entity.pointer("/identity/title")))
        .or_else(|| non_empty_str(entity.pointer("/decorations/identity/name")))
        .or_else(|| non_empty_str(entity.pointer("/decorations/identity/title")))
}

fn parse_entity_track(item: &Value) -> Option<SoloistTrackMeta> {
    let uri = non_empty_str(item.get("uri"))?;
    let dec = item.get("decorations").unwrap_or(&Value::Null);

    let title = non_empty_str(dec.pointer("/identity/name"))
        .or_else(|| non_empty_str(dec.pointer("/identity/title")))
        .or_else(|| non_empty_str(item.get("name")))
        .or_else(|| non_empty_str(item.get("title")))
        .unwrap_or_else(|| "Spotify Track".to_string());

    let mut artists = Vec::new();
    if let Some(arr) = dec.get("creators").and_then(|v| v.as_array()) {
        for creator in arr {
            let target = creator.get("entity").unwrap_or(creator);
            if let Some(name) = entity_display_name(target) {
                artists.push(name);
            }
        }
    }
    if artists.is_empty() {
        if let Some(arr) = item.get("artists").and_then(|v| v.as_array()) {
            for creator in arr {
                let target = creator.get("entity").unwrap_or(creator);
                if let Some(name) = entity_display_name(target) {
                    artists.push(name);
                }
            }
        } else if let Some(a) = non_empty_str(item.get("artist")) {
            artists.push(a);
        }
    }
    let artist = artists.join(", ");

    let album = dec
        .get("parent")
        .and_then(|p| entity_display_name(p.get("entity").unwrap_or(p)))
        .or_else(|| {
            item.get("album").and_then(|a| {
                non_empty_str(Some(a))
                    .or_else(|| entity_display_name(a.get("entity").unwrap_or(a)))
            })
        })
        .unwrap_or_default();

    let duration_secs = dec
        .pointer("/playback/duration_ms")
        .or_else(|| item.get("duration_ms"))
        .and_then(|v| v.as_f64())
        .map(|ms| (ms / 1000.0).max(0.0))
        .unwrap_or(0.0);

    let cover_url = extract_entity_cover_url(item, dec);

    Some(SoloistTrackMeta {
        uri,
        title,
        artist,
        album,
        duration_secs,
        cover_url,
    })
}

fn parse_queue_entries(val: Option<&Value>) -> Vec<SoloistQueueEntry> {
    let Some(arr) = val.and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        if entry.is_null() {
            continue;
        }
        let Some(track) = entry
            .get("item")
            .filter(|v| !v.is_null())
            .and_then(parse_entity_track)
        else {
            continue;
        };
        if track.uri == "spotify:delimiter" {
            continue;
        }
        let uid = non_empty_str(entry.get("uid")).unwrap_or_default();
        let source = non_empty_str(entry.get("source"))
            .unwrap_or_else(|| "context".to_string());
        out.push(SoloistQueueEntry { uid, source, track });
    }
    out
}

fn parse_smart_shuffle(opts: Option<&Value>) -> Option<bool> {
    let raw = opts
        .and_then(|o| o.pointer("/modes/context_enhancement"))
        .and_then(|v| v.as_str())?;
    if raw.eq_ignore_ascii_case("RECOMMENDATION") {
        Some(true)
    } else if raw.eq_ignore_ascii_case("NONE") {
        Some(false)
    } else {
        None
    }
}

fn parse_u64_or_f64(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| {
        v.as_f64()
            .filter(|f| f.is_finite())
            .map(|f| f.max(0.0).round() as u64)
    })
}

fn parse_position(v: &Value) -> Option<SoloistPosition> {
    let pos_ms = parse_u64_or_f64(v.get("position_ms")?)?;
    let ts_ms = v
        .get("timestamp_ms")
        .and_then(parse_u64_or_f64)
        .unwrap_or(0);
    let speed = v.get("speed").and_then(|x| x.as_f64()).unwrap_or(1.0);
    Some(SoloistPosition {
        position_ms: pos_ms,
        timestamp_ms: ts_ms,
        speed,
    })
}

fn parse_repeat_mode(v: Option<&Value>) -> (Option<bool>, Option<bool>) {
    match v.and_then(|x| x.as_str()) {
        Some("context") => (Some(true), Some(false)),
        Some("track") => (Some(false), Some(true)),
        Some("off") => (Some(false), Some(false)),
        _ => (None, None),
    }
}

/// Parses the optional Soloist playback context URI with tri-state semantics:
/// - `None`: neither `"context"` nor `"context_uri"` is present (partial update -> preserve state)
/// - `Some(None)`: key is explicitly `null`, empty object, or blank string (clear context)
/// - `Some(Some(uri))`: active context URI reported
fn parse_context_uri_update(val: &Value) -> Option<Option<String>> {
    if let Some(ctx) = val.get("context") {
        if ctx.is_null() {
            Some(None)
        } else {
            let uri = non_empty_str(ctx.get("uri"))
                .or_else(|| non_empty_str(val.get("context_uri")));
            Some(uri)
        }
    } else if let Some(cu) = val.get("context_uri") {
        Some(non_empty_str(Some(cu)))
    } else {
        None
    }
}

/// Defensively parses a JSON text frame emitted by the Spotify Soloist WebSocket API.
pub fn parse_event_json(raw: &str) -> Result<SoloistEvent, String> {
    let val: Value =
        serde_json::from_str(raw).map_err(|e| format!("Soloist JSON parse error: {e}"))?;
    let ev_type = val
        .get("type")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Soloist event missing type field".to_string())?;

    let ev = match ev_type {
        "auth_state" => SoloistEvent::AuthState {
            logged_in: val
                .get("logged_in")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            is_active: val
                .get("is_active")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            device_name: non_empty_str(val.get("device_name")),
        },
        "playback_state" | "playback_changed" => {
            let position = val
                .get("position")
                .filter(|v| !v.is_null())
                .and_then(parse_position);
            let status_opt = val.get("status").and_then(|v| v.as_str());
            let (play_state, buffering) = match status_opt {
                Some("playing") => (PlayState::Playing, false),
                Some("buffering") => (PlayState::Playing, true),
                Some("paused") => (PlayState::Paused, false),
                Some("idle") | Some("stopped") => (PlayState::Stopped, false),
                None => {
                    if let Some(ref pos) = position {
                        if pos.is_advancing() {
                            (PlayState::Playing, false)
                        } else {
                            (PlayState::Paused, false)
                        }
                    } else {
                        return Ok(SoloistEvent::Unknown(ev_type.to_string()));
                    }
                }
                Some(_) => (PlayState::Stopped, false),
            };
            let item = val
                .get("item")
                .filter(|v| !v.is_null())
                .and_then(parse_entity_track);
            let context_uri = parse_context_uri_update(&val);
            let volume_pct = val
                .get("volume")
                .and_then(|v| v.as_u64())
                .map(|n| n.min(100) as u8);
            let is_active = val.get("is_active").and_then(|v| v.as_bool());
            let opts = val.get("options");
            let shuffle = opts.and_then(|o| o.get("shuffle")).and_then(|v| v.as_bool());
            let smart_shuffle = parse_smart_shuffle(opts);
            let (repeat_context, repeat_track) =
                parse_repeat_mode(opts.and_then(|o| o.get("repeat")));

            SoloistEvent::PlaybackState {
                play_state,
                buffering,
                item,
                context_uri,
                position,
                volume_pct,
                is_active,
                shuffle,
                smart_shuffle,
                repeat_context,
                repeat_track,
            }
        }
        "track_changed" => {
            let item = val
                .get("item")
                .filter(|v| !v.is_null())
                .and_then(parse_entity_track);
            SoloistEvent::TrackChanged { item }
        }
        "context_changed" => {
            let context_uri = parse_context_uri_update(&val).flatten();
            SoloistEvent::ContextChanged { context_uri }
        }
        "position_sync" => {
            let pos = val
                .get("position")
                .and_then(parse_position)
                .ok_or_else(|| "position_sync missing position".to_string())?;
            SoloistEvent::PositionSync(pos)
        }
        "volume_changed" => {
            let vol = val
                .get("volume")
                .and_then(|v| v.as_u64())
                .unwrap_or(0)
                .min(100) as u8;
            SoloistEvent::VolumeChanged(vol)
        }
        "device_changed" => SoloistEvent::DeviceChanged {
            is_active: val
                .get("is_active")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        },
        "options_changed" => {
            let opts = val.get("options").unwrap_or(&Value::Null);
            let shuffle = opts
                .get("shuffle")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let smart_shuffle = parse_smart_shuffle(Some(opts));
            let (rc, rt) = parse_repeat_mode(opts.get("repeat"));
            SoloistEvent::OptionsChanged {
                shuffle,
                smart_shuffle,
                repeat_context: rc.unwrap_or(false),
                repeat_track: rt.unwrap_or(false),
            }
        }
        "queue_changed" => SoloistEvent::QueueChanged {
            previous: parse_queue_entries(val.get("previous")),
            upcoming: parse_queue_entries(val.get("upcoming")),
        },
        "command_result" => SoloistEvent::CommandResult(
            val.get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        ),
        "error" => SoloistEvent::Error(
            val.get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Soloist returned an error")
                .to_string(),
        ),
        other => SoloistEvent::Unknown(other.to_string()),
    };

    Ok(ev)
}

pub fn read_ws_endpoint(data_dir: &Path) -> Option<(String, u16)> {
    let addr = fs::read_to_string(data_dir.join(WS_ADDR_FILE))
        .ok()?
        .trim()
        .to_string();
    let port: u16 = fs::read_to_string(data_dir.join(WS_PORT_FILE))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    if addr.is_empty() || port == 0 {
        return None;
    }
    Some((addr, port))
}

pub fn write_soloist_pid(data_dir: &Path, pid: u32) -> Result<(), String> {
    if pid == 0 {
        return Err("Soloist PID cannot be zero.".to_string());
    }
    fs::create_dir_all(data_dir).map_err(|e| format!("create soloist data dir: {e}"))?;
    let path = data_dir.join(SOLOIST_PID_FILE);
    let tmp = path.with_extension("tmp");
    let body = format!("{pid}\n");
    fs::write(&tmp, &body).map_err(|e| format!("write temp soloist pid: {e}"))?;
    if fs::rename(&tmp, &path).is_err() {
        fs::write(&path, &body).map_err(|e| format!("write soloist pid: {e}"))?;
        let _ = fs::remove_file(&tmp);
    }
    Ok(())
}

pub fn read_soloist_pid(data_dir: &Path) -> Option<u32> {
    let raw = fs::read_to_string(data_dir.join(SOLOIST_PID_FILE)).ok()?;
    let pid: u32 = raw.trim().parse().ok()?;
    if pid == 0 {
        None
    } else {
        Some(pid)
    }
}

fn terminate_attached_soloist_pid(pid: u32) {
    if pid == 0 || pid == std::process::id() {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("taskkill")
            .args([
                "/FI",
                "IMAGENAME eq soloist.exe",
                "/PID",
                &pid.to_string(),
                "/F",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    #[cfg(unix)]
    {
        let is_soloist = std::process::Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "comm="])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .to_ascii_lowercase()
                    .contains("soloist")
            })
            .unwrap_or(false);
        if is_soloist {
            let _ = std::process::Command::new("kill")
                .args(["-TERM", &pid.to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

#[derive(Debug)]
pub enum SoloistDriverMsg {
    Event(SoloistEvent),
    Connected,
    Disconnected(String),
    ProcessExited(Option<i32>),
}

struct KillChildOnDrop(Option<Child>);

impl KillChildOnDrop {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn as_mut(&mut self) -> &mut Child {
        self.0.as_mut().expect("soloist child already taken")
    }

    fn disarm(&mut self) -> Child {
        self.0.take().expect("soloist child already taken")
    }
}

impl Drop for KillChildOnDrop {
    fn drop(&mut self) {
        if let Some(ref mut child) = self.0 {
            let _ = child.start_kill();
        }
    }
}

/// Running, supervised Spotify Soloist child process + WebSocket connection handle.
pub struct RunningSoloist {
    cmd_tx: UnboundedSender<SoloistWsCmd>,
    child: Option<Child>,
    pid: Option<u32>,
    ws_task: tokio::task::JoinHandle<()>,
    exited: bool,
    keep_alive_on_drop: bool,
    attached: bool,
}

impl Drop for RunningSoloist {
    fn drop(&mut self) {
        self.ws_task.abort();
        if self.keep_alive_on_drop || self.exited {
            return;
        }
        if let Some(ref mut child) = self.child {
            let _ = child.start_kill();
        } else if let Some(pid) = self.pid {
            terminate_attached_soloist_pid(pid);
        }
    }
}

impl RunningSoloist {
    /// Probes `soloist_data_dir()` for an already-running Soloist WebSocket endpoint and attaches
    /// directly without restarting playback (used for zero-interruption hot-swap).
    pub async fn try_attach_existing(
        event_tx: UnboundedSender<SoloistDriverMsg>,
    ) -> Option<Self> {
        Self::try_attach_existing_in_dir(&soloist_data_dir(), event_tx).await
    }

    pub async fn try_attach_existing_in_dir(
        data_dir: &Path,
        event_tx: UnboundedSender<SoloistDriverMsg>,
    ) -> Option<Self> {
        let (addr, port) = read_ws_endpoint(data_dir)?;
        let connect_addr = if addr.contains(':') {
            format!("[{addr}]:{port}")
        } else {
            format!("{addr}:{port}")
        };
        let ws_url = format!("ws://{connect_addr}/");
        let probe = tokio::time::timeout(
            Duration::from_millis(350),
            tokio_tungstenite::connect_async(&ws_url),
        )
        .await;
        let Ok(Ok((ws_stream, _resp))) = probe else {
            return None;
        };

        let pid = read_soloist_pid(data_dir);
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let ws_task = tokio::spawn(run_ws_loop_with_stream(ws_stream, cmd_rx, event_tx));

        Some(Self {
            cmd_tx,
            child: None,
            pid,
            ws_task,
            exited: false,
            keep_alive_on_drop: false,
            attached: true,
        })
    }

    pub async fn spawn(
        binary: &Path,
        api_key: &str,
        quality: QualityTier,
        normalize: bool,
        initial_volume_pct: u8,
        event_tx: UnboundedSender<SoloistDriverMsg>,
    ) -> Result<Self, String> {
        Self::spawn_cancelable(
            binary,
            api_key,
            quality,
            normalize,
            initial_volume_pct,
            event_tx,
            None,
        )
        .await
    }

    pub async fn spawn_cancelable(
        binary: &Path,
        api_key: &str,
        quality: QualityTier,
        normalize: bool,
        initial_volume_pct: u8,
        event_tx: UnboundedSender<SoloistDriverMsg>,
        mut cancel_rx: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<Self, String> {
        if cancel_rx.as_ref().map(|r| *r.borrow()).unwrap_or(false) {
            return Err("Soloist start cancelled.".to_string());
        }

        let data_dir = soloist_data_dir();
        let cache_dir = soloist_cache_dir();
        fs::create_dir_all(&data_dir).map_err(|e| format!("create soloist data dir: {e}"))?;
        fs::create_dir_all(&cache_dir).map_err(|e| format!("create soloist cache dir: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o700));
        }

        // Write official audio quality (5 = Lossless 24-bit/44.1 kHz FLAC) & normalization prefs
        write_audio_prefs(&data_dir, quality, normalize)?;

        // Remove stale endpoint & PID files before spawning so we only connect to the freshly bound port
        let _ = fs::remove_file(data_dir.join(WS_ADDR_FILE));
        let _ = fs::remove_file(data_dir.join(WS_PORT_FILE));
        let _ = fs::remove_file(data_dir.join(SOLOIST_PID_FILE));

        let mut proc_cmd = Command::new(binary);
        proc_cmd
            .arg("--device-name")
            .arg("Astoria")
            .arg("--api-key")
            .arg(api_key)
            .arg("--data-dir")
            .arg(&data_dir)
            .arg("--cache-dir")
            .arg(&cache_dir)
            .arg("--cache-size")
            .arg("256")
            .arg("--initial-volume")
            .arg(initial_volume_pct.min(100).to_string())
            .arg("--ws")
            .arg("127.0.0.1:0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(false);

        // Suppress Windows console popup (`CREATE_NO_WINDOW`)
        #[cfg(target_os = "windows")]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            proc_cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let child = proc_cmd
            .spawn()
            .map_err(|e| format!("Failed to start Spotify Soloist: {e}"))?;
        let mut child_guard = KillChildOnDrop::new(child);

        // Poll up to 15s for Soloist to publish ws.addr + ws.port (or exit early with an error)
        let deadline = Instant::now() + Duration::from_secs(15);
        let endpoint = loop {
            if cancel_rx.as_ref().map(|r| *r.borrow()).unwrap_or(false) {
                let _ = child_guard.as_mut().kill().await;
                let _ = child_guard.as_mut().wait().await;
                let _ = fs::remove_file(data_dir.join(WS_ADDR_FILE));
                let _ = fs::remove_file(data_dir.join(WS_PORT_FILE));
                let _ = fs::remove_file(data_dir.join(SOLOIST_PID_FILE));
                return Err("Soloist start cancelled.".to_string());
            }
            if let Some(status) = child_guard
                .as_mut()
                .try_wait()
                .map_err(|e| format!("check Soloist status: {e}"))?
            {
                let code = status.code();
                if code == Some(SOLOIST_EXIT_BUILD_EXPIRED) {
                    return Err("BUILD_EXPIRED".to_string());
                }
                return Err(format!(
                    "Spotify Soloist exited early (code {}). Verify your Soloist API key.",
                    code.map(|c| c.to_string()).unwrap_or_else(|| "?".to_string())
                ));
            }
            if let Some(ep) = read_ws_endpoint(&data_dir) {
                break ep;
            }
            if Instant::now() >= deadline {
                let _ = child_guard.as_mut().kill().await;
                let _ = child_guard.as_mut().wait().await;
                let _ = fs::remove_file(data_dir.join(WS_ADDR_FILE));
                let _ = fs::remove_file(data_dir.join(WS_PORT_FILE));
                let _ = fs::remove_file(data_dir.join(SOLOIST_PID_FILE));
                return Err("Timed out waiting for Spotify Soloist WebSocket port.".to_string());
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(120)) => {}
                _ = async {
                    if let Some(ref mut rx) = cancel_rx {
                        while !*rx.borrow() {
                            if rx.changed().await.is_err() {
                                break;
                            }
                        }
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    let _ = child_guard.as_mut().kill().await;
                    let _ = child_guard.as_mut().wait().await;
                    let _ = fs::remove_file(data_dir.join(WS_ADDR_FILE));
                    let _ = fs::remove_file(data_dir.join(WS_PORT_FILE));
                    let _ = fs::remove_file(data_dir.join(SOLOIST_PID_FILE));
                    return Err("Soloist start cancelled.".to_string());
                }
            }
        };

        let child = child_guard.disarm();
        let pid = child.id();
        if let Some(p) = pid {
            let _ = write_soloist_pid(&data_dir, p);
        }

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let ws_url = if endpoint.0.contains(':') {
            format!("ws://[{}]:{}/", endpoint.0, endpoint.1)
        } else {
            format!("ws://{}:{}/", endpoint.0, endpoint.1)
        };

        let ws_task = tokio::spawn(run_ws_loop(ws_url, cmd_rx, event_tx));

        Ok(Self {
            cmd_tx,
            child: Some(child),
            pid,
            ws_task,
            exited: false,
            keep_alive_on_drop: false,
            attached: false,
        })
    }

    pub fn pid(&self) -> Option<u32> {
        if self.exited {
            None
        } else {
            self.child.as_ref().and_then(|c| c.id()).or(self.pid)
        }
    }

    pub fn is_attached(&self) -> bool {
        self.attached
    }

    pub fn send(&self, cmd: SoloistWsCmd) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn try_check_exited(&mut self) -> Option<Option<i32>> {
        let child = self.child.as_mut()?;
        match child.try_wait() {
            Ok(Some(status)) => {
                self.exited = true;
                Some(status.code())
            }
            _ => None,
        }
    }

    pub async fn wait_exit(&mut self) -> Option<i32> {
        let child = self.child.as_mut()?;
        match child.wait().await {
            Ok(status) => {
                self.exited = true;
                status.code()
            }
            Err(_) => None,
        }
    }

    /// Detaches from the running Soloist process without killing it or deleting `ws.addr`,
    /// `ws.port`, or `soloist.pid`, allowing a newly launched Astoria process to re-attach cleanly.
    pub fn detach_keep_running(mut self) {
        self.keep_alive_on_drop = true;
        self.ws_task.abort();
    }

    pub async fn shutdown(mut self) {
        self.keep_alive_on_drop = false;
        self.ws_task.abort();
        if !self.exited {
            if let Some(ref mut child) = self.child {
                let _ = child.kill().await;
                let _ = child.wait().await;
            } else if let Some(pid) = self.pid {
                let _ = tokio::task::spawn_blocking(move || terminate_attached_soloist_pid(pid))
                    .await;
            }
            self.exited = true;
        }
        let data_dir = soloist_data_dir();
        let _ = fs::remove_file(data_dir.join(WS_ADDR_FILE));
        let _ = fs::remove_file(data_dir.join(WS_PORT_FILE));
        let _ = fs::remove_file(data_dir.join(SOLOIST_PID_FILE));
    }
}

type SoloistWsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn run_ws_loop(
    ws_url: String,
    cmd_rx: UnboundedReceiver<SoloistWsCmd>,
    event_tx: UnboundedSender<SoloistDriverMsg>,
) {
    let mut ws_stream_opt = None;
    let mut last_err = None;
    for attempt in 0..5 {
        match tokio_tungstenite::connect_async(&ws_url).await {
            Ok((stream, _)) => {
                ws_stream_opt = Some(stream);
                break;
            }
            Err(e) => {
                last_err = Some(e);
                if attempt < 4 {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
            }
        }
    }
    let Some(ws_stream) = ws_stream_opt else {
        let msg = last_err
            .map(|e| format!("Soloist WebSocket connect failed: {e}"))
            .unwrap_or_else(|| "Soloist WebSocket connect failed.".to_string());
        let _ = event_tx.send(SoloistDriverMsg::Disconnected(msg));
        return;
    };

    run_ws_loop_with_stream(ws_stream, cmd_rx, event_tx).await;
}

const WS_INFLIGHT_DEDUP_MS: u64 = 400;

fn is_inflight(slot: Option<Instant>) -> bool {
    slot.is_some_and(|t| t.elapsed() < Duration::from_millis(WS_INFLIGHT_DEDUP_MS))
}

async fn run_ws_loop_with_stream(
    ws_stream: SoloistWsStream,
    mut cmd_rx: UnboundedReceiver<SoloistWsCmd>,
    event_tx: UnboundedSender<SoloistDriverMsg>,
) {
    let _ = event_tx.send(SoloistDriverMsg::Connected);
    let (mut write, mut read) = ws_stream.split();

    // Immediately query auth, playback state, and live queue upon connection.
    let now = Instant::now();
    let _ = write
        .send(WsMessage::Text(build_command_json(&SoloistWsCmd::GetAuthState).into()))
        .await;
    let _ = write
        .send(WsMessage::Text(build_command_json(&SoloistWsCmd::GetState).into()))
        .await;
    let _ = write
        .send(WsMessage::Text(build_command_json(&SoloistWsCmd::GetQueue).into()))
        .await;

    let mut state_req_inflight: Option<Instant> = Some(now);
    let mut queue_req_inflight: Option<Instant> = Some(now);
    let mut last_sent_volume: Option<u8> = None;
    let mut last_track_uri: Option<String> = None;

    loop {
        tokio::select! {
            maybe_cmd = cmd_rx.recv() => {
                let Some(first_cmd) = maybe_cmd else { break };
                // Drain any already-queued commands and coalesce rapid SetVolume bursts or
                // duplicate GetQueue/GetState queries so slider drags never spam Spotify Connect.
                let mut batch = vec![first_cmd];
                while let Ok(next_cmd) = cmd_rx.try_recv() {
                    if matches!(next_cmd, SoloistWsCmd::SetVolume(_))
                        && matches!(batch.last(), Some(SoloistWsCmd::SetVolume(_)))
                    {
                        *batch.last_mut().unwrap() = next_cmd;
                    } else if matches!(next_cmd, SoloistWsCmd::GetQueue)
                        && batch.iter().any(|c| matches!(c, SoloistWsCmd::GetQueue))
                    {
                        continue;
                    } else if matches!(next_cmd, SoloistWsCmd::GetState)
                        && batch.iter().any(|c| matches!(c, SoloistWsCmd::GetState))
                    {
                        continue;
                    } else {
                        batch.push(next_cmd);
                    }
                }

                let mut write_failed = false;
                for cmd in batch {
                    match &cmd {
                        SoloistWsCmd::SetVolume(vol) => {
                            let clamped = (*vol).min(100);
                            if last_sent_volume == Some(clamped) {
                                continue;
                            }
                            last_sent_volume = Some(clamped);
                        }
                        SoloistWsCmd::GetQueue => {
                            if is_inflight(queue_req_inflight) {
                                continue;
                            }
                            queue_req_inflight = Some(Instant::now());
                        }
                        SoloistWsCmd::GetState => {
                            if is_inflight(state_req_inflight) {
                                continue;
                            }
                            state_req_inflight = Some(Instant::now());
                        }
                        _ => {}
                    }
                    let payload = build_command_json(&cmd);
                    if write.send(WsMessage::Text(payload.into())).await.is_err() {
                        let _ = event_tx.send(SoloistDriverMsg::Disconnected(
                            "Soloist WebSocket write closed.".to_string(),
                        ));
                        write_failed = true;
                        break;
                    }
                }
                if write_failed {
                    break;
                }
            }
            maybe_msg = read.next() => {
                match maybe_msg {
                    Some(Ok(WsMessage::Text(txt))) => {
                        if let Ok(ev) = parse_event_json(txt.as_str()) {
                            match &ev {
                                SoloistEvent::PlaybackState {
                                    item, volume_pct, ..
                                } => {
                                    state_req_inflight = None;
                                    if let Some(tr) = item {
                                        last_track_uri = Some(tr.uri.clone());
                                    }
                                    if let Some(v) = volume_pct {
                                        last_sent_volume = Some(*v);
                                    }
                                }
                                SoloistEvent::TrackChanged { item } => {
                                    let next_uri = item.as_ref().map(|tr| tr.uri.as_str());
                                    if next_uri.is_some() && next_uri != last_track_uri.as_deref() {
                                        last_track_uri = next_uri.map(str::to_string);
                                        // Genuine track skip must always refresh state & queue even
                                        // if the previous track's query has not returned yet.
                                        state_req_inflight = None;
                                        queue_req_inflight = None;
                                    }
                                }
                                SoloistEvent::VolumeChanged(v) => {
                                    last_sent_volume = Some(*v);
                                }
                                SoloistEvent::QueueChanged { .. } => {
                                    queue_req_inflight = None;
                                }
                                _ => {}
                            }
                            let refresh_state = matches!(
                                ev,
                                SoloistEvent::TrackChanged { .. }
                                    | SoloistEvent::DeviceChanged { is_active: true }
                            );
                            let refresh_queue = matches!(
                                ev,
                                SoloistEvent::TrackChanged { .. }
                                    | SoloistEvent::ContextChanged { .. }
                                    | SoloistEvent::OptionsChanged { .. }
                                    | SoloistEvent::DeviceChanged { is_active: true }
                            ) || matches!(
                                &ev,
                                SoloistEvent::CommandResult(cmd)
                                    if cmd == "add_to_queue" || cmd == "set_shuffle"
                            );
                            let _ = event_tx.send(SoloistDriverMsg::Event(ev));
                            if refresh_state && !is_inflight(state_req_inflight) {
                                state_req_inflight = Some(Instant::now());
                                let st_payload = build_command_json(&SoloistWsCmd::GetState);
                                if write.send(WsMessage::Text(st_payload.into())).await.is_err() {
                                    let _ = event_tx.send(SoloistDriverMsg::Disconnected(
                                        "Soloist WebSocket write closed.".to_string(),
                                    ));
                                    break;
                                }
                            }
                            if refresh_queue && !is_inflight(queue_req_inflight) {
                                queue_req_inflight = Some(Instant::now());
                                let q_payload = build_command_json(&SoloistWsCmd::GetQueue);
                                if write.send(WsMessage::Text(q_payload.into())).await.is_err() {
                                    let _ = event_tx.send(SoloistDriverMsg::Disconnected(
                                        "Soloist WebSocket write closed.".to_string(),
                                    ));
                                    break;
                                }
                            }
                        }
                    }
                    Some(Ok(WsMessage::Ping(data))) => {
                        let _ = write.send(WsMessage::Pong(data)).await;
                    }
                    Some(Ok(WsMessage::Close(_))) | None => {
                        let _ = event_tx.send(SoloistDriverMsg::Disconnected(
                            "Soloist WebSocket closed.".to_string(),
                        ));
                        break;
                    }
                    Some(Err(e)) => {
                        let _ = event_tx.send(SoloistDriverMsg::Disconnected(format!(
                            "Soloist WebSocket error: {e}"
                        )));
                        break;
                    }
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_spotify_image_uris_and_urls() {
        assert_eq!(
            normalize_spotify_image_url("spotify:image:ab67616d00001e029a3c2cc775f6bcba3e91b026"),
            Some("https://i.scdn.co/image/ab67616d00001e029a3c2cc775f6bcba3e91b026".to_string())
        );
        assert_eq!(
            normalize_spotify_image_url("http://i.scdn.co/image/ab67616d00001e02deadbeef"),
            Some("https://i.scdn.co/image/ab67616d00001e02deadbeef".to_string())
        );
        assert_eq!(
            normalize_spotify_image_url("https://i.scdn.co/image/ab67616d00001e02deadbeef"),
            Some("https://i.scdn.co/image/ab67616d00001e02deadbeef".to_string())
        );
        assert_eq!(normalize_spotify_image_url(""), None);
        assert_eq!(normalize_spotify_image_url("spotify:image:bad/path"), None);
        assert_eq!(normalize_spotify_image_url("file:///C:/secret.jpg"), None);
        assert_eq!(normalize_spotify_image_url("https://i.scdn.co/image/a b"), None);
    }

    #[test]
    fn extracts_compact_default_cover_art_from_soloist_decorations() {
        let ev = parse_event_json(
            r#"{
                "type": "track_changed",
                "item": {
                    "uri": "spotify:track:0b0Imr7QX4nBWZ0um5O2w8",
                    "decorations": {
                        "identity": { "name": "Sunrise" },
                        "visual_identity": {
                            "cover": [
                                { "url": "https://i.scdn.co/image/small_64", "size": "small" },
                                { "url": "https://i.scdn.co/image/default_300", "size": "default" },
                                { "url": "https://i.scdn.co/image/large_640", "size": "large" }
                            ]
                        },
                        "creators": [{ "entity": { "decorations": { "identity": { "name": "Higgo" } } } }],
                        "parent": { "entity": { "decorations": { "identity": { "name": "Sunrise" } } } },
                        "playback": { "duration_ms": 176000 }
                    }
                }
            }"#,
        )
        .expect("parse track_changed");
        match ev {
            SoloistEvent::TrackChanged { item: Some(tr) } => {
                assert_eq!(tr.title, "Sunrise");
                assert_eq!(tr.artist, "Higgo");
                assert_eq!(
                    tr.cover_url.as_deref(),
                    Some("https://i.scdn.co/image/default_300")
                );
            }
            other => panic!("unexpected event: {other:?}"),
        }

        // Also supports spotify:image: URI normalization in fallback cover fields
        let ev2 = parse_event_json(
            r#"{
                "type": "track_changed",
                "item": {
                    "uri": "spotify:track:111",
                    "name": "URI Cover",
                    "image_url": "spotify:image:ab67616d00001e020123456789abcdef"
                }
            }"#,
        )
        .expect("parse image_url fallback");
        match ev2 {
            SoloistEvent::TrackChanged { item: Some(tr) } => {
                assert_eq!(
                    tr.cover_url.as_deref(),
                    Some("https://i.scdn.co/image/ab67616d00001e020123456789abcdef")
                );
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn parses_context_changed_and_respects_zero_speed_position() {
        let ctx_ev = parse_event_json(
            r#"{"type":"context_changed","context":{"uri":"spotify:playlist:37i9dQZF1EYkqdzj48dyYq"}}"#,
        )
        .expect("parse context_changed");
        assert_eq!(
            ctx_ev,
            SoloistEvent::ContextChanged {
                context_uri: Some("spotify:playlist:37i9dQZF1EYkqdzj48dyYq".to_string()),
            }
        );

        let clear_ev =
            parse_event_json(r#"{"type":"context_changed","context":null}"#).expect("clear ctx");
        assert_eq!(clear_ev, SoloistEvent::ContextChanged { context_uri: None });

        // Partial playback_changed with missing status and no position does not falsely emit Stopped
        let partial = parse_event_json(r#"{"type":"playback_changed","volume":75}"#)
            .expect("partial playback_changed");
        assert_eq!(partial, SoloistEvent::Unknown("playback_changed".to_string()));

        // Speed 0 must NOT advance playhead even when timestamp_ms is in the past
        let paused_pos = SoloistPosition {
            position_ms: 69_000,
            timestamp_ms: 1_000,
            speed: 0.0,
        };
        assert!(!paused_pos.is_advancing());
        assert!((paused_pos.interpolated_secs(true) - 69.0).abs() < 1e-6);

        let playing_pos = SoloistPosition {
            position_ms: 69_000,
            timestamp_ms: 1_000,
            speed: 1.0,
        };
        assert!(playing_pos.is_advancing());
        assert!(playing_pos.interpolated_secs(true) > 69.0);
        assert!((playing_pos.interpolated_secs(false) - 69.0).abs() < 1e-6);
    }

    #[test]
    fn ws_loop_coalesces_volume_bursts_and_resyncs_on_track_and_device_active() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let (srv_rx_tx, mut srv_rx) = mpsc::unbounded_channel::<Value>();
            let (srv_push_tx, mut srv_push_rx) = mpsc::unbounded_channel::<String>();

            let srv_task = tokio::spawn(async move {
                let (tcp, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                loop {
                    tokio::select! {
                        Some(msg) = ws.next() => {
                            if let Ok(WsMessage::Text(txt)) = msg {
                                if let Ok(v) = serde_json::from_str::<Value>(txt.as_str()) {
                                    let _ = srv_rx_tx.send(v);
                                }
                            }
                        }
                        Some(push) = srv_push_rx.recv() => {
                            let _ = ws.send(WsMessage::Text(push.into())).await;
                        }
                        else => break,
                    }
                }
            });

            let ws_url = format!("ws://127.0.0.1:{port}/");
            let (ws_stream, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
            let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
            let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
            let client_task = tokio::spawn(run_ws_loop_with_stream(ws_stream, cmd_rx, ev_tx));

            // Consume initial Connected + 3 handshake commands
            let _ = tokio::time::timeout(Duration::from_secs(1), ev_rx.recv()).await;
            for expected in ["get_auth_state", "get_state", "get_queue"] {
                let v = tokio::time::timeout(Duration::from_secs(1), srv_rx.recv())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(v["command"], expected);
            }

            // Simulate server answering initial playback_state and queue_changed so inflight flags clear
            let _ = srv_push_tx.send(
                r#"{"type":"playback_state","status":"playing","volume":50}"#.to_string(),
            );
            let _ = srv_push_tx.send(r#"{"type":"queue_changed","previous":[],"upcoming":[]}"#.to_string());
            let _ = tokio::time::timeout(Duration::from_secs(1), ev_rx.recv()).await;
            let _ = tokio::time::timeout(Duration::from_secs(1), ev_rx.recv()).await;

            // Burst of SetVolume including duplicate of current volume (50) and rapid drag 55->60->65
            let _ = cmd_tx.send(SoloistWsCmd::SetVolume(50));
            let _ = cmd_tx.send(SoloistWsCmd::SetVolume(55));
            let _ = cmd_tx.send(SoloistWsCmd::SetVolume(60));
            let _ = cmd_tx.send(SoloistWsCmd::SetVolume(65));
            let vol_cmd = tokio::time::timeout(Duration::from_secs(1), srv_rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(vol_cmd["command"], "set_volume");
            assert_eq!(vol_cmd["volume"], 65);

            // TrackChanged triggers BOTH get_state and get_queue automatically
            let _ = srv_push_tx.send(
                r#"{"type":"track_changed","item":{"uri":"spotify:track:abc","name":"Next"}}"#
                    .to_string(),
            );
            let _ = tokio::time::timeout(Duration::from_secs(1), ev_rx.recv()).await;
            let c1 = tokio::time::timeout(Duration::from_secs(1), srv_rx.recv())
                .await
                .unwrap()
                .unwrap();
            let c2 = tokio::time::timeout(Duration::from_secs(1), srv_rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(c1["command"], "get_state");
            assert_eq!(c2["command"], "get_queue");

            // Rapid second TrackChanged with a new URI bypasses stale inflight dedup
            let _ = srv_push_tx.send(
                r#"{"type":"track_changed","item":{"uri":"spotify:track:def","name":"RapidSkip"}}"#
                    .to_string(),
            );
            let _ = tokio::time::timeout(Duration::from_secs(1), ev_rx.recv()).await;
            let c3 = tokio::time::timeout(Duration::from_secs(1), srv_rx.recv())
                .await
                .unwrap()
                .unwrap();
            let c4 = tokio::time::timeout(Duration::from_secs(1), srv_rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(c3["command"], "get_state");
            assert_eq!(c4["command"], "get_queue");

            client_task.abort();
            srv_task.abort();
        });
    }
}
