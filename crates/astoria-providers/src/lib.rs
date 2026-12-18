//! Provider abstraction and local audio library scanner for Astoria.
//!
//! Keeps local files and streaming backends (YouTube / YouTube Music, Spotify Premium,
//! and future lossless services) behind one unified track and quality model.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProviderId {
    Local,
    YouTube,
    YouTubeMusic,
    Spotify,
    AppleMusic,
    Tidal,
    AmazonMusic,
}

impl ProviderId {
    pub fn short_tag(self) -> &'static str {
        match self {
            ProviderId::Local => "LOCAL",
            ProviderId::YouTube => "YT",
            ProviderId::YouTubeMusic => "YTM",
            ProviderId::Spotify => "SPOTIFY",
            ProviderId::AppleMusic => "APPLE",
            ProviderId::Tidal => "TIDAL",
            ProviderId::AmazonMusic => "AMAZON",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            ProviderId::Local => "Local Files",
            ProviderId::YouTube => "YouTube",
            ProviderId::YouTubeMusic => "YouTube Music",
            ProviderId::Spotify => "Spotify",
            ProviderId::AppleMusic => "Apple Music",
            ProviderId::Tidal => "Tidal",
            ProviderId::AmazonMusic => "Amazon Music",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QualityTier {
    Highest,
    High,
    Medium,
    DataSaver,
}

impl Default for QualityTier {
    fn default() -> Self {
        Self::Highest
    }
}

impl QualityTier {
    pub const ALL: [QualityTier; 4] = [
        QualityTier::Highest,
        QualityTier::High,
        QualityTier::Medium,
        QualityTier::DataSaver,
    ];

    pub fn label(self) -> &'static str {
        match self {
            QualityTier::Highest => "Highest (Default)",
            QualityTier::High => "High",
            QualityTier::Medium => "Medium",
            QualityTier::DataSaver => "Data Saver",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            QualityTier::Highest => "HIGHEST",
            QualityTier::High => "HIGH",
            QualityTier::Medium => "MEDIUM",
            QualityTier::DataSaver => "SAVER",
        }
    }
}

#[derive(Debug, Clone)]
pub enum TrackSource {
    LocalPath(PathBuf),
    RemoteUri {
        provider: ProviderId,
        uri: String,
    },
}

impl TrackSource {
    pub fn local_path(&self) -> Option<&Path> {
        match self {
            TrackSource::LocalPath(p) => Some(p.as_path()),
            _ => None,
        }
    }

    pub fn spotify_uri(&self) -> Option<&str> {
        match self {
            TrackSource::RemoteUri {
                provider: ProviderId::Spotify,
                uri,
            } => Some(uri.as_str()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: Option<u32>,
    pub provider: ProviderId,
    pub source: TrackSource,
}

impl Track {
    pub fn display_line(&self) -> String {
        if self.artist.is_empty() {
            self.title.clone()
        } else {
            format!("{} - {}", self.artist, self.title)
        }
    }
}

pub const SUPPORTED_AUDIO_EXTS: &[&str] = &[
    "flac", "mp3", "ogg", "oga", "wav", "m4a", "aac", "alac", "aif", "aiff",
];

pub fn is_supported_audio_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| {
            let low = ext.to_ascii_lowercase();
            SUPPORTED_AUDIO_EXTS.iter().any(|&s| s == low)
        })
        .unwrap_or(false)
}

pub fn is_wsz_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("wsz"))
        .unwrap_or(false)
}

pub fn track_from_local_path(path: PathBuf) -> Track {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled")
        .trim()
        .to_string();

    let (artist, title) = match stem.split_once(" - ") {
        Some((a, t)) if !a.trim().is_empty() && !t.trim().is_empty() => {
            (a.trim().to_string(), t.trim().to_string())
        }
        _ => (String::new(), stem),
    };

    let album = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("Local")
        .to_string();

    Track {
        id: path.to_string_lossy().to_string(),
        title,
        artist,
        album,
        duration_secs: None,
        provider: ProviderId::Local,
        source: TrackSource::LocalPath(path),
    }
}

pub fn scan_local_folder(dir: &Path, max_depth: usize) -> Vec<Track> {
    let mut tracks = Vec::new();
    collect_recursive(dir, 0, max_depth, &mut tracks);
    tracks.sort_by(|a, b| a.id.cmp(&b.id));
    tracks
}

fn collect_recursive(dir: &Path, depth: usize, max_depth: usize, out: &mut Vec<Track>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && depth < max_depth {
            collect_recursive(&path, depth + 1, max_depth, out);
        } else if path.is_file() && is_supported_audio_path(&path) {
            out.push(track_from_local_path(path));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_quality_is_highest() {
        assert_eq!(QualityTier::default(), QualityTier::Highest);
        assert_eq!(QualityTier::ALL.len(), 4);
    }

    #[test]
    fn parses_local_track_artist_and_title() {
        let track = track_from_local_path(PathBuf::from("Music/Boards of Canada - Roygbiv.flac"));
        assert_eq!(track.artist, "Boards of Canada");
        assert_eq!(track.title, "Roygbiv");
        assert_eq!(track.album, "Music");
        assert_eq!(track.display_line(), "Boards of Canada - Roygbiv");
        assert_eq!(track.provider, ProviderId::Local);
    }

    #[test]
    fn recognizes_audio_and_wsz_extensions() {
        assert!(is_supported_audio_path(Path::new("song.FLAC")));
        assert!(is_supported_audio_path(Path::new("track.m4a")));
        assert!(!is_supported_audio_path(Path::new("skin.wsz")));
        assert!(is_wsz_path(Path::new("Pika_Amp.WSZ")));
        assert!(!is_wsz_path(Path::new("notes.txt")));
    }
}
