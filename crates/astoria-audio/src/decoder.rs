//! Streaming audio decoder backed by `symphonia` (FLAC, MP3, Vorbis, AAC/M4A, ALAC, WAV, AIFF).
//!
//! Supports both local file paths (`open_path`) and arbitrary in-memory or streaming byte readers
//! (`open_reader` / `open_bytes`) with zero temporary files on disk.

use std::fs::File;
use std::io::Cursor;
use std::path::Path;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{
    CodecType, Decoder, DecoderOptions, CODEC_TYPE_AAC, CODEC_TYPE_ALAC, CODEC_TYPE_FLAC,
    CODEC_TYPE_MP3, CODEC_TYPE_NULL, CODEC_TYPE_OPUS, CODEC_TYPE_VORBIS,
};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
pub use symphonia::core::io::{MediaSource, MediaSourceStream, ReadOnlySource};
use symphonia::core::meta::{Limit, MetadataOptions, MetadataRevision, StandardVisualKey};
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

#[derive(Debug, Clone)]
pub struct StreamMeta {
    pub codec_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub bitrate_kbps: u32,
    pub duration_secs: f64,
    pub replaygain_track_gain_db: Option<f32>,
}

pub struct DecodedStream {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    time_base: Option<symphonia::core::units::TimeBase>,
    pub meta: StreamMeta,
    sample_buf: Option<SampleBuffer<f32>>,
    pub position_secs: f64,
}

fn codec_label(codec: CodecType) -> &'static str {
    if codec == CODEC_TYPE_FLAC {
        "FLAC"
    } else if codec == CODEC_TYPE_MP3 {
        "MP3"
    } else if codec == CODEC_TYPE_VORBIS {
        "VORBIS"
    } else if codec == CODEC_TYPE_AAC {
        "AAC"
    } else if codec == CODEC_TYPE_ALAC {
        "ALAC"
    } else if codec == CODEC_TYPE_OPUS {
        "OPUS"
    } else {
        "PCM"
    }
}

/// Parses a ReplayGain dB tag value (e.g. `"-6.42 dB"`, `"+1.5 dB"`, `"-3.0"`).
pub fn parse_replaygain_db(raw: &str) -> Option<f32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let without_unit = trimmed
        .strip_suffix("dB")
        .or_else(|| trimmed.strip_suffix("DB"))
        .or_else(|| trimmed.strip_suffix("db"))
        .or_else(|| trimmed.strip_suffix("Db"))
        .unwrap_or(trimmed)
        .trim();
    let val = without_unit.parse::<f32>().ok()?;
    if !val.is_finite() {
        return None;
    }
    Some(val.clamp(-24.0, 24.0))
}

fn extract_replaygain_from_revision(rev: &MetadataRevision) -> Option<f32> {
    let mut r128_gain: Option<f32> = None;
    for tag in rev.tags() {
        let key = tag.key.trim().to_ascii_uppercase();
        if key == "REPLAYGAIN_TRACK_GAIN" || key == "TXXX:REPLAYGAIN_TRACK_GAIN" {
            if let Some(db) = parse_replaygain_db(&tag.value.to_string()) {
                return Some(db);
            }
        } else if key == "R128_TRACK_GAIN" {
            if let Ok(q78) = tag.value.to_string().trim().parse::<i32>() {
                // RFC 7845 Q7.8 dB relative to -23 LUFS; shift +5 dB toward ReplayGain -18 LUFS ref.
                let db = (q78 as f32 / 256.0) + 5.0;
                if db.is_finite() {
                    r128_gain = Some(db.clamp(-24.0, 24.0));
                }
            }
        }
    }
    r128_gain
}

fn select_cover_from_revision(rev: &MetadataRevision) -> Option<(Vec<u8>, String)> {
    let visuals = rev.visuals();
    let chosen = visuals
        .iter()
        .find(|v| v.usage == Some(StandardVisualKey::FrontCover) && !v.data.is_empty())
        .or_else(|| visuals.iter().find(|v| !v.data.is_empty()))?;
    Some((chosen.data.to_vec(), chosen.media_type.clone()))
}

/// Probes `path` for embedded album cover art (preferring `FrontCover`, capped at 2 MiB)
/// and drops the demuxer immediately so zero cover bytes linger in playback memory.
pub fn extract_embedded_cover_art(path: &Path) -> Option<(Vec<u8>, String)> {
    let file = File::open(path).ok()?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|s| s.to_str()) {
        let clean = ext.trim().trim_start_matches('.');
        if !clean.is_empty() {
            hint.with_extension(clean);
        }
    }

    let meta_opts = MetadataOptions {
        limit_metadata_bytes: Limit::Maximum(512 * 1024),
        limit_visual_bytes: Limit::Maximum(2 * 1024 * 1024),
    };
    let mut probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &meta_opts)
        .ok()?;

    if let Some(cover) = probed
        .metadata
        .get()
        .and_then(|m| m.current().and_then(select_cover_from_revision))
    {
        return Some(cover);
    }

    probed
        .format
        .metadata()
        .current()
        .and_then(select_cover_from_revision)
}

impl DecodedStream {
    /// Opens and probes a local audio file from disk.
    pub fn open_path(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("open failed: {e}"))?;
        let ext = path.extension().and_then(|s| s.to_str());
        Self::open_reader(Box::new(file), ext)
    }

    /// Opens and probes any in-memory or streaming `MediaSource` (WAV, M4A/AAC, FLAC, MP3, OGG, etc.)
    /// without creating temporary files on disk.
    ///
    /// Pass `ext_hint` (such as `Some("m4a")`, `Some("wav")`, `Some("flac")`) when known,
    /// or `None` to auto-detect from stream headers.
    pub fn open_reader(source: Box<dyn MediaSource>, ext_hint: Option<&str>) -> Result<Self, String> {
        let byte_len = source.byte_len().unwrap_or(0);
        let mss = MediaSourceStream::new(source, Default::default());

        let mut hint = Hint::new();
        if let Some(ext) = ext_hint {
            let clean = ext.trim().trim_start_matches('.');
            if !clean.is_empty() {
                hint.with_extension(clean);
            }
        }

        let fmt_opts = FormatOptions {
            enable_gapless: true,
            ..FormatOptions::default()
        };
        let meta_opts = MetadataOptions {
            limit_visual_bytes: Limit::Maximum(0),
            ..MetadataOptions::default()
        };
        let mut probed = symphonia::default::get_probe()
            .format(&hint, mss, &fmt_opts, &meta_opts)
            .map_err(|e| format!("probe failed: {e}"))?;

        let mut replaygain_track_gain_db = probed
            .metadata
            .get()
            .and_then(|m| m.current().and_then(extract_replaygain_from_revision));

        let mut format = probed.format;
        if replaygain_track_gain_db.is_none() {
            replaygain_track_gain_db = format
                .metadata()
                .current()
                .and_then(extract_replaygain_from_revision);
        }

        let track = format
            .default_track()
            .or_else(|| {
                format
                    .tracks()
                    .iter()
                    .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            })
            .ok_or_else(|| "no playable audio track found".to_string())?;
        let track_id = track.id;
        let params = track.codec_params.clone();
        let sample_rate = params.sample_rate.unwrap_or(44100);
        let channels = params
            .channels
            .map(|c| c.count() as u16)
            .unwrap_or(2)
            .max(1);
        let time_base = params.time_base;
        let duration_secs = match (params.n_frames, params.sample_rate) {
            (Some(frames), Some(sr)) if sr > 0 => frames as f64 / sr as f64,
            _ => 0.0,
        };
        let bitrate_kbps = if duration_secs > 0.5 && byte_len > 0 {
            ((byte_len as f64 * 8.0) / duration_secs / 1000.0).round() as u32
        } else {
            0
        };

        let decoder = symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .map_err(|e| format!("decoder init failed: {e}"))?;

        Ok(Self {
            format,
            decoder,
            track_id,
            time_base,
            meta: StreamMeta {
                codec_name: codec_label(params.codec).to_string(),
                sample_rate,
                channels,
                bitrate_kbps,
                duration_secs,
                replaygain_track_gain_db,
            },
            sample_buf: None,
            position_secs: 0.0,
        })
    }

    /// Convenience helper to decode an in-memory byte buffer directly via `Cursor<Vec<u8>>`.
    pub fn open_bytes(bytes: Vec<u8>, ext_hint: Option<&str>) -> Result<Self, String> {
        Self::open_reader(Box::new(Cursor::new(bytes)), ext_hint)
    }

    /// Releases transient PCM decode scratch buffers while keeping stream metadata and position
    /// intact (re-allocated transparently on the next decoded frame).
    pub fn release_scratch_buffers(&mut self) {
        self.sample_buf = None;
    }

    /// Returns `true` when the internal decoded PCM sample buffer is currently allocated.
    pub fn has_scratch_buffer(&self) -> bool {
        self.sample_buf.is_some()
    }

    pub fn seek_secs(&mut self, secs: f64) -> Result<(), String> {
        let target = secs.max(0.0);
        let t = Time::new(target.trunc() as u64, target.fract());
        self.format
            .seek(
                SeekMode::Coarse,
                SeekTo::Time {
                    time: t,
                    track_id: Some(self.track_id),
                },
            )
            .map_err(|e| format!("seek failed: {e}"))?;
        self.decoder.reset();
        self.position_secs = target;
        Ok(())
    }

    /// Decodes the next packet into interleaved stereo `f32` samples.
    /// Returns `Ok(false)` at clean end-of-stream.
    pub fn next_stereo_frame(&mut self, out_stereo: &mut Vec<f32>) -> Result<bool, String> {
        out_stereo.clear();
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(SymphoniaError::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(false);
                }
                Err(SymphoniaError::ResetRequired) => {
                    self.decoder.reset();
                    continue;
                }
                Err(e) => return Err(format!("read packet failed: {e}")),
            };

            if packet.track_id() != self.track_id {
                continue;
            }

            if let Some(tb) = self.time_base {
                let ts = tb.calc_time(packet.ts());
                self.position_secs = ts.seconds as f64 + ts.frac;
            }

            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    let frames = decoded.frames();
                    if frames == 0 {
                        continue;
                    }
                    let spec = *decoded.spec();
                    let ch = spec.channels.count().max(1);
                    let need_alloc = self
                        .sample_buf
                        .as_ref()
                        .map(|b| b.capacity() < frames * ch)
                        .unwrap_or(true);
                    if need_alloc {
                        self.sample_buf =
                            Some(SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
                    }
                    let buf = self.sample_buf.as_mut().unwrap();
                    buf.copy_interleaved_ref(decoded);
                    let samples = buf.samples();
                    out_stereo.reserve(frames * 2);
                    if ch == 1 {
                        for &s in samples {
                            out_stereo.push(s);
                            out_stereo.push(s);
                        }
                    } else {
                        for frame in samples.chunks_exact(ch) {
                            out_stereo.push(frame[0]);
                            out_stereo.push(frame[1]);
                        }
                    }
                    if self.time_base.is_none() && self.meta.sample_rate > 0 {
                        self.position_secs += frames as f64 / self.meta.sample_rate as f64;
                    }
                    return Ok(true);
                }
                Err(SymphoniaError::DecodeError(_)) => continue,
                Err(SymphoniaError::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(false);
                }
                Err(e) => return Err(format!("decode failed: {e}")),
            }
        }
    }
}
