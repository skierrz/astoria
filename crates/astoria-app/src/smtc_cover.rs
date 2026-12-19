//! Zero-decode, minimal-footprint cover art helpers for cross-platform OS media overlays
//! (Windows SMTC, macOS Now Playing, Linux MPRIS2 via `souvlaki::MediaMetadata::cover_url`).
//!
//! Design:
//! - Remote streaming cover URLs (such as Spotify's compact ~300x300 `https://i.scdn.co/image/...`
//!   JPEGs) are validated and forwarded directly to `souvlaki`. On Windows, `souvlaki` wraps them
//!   with WinRT `RandomAccessStreamReference::CreateFromUri`, so Windows ShellExperienceHost fetches
//!   the thumbnail asynchronously on demand with 0 bytes downloaded, 0 pixel decoding, 0 temp files,
//!   and 0 bytes of image RAM retained in `astoria.exe`.
//! - Local audio files (FLAC/MP3/M4A/OGG/AIFF) extract raw compressed embedded cover bytes on track
//!   change only (via `astoria_audio::extract_embedded_cover_art`) and write them to a single reused
//!   temp file (`%TEMP%/astoria-smtc-cover.<ext>`), immediately dropping the byte buffer so zero
//!   image RAM is retained.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// Safety upper bound for embedded local album art written to the single reused temp file (2 MiB).
pub const MAX_LOCAL_COVER_BYTES: usize = 2 * 1024 * 1024;

const TEMP_COVER_BASENAME: &str = "astoria-smtc-cover";
const TEMP_COVER_EXTS: &[&str] = &["jpg", "png", "bmp", "gif"];
const TEMP_COVER_SLOTS: &[u64] = &[0, 1];

static COVER_EXTRACT_SEQ: AtomicU64 = AtomicU64::new(0);
static COVER_SLOT_COUNTER: AtomicU64 = AtomicU64::new(0);
static COVER_FILE_LOCK: Mutex<()> = Mutex::new(());

/// Normalizes a remote cover URL or `spotify:image:<hex>` URI into a clean `https://` URL
/// suitable for `souvlaki::MediaMetadata::cover_url` across Windows, macOS, and Linux.
pub fn normalize_remote_cover_url(raw: &str) -> Option<String> {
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

/// Detects a Windows-SMTC-compatible image extension (`jpg`, `png`, `bmp`, `gif`) from raw magic
/// bytes first and MIME type second. Rejects empty, oversized, or unsupported (e.g. WebP) payloads.
pub fn detect_cover_extension(media_type: &str, bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 4 || bytes.len() > MAX_LOCAL_COVER_BYTES {
        return None;
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("jpg");
    }
    if bytes.len() >= 8 && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("png");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("gif");
    }
    if bytes.starts_with(b"BM") {
        return Some("bmp");
    }
    // Fallback to declared MIME only if magic did not identify WebP/RIFF or plain text.
    if bytes.starts_with(b"RIFF") {
        return None;
    }
    let mt = media_type.trim().to_ascii_lowercase();
    match mt.as_str() {
        "image/jpeg" | "image/jpg" => Some("jpg"),
        "image/png" => Some("png"),
        "image/bmp" => Some("bmp"),
        "image/gif" => Some("gif"),
        _ => None,
    }
}

/// Formats an absolute local file path into the exact `file://` URL format required by `souvlaki`:
/// - On Windows: `souvlaki` strips `file://` and calls `StorageFile::GetFileFromPathAsync`, which
///   requires a raw Win32 backslash path (`file://C:\path\to\cover.jpg`, no leading slash, no `\\?\`).
/// - On macOS / Linux: standard RFC 8089 `file:///path/to/cover.jpg` with percent-encoded path bytes.
pub fn format_local_cover_url_for_os(path: &Path, is_windows: bool) -> Option<String> {
    let raw = path.to_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    if is_windows {
        let stripped = raw.strip_prefix(r"\\?\").unwrap_or(raw);
        let normalized = stripped.replace('/', r"\");
        Some(format!("file://{normalized}"))
    } else {
        let mut encoded = String::with_capacity(raw.len() + 16);
        encoded.push_str("file://");
        if !raw.starts_with('/') {
            encoded.push('/');
        }
        for b in raw.as_bytes() {
            match *b {
                b'A'..=b'Z'
                | b'a'..=b'z'
                | b'0'..=b'9'
                | b'-'
                | b'_'
                | b'.'
                | b'~'
                | b'/' => encoded.push(*b as char),
                other => {
                    encoded.push('%');
                    encoded.push(hex_upper(other >> 4));
                    encoded.push(hex_upper(other & 0x0F));
                }
            }
        }
        Some(encoded)
    }
}

#[inline]
fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => '0',
    }
}

/// Formats an absolute local cover file path for the current target OS.
pub fn format_local_cover_url(path: &Path) -> Option<String> {
    format_local_cover_url_for_os(path, cfg!(target_os = "windows"))
}

fn cover_file_in_dir(dir: &Path, slot: u64, ext: &str) -> PathBuf {
    dir.join(format!("{TEMP_COVER_BASENAME}-{slot}.{ext}"))
}

/// Removes any leftover temp cover files created inside `dir`.
pub fn cleanup_cover_files_in_dir(dir: &Path) {
    for &slot in TEMP_COVER_SLOTS {
        for ext in TEMP_COVER_EXTS {
            let _ = fs::remove_file(cover_file_in_dir(dir, slot, ext));
        }
        let _ = fs::remove_file(dir.join(format!("{TEMP_COVER_BASENAME}-{slot}.tmp")));
    }
    for ext in TEMP_COVER_EXTS {
        let _ = fs::remove_file(dir.join(format!("{TEMP_COVER_BASENAME}.{ext}")));
    }
    let _ = fs::remove_file(dir.join(format!("{TEMP_COVER_BASENAME}.tmp")));
}

/// Removes Astoria's SMTC temp cover file from the OS temp directory.
pub fn cleanup_local_cover_temp_files() {
    let _guard = COVER_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    cleanup_cover_files_in_dir(&std::env::temp_dir());
}

/// Writes raw compressed cover bytes into an alternating temp file slot in `dir` with zero pixel
/// decoding, removes the previous slot/extensions best-effort so at most one temp cover file
/// stays on disk, and returns the `souvlaki`-ready URL.
///
/// Alternating between two slots (`-0` / `-1`) guarantees both that Windows SMTC sees a fresh URL
/// across consecutive local tracks of the same image format and that a momentary ShellExperienceHost
/// read handle on the previous file cannot cause a sharing violation on the new track's cover.
pub fn write_cover_bytes_in_dir(dir: &Path, bytes: &[u8], media_type: &str) -> Option<String> {
    let ext = detect_cover_extension(media_type, bytes)?;
    let slot = COVER_SLOT_COUNTER.fetch_add(1, Ordering::Relaxed) & 1;
    let dest = cover_file_in_dir(dir, slot, ext);
    let tmp = dir.join(format!("{TEMP_COVER_BASENAME}-{slot}.tmp"));

    if fs::write(&tmp, bytes).is_ok() {
        if fs::rename(&tmp, &dest).is_err() {
            let _ = fs::remove_file(&dest);
            if fs::rename(&tmp, &dest).is_err() {
                let _ = fs::remove_file(&tmp);
                fs::write(&dest, bytes).ok()?;
            }
        }
    } else {
        fs::write(&dest, bytes).ok()?;
    }

    for &other_slot in TEMP_COVER_SLOTS {
        for other_ext in TEMP_COVER_EXTS {
            if other_slot != slot || *other_ext != ext {
                let _ = fs::remove_file(cover_file_in_dir(dir, other_slot, other_ext));
            }
        }
    }
    for legacy_ext in TEMP_COVER_EXTS {
        let _ = fs::remove_file(dir.join(format!("{TEMP_COVER_BASENAME}.{legacy_ext}")));
    }

    format_local_cover_url(&dest)
}

/// Extracts embedded cover art bytes from a local audio file (via `symphonia` inside
/// `astoria-audio`) on track change only, writing raw compressed bytes to a single active temp
/// file and returning its `file://` URL (or cleaning up and returning `None` when absent).
///
/// Uses an atomic extraction sequence number and a mutex around temp-file updates so slower
/// overlapping background extractions from rapid track skips can never clobber a newer track.
pub fn extract_local_file_cover_url(audio_path: &Path) -> Option<String> {
    let my_seq = COVER_EXTRACT_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
    let extracted = astoria_audio::extract_embedded_cover_art(audio_path);

    let _guard = COVER_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if COVER_EXTRACT_SEQ.load(Ordering::Acquire) != my_seq {
        return None;
    }

    let temp_dir = std::env::temp_dir();
    match extracted {
        Some((bytes, media_type)) => {
            let url = write_cover_bytes_in_dir(&temp_dir, &bytes, &media_type);
            if url.is_none() {
                cleanup_cover_files_in_dir(&temp_dir);
            }
            url
        }
        None => {
            cleanup_cover_files_in_dir(&temp_dir);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_remote_cover_urls_and_spotify_image_uris() {
        assert_eq!(
            normalize_remote_cover_url("spotify:image:ab67616d00001e029a3c2cc775f6bcba3e91b026"),
            Some("https://i.scdn.co/image/ab67616d00001e029a3c2cc775f6bcba3e91b026".to_string())
        );
        assert_eq!(
            normalize_remote_cover_url("http://i.scdn.co/image/ab67616d00001e0200112233"),
            Some("https://i.scdn.co/image/ab67616d00001e0200112233".to_string())
        );
        assert_eq!(
            normalize_remote_cover_url("https://i.scdn.co/image/ab67616d00001e0200112233"),
            Some("https://i.scdn.co/image/ab67616d00001e0200112233".to_string())
        );
        assert_eq!(normalize_remote_cover_url("  "), None);
        assert_eq!(normalize_remote_cover_url("spotify:image:../oops"), None);
        assert_eq!(normalize_remote_cover_url("https://example.com/a b.jpg"), None);
    }

    #[test]
    fn formats_souvlaki_local_file_urls_for_windows_and_unix() {
        let win = format_local_cover_url_for_os(
            Path::new(r"\\?\C:\Temp\demo\astoria-smtc-cover.jpg"),
            true,
        );
        assert_eq!(
            win.as_deref(),
            Some(r"file://C:\Temp\demo\astoria-smtc-cover.jpg")
        );

        let win_slash = format_local_cover_url_for_os(
            Path::new("C:/Temp/astoria-smtc-cover.png"),
            true,
        );
        assert_eq!(
            win_slash.as_deref(),
            Some(r"file://C:\Temp\astoria-smtc-cover.png")
        );

        let unix = format_local_cover_url_for_os(
            Path::new("/tmp/my cover/astoria-smtc-cover.jpg"),
            false,
        );
        assert_eq!(
            unix.as_deref(),
            Some("file:///tmp/my%20cover/astoria-smtc-cover.jpg")
        );
    }

    #[test]
    fn detects_supported_image_magic_and_rejects_oversize_or_webp() {
        assert_eq!(
            detect_cover_extension("", &[0xFF, 0xD8, 0xFF, 0xE0, 0x00]),
            Some("jpg")
        );
        assert_eq!(
            detect_cover_extension("", &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
            Some("png")
        );
        assert_eq!(detect_cover_extension("", b"GIF89a1234"), Some("gif"));
        assert_eq!(detect_cover_extension("", b"BM0000"), Some("bmp"));
        assert_eq!(
            detect_cover_extension("image/webp", b"RIFF\x00\x00\x00\x00WEBP"),
            None
        );
        assert_eq!(detect_cover_extension("image/jpeg", &[0xFF, 0xD8]), None);
        let too_big = vec![0xFFu8; MAX_LOCAL_COVER_BYTES + 1];
        assert_eq!(detect_cover_extension("image/jpeg", &too_big), None);
    }

    #[test]
    fn writes_single_reused_temp_cover_and_cleans_alternate_extensions() {
        let dir = std::env::temp_dir().join(format!(
            "astoria_smtc_cover_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");

        let fake_jpg = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'];
        let url_jpg_1 =
            write_cover_bytes_in_dir(&dir, &fake_jpg, "image/jpeg").expect("write jpg 1");
        assert!(url_jpg_1.starts_with("file://"));
        assert!(url_jpg_1.ends_with(".jpg"));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        // Consecutive JPEG track alternates slot URL so Windows SMTC never serves stale cache
        let url_jpg_2 =
            write_cover_bytes_in_dir(&dir, &fake_jpg, "image/jpeg").expect("write jpg 2");
        assert!(url_jpg_2.ends_with(".jpg"));
        assert_ne!(url_jpg_1, url_jpg_2);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        // Switching to PNG removes previous JPG slot so only a single temp file ever remains
        let fake_png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00];
        let url_png = write_cover_bytes_in_dir(&dir, &fake_png, "image/png").expect("write png");
        assert!(url_png.ends_with(".png"));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        cleanup_cover_files_in_dir(&dir);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
