//! Pure-Rust HTTP Range streaming audio decoder for YouTube adaptive audio.
//!
//! Decodes M4A/AAC (`isomp4` + `aac` via `symphonia`) and WebM/Opus (`mkv` via `symphonia`
//! + pure-Rust `rusty-opus`) directly from bounded in-memory HTTP Range chunks (zero
//! temp files on disk) and pipes interleaved stereo `f32` PCM straight into
//! `astoria_audio::ExternalPcmSink`.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use astoria_audio::{ExternalPcmSink, PlayState, SharedAudioBus};
use reqwest::header::{CONTENT_LENGTH, CONTENT_RANGE, RANGE, USER_AGENT};
use rusty_opus::OpusDecoder;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_AAC, CODEC_TYPE_OPUS};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::{Time, TimeBase};

use crate::innertube::ResolvedAudioStream;
use crate::{YouTubeNowPlaying, YouTubeSnapshot};

const CHUNK_SIZE: u64 = 256 * 1024; // 256 KiB per Range request
const MAX_CACHED_CHUNKS: usize = 8; // ~2 MiB sliding window cache in RAM
const MAX_FALLBACK_FULL_BYTES: usize = 64 * 1024 * 1024;
const PCM_SLICE_SAMPLES: usize = 2048; // ~21 ms stereo @ 48 kHz for fast stop/seek latency
const OPUS_MAX_FRAME_SIZE_48K: usize = 5760; // 120 ms max RFC 6716 Opus packet @ 48 kHz

/// Bounded in-memory HTTP Range reader implementing `symphonia::core::io::MediaSource`.
pub struct HttpRangeSource {
    rt: tokio::runtime::Handle,
    http: reqwest::Client,
    url: String,
    user_agent: String,
    cancel: Arc<AtomicBool>,
    total_len: u64,
    pos: u64,
    seekable: bool,
    /// Full body when the server responded 200 OK instead of 206 Partial Content.
    full_body: Option<Vec<u8>>,
    /// Pinned chunk 0 so container headers (`moov` / `sidx` / EBML) never re-fetch.
    head_chunk: Vec<u8>,
    /// Bounded MRU cache of recent 256 KiB chunks `(chunk_index, bytes)`.
    cache: Vec<(u64, Vec<u8>)>,
}

impl HttpRangeSource {
    pub fn open(
        rt: tokio::runtime::Handle,
        http: reqwest::Client,
        url: String,
        user_agent: String,
        known_len: Option<u64>,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        let initial_end = known_len
            .map(|l| l.saturating_sub(1).min(CHUNK_SIZE - 1))
            .unwrap_or(CHUNK_SIZE - 1);

        let (status, total_from_hdr, bytes) = fetch_range_with_retry(
            &rt,
            &http,
            &url,
            &user_agent,
            0,
            initial_end,
            &cancel,
        )?;

        if status == 206 {
            let total_len = total_from_hdr
                .or(known_len)
                .unwrap_or(bytes.len() as u64)
                .max(bytes.len() as u64);
            Ok(Self {
                rt,
                http,
                url,
                user_agent,
                cancel,
                total_len,
                pos: 0,
                seekable: true,
                full_body: None,
                head_chunk: bytes,
                cache: Vec::with_capacity(MAX_CACHED_CHUNKS),
            })
        } else {
            let total_len = bytes.len() as u64;
            Ok(Self {
                rt,
                http,
                url,
                user_agent,
                cancel,
                total_len,
                pos: 0,
                seekable: true,
                full_body: Some(bytes),
                head_chunk: Vec::new(),
                cache: Vec::new(),
            })
        }
    }

    fn get_chunk(&mut self, chunk_idx: u64) -> io::Result<&[u8]> {
        if chunk_idx == 0 && !self.head_chunk.is_empty() {
            return Ok(&self.head_chunk);
        }
        if let Some(pos) = self.cache.iter().position(|(idx, _)| *idx == chunk_idx) {
            let entry = self.cache.remove(pos);
            self.cache.push(entry);
            return Ok(&self.cache.last().expect("just pushed").1);
        }

        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "playback cancelled"));
        }

        let start = chunk_idx * CHUNK_SIZE;
        if start >= self.total_len {
            return Ok(&[]);
        }
        let end = (start + CHUNK_SIZE - 1).min(self.total_len.saturating_sub(1));

        let (_status, total_opt, data) = fetch_range_with_retry(
            &self.rt,
            &self.http,
            &self.url,
            &self.user_agent,
            start,
            end,
            &self.cancel,
        )
        .map_err(|e| {
            if self.cancel.load(Ordering::Relaxed) {
                io::Error::new(io::ErrorKind::Interrupted, e)
            } else {
                io::Error::new(io::ErrorKind::Other, e)
            }
        })?;

        if let Some(t) = total_opt {
            if t > self.total_len {
                self.total_len = t;
            }
        }

        if self.cache.len() >= MAX_CACHED_CHUNKS {
            self.cache.remove(0);
        }
        self.cache.push((chunk_idx, data));
        Ok(&self.cache.last().expect("just pushed").1)
    }
}

impl Read for HttpRangeSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "playback cancelled"));
        }
        if self.pos >= self.total_len {
            return Ok(0);
        }

        if let Some(ref full) = self.full_body {
            let start = self.pos as usize;
            let avail = full.len().saturating_sub(start);
            if avail == 0 {
                return Ok(0);
            }
            let n = avail.min(buf.len());
            buf[..n].copy_from_slice(&full[start..start + n]);
            self.pos += n as u64;
            return Ok(n);
        }

        let chunk_idx = self.pos / CHUNK_SIZE;
        let offset = (self.pos % CHUNK_SIZE) as usize;
        let chunk = self.get_chunk(chunk_idx)?;
        if offset >= chunk.len() {
            return Ok(0);
        }
        let n = (chunk.len() - offset).min(buf.len());
        buf[..n].copy_from_slice(&chunk[offset..offset + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for HttpRangeSource {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let target: i128 = match pos {
            SeekFrom::Start(n) => n as i128,
            SeekFrom::Current(delta) => self.pos as i128 + delta as i128,
            SeekFrom::End(delta) => self.total_len as i128 + delta as i128,
        };
        if target < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot seek before start of stream",
            ));
        }
        self.pos = (target as u64).min(self.total_len);
        Ok(self.pos)
    }
}

impl MediaSource for HttpRangeSource {
    fn is_seekable(&self) -> bool {
        self.seekable
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.total_len)
    }
}

fn parse_total_from_content_range(header: &str) -> Option<u64> {
    let (_, total_str) = header.split_once('/')?;
    total_str.trim().parse::<u64>().ok()
}

fn fetch_range_with_retry(
    rt: &tokio::runtime::Handle,
    http: &reqwest::Client,
    url: &str,
    user_agent: &str,
    start: u64,
    end: u64,
    cancel: &AtomicBool,
) -> Result<(u16, Option<u64>, Vec<u8>), String> {
    let mut last_err = String::new();
    for attempt in 0..3 {
        if cancel.load(Ordering::Relaxed) {
            return Err("playback cancelled".to_string());
        }
        let range_val = format!("bytes={start}-{end}");
        let res = rt.block_on(async {
            let fetch_fut = async {
                let resp = http
                    .get(url)
                    .header(USER_AGENT, user_agent)
                    .header(RANGE, &range_val)
                    .send()
                    .await
                    .map_err(|e| format!("stream HTTP error: {e}"))?;

                let status = resp.status().as_u16();
                if status != 200 && status != 206 {
                    return Err(format!("stream HTTP {status}"));
                }

                let total = resp
                    .headers()
                    .get(CONTENT_RANGE)
                    .and_then(|h| h.to_str().ok())
                    .and_then(parse_total_from_content_range)
                    .or_else(|| {
                        if status == 200 {
                            resp.headers()
                                .get(CONTENT_LENGTH)
                                .and_then(|h| h.to_str().ok())
                                .and_then(|s| s.parse::<u64>().ok())
                        } else {
                            None
                        }
                    });

                if status == 200 && total.is_some_and(|t| t as usize > MAX_FALLBACK_FULL_BYTES) {
                    return Err("unranged audio stream exceeds safe memory budget".to_string());
                }

                let bytes = resp
                    .bytes()
                    .await
                    .map_err(|e| format!("stream body read failed: {e}"))?;

                Ok((status, total, bytes.to_vec()))
            };

            let cancel_fut = async {
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            };

            tokio::select! {
                r = fetch_fut => r,
                _ = cancel_fut => Err("playback cancelled".to_string()),
            }
        });

        match res {
            Ok(ok) => return Ok(ok),
            Err(e) => {
                last_err = e;
                if attempt < 2 && !cancel.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(180 * (attempt as u64 + 1)));
                }
            }
        }
    }
    Err(last_err)
}

// ---------- Hybrid AAC (Symphonia) + Opus (Pure-Rust rusty-opus) Decoder ----------

enum CodecBackend {
    Symphonia {
        decoder: Box<dyn Decoder>,
        sample_buf: Option<SampleBuffer<f32>>,
    },
    Opus {
        decoder: OpusDecoder,
        channels: usize,
        scratch: Vec<f32>,
        pre_skip_remaining: usize,
    },
}

pub struct DecodedStreamInfo {
    pub codec_label: String,
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub duration_secs: f64,
}

pub struct YouTubeDecoder {
    format: Box<dyn FormatReader>,
    backend: CodecBackend,
    track_id: u32,
    time_base: Option<TimeBase>,
    pub info: DecodedStreamInfo,
    pub position_secs: f64,
}

impl YouTubeDecoder {
    /// Opens an M4A/AAC or WebM/Opus stream from any seekable `MediaSource`.
    pub fn open_source(source: Box<dyn MediaSource>, ext_hint: &str) -> Result<Self, String> {
        let mss = MediaSourceStream::new(source, Default::default());
        let mut hint = Hint::new();
        if !ext_hint.is_empty() {
            hint.with_extension(ext_hint);
        }

        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )
            .map_err(|e| format!("audio container probe failed: {e}"))?;

        let format = probed.format;
        let track = format
            .default_track()
            .or_else(|| {
                format
                    .tracks()
                    .iter()
                    .find(|t| t.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL)
            })
            .ok_or_else(|| "no playable audio track found in stream".to_string())?;

        let track_id = track.id;
        let params = track.codec_params.clone();
        let time_base = params.time_base;

        let (backend, codec_label, sample_rate_hz, channels) = if params.codec == CODEC_TYPE_OPUS {
            let ch = params
                .channels
                .map(|c| c.count())
                .unwrap_or(2)
                .clamp(1, 2);
            let sr = 48_000u32;
            let opus = OpusDecoder::new(sr as i32, ch)
                .map_err(|e| format!("pure-Rust Opus decoder init failed: {e}"))?;
            let max_samples = OPUS_MAX_FRAME_SIZE_48K * ch;
            let pre_skip = params.delay.unwrap_or(0) as usize;
            (
                CodecBackend::Opus {
                    decoder: opus,
                    channels: ch,
                    scratch: vec![0.0f32; max_samples],
                    pre_skip_remaining: pre_skip,
                },
                "OPUS".to_string(),
                sr,
                ch as u16,
            )
        } else {
            let sr = params.sample_rate.unwrap_or(44_100);
            let ch = params.channels.map(|c| c.count() as u16).unwrap_or(2).max(1);
            let decoder = symphonia::default::get_codecs()
                .make(&params, &DecoderOptions::default())
                .map_err(|e| format!("audio codec init failed: {e}"))?;
            let label = if params.codec == CODEC_TYPE_AAC {
                "AAC"
            } else {
                "AUDIO"
            };
            (
                CodecBackend::Symphonia {
                    decoder,
                    sample_buf: None,
                },
                label.to_string(),
                sr,
                ch,
            )
        };

        let duration_secs = match (params.n_frames, time_base) {
            (Some(frames), Some(tb)) => {
                let t = tb.calc_time(frames);
                t.seconds as f64 + t.frac
            }
            (Some(frames), None) if sample_rate_hz > 0 => frames as f64 / sample_rate_hz as f64,
            _ => 0.0,
        };

        Ok(Self {
            format,
            backend,
            track_id,
            time_base,
            info: DecodedStreamInfo {
                codec_label,
                sample_rate_hz,
                channels,
                duration_secs,
            },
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

        match &mut self.backend {
            CodecBackend::Symphonia { decoder, .. } => decoder.reset(),
            CodecBackend::Opus {
                decoder,
                channels,
                pre_skip_remaining,
                ..
            } => {
                if let Ok(fresh) = OpusDecoder::new(48_000, *channels) {
                    *decoder = fresh;
                }
                *pre_skip_remaining = 0;
            }
        }
        self.position_secs = target;
        Ok(())
    }

    /// Decodes the next packet into interleaved stereo `f32` PCM samples.
    /// Returns `Ok(false)` at clean end-of-stream.
    pub fn next_stereo_frame(&mut self, out_stereo: &mut Vec<f32>) -> Result<bool, String> {
        out_stereo.clear();
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(SymphoniaError::IoError(e))
                    if e.kind() == io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(false);
                }
                Err(SymphoniaError::IoError(e)) if e.kind() == io::ErrorKind::Interrupted => {
                    return Err("playback cancelled".to_string());
                }
                Err(SymphoniaError::ResetRequired) => {
                    if let CodecBackend::Symphonia { decoder, .. } = &mut self.backend {
                        decoder.reset();
                    }
                    continue;
                }
                Err(e) => return Err(format!("stream read error: {e}")),
            };

            if packet.track_id() != self.track_id {
                continue;
            }

            if let Some(tb) = self.time_base {
                let ts = tb.calc_time(packet.ts());
                self.position_secs = ts.seconds as f64 + ts.frac;
            }

            match &mut self.backend {
                CodecBackend::Opus {
                    decoder,
                    channels,
                    scratch,
                    pre_skip_remaining,
                } => {
                    if packet.buf().is_empty() {
                        continue;
                    }
                    let decoded_frames =
                        match decoder.decode(packet.buf(), OPUS_MAX_FRAME_SIZE_48K, scratch) {
                            Ok(n) => n,
                            Err(_) => continue,
                        };
                    if decoded_frames == 0 {
                        continue;
                    }

                    let skip = (*pre_skip_remaining).min(decoded_frames);
                    *pre_skip_remaining = pre_skip_remaining.saturating_sub(skip);
                    let usable_frames = decoded_frames - skip;
                    if usable_frames == 0 {
                        continue;
                    }

                    out_stereo.reserve(usable_frames * 2);
                    if *channels == 1 {
                        for &s in &scratch[skip..decoded_frames] {
                            out_stereo.push(s);
                            out_stereo.push(s);
                        }
                    } else {
                        let start = skip * 2;
                        let end = decoded_frames * 2;
                        out_stereo.extend_from_slice(&scratch[start..end]);
                    }
                    if self.time_base.is_none() {
                        self.position_secs += usable_frames as f64 / 48_000.0;
                    }
                    return Ok(true);
                }
                CodecBackend::Symphonia {
                    decoder,
                    sample_buf,
                } => match decoder.decode(&packet) {
                    Ok(decoded) => {
                        let spec = *decoded.spec();
                        let ch = spec.channels.count().max(1);
                        let frames = decoded.frames();
                        let need_alloc = sample_buf
                            .as_ref()
                            .map(|b| b.capacity() < frames * ch)
                            .unwrap_or(true);
                        if need_alloc {
                            *sample_buf =
                                Some(SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
                        }
                        let sbuf = sample_buf.as_mut().expect("sample_buf initialized");
                        sbuf.copy_interleaved_ref(decoded);
                        let samples = sbuf.samples();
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
                        if self.time_base.is_none() && self.info.sample_rate_hz > 0 {
                            self.position_secs += frames as f64 / self.info.sample_rate_hz as f64;
                        }
                        return Ok(true);
                    }
                    Err(SymphoniaError::DecodeError(_)) => continue,
                    Err(SymphoniaError::IoError(e))
                        if e.kind() == io::ErrorKind::UnexpectedEof =>
                    {
                        return Ok(false);
                    }
                    Err(e) => return Err(format!("AAC decode error: {e}")),
                },
            }
        }
    }
}

// ---------- Dedicated Playback Thread & Control Handle ----------

struct PlayCtrlState {
    paused: bool,
    pending_seek: Option<f64>,
}

pub struct PlaybackHandle {
    cancel: Arc<AtomicBool>,
    ctrl: Arc<(Mutex<PlayCtrlState>, Condvar)>,
    join: Option<JoinHandle<()>>,
}

impl PlaybackHandle {
    pub fn pause(&self) {
        let (lock, cvar) = &*self.ctrl;
        if let Ok(mut st) = lock.lock() {
            st.paused = true;
            cvar.notify_all();
        }
    }

    pub fn resume(&self) {
        let (lock, cvar) = &*self.ctrl;
        if let Ok(mut st) = lock.lock() {
            st.paused = false;
            cvar.notify_all();
        }
    }

    pub fn seek(&self, secs: f64) {
        let (lock, cvar) = &*self.ctrl;
        if let Ok(mut st) = lock.lock() {
            st.pending_seek = Some(secs.max(0.0));
            cvar.notify_all();
        }
    }

    pub fn stop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        let (lock, cvar) = &*self.ctrl;
        if let Ok(mut st) = lock.lock() {
            st.paused = false;
            cvar.notify_all();
        }
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for PlaybackHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Spawns a single lightweight playback thread streaming `resolved` into `ExternalPcmSink`.
#[allow(clippy::too_many_arguments)]
pub fn spawn_playback(
    rt: tokio::runtime::Handle,
    http: reqwest::Client,
    resolved: ResolvedAudioStream,
    now_playing: YouTubeNowPlaying,
    audio_bus: SharedAudioBus,
    snap: Arc<Mutex<YouTubeSnapshot>>,
    active_gen: Arc<AtomicU64>,
    my_gen: u64,
) -> PlaybackHandle {
    let cancel = Arc::new(AtomicBool::new(false));
    let ctrl = Arc::new((
        Mutex::new(PlayCtrlState {
            paused: false,
            pending_seek: None,
        }),
        Condvar::new(),
    ));

    let cancel_t = Arc::clone(&cancel);
    let ctrl_t = Arc::clone(&ctrl);

    let join = thread::Builder::new()
        .name("astoria-yt-play".to_string())
        .spawn(move || {
            run_playback_loop(
                rt,
                http,
                resolved,
                now_playing,
                audio_bus,
                snap,
                active_gen,
                my_gen,
                cancel_t,
                ctrl_t,
            );
        })
        .ok();

    PlaybackHandle { cancel, ctrl, join }
}

#[allow(clippy::too_many_arguments)]
fn run_playback_loop(
    rt: tokio::runtime::Handle,
    http: reqwest::Client,
    resolved: ResolvedAudioStream,
    mut now_playing: YouTubeNowPlaying,
    audio_bus: SharedAudioBus,
    snap: Arc<Mutex<YouTubeSnapshot>>,
    active_gen: Arc<AtomicU64>,
    my_gen: u64,
    cancel: Arc<AtomicBool>,
    ctrl: Arc<(Mutex<PlayCtrlState>, Condvar)>,
) {
    let is_current = || {
        !cancel.load(Ordering::Relaxed) && active_gen.load(Ordering::Relaxed) == my_gen
    };

    let source = match HttpRangeSource::open(
        rt,
        http,
        resolved.selected.url.clone(),
        resolved.user_agent.to_string(),
        resolved.selected.content_length,
        Arc::clone(&cancel),
    ) {
        Ok(s) => s,
        Err(e) => {
            if is_current() {
                if let Ok(mut s) = snap.lock() {
                    s.play_state = PlayState::Stopped;
                    s.busy_message = Some(format!("YouTube stream open failed: {e}"));
                }
            }
            return;
        }
    };

    let mut decoder =
        match YouTubeDecoder::open_source(Box::new(source), resolved.selected.container.extension_hint()) {
            Ok(d) => d,
            Err(e) => {
                if is_current() {
                    if let Ok(mut s) = snap.lock() {
                        s.play_state = PlayState::Stopped;
                        s.busy_message = Some(format!("YouTube decode init failed: {e}"));
                    }
                }
                return;
            }
        };

    if now_playing.duration_secs <= 0.0 && decoder.info.duration_secs > 0.0 {
        now_playing.duration_secs = decoder.info.duration_secs;
    }

    let sample_rate = decoder.info.sample_rate_hz;
    let codec_label = resolved.selected.codec.as_str().to_string();
    let bitrate_kbps = resolved.selected.bitrate_kbps();

    let mut pcm_sink = ExternalPcmSink::new(audio_bus);
    if let Err(e) = pcm_sink.start() {
        if is_current() {
            if let Ok(mut s) = snap.lock() {
                s.play_state = PlayState::Stopped;
                s.busy_message = Some(format!("Audio output failed: {e}"));
            }
        }
        return;
    }

    if is_current() {
        if let Ok(mut s) = snap.lock() {
            s.play_state = PlayState::Playing;
            s.now_playing = Some(now_playing);
            s.position_secs = 0.0;
            s.bitrate_kbps = bitrate_kbps;
            s.codec = codec_label;
            s.sample_rate_hz = sample_rate;
            s.busy_message = None;
        }
    }

    let mut stereo_buf: Vec<f32> = Vec::with_capacity(4096);
    let mut last_pos_publish = Instant::now();

    loop {
        if !is_current() {
            pcm_sink.stop();
            return;
        }

        // Handle pause & pending seek with zero busy-wait CPU
        let (paused, pending_seek) = {
            let (lock, cvar) = &*ctrl;
            let mut st = match lock.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            if let Some(target) = st.pending_seek.take() {
                (st.paused, Some(target))
            } else if st.paused {
                pcm_sink.stop();
                if is_current() {
                    if let Ok(mut s) = snap.lock() {
                        s.play_state = PlayState::Paused;
                    }
                }
                while st.paused && st.pending_seek.is_none() && !cancel.load(Ordering::Relaxed) {
                    st = match cvar.wait(st) {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                }
                if !is_current() {
                    return;
                }
                let seek_after_wake = st.pending_seek.take();
                let still_paused = st.paused;
                (still_paused, seek_after_wake)
            } else {
                (false, None)
            }
        };

        if let Some(target) = pending_seek {
            pcm_sink.stop();
            if decoder.seek_secs(target).is_ok() && is_current() {
                if let Ok(mut s) = snap.lock() {
                    s.position_secs = decoder.position_secs;
                }
            }
            if paused {
                continue;
            }
            if let Err(e) = pcm_sink.start() {
                if is_current() {
                    if let Ok(mut s) = snap.lock() {
                        s.play_state = PlayState::Stopped;
                        s.busy_message = Some(format!("Audio resume failed: {e}"));
                    }
                }
                return;
            }
        } else if !paused {
            if is_current() {
                if let Ok(mut s) = snap.lock() {
                    if s.play_state != PlayState::Playing {
                        s.play_state = PlayState::Playing;
                    }
                }
            }
        }

        match decoder.next_stereo_frame(&mut stereo_buf) {
            Ok(true) => {
                for slice in stereo_buf.chunks(PCM_SLICE_SAMPLES) {
                    if !is_current() {
                        pcm_sink.stop();
                        return;
                    }
                    let should_interrupt = {
                        let (lock, _) = &*ctrl;
                        lock.lock()
                            .map(|st| st.paused || st.pending_seek.is_some())
                            .unwrap_or(false)
                    };
                    if should_interrupt {
                        break;
                    }
                    if let Err(e) = pcm_sink.write_interleaved_f32(slice, sample_rate) {
                        pcm_sink.stop();
                        if is_current() {
                            if let Ok(mut s) = snap.lock() {
                                s.play_state = PlayState::Stopped;
                                s.busy_message = Some(format!("Audio write failed: {e}"));
                            }
                        }
                        return;
                    }
                }

                if last_pos_publish.elapsed() >= Duration::from_millis(120) && is_current() {
                    last_pos_publish = Instant::now();
                    if let Ok(mut s) = snap.lock() {
                        s.position_secs = decoder.position_secs;
                    }
                }
            }
            Ok(false) => {
                pcm_sink.stop();
                if is_current() {
                    if let Ok(mut s) = snap.lock() {
                        s.play_state = PlayState::Stopped;
                        s.position_secs = decoder.position_secs;
                        s.track_finished_seq = s.track_finished_seq.wrapping_add(1);
                    }
                }
                return;
            }
            Err(e) => {
                pcm_sink.stop();
                if is_current() {
                    if let Ok(mut s) = snap.lock() {
                        s.play_state = PlayState::Stopped;
                        s.busy_message = Some(format!("YouTube stream error: {e}"));
                    }
                }
                return;
            }
        }
    }
}
