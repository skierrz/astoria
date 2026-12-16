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
    pub fn interpolated_secs(&self, playing: bool) -> f64 {
        let base = self.position_ms as f64 / 1000.0;
        if !playing || self.timestamp_ms == 0 {
            return base.max(0.0);
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(self.timestamp_ms);
        let delta_secs = now_ms.saturating_sub(self.timestamp_ms) as f64 / 1000.0;
        let speed = if self.speed.is_finite() && self.speed > 0.0 {
            self.speed
        } else {
            1.0
        };
        (base + delta_secs * speed).max(0.0)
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

    Some(SoloistTrackMeta {
        uri,
        title,
        artist,
        album,
        duration_secs,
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
            let status_str = val.get("status").and_then(|v| v.as_str()).unwrap_or("");
            let (play_state, buffering) = match status_str {
                "playing" => (PlayState::Playing, false),
                "buffering" => (PlayState::Playing, true),
                "paused" => (PlayState::Paused, false),
                _ => (PlayState::Stopped, false),
            };
            let item = val
                .get("item")
                .filter(|v| !v.is_null())
                .and_then(parse_entity_track);
            let context_uri = parse_context_uri_update(&val);
            let position = val
                .get("position")
                .filter(|v| !v.is_null())
                .and_then(parse_position);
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

async fn run_ws_loop_with_stream(
    ws_stream: SoloistWsStream,
    mut cmd_rx: UnboundedReceiver<SoloistWsCmd>,
    event_tx: UnboundedSender<SoloistDriverMsg>,
) {
    let _ = event_tx.send(SoloistDriverMsg::Connected);
    let (mut write, mut read) = ws_stream.split();

    // Immediately query auth, playback state, and live queue upon connection
    let _ = write
        .send(WsMessage::Text(build_command_json(&SoloistWsCmd::GetAuthState).into()))
        .await;
    let _ = write
        .send(WsMessage::Text(build_command_json(&SoloistWsCmd::GetState).into()))
        .await;
    let _ = write
        .send(WsMessage::Text(build_command_json(&SoloistWsCmd::GetQueue).into()))
        .await;

    loop {
        tokio::select! {
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else { break };
                let payload = build_command_json(&cmd);
                if write.send(WsMessage::Text(payload.into())).await.is_err() {
                    let _ = event_tx.send(SoloistDriverMsg::Disconnected(
                        "Soloist WebSocket write closed.".to_string(),
                    ));
                    break;
                }
            }
            maybe_msg = read.next() => {
                match maybe_msg {
                    Some(Ok(WsMessage::Text(txt))) => {
                        if let Ok(ev) = parse_event_json(txt.as_str()) {
                            let refresh_queue = matches!(
                                ev,
                                SoloistEvent::TrackChanged { .. }
                                    | SoloistEvent::OptionsChanged { .. }
                            ) || matches!(
                                &ev,
                                SoloistEvent::CommandResult(cmd)
                                    if cmd == "add_to_queue" || cmd == "set_shuffle"
                            );
                            let _ = event_tx.send(SoloistDriverMsg::Event(ev));
                            if refresh_queue {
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
