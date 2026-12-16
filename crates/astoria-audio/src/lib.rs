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

pub use decoder::{DecodedStream, MediaSource, ReadOnlySource, StreamMeta};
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
    Shutdown,
}

pub struct AudioEngine {
    tx: Sender<EngineCmd>,
    snapshot: Arc<Mutex<AudioSnapshot>>,
    shared_bus: SharedAudioBus,
    vis_tap: ExternalVisTap,
}

impl AudioEngine {
    pub fn start() -> Self {
        let (tx, rx) = mpsc::channel();
        let snapshot = Arc::new(Mutex::new(AudioSnapshot::default()));
        let shared_bus = SharedAudioBus::new();
        let vis_tap = ExternalVisTap::new(shared_bus.clone());
        let snap_clone = Arc::clone(&snapshot);
        thread::Builder::new()
            .name("astoria-audio".to_string())
            .spawn(move || run_audio_worker(rx, snap_clone))
            .expect("spawn audio worker");
        Self {
            tx,
            snapshot,
            shared_bus,
            vis_tap,
        }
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

    pub fn load_file(&self, path: PathBuf, autoplay: bool) {
        let _ = self.tx.send(EngineCmd::LoadFile(path, autoplay));
    }

    pub fn play(&self) {
        let _ = self.tx.send(EngineCmd::Play);
    }

    pub fn pause(&self) {
        let _ = self.tx.send(EngineCmd::Pause);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(EngineCmd::Stop);
    }

    pub fn seek(&self, secs: f64) {
        let _ = self.tx.send(EngineCmd::Seek(secs));
    }

    pub fn set_volume(&self, volume: f32) {
        let v = volume.clamp(0.0, 1.0);
        self.shared_bus.set_volume(v);
        let _ = self.tx.send(EngineCmd::SetVolume(v));
    }

    pub fn set_balance(&self, balance: f32) {
        let b = balance.clamp(-1.0, 1.0);
        self.shared_bus.set_balance(b);
        let _ = self.tx.send(EngineCmd::SetBalance(b));
    }

    pub fn set_eq(&self, eq: EqSettings) {
        self.shared_bus.set_eq(eq);
        let _ = self.tx.send(EngineCmd::SetEq(eq));
    }

    pub fn set_normalize(&self, enabled: bool) {
        self.shared_bus.set_normalize(enabled);
        let _ = self.tx.send(EngineCmd::SetNormalize(enabled));
    }

    pub fn set_mono(&self, mono: bool) {
        self.shared_bus.set_mono(mono);
        if let Ok(mut snap) = self.snapshot.lock() {
            snap.mono = mono;
        }
        let _ = self.tx.send(EngineCmd::SetMono(mono));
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
        let _ = self.tx.send(EngineCmd::SetTrackGainDb(gain_db));
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.vis_tap.stop();
        let _ = self.tx.send(EngineCmd::Shutdown);
    }
}

pub(crate) struct OutputSink {
    pub(crate) _stream: cpal::Stream,
    pub(crate) sample_rate: u32,
}

pub(crate) fn open_output(
    mut cons: ringbuf::HeapCons<f32>,
) -> Result<OutputSink, String> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "no default audio output device".to_string())?;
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
    Ok(OutputSink {
        _stream: stream,
        sample_rate,
    })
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

fn run_audio_worker(rx: Receiver<EngineCmd>, snapshot: Arc<Mutex<AudioSnapshot>>) {
    let mut play_state = PlayState::Stopped;
    let mut stream: Option<DecodedStream> = None;
    let mut volume = 0.80_f32;
    let mut balance = 0.0_f32;
    let mut eq = Equalizer::new(48000.0);
    let mut fft = SpectrumAnalyzer::new();

    // Active output sink + producer (only kept open while playing so idle CPU/wakeups drop to ~0)
    let mut sink: Option<OutputSink> = None;
    let mut prod: Option<ringbuf::HeapProd<f32>> = None;
    let mut out_rate: u32 = 48000;

    let mut raw_stereo: Vec<f32> = Vec::with_capacity(4096);
    let mut resampled: Vec<f32> = Vec::with_capacity(4096);
    let mut pending_offset: usize = 0;
    let mut last_fft_publish = Instant::now();
    let mut finished_seq: u64 = 0;

    let ensure_sink = |sink: &mut Option<OutputSink>,
                           prod: &mut Option<ringbuf::HeapProd<f32>>,
                           out_rate: &mut u32,
                           eq: &mut Equalizer,
                           snapshot: &Arc<Mutex<AudioSnapshot>>| {
        if sink.is_some() {
            return true;
        }
        // ~180 ms stereo f32 ring buffer (~34 KB)
        let rb = HeapRb::<f32>::new(16384);
        let (p, c) = rb.split();
        match open_output(c) {
            Ok(s) => {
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
                    sink = None;
                    prod = None;
                    resampled.clear();
                    pending_offset = 0;
                    eq.reset_state();
                    fft.reset();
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
                        sink = None;
                        prod = None;
                        fft.reset();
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
                    sink = None;
                    prod = None;
                    resampled.clear();
                    pending_offset = 0;
                    fft.reset();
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
            }
            continue;
        }

        if play_state != PlayState::Playing {
            continue;
        }

        if !ensure_sink(&mut sink, &mut prod, &mut out_rate, &mut eq, &snapshot) {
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
                    sink = None;
                    prod = None;
                    fft.reset();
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
                    sink = None;
                    prod = None;
                    if let Ok(mut snap) = snapshot.lock() {
                        snap.state = PlayState::Stopped;
                        snap.last_error = Some(e);
                    }
                    continue;
                }
            }
        }

        while pending_offset + 1 < resampled.len() && p.vacant_len() >= 2 {
            let l_in = resampled[pending_offset];
            let r_in = resampled[pending_offset + 1];
            pending_offset += 2;
            let ((l_out, r_out), vis_mono) = eq.process_stereo_with_vis(l_in, r_in, volume, balance);
            let _ = p.try_push(l_out);
            let _ = p.try_push(r_out);
            fft.push_mono(vis_mono);
        }

        if last_fft_publish.elapsed() >= Duration::from_millis(33) {
            last_fft_publish = Instant::now();
            fft.analyze(out_rate as f32);
            let pos = stream.as_ref().map(|s| s.position_secs).unwrap_or(0.0);
            if let Ok(mut snap) = snapshot.lock() {
                snap.position_secs = pos;
                snap.spectrum_bars = fft.bars;
                snap.spectrum_peaks = fft.peaks;
                snap.oscilloscope = fft.oscilloscope;
            }
        }
    }
}
