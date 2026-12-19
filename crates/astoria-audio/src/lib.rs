//! Cross-platform audio engine (`cpal` output + `symphonia` decoder + 10-band EQ + FFT).
//!
//! Runs audio decoding on a dedicated parked worker thread so paused/idle CPU is ~0%.

pub mod decoder;
pub mod eq;
pub mod external_pcm;
pub mod fft;
pub mod loopback;
pub mod media_controls;

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::HeapRb;

pub use decoder::{
    extract_embedded_cover_art, DecodedStream, MediaSource, ReadOnlySource, StreamMeta,
};
pub use eq::{EqSettings, Equalizer, EQ_BAND_FREQS, EQ_BAND_LABELS};
pub use external_pcm::{
    external_vis_gain_for_volume, DspParams, ExternalPcmSink, LiveVisData, SharedAudioBus,
    SharedDspParams,
};
pub use fft::{
    bar_bin_spans, SpectrumAnalyzer, FFT_SIZE, MAX_FREQ_HZ, MIN_FREQ_HZ, NUM_BARS, OSC_SAMPLES,
};
pub use loopback::ExternalVisTap;
pub use media_controls::{MediaCommand, MediaTrackMeta, OsMediaControls};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayState {
    Stopped,
    Playing,
    Paused,
}

#[derive(Debug, Clone)]
pub struct AudioSnapshot {
    pub state: PlayState,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub bitrate_kbps: u32,
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub mono: bool,
    pub codec: String,
    pub spectrum_bars: [f32; NUM_BARS],
    pub spectrum_peaks: [f32; NUM_BARS],
    pub oscilloscope: [f32; OSC_SAMPLES],
    pub track_finished_seq: u64,
    pub last_error: Option<String>,
}

impl Default for AudioSnapshot {
    fn default() -> Self {
        Self {
            state: PlayState::Stopped,
            position_secs: 0.0,
            duration_secs: 0.0,
            bitrate_kbps: 0,
            sample_rate_hz: 44100,
            channels: 2,
            mono: false,
            codec: "IDLE".to_string(),
            spectrum_bars: [0.0; NUM_BARS],
            spectrum_peaks: [0.0; NUM_BARS],
            oscilloscope: [0.0; OSC_SAMPLES],
            track_finished_seq: 0,
            last_error: None,
        }
    }
}

#[derive(Debug)]
enum EngineCmd {
    LoadFile(PathBuf, bool),
    Play,
    Pause,
    Stop,
    Seek(f64),
    SetVolume(f32),
    SetBalance(f32),
    SetEq(EqSettings),
    SetNormalize(bool),
    SetMono(bool),
    SetTrackGainDb(Option<f32>),
    SetOutputDevice(Option<String>),
    Shutdown,
}

/// Trims whitespace and treats empty device names as `None` (System Default).
pub(crate) fn normalize_output_device_name(name: Option<String>) -> Option<String> {
    name.and_then(|raw| {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

/// Resolves a preferred device name against an available device list (exact match first,
/// then ASCII case-insensitive match, returning `None` to signal system-default fallback).
pub fn resolve_preferred_device_name<'a>(
    available: &'a [String],
    preferred: Option<&str>,
) -> Option<&'a str> {
    let target = preferred?.trim();
    if target.is_empty() {
        return None;
    }
    if let Some(exact) = available.iter().find(|name| name.as_str() == target) {
        return Some(exact.as_str());
    }
    available
        .iter()
        .find(|name| name.eq_ignore_ascii_case(target))
        .map(String::as_str)
}

/// Enumerates available `cpal` audio output device names on the default host,
/// deduplicated while preserving host order.
pub fn list_output_devices() -> Vec<String> {
    let host = cpal::default_host();
    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for dev in devices {
        if let Ok(raw) = dev.name() {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && !names.iter().any(|existing: &String| existing == trimmed) {
                names.push(trimmed.to_string());
            }
        }
    }
    names.shrink_to_fit();
    names
}

/// Returns the display name of the current OS default audio output device, if available.
pub fn default_output_device_name() -> Option<String> {
    let host = cpal::default_host();
    let dev = host.default_output_device()?;
    let raw = dev.name().ok()?;
    normalize_output_device_name(Some(raw))
}

pub struct AudioEngine {
    worker_tx: Mutex<Option<Sender<EngineCmd>>>,
    snapshot: Arc<Mutex<AudioSnapshot>>,
    shared_bus: SharedAudioBus,
    vis_tap: ExternalVisTap,
}

impl AudioEngine {
    pub fn start() -> Self {
        let snapshot = Arc::new(Mutex::new(AudioSnapshot::default()));
        let shared_bus = SharedAudioBus::new();
        let vis_tap = ExternalVisTap::new(shared_bus.clone());
        Self {
            worker_tx: Mutex::new(None),
            snapshot,
            shared_bus,
            vis_tap,
        }
    }

    fn ensure_worker_tx(&self) -> Sender<EngineCmd> {
        let mut guard = self.worker_tx.lock().expect("audio worker lock");
        if let Some(ref tx) = *guard {
            return tx.clone();
        }
        let (tx, rx) = mpsc::channel();
        let snap_clone = Arc::clone(&self.snapshot);
        let initial_dsp = self.shared_bus.dsp_snapshot();
        let initial_device = self.shared_bus.output_device();
        thread::Builder::new()
            .name("astoria-audio".to_string())
            .stack_size(512 * 1024)
            .spawn(move || run_audio_worker(rx, snap_clone, initial_dsp, initial_device))
            .expect("spawn audio worker");
        *guard = Some(tx.clone());
        tx
    }

    fn send_if_running(&self, cmd: EngineCmd) {
        if let Ok(guard) = self.worker_tx.lock() {
            if let Some(ref tx) = *guard {
                let _ = tx.send(cmd);
            }
        }
    }

    /// Returns `true` if the local file playback worker thread has been spawned.
    /// Stays `false` when idle or when external playback (e.g. Soloist) handles audio.
    pub fn has_active_local_worker(&self) -> bool {
        self.worker_tx
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false)
    }

    pub fn shared_bus(&self) -> SharedAudioBus {
        self.shared_bus.clone()
    }

    pub fn snapshot(&self) -> AudioSnapshot {
        self.snapshot
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    /// Enumerates available `cpal` local audio output device names.
    pub fn list_output_devices(&self) -> Vec<String> {
        list_output_devices()
    }

    /// Returns the OS default audio output device name, if available.
    pub fn default_output_device_name(&self) -> Option<String> {
        default_output_device_name()
    }

    /// Selects the preferred local audio output device (`None` or empty string = System Default).
    /// Seamlessly reopens active local or `ExternalPcmSink` streams on the new device and falls
    /// back cleanly to the system default if the requested device is missing.
    pub fn set_output_device(&self, device_name: Option<String>) {
        let normalized = normalize_output_device_name(device_name);
        self.shared_bus.set_output_device(normalized.clone());
        self.send_if_running(EngineCmd::SetOutputDevice(normalized));
    }

    /// Returns the currently selected preferred local output device (`None` = System Default).
    pub fn active_output_device(&self) -> Option<String> {
        self.shared_bus.output_device()
    }

    pub fn load_file(&self, path: PathBuf, autoplay: bool) {
        let tx = self.ensure_worker_tx();
        let _ = tx.send(EngineCmd::LoadFile(path, autoplay));
    }

    pub fn play(&self) {
        self.send_if_running(EngineCmd::Play);
    }

    pub fn pause(&self) {
        self.send_if_running(EngineCmd::Pause);
    }

    pub fn stop(&self) {
        self.send_if_running(EngineCmd::Stop);
    }

    pub fn seek(&self, secs: f64) {
        self.send_if_running(EngineCmd::Seek(secs));
    }

    pub fn set_volume(&self, volume: f32) {
        let v = volume.clamp(0.0, 1.0);
        self.shared_bus.set_volume(v);
        self.send_if_running(EngineCmd::SetVolume(v));
    }

    pub fn set_balance(&self, balance: f32) {
        let b = balance.clamp(-1.0, 1.0);
        self.shared_bus.set_balance(b);
        self.send_if_running(EngineCmd::SetBalance(b));
    }

    pub fn set_eq(&self, eq: EqSettings) {
        self.shared_bus.set_eq(eq);
        self.send_if_running(EngineCmd::SetEq(eq));
    }

    pub fn set_normalize(&self, enabled: bool) {
        self.shared_bus.set_normalize(enabled);
        self.send_if_running(EngineCmd::SetNormalize(enabled));
    }

    pub fn set_mono(&self, mono: bool) {
        self.shared_bus.set_mono(mono);
        if let Ok(mut snap) = self.snapshot.lock() {
            snap.mono = mono;
        }
        self.send_if_running(EngineCmd::SetMono(mono));
    }

    pub fn mono(&self) -> bool {
        self.shared_bus.mono()
    }

    /// Targets an external player process ID (such as Spotify Soloist) for real-time
    /// visualizer loopback capture into [`SharedAudioBus`]. Pass `None` to stop capture
    /// immediately (0% CPU) and clear the live visualizer state.
    pub fn set_external_vis_pid(&self, pid: Option<u32>) {
        self.vis_tap.set_target_pid(pid);
    }

    pub fn external_vis_pid(&self) -> Option<u32> {
        self.vis_tap.target_pid()
    }

    /// Sets the external loopback player's linear volume (`0.0..=1.0`, default `1.0`) so
    /// WASAPI loopback visualization compensates for volume attenuation and preserves
    /// full-scale pre-volume Winamp levels.
    pub fn set_external_vis_volume(&self, volume: f32) {
        self.vis_tap.set_external_vis_volume(volume);
    }

    pub fn external_vis_volume(&self) -> f32 {
        self.vis_tap.external_vis_volume()
    }

    pub fn set_track_gain_db(&self, gain_db: Option<f32>) {
        self.shared_bus.set_track_gain_db(gain_db);
        self.send_if_running(EngineCmd::SetTrackGainDb(gain_db));
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.vis_tap.stop();
        if let Ok(mut guard) = self.worker_tx.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(EngineCmd::Shutdown);
            }
        }
    }
}

pub(crate) struct OutputSink {
    pub(crate) _stream: cpal::Stream,
    pub(crate) sample_rate: u32,
}

fn find_output_device_by_name(host: &cpal::Host, preferred: &str) -> Option<cpal::Device> {
    let target = preferred.trim();
    if target.is_empty() {
        return None;
    }
    let devices = host.output_devices().ok()?;
    let mut ci_match: Option<cpal::Device> = None;
    for dev in devices {
        if let Ok(raw) = dev.name() {
            let trimmed = raw.trim();
            if trimmed == target {
                return Some(dev);
            }
            if ci_match.is_none() && trimmed.eq_ignore_ascii_case(target) {
                ci_match = Some(dev);
            }
        }
    }
    ci_match
}

fn open_output_on_device(
    device: &cpal::Device,
    capacity: usize,
) -> Result<(OutputSink, ringbuf::HeapProd<f32>), String> {
    let rb = HeapRb::<f32>::new(capacity);
    let (prod, mut cons) = rb.split();
    let default_cfg = device
        .default_output_config()
        .map_err(|e| format!("default output config failed: {e}"))?;

    let sample_rate = default_cfg.sample_rate().0;
    let out_channels = default_cfg.channels() as usize;
    let config: cpal::StreamConfig = default_cfg.clone().into();

    let err_fn = |err| {
        eprintln!("astoria-audio output error: {err}");
    };

    let stream = match default_cfg.sample_format() {
        cpal::SampleFormat::F32 => device.build_output_stream(
            &config,
            move |data: &mut [f32], _| {
                for frame in data.chunks_mut(out_channels) {
                    let l = cons.try_pop().unwrap_or(0.0);
                    let r = cons.try_pop().unwrap_or(0.0);
                    if out_channels == 1 {
                        frame[0] = (l + r) * 0.5;
                    } else {
                        frame[0] = l;
                        frame[1] = r;
                        for ch in frame.iter_mut().skip(2) {
                            *ch = 0.0;
                        }
                    }
                }
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_output_stream(
            &config,
            move |data: &mut [i16], _| {
                for frame in data.chunks_mut(out_channels) {
                    let l = (cons.try_pop().unwrap_or(0.0).clamp(-1.0, 1.0) * 32767.0) as i16;
                    let r = (cons.try_pop().unwrap_or(0.0).clamp(-1.0, 1.0) * 32767.0) as i16;
                    if out_channels == 1 {
                        frame[0] = ((l as i32 + r as i32) / 2) as i16;
                    } else {
                        frame[0] = l;
                        frame[1] = r;
                        for ch in frame.iter_mut().skip(2) {
                            *ch = 0;
                        }
                    }
                }
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::U16 => device.build_output_stream(
            &config,
            move |data: &mut [u16], _| {
                for frame in data.chunks_mut(out_channels) {
                    let lf = (cons.try_pop().unwrap_or(0.0).clamp(-1.0, 1.0) * 0.5 + 0.5) * 65535.0;
                    let rf = (cons.try_pop().unwrap_or(0.0).clamp(-1.0, 1.0) * 0.5 + 0.5) * 65535.0;
                    if out_channels == 1 {
                        frame[0] = ((lf + rf) * 0.5) as u16;
                    } else {
                        frame[0] = lf as u16;
                        frame[1] = rf as u16;
                        for ch in frame.iter_mut().skip(2) {
                            *ch = 32768;
                        }
                    }
                }
            },
            err_fn,
            None,
        ),
        fmt => return Err(format!("unsupported sample format: {fmt:?}")),
    }
    .map_err(|e| format!("build output stream failed: {e}"))?;

    stream.play().map_err(|e| format!("stream play failed: {e}"))?;
    Ok((
        OutputSink {
            _stream: stream,
            sample_rate,
        },
        prod,
    ))
}

/// Opens a `cpal` output stream paired with a ring buffer of `capacity` `f32` samples.
/// Uses `preferred_device` when present and openable, falling back cleanly to the OS default
/// output device if the preferred device is missing or unavailable.
pub(crate) fn open_output_with_ringbuf(
    capacity: usize,
    preferred_device: Option<&str>,
) -> Result<(OutputSink, ringbuf::HeapProd<f32>), String> {
    let host = cpal::default_host();
    if let Some(pref) = preferred_device.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(device) = find_output_device_by_name(&host, pref) {
            if let Ok(opened) = open_output_on_device(&device, capacity) {
                return Ok(opened);
            }
        }
    }
    let default_dev = host
        .default_output_device()
        .ok_or_else(|| "no default audio output device".to_string())?;
    open_output_on_device(&default_dev, capacity)
}

pub(crate) fn resample_linear_stereo(
    src: &[f32],
    src_rate: u32,
    dst_rate: u32,
    out: &mut Vec<f32>,
) {
    out.clear();
    if src.is_empty() {
        return;
    }
    if src_rate == dst_rate || src_rate == 0 || dst_rate == 0 {
        out.extend_from_slice(src);
        return;
    }
    let src_frames = src.len() / 2;
    let ratio = src_rate as f64 / dst_rate as f64;
    let dst_frames = ((src_frames as f64) / ratio).round().max(1.0) as usize;
    out.reserve(dst_frames * 2);
    for i in 0..dst_frames {
        let pos = i as f64 * ratio;
        let idx0 = (pos.floor() as usize).min(src_frames.saturating_sub(1));
        let idx1 = (idx0 + 1).min(src_frames.saturating_sub(1));
        let frac = (pos - idx0 as f64) as f32;
        let l = src[idx0 * 2] * (1.0 - frac) + src[idx1 * 2] * frac;
        let r = src[idx0 * 2 + 1] * (1.0 - frac) + src[idx1 * 2 + 1] * frac;
        out.push(l);
        out.push(r);
    }
}

fn run_audio_worker(
    rx: Receiver<EngineCmd>,
    snapshot: Arc<Mutex<AudioSnapshot>>,
    initial_dsp: SharedDspParams,
    initial_device: Option<String>,
) {
    let mut play_state = PlayState::Stopped;
    let mut stream: Option<DecodedStream> = None;
    let mut volume = initial_dsp.volume;
    let mut balance = initial_dsp.balance;
    let mut eq = Equalizer::new(48000.0);
    eq.set_settings(initial_dsp.eq);
    eq.set_normalize(initial_dsp.normalize);
    eq.set_mono(initial_dsp.mono);
    eq.set_track_gain_db(initial_dsp.track_gain_db);
    let mut fft: Option<Box<SpectrumAnalyzer>> = None;
    let mut preferred_device: Option<String> = initial_device;

    // Active output sink + producer (only kept open while playing so idle CPU/wakeups drop to ~0)
    let mut sink: Option<OutputSink> = None;
    let mut prod: Option<ringbuf::HeapProd<f32>> = None;
    let mut out_rate: u32 = 48000;

    let mut raw_stereo: Vec<f32> = Vec::new();
    let mut resampled: Vec<f32> = Vec::new();
    let mut pending_offset: usize = 0;
    let mut last_fft_publish = Instant::now();
    let mut finished_seq: u64 = 0;

    let release_idle_buffers = |sink: &mut Option<OutputSink>,
                                prod: &mut Option<ringbuf::HeapProd<f32>>,
                                fft: &mut Option<Box<SpectrumAnalyzer>>,
                                raw_stereo: &mut Vec<f32>,
                                resampled: &mut Vec<f32>,
                                pending_offset: &mut usize,
                                stream: &mut Option<DecodedStream>| {
        *sink = None;
        *prod = None;
        *fft = None;
        *raw_stereo = Vec::new();
        *resampled = Vec::new();
        *pending_offset = 0;
        if let Some(s) = stream.as_mut() {
            s.release_scratch_buffers();
        }
    };

    let ensure_sink = |sink: &mut Option<OutputSink>,
                           prod: &mut Option<ringbuf::HeapProd<f32>>,
                           out_rate: &mut u32,
                           eq: &mut Equalizer,
                           preferred_device: &Option<String>,
                           snapshot: &Arc<Mutex<AudioSnapshot>>| {
        if sink.is_some() {
            return true;
        }
        // ~180 ms stereo f32 ring buffer (~64 KB)
        match open_output_with_ringbuf(16384, preferred_device.as_deref()) {
            Ok((s, p)) => {
                *out_rate = s.sample_rate;
                eq.set_sample_rate(s.sample_rate as f32);
                *sink = Some(s);
                *prod = Some(p);
                true
            }
            Err(e) => {
                if let Ok(mut snap) = snapshot.lock() {
                    snap.last_error = Some(e);
                }
                false
            }
        }
    };

    loop {
        // When idle (Paused or Stopped), block on rx.recv() for 0% CPU and zero timer wakeups!
        let cmd_opt = if play_state != PlayState::Playing {
            match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => break,
            }
        } else {
            match rx.try_recv() {
                Ok(c) => Some(c),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
        };

        if let Some(cmd) = cmd_opt {
            match cmd {
                EngineCmd::Shutdown => break,
                EngineCmd::LoadFile(path, autoplay) => {
                    release_idle_buffers(
                        &mut sink,
                        &mut prod,
                        &mut fft,
                        &mut raw_stereo,
                        &mut resampled,
                        &mut pending_offset,
                        &mut stream,
                    );
                    eq.reset_state();
                    match DecodedStream::open_path(&path) {
                        Ok(dec) => {
                            let meta = dec.meta.clone();
                            eq.set_track_gain_db(meta.replaygain_track_gain_db);
                            stream = Some(dec);
                            play_state = if autoplay {
                                PlayState::Playing
                            } else {
                                PlayState::Paused
                            };
                            if let Ok(mut snap) = snapshot.lock() {
                                snap.state = play_state;
                                snap.position_secs = 0.0;
                                snap.duration_secs = meta.duration_secs;
                                snap.bitrate_kbps = meta.bitrate_kbps;
                                snap.sample_rate_hz = meta.sample_rate;
                                snap.channels = meta.channels;
                                snap.codec = meta.codec_name;
                                snap.last_error = None;
                            }
                        }
                        Err(e) => {
                            stream = None;
                            play_state = PlayState::Stopped;
                            if let Ok(mut snap) = snapshot.lock() {
                                snap.state = PlayState::Stopped;
                                snap.last_error = Some(e);
                            }
                        }
                    }
                }
                EngineCmd::Play => {
                    if stream.is_some() {
                        play_state = PlayState::Playing;
                        if let Ok(mut snap) = snapshot.lock() {
                            snap.state = PlayState::Playing;
                        }
                    }
                }
                EngineCmd::Pause => {
                    if play_state == PlayState::Playing {
                        play_state = PlayState::Paused;
                        release_idle_buffers(
                            &mut sink,
                            &mut prod,
                            &mut fft,
                            &mut raw_stereo,
                            &mut resampled,
                            &mut pending_offset,
                            &mut stream,
                        );
                        if let Ok(mut snap) = snapshot.lock() {
                            snap.state = PlayState::Paused;
                            snap.spectrum_bars = [0.0; NUM_BARS];
                            snap.spectrum_peaks = [0.0; NUM_BARS];
                            snap.oscilloscope = [0.0; OSC_SAMPLES];
                        }
                    }
                }
                EngineCmd::Stop => {
                    play_state = PlayState::Stopped;
                    release_idle_buffers(
                        &mut sink,
                        &mut prod,
                        &mut fft,
                        &mut raw_stereo,
                        &mut resampled,
                        &mut pending_offset,
                        &mut stream,
                    );
                    if let Some(s) = stream.as_mut() {
                        let _ = s.seek_secs(0.0);
                    }
                    if let Ok(mut snap) = snapshot.lock() {
                        snap.state = PlayState::Stopped;
                        snap.position_secs = 0.0;
                        snap.spectrum_bars = [0.0; NUM_BARS];
                        snap.spectrum_peaks = [0.0; NUM_BARS];
                        snap.oscilloscope = [0.0; OSC_SAMPLES];
                    }
                }
                EngineCmd::Seek(secs) => {
                    if let Some(s) = stream.as_mut() {
                        if s.seek_secs(secs).is_ok() {
                            resampled.clear();
                            pending_offset = 0;
                            eq.reset_state();
                            if let Ok(mut snap) = snapshot.lock() {
                                snap.position_secs = s.position_secs;
                            }
                        }
                    }
                }
                EngineCmd::SetVolume(v) => volume = v,
                EngineCmd::SetBalance(b) => balance = b,
                EngineCmd::SetEq(s) => {
                    eq.set_settings(s);
                }
                EngineCmd::SetNormalize(enabled) => {
                    eq.set_normalize(enabled);
                }
                EngineCmd::SetMono(enabled) => {
                    eq.set_mono(enabled);
                    if let Ok(mut snap) = snapshot.lock() {
                        snap.mono = enabled;
                    }
                }
                EngineCmd::SetTrackGainDb(gain_db) => {
                    eq.set_track_gain_db(gain_db);
                }
                EngineCmd::SetOutputDevice(dev) => {
                    if preferred_device != dev {
                        preferred_device = dev;
                        // Drop active sink so the next playing iteration reopens on the new device.
                        sink = None;
                        prod = None;
                    }
                }
            }
            continue;
        }

        if play_state != PlayState::Playing {
            continue;
        }

        if !ensure_sink(
            &mut sink,
            &mut prod,
            &mut out_rate,
            &mut eq,
            &preferred_device,
            &snapshot,
        ) {
            play_state = PlayState::Paused;
            continue;
        }

        let Some(p) = prod.as_mut() else { continue };
        if p.vacant_len() < 1024 {
            thread::sleep(Duration::from_millis(8));
            continue;
        }

        if pending_offset >= resampled.len() {
            let Some(dec) = stream.as_mut() else {
                play_state = PlayState::Stopped;
                continue;
            };
            match dec.next_stereo_frame(&mut raw_stereo) {
                Ok(true) => {
                    resample_linear_stereo(&raw_stereo, dec.meta.sample_rate, out_rate, &mut resampled);
                    pending_offset = 0;
                }
                Ok(false) => {
                    play_state = PlayState::Stopped;
                    release_idle_buffers(
                        &mut sink,
                        &mut prod,
                        &mut fft,
                        &mut raw_stereo,
                        &mut resampled,
                        &mut pending_offset,
                        &mut stream,
                    );
                    finished_seq = finished_seq.wrapping_add(1);
                    if let Ok(mut snap) = snapshot.lock() {
                        snap.state = PlayState::Stopped;
                        snap.track_finished_seq = finished_seq;
                        snap.spectrum_bars = [0.0; NUM_BARS];
                        snap.spectrum_peaks = [0.0; NUM_BARS];
                        snap.oscilloscope = [0.0; OSC_SAMPLES];
                    }
                    continue;
                }
                Err(e) => {
                    play_state = PlayState::Stopped;
                    release_idle_buffers(
                        &mut sink,
                        &mut prod,
                        &mut fft,
                        &mut raw_stereo,
                        &mut resampled,
                        &mut pending_offset,
                        &mut stream,
                    );
                    if let Ok(mut snap) = snapshot.lock() {
                        snap.state = PlayState::Stopped;
                        snap.last_error = Some(e);
                    }
                    continue;
                }
            }
        }

        let analyzer = fft.get_or_insert_with(|| Box::new(SpectrumAnalyzer::new()));
        while pending_offset + 1 < resampled.len() && p.vacant_len() >= 2 {
            let l_in = resampled[pending_offset];
            let r_in = resampled[pending_offset + 1];
            pending_offset += 2;
            let ((l_out, r_out), vis_mono) = eq.process_stereo_with_vis(l_in, r_in, volume, balance);
            let _ = p.try_push(l_out);
            let _ = p.try_push(r_out);
            analyzer.push_mono(vis_mono);
        }

        if last_fft_publish.elapsed() >= Duration::from_millis(33) {
            last_fft_publish = Instant::now();
            analyzer.analyze(out_rate as f32);
            let pos = stream.as_ref().map(|s| s.position_secs).unwrap_or(0.0);
            if let Ok(mut snap) = snapshot.lock() {
                snap.position_secs = pos;
                snap.spectrum_bars = analyzer.bars;
                snap.spectrum_peaks = analyzer.peaks;
                snap.oscilloscope = analyzer.oscilloscope;
            }
        }
    }
}
