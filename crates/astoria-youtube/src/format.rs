//! Audio-only adaptive stream representation and `QualityTier` selection logic.
//!
//! Strictly filters InnerTube `streamingData.adaptiveFormats` to audio-only streams
//! (never selects or downloads video tracks).

use astoria_providers::QualityTier;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCodec {
    Aac,
    Opus,
}

impl AudioCodec {
    pub fn as_str(self) -> &'static str {
        match self {
            AudioCodec::Aac => "AAC",
            AudioCodec::Opus => "OPUS",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioContainer {
    Mp4,
    WebM,
}

impl AudioContainer {
    pub fn extension_hint(self) -> &'static str {
        match self {
            AudioContainer::Mp4 => "m4a",
            AudioContainer::WebM => "webm",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdaptiveAudioFormat {
    pub itag: u32,
    pub url: String,
    pub mime_type: String,
    pub codec: AudioCodec,
    pub container: AudioContainer,
    pub bitrate_bps: u32,
    pub average_bitrate_bps: Option<u32>,
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub content_length: Option<u64>,
    pub duration_ms: Option<u64>,
    pub audio_quality: Option<String>,
    pub is_default_track: bool,
    pub is_drc: bool,
}

impl AdaptiveAudioFormat {
    /// Returns the best available bitrate estimate in kbps for display in the HUD.
    pub fn bitrate_kbps(&self) -> u32 {
        let bps = self
            .average_bitrate_bps
            .filter(|&v| v > 0)
            .unwrap_or(self.bitrate_bps);
        if bps > 0 {
            return ((bps as f64) / 1000.0).round() as u32;
        }
        match self.itag {
            141 | 774 => 256,
            251 => 160,
            140 => 128,
            250 => 70,
            249 => 64,
            139 => 48,
            _ => 128,
        }
    }
}

/// Parses audio-only adaptive streams from an InnerTube `/youtubei/v1/player` JSON `streamingData` object.
///
/// Video streams and streams without a direct playable `url` are excluded.
pub fn parse_adaptive_audio_formats(streaming_data: &Value) -> Vec<AdaptiveAudioFormat> {
    let Some(arr) = streaming_data
        .get("adaptiveFormats")
        .and_then(|v| v.as_array())
    else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for item in arr {
        let mime = item
            .get("mimeType")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if !mime.starts_with("audio/") {
            continue;
        }

        let Some(url) = item
            .get("url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };

        let Some(itag) = item.get("itag").and_then(|v| v.as_u64()).map(|v| v as u32) else {
            continue;
        };

        let mime_lower = mime.to_ascii_lowercase();
        let (codec, container) = if mime_lower.contains("opus") {
            (
                AudioCodec::Opus,
                if mime_lower.contains("webm") {
                    AudioContainer::WebM
                } else {
                    AudioContainer::Mp4
                },
            )
        } else if mime_lower.contains("mp4a") || mime_lower.contains("audio/mp4") {
            (AudioCodec::Aac, AudioContainer::Mp4)
        } else {
            continue;
        };

        // Pure-Rust decoder pipeline supports M4A/AAC (isomp4 + aac) and WebM/Opus (mkv + opus-decoder).
        if codec == AudioCodec::Opus && container != AudioContainer::WebM {
            continue;
        }

        let bitrate_bps = item
            .get("bitrate")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        let average_bitrate_bps = item
            .get("averageBitrate")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32);
        let sample_rate_hz = item
            .get("audioSampleRate")
            .and_then(parse_u64_flex)
            .map(|v| v as u32)
            .unwrap_or(if codec == AudioCodec::Opus {
                48_000
            } else {
                44_100
            });
        let channels = item
            .get("audioChannels")
            .and_then(parse_u64_flex)
            .map(|v| v.clamp(1, 2) as u16)
            .unwrap_or(2);
        let content_length = item.get("contentLength").and_then(parse_u64_flex);
        let duration_ms = item.get("approxDurationMs").and_then(parse_u64_flex);
        let audio_quality = item
            .get("audioQuality")
            .and_then(|v| v.as_str())
            .map(ToString::to_string);

        let is_default_track = item
            .get("audioTrack")
            .and_then(|t| t.get("audioIsDefault"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let is_drc = item
            .get("isDrc")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || url.contains("drc%3D1")
            || url.contains("drc=1");

        out.push(AdaptiveAudioFormat {
            itag,
            url: url.to_string(),
            mime_type: mime.to_string(),
            codec,
            container,
            bitrate_bps,
            average_bitrate_bps,
            sample_rate_hz,
            channels,
            content_length,
            duration_ms,
            audio_quality,
            is_default_track,
            is_drc,
        });
    }

    out
}

fn parse_u64_flex(v: &Value) -> Option<u64> {
    if let Some(n) = v.as_u64() {
        return Some(n);
    }
    v.as_str().and_then(|s| s.parse::<u64>().ok())
}

/// Returns the ordered itag preference list for a given `QualityTier`.
///
/// - `Highest` (default): 256k AAC (`141`) / 256k Opus (`774`) -> 160k Opus (`251`) -> 128k AAC (`140`)
/// - `High`: 160k Opus (`251`) -> 128k AAC (`140`) -> 256k fallbacks -> lower tiers
/// - `Medium`: 128k AAC (`140`) -> 70k Opus (`250`) -> 160k Opus (`251`) -> 64k Opus (`249`) -> 48k AAC (`139`)
/// - `DataSaver`: 64k Opus (`249`) -> 48k AAC (`139`) -> 70k Opus (`250`) -> 128k AAC (`140`) -> higher tiers
pub fn tier_itag_priority(tier: QualityTier) -> &'static [u32] {
    match tier {
        QualityTier::Highest => &[141, 774, 251, 140, 250, 249, 139],
        QualityTier::High => &[251, 140, 141, 774, 250, 249, 139],
        QualityTier::Medium => &[140, 250, 251, 249, 139, 141, 774],
        QualityTier::DataSaver => &[249, 139, 250, 140, 251, 141, 774],
    }
}

/// Selects the best audio-only stream matching `tier`.
///
/// Prefers default-language, non-DRC tracks when multiple variants share the same itag.
pub fn select_audio_format(
    formats: &[AdaptiveAudioFormat],
    tier: QualityTier,
) -> Option<AdaptiveAudioFormat> {
    if formats.is_empty() {
        return None;
    }

    let priority = tier_itag_priority(tier);
    for &wanted_itag in priority {
        let best_for_itag = formats
            .iter()
            .filter(|f| f.itag == wanted_itag)
            .max_by_key(|f| (f.is_default_track, !f.is_drc, f.bitrate_bps));
        if let Some(found) = best_for_itag {
            return Some(found.clone());
        }
    }

    // Fallback when YouTube serves an unlisted audio itag
    match tier {
        QualityTier::DataSaver => formats
            .iter()
            .min_by_key(|f| (!f.is_default_track, f.is_drc, f.bitrate_bps))
            .cloned(),
        QualityTier::Medium => formats
            .iter()
            .min_by_key(|f| {
                (
                    !f.is_default_track,
                    f.is_drc,
                    f.bitrate_bps.abs_diff(128_000),
                )
            })
            .cloned(),
        QualityTier::High => formats
            .iter()
            .min_by_key(|f| {
                (
                    !f.is_default_track,
                    f.is_drc,
                    f.bitrate_bps.abs_diff(160_000),
                )
            })
            .cloned(),
        QualityTier::Highest => formats
            .iter()
            .max_by_key(|f| (f.is_default_track, !f.is_drc, f.bitrate_bps))
            .cloned(),
    }
}
