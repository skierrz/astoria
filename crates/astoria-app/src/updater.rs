//! Lightweight, SHA-256 verified GitHub Releases self-updater for Astoria.
//!
//! Queries `https://api.github.com/repos/skierrz/astoria/releases/latest`, compares
//! semantic versions strictly against `CARGO_PKG_VERSION`, verifies every downloaded
//! binary against the release's `SHA256SUMS.txt` before touching disk or launching
//! anything, and supports both Inno Setup installations (`Astoria-Setup-x64.exe`) and
//! standalone portable binaries (`Astoria-Windows-x64.exe`).

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const RELEASES_PAGE_URL: &str = "https://github.com/skierrz/astoria/releases/latest";

const GITHUB_LATEST_API: &str = "https://api.github.com/repos/skierrz/astoria/releases/latest";
pub const ASSET_PORTABLE_WIN_X64: &str = "Astoria-Windows-x64.exe";
pub const ASSET_INSTALLER_WIN_X64: &str = "Astoria-Setup-x64.exe";
pub const ASSET_CHECKSUMS: &str = "SHA256SUMS.txt";
const MAX_DOWNLOAD_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallMode {
    /// Installed via Inno Setup (`unins000.exe` exists alongside `astoria.exe`).
    Installed,
    /// Standalone portable `.exe`.
    Portable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateReleaseInfo {
    pub version: String,
    pub tag: String,
    pub html_url: String,
    pub mode: InstallMode,
    pub asset_name: String,
    pub asset_url: String,
    pub checksums_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    UpToDate { current: String, latest: String },
    Available(UpdateReleaseInfo),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppliedUpdate {
    /// Spawned verified Inno Setup installer (`/SILENT /SP- /CLOSEAPPLICATIONS /RESTARTAPPLICATIONS`).
    LaunchedInstaller,
    /// Swapped portable `.exe` atomically in-place and spawned the updated binary.
    SwappedPortable,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

/// Parses a strict `MAJOR.MINOR.PATCH` semantic version (with optional leading `v`).
/// Returns `None` for pre-release suffixes (`-rc.1`, `-beta.2`) or malformed strings.
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    if stripped.contains('-') || stripped.contains('+') {
        return None;
    }
    let mut parts = stripped.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Returns `true` iff `latest` is strictly newer than `current` under SemVer.
pub fn is_newer_version(latest: &str, current: &str) -> bool {
    match (parse_semver(latest), parse_semver(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

/// Validates that a download or API URL uses HTTPS and points exclusively to GitHub release hosts.
pub fn is_allowed_release_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host_port = rest.split('/').next().unwrap_or("");
    if host_port.is_empty() || host_port.contains('@') {
        return false;
    }
    let host = host_port.split(':').next().unwrap_or("");
    matches!(
        host.to_ascii_lowercase().as_str(),
        "github.com"
            | "api.github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
    )
}

/// Parses `SHA256SUMS.txt` (`<64-hex>  <filename>` or `<64-hex> *<filename>`) for `target_filename`.
pub fn parse_sha256_sums(contents: &str, target_filename: &str) -> Option<String> {
    for raw_line in contents.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut iter = line.split_whitespace();
        let hash = iter.next()?;
        let rest = iter.next()?;
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let name = rest.trim_start_matches('*');
        let basename = name.rsplit(['/', '\\']).next().unwrap_or(name);
        if basename.eq_ignore_ascii_case(target_filename) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Computes the lowercase hex SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Detects whether `exe_path` was installed via Inno Setup (`unins000.exe` next to binary).
pub fn detect_install_mode_for(exe_path: &Path) -> InstallMode {
    if let Some(dir) = exe_path.parent() {
        if dir.join("unins000.exe").is_file() {
            return InstallMode::Installed;
        }
    }
    InstallMode::Portable
}

pub fn detect_install_mode() -> InstallMode {
    std::env::current_exe()
        .map(|p| detect_install_mode_for(&p))
        .unwrap_or(InstallMode::Portable)
}

fn backup_exe_path(current_exe: &Path) -> PathBuf {
    let mut name = current_exe.as_os_str().to_os_string();
    name.push(".update-prev");
    PathBuf::from(name)
}

fn staging_exe_path(current_exe: &Path) -> PathBuf {
    let mut name = current_exe.as_os_str().to_os_string();
    name.push(".update-new");
    PathBuf::from(name)
}

/// Removes leftover `.update-prev` or `.update-new` binaries created by a prior portable self-update.
pub fn cleanup_previous_update_binary() {
    if let Ok(exe) = std::env::current_exe() {
        let prev = backup_exe_path(&exe);
        if prev.is_file() {
            let _ = std::fs::remove_file(&prev);
        }
        let staged = staging_exe_path(&exe);
        if staged.is_file() {
            let _ = std::fs::remove_file(&staged);
        }
    }
}

fn build_http_client(timeout_secs: u64) -> Result<reqwest::Client, String> {
    let redirect = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            attempt.error("too many redirects")
        } else if !is_allowed_release_url(attempt.url().as_str()) {
            attempt.error("blocked redirect to untrusted host")
        } else {
            attempt.follow()
        }
    });
    reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .redirect(redirect)
        .user_agent(format!("Astoria/{CURRENT_VERSION}"))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))
}

/// Checks GitHub Releases for a newer stable release matching the current install mode.
pub async fn check_for_update() -> Result<UpdateCheckOutcome, String> {
    let client = build_http_client(12)?;
    let resp = client
        .get(GITHUB_LATEST_API)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("Update check failed: {e}"))?;

    if resp.status().as_u16() == 404 {
        return Ok(UpdateCheckOutcome::UpToDate {
            current: CURRENT_VERSION.to_string(),
            latest: CURRENT_VERSION.to_string(),
        });
    }
    if !resp.status().is_success() {
        return Err(format!("GitHub API HTTP {}", resp.status()));
    }

    let release: GithubRelease = resp
        .json()
        .await
        .map_err(|e| format!("Invalid release JSON: {e}"))?;

    if release.draft || release.prerelease {
        return Ok(UpdateCheckOutcome::UpToDate {
            current: CURRENT_VERSION.to_string(),
            latest: CURRENT_VERSION.to_string(),
        });
    }

    let Some((maj, min, pat)) = parse_semver(&release.tag_name) else {
        return Ok(UpdateCheckOutcome::UpToDate {
            current: CURRENT_VERSION.to_string(),
            latest: CURRENT_VERSION.to_string(),
        });
    };
    let latest_ver = format!("{maj}.{min}.{pat}");
    if !is_newer_version(&latest_ver, CURRENT_VERSION) {
        return Ok(UpdateCheckOutcome::UpToDate {
            current: CURRENT_VERSION.to_string(),
            latest: latest_ver,
        });
    }

    let mode = detect_install_mode();
    let preferred_asset = match mode {
        InstallMode::Installed => ASSET_INSTALLER_WIN_X64,
        InstallMode::Portable => ASSET_PORTABLE_WIN_X64,
    };

    let (resolved_mode, asset) = if let Some(a) = release
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(preferred_asset))
    {
        (mode, a)
    } else if let Some(a) = release
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(ASSET_PORTABLE_WIN_X64))
    {
        (InstallMode::Portable, a)
    } else {
        return Err(format!(
            "Release v{latest_ver} is missing Windows release assets"
        ));
    };

    let checksums = release
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(ASSET_CHECKSUMS))
        .ok_or_else(|| format!("Release v{latest_ver} is missing {ASSET_CHECKSUMS}"))?;

    if !is_allowed_release_url(&asset.browser_download_url)
        || !is_allowed_release_url(&checksums.browser_download_url)
    {
        return Err("Blocked non-GitHub release asset URL".to_string());
    }

    let html_url = if is_allowed_release_url(&release.html_url) {
        release.html_url
    } else {
        RELEASES_PAGE_URL.to_string()
    };

    Ok(UpdateCheckOutcome::Available(UpdateReleaseInfo {
        version: latest_ver,
        tag: release.tag_name,
        html_url,
        mode: resolved_mode,
        asset_name: asset.name.clone(),
        asset_url: asset.browser_download_url.clone(),
        checksums_url: checksums.browser_download_url.clone(),
    }))
}

/// Downloads the release binary, verifies its SHA-256 against `SHA256SUMS.txt`, and applies it.
pub async fn download_and_apply_update(info: &UpdateReleaseInfo) -> Result<AppliedUpdate, String> {
    if !cfg!(target_os = "windows") {
        return Err("In-app self-update is currently supported on Windows only".to_string());
    }
    if !is_allowed_release_url(&info.asset_url) || !is_allowed_release_url(&info.checksums_url) {
        return Err("Blocked non-GitHub download URL".to_string());
    }

    let client = build_http_client(120)?;

    // 1. Fetch and parse SHA256SUMS.txt first (mandatory verification).
    let sums_resp = client
        .get(&info.checksums_url)
        .send()
        .await
        .map_err(|e| format!("Failed to fetch {ASSET_CHECKSUMS}: {e}"))?;
    if !sums_resp.status().is_success() {
        return Err(format!("Checksums HTTP {}", sums_resp.status()));
    }
    let sums_text = sums_resp
        .text()
        .await
        .map_err(|e| format!("Invalid {ASSET_CHECKSUMS}: {e}"))?;
    let expected_hash = parse_sha256_sums(&sums_text, &info.asset_name)
        .ok_or_else(|| format!("No SHA-256 entry for {} in {ASSET_CHECKSUMS}", info.asset_name))?;

    // 2. Download the release binary with a strict size cap.
    let bin_resp = client
        .get(&info.asset_url)
        .send()
        .await
        .map_err(|e| format!("Download failed: {e}"))?;
    if !bin_resp.status().is_success() {
        return Err(format!("Download HTTP {}", bin_resp.status()));
    }
    if let Some(len) = bin_resp.content_length() {
        if len as usize > MAX_DOWNLOAD_BYTES {
            return Err("Update binary exceeds maximum allowed size".to_string());
        }
    }
    let bytes = bin_resp
        .bytes()
        .await
        .map_err(|e| format!("Download read failed: {e}"))?;
    if bytes.len() > MAX_DOWNLOAD_BYTES || bytes.len() < 4096 {
        return Err("Downloaded update has unexpected file size".to_string());
    }
    if &bytes[..2] != b"MZ" {
        return Err("Downloaded file is not a valid Windows executable".to_string());
    }

    // 3. Cryptographic SHA-256 verification before writing or executing.
    let actual_hash = sha256_hex(&bytes);
    if actual_hash != expected_hash {
        return Err("SHA-256 verification failed - update aborted".to_string());
    }

    // 4. Apply according to installation mode.
    match info.mode {
        InstallMode::Installed => {
            let safe_ver: String = info
                .version
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '.')
                .collect();
            let installer_path =
                std::env::temp_dir().join(format!("Astoria-Setup-{safe_ver}.exe"));
            std::fs::write(&installer_path, &bytes)
                .map_err(|e| format!("Failed to stage installer: {e}"))?;
            std::process::Command::new(&installer_path)
                .args([
                    "/SILENT",
                    "/SP-",
                    "/CLOSEAPPLICATIONS",
                    "/RELAUNCH=1",
                ])
                .spawn()
                .map_err(|e| format!("Failed to launch installer: {e}"))?;
            Ok(AppliedUpdate::LaunchedInstaller)
        }
        InstallMode::Portable => {
            let current_exe = std::env::current_exe()
                .map_err(|e| format!("Cannot resolve current executable: {e}"))?;
            let staged = staging_exe_path(&current_exe);
            let backup = backup_exe_path(&current_exe);

            std::fs::write(&staged, &bytes).map_err(|e| {
                format!("Folder is not writable ({e}) - download manually from Releases")
            })?;

            if backup.is_file() {
                let _ = std::fs::remove_file(&backup);
            }
            if let Err(e) = std::fs::rename(&current_exe, &backup) {
                let _ = std::fs::remove_file(&staged);
                return Err(format!("Cannot swap running binary: {e}"));
            }
            if let Err(e) = std::fs::rename(&staged, &current_exe) {
                let _ = std::fs::rename(&backup, &current_exe);
                let _ = std::fs::remove_file(&staged);
                return Err(format!("Cannot install updated binary: {e}"));
            }
            if let Err(e) = std::process::Command::new(&current_exe).spawn() {
                // Roll back cleanly if the new binary fails to start.
                let _ = std::fs::remove_file(&current_exe);
                let _ = std::fs::rename(&backup, &current_exe);
                return Err(format!("Failed to launch updated binary: {e}"));
            }
            Ok(AppliedUpdate::SwappedPortable)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_compares_semver_strictly() {
        assert_eq!(parse_semver("0.1.0"), Some((0, 1, 0)));
        assert_eq!(parse_semver("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_semver("V10.0.42"), Some((10, 0, 42)));
        assert_eq!(parse_semver("v1.2.3-rc.1"), None);
        assert_eq!(parse_semver("1.2"), None);
        assert_eq!(parse_semver("not-a-version"), None);

        assert!(is_newer_version("v0.1.1", "0.1.0"));
        assert!(is_newer_version("0.2.0", "0.1.9"));
        assert!(is_newer_version("1.0.0", "0.99.99"));
        assert!(!is_newer_version("0.1.0", "0.1.0"));
        assert!(!is_newer_version("0.0.9", "0.1.0"));
        assert!(!is_newer_version("v0.2.0-beta.1", "0.1.0"));
    }

    #[test]
    fn enforces_github_https_host_allowlist() {
        assert!(is_allowed_release_url(
            "https://github.com/skierrz/astoria/releases/download/v0.1.0/Astoria-Windows-x64.exe"
        ));
        assert!(is_allowed_release_url(
            "https://objects.githubusercontent.com/github-production-release-asset-2e65be/abc"
        ));
        assert!(is_allowed_release_url(
            "https://release-assets.githubusercontent.com/github-production-release-asset/abc"
        ));
        assert!(!is_allowed_release_url(
            "http://github.com/skierrz/astoria/releases/latest"
        ));
        assert!(!is_allowed_release_url(
            "https://github.com.evil.example/Astoria-Windows-x64.exe"
        ));
        assert!(!is_allowed_release_url(
            "https://user@github.com/skierrz/astoria"
        ));
    }

    #[test]
    fn parses_sha256sums_and_hashes_bytes() {
        let digest = sha256_hex(b"astoria");
        assert_eq!(digest.len(), 64);
        let sums = format!(
            "\u{feff}# Astoria v0.1.1 checksums\n\
             {digest}  Astoria-Windows-x64.exe\n\
             AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA *dist/Astoria-Setup-x64.exe\n"
        );
        assert_eq!(
            parse_sha256_sums(&sums, ASSET_PORTABLE_WIN_X64).as_deref(),
            Some(digest.as_str())
        );
        assert_eq!(
            parse_sha256_sums(&sums, ASSET_INSTALLER_WIN_X64).as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert_eq!(parse_sha256_sums(&sums, "missing.exe"), None);
    }

    #[test]
    fn detects_inno_setup_install_mode_from_uninstaller_sibling() {
        let dir = std::env::temp_dir().join(format!("astoria_upd_mode_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let exe = dir.join("astoria.exe");
        std::fs::write(&exe, b"MZ").expect("write exe");
        assert_eq!(detect_install_mode_for(&exe), InstallMode::Portable);

        std::fs::write(dir.join("unins000.exe"), b"MZ").expect("write unins");
        assert_eq!(detect_install_mode_for(&exe), InstallMode::Installed);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
