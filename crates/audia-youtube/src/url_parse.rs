//! URL, URI, video ID, and Mix/playlist ID parser for YouTube and YouTube Music.

use url::Url;

/// Parsed destination from a pasted YouTube/YouTube Music URL, internal URI, or raw ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum YouTubeTarget {
    Video {
        video_id: String,
        playlist_id: Option<String>,
        is_music: bool,
    },
    Playlist {
        playlist_id: String,
        is_music: bool,
    },
    Mix {
        playlist_id: String,
        seed_video_id: Option<String>,
        is_music: bool,
    },
}

/// Builds the canonical internal `TrackSource::RemoteUri` value for a YouTube video ID.
pub fn video_uri(video_id: &str) -> String {
    format!("youtube:video:{video_id}")
}

/// Returns `true` if `s` is a valid 11-character YouTube video ID.
pub fn is_valid_video_id(s: &str) -> bool {
    s.len() == 11
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Returns `true` if `s` looks like an endless algorithmic YouTube Mix playlist ID (`RD...`).
pub fn is_mix_playlist_id(s: &str) -> bool {
    s.starts_with("RD")
        && s.len() >= 4
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Returns `true` if `s` looks like a valid YouTube playlist or Mix ID.
pub fn is_valid_playlist_id(s: &str) -> bool {
    if matches!(s, "LL" | "WL" | "LM") {
        return true;
    }
    if s.len() < 4 || s.len() > 128 {
        return false;
    }
    let valid_prefix = s.starts_with("PL")
        || s.starts_with("RD")
        || s.starts_with("OLAK5uy_")
        || s.starts_with("UU")
        || s.starts_with("FL")
        || s.starts_with("LP");
    valid_prefix
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Extracts a YouTube video ID from an internal URI (`youtube:video:<id>`), a URL, or a raw ID.
pub fn extract_video_id(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if let Some(rest) = trimmed
        .strip_prefix("youtube:video:")
        .or_else(|| trimmed.strip_prefix("yt:"))
        .or_else(|| trimmed.strip_prefix("ytm:"))
    {
        let id = rest.trim();
        return is_valid_video_id(id).then(|| id.to_string());
    }
    match parse_youtube_input(trimmed)? {
        YouTubeTarget::Video { video_id, .. } => Some(video_id),
        YouTubeTarget::Mix { seed_video_id, .. } => seed_video_id,
        YouTubeTarget::Playlist { .. } => None,
    }
}

/// Parses a YouTube / YouTube Music URL, `youtu.be` short link, internal URI, or raw ID.
pub fn parse_youtube_input(input: &str) -> Option<YouTubeTarget> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(rest) = trimmed.strip_prefix("youtube:video:") {
        let id = rest.trim();
        return is_valid_video_id(id).then(|| YouTubeTarget::Video {
            video_id: id.to_string(),
            playlist_id: None,
            is_music: false,
        });
    }
    if let Some(rest) = trimmed.strip_prefix("ytm:") {
        let id = rest.trim();
        return is_valid_video_id(id).then(|| YouTubeTarget::Video {
            video_id: id.to_string(),
            playlist_id: None,
            is_music: true,
        });
    }
    if let Some(rest) = trimmed.strip_prefix("yt:") {
        let id = rest.trim();
        return is_valid_video_id(id).then(|| YouTubeTarget::Video {
            video_id: id.to_string(),
            playlist_id: None,
            is_music: false,
        });
    }

    // Raw mix / playlist / video IDs (no scheme, no slashes)
    if !trimmed.contains('/') && !trimmed.contains(' ') && !trimmed.contains('.') {
        if is_mix_playlist_id(trimmed) {
            return Some(YouTubeTarget::Mix {
                playlist_id: trimmed.to_string(),
                seed_video_id: None,
                is_music: false,
            });
        }
        if is_valid_playlist_id(trimmed) {
            return Some(YouTubeTarget::Playlist {
                playlist_id: trimmed.to_string(),
                is_music: trimmed == "LM",
            });
        }
        if is_valid_video_id(trimmed) {
            return Some(YouTubeTarget::Video {
                video_id: trimmed.to_string(),
                playlist_id: None,
                is_music: false,
            });
        }
        return None;
    }

    let normalized = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if trimmed.starts_with("youtube.com")
        || trimmed.starts_with("www.youtube.com")
        || trimmed.starts_with("m.youtube.com")
        || trimmed.starts_with("music.youtube.com")
        || trimmed.starts_with("youtu.be")
    {
        format!("https://{trimmed}")
    } else {
        return None;
    };

    let parsed = Url::parse(&normalized).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let is_music = host == "music.youtube.com";
    let is_short = host == "youtu.be" || host == "www.youtu.be";
    let is_youtube = is_short
        || host == "youtube.com"
        || host == "www.youtube.com"
        || host == "m.youtube.com"
        || host == "music.youtube.com"
        || host == "www.youtube-nocookie.com";

    if !is_youtube {
        return None;
    }

    let mut q_video: Option<String> = None;
    let mut q_list: Option<String> = None;
    for (k, v) in parsed.query_pairs() {
        let val = v.trim();
        if k == "v" && is_valid_video_id(val) {
            q_video = Some(val.to_string());
        } else if k == "list" && is_valid_playlist_id(val) {
            q_list = Some(val.to_string());
        }
    }

    let segments: Vec<&str> = parsed
        .path_segments()
        .map(|s| s.filter(|p| !p.is_empty()).collect())
        .unwrap_or_default();

    let path_video = if is_short {
        segments
            .first()
            .copied()
            .filter(|s| is_valid_video_id(s))
            .map(ToString::to_string)
    } else if segments.len() >= 2
        && matches!(segments[0], "shorts" | "embed" | "live" | "v")
        && is_valid_video_id(segments[1])
    {
        Some(segments[1].to_string())
    } else {
        None
    };

    let video_id = q_video.or(path_video);

    if let Some(list_id) = q_list {
        if is_mix_playlist_id(&list_id) {
            return Some(YouTubeTarget::Mix {
                playlist_id: list_id,
                seed_video_id: video_id,
                is_music,
            });
        }
        if let Some(vid) = video_id {
            return Some(YouTubeTarget::Video {
                video_id: vid,
                playlist_id: Some(list_id),
                is_music,
            });
        }
        return Some(YouTubeTarget::Playlist {
            playlist_id: list_id,
            is_music,
        });
    }

    video_id.map(|vid| YouTubeTarget::Video {
        video_id: vid,
        playlist_id: None,
        is_music,
    })
}
