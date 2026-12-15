//! Streaming audio decoder backed by `symphonia` (FLAC, MP3, Vorbis, AAC/M4A, ALAC, WAV, AIFF).

use std::fs::File;
use std::path::Path;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{
    CodecType, Decoder, DecoderOptions, CODEC_TYPE_AAC, CODEC_TYPE_ALAC, CODEC_TYPE_FLAC,
    CODEC_TYPE_MP3, CODEC_TYPE_OPUS, CODEC_TYPE_VORBIS,
};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

#[derive(Debug, Clone)]
pub struct StreamMeta {
    pub codec_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub bitrate_kbps: u32,
    pub duration_secs: f64,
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

impl DecodedStream {
    pub fn open_path(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("open failed: {e}"))?;
        let file_bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
        let mss = MediaSourceStream::new(Box::new(file), Default::default());

        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|s| s.to_str()) {
            hint.with_extension(ext);
        }

        let probed = symphonia::default::get_probe()
            .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
            .map_err(|e| format!("probe failed: {e}"))?;

        let format = probed.format;
        let track = format
            .default_track()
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
        let bitrate_kbps = if duration_secs > 0.5 && file_bytes > 0 {
            ((file_bytes as f64 * 8.0) / duration_secs / 1000.0).round() as u32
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
            },
            sample_buf: None,
            position_secs: 0.0,
        })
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
                    let spec = *decoded.spec();
                    let ch = spec.channels.count().max(1);
                    let frames = decoded.frames();
                    let need_alloc = self
                        .sample_buf
                        .as_ref()
                        .map(|b| b.capacity() < frames * ch)
                        .unwrap_or(true);
                    if need_alloc {
                        self.sample_buf = Some(SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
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
