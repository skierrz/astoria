//! Shared external PCM playback pipe allowing streaming providers (such as Spotify or YouTube)
//! to route decoded stereo `f32` audio directly through Astoria's 10-band biquad EQ, volume/balance,
//! live FFT spectrum/oscilloscope analyzer, and cross-platform `cpal` output.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ringbuf::traits::{Observer, Producer};

use crate::eq::{EqSettings, Equalizer};
use crate::fft::{SpectrumAnalyzer, NUM_BARS, OSC_SAMPLES};
use crate::{
    normalize_output_device_name, open_output_with_ringbuf, resample_linear_stereo, OutputSink,
};

/// Computes inverse volume compensation gain for an external loopback visualizer feed.
///
/// When `volume < 0.01` (muted or near-muted), returns `1.0` so the visualizer reads natural
/// silence instead of boosting background noise. Otherwise applies `(1.0 / vol.clamp(0.10, 1.0)).min(8.0)`
/// so lowering an external player's volume does not shrink Winamp visualizer levels.
#[inline]
pub fn external_vis_gain_for_volume(volume: f32) -> f32 {
    if !volume.is_finite() || volume < 0.01 {
        1.0
    } else {
        (1.0 / volume.clamp(0.10, 1.0)).min(8.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SharedDspParams {
    pub volume: f32,
    pub balance: f32,
    pub eq: EqSettings,
    pub normalize: bool,
    pub mono: bool,
    pub track_gain_db: Option<f32>,
}

/// Alias for [`SharedDspParams`].
pub type DspParams = SharedDspParams;

impl Default for SharedDspParams {
    fn default() -> Self {
        Self {
            volume: 0.80,
            balance: 0.0,
            eq: EqSettings::default(),
            normalize: true,
            mono: false,
            track_gain_db: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LiveVisData {
    pub active: bool,
    pub spectrum_bars: [f32; NUM_BARS],
    pub spectrum_peaks: [f32; NUM_BARS],
    pub oscilloscope: [f32; OSC_SAMPLES],
}

impl Default for LiveVisData {
    fn default() -> Self {
        Self {
            active: false,
            spectrum_bars: [0.0; NUM_BARS],
            spectrum_peaks: [0.0; NUM_BARS],
            oscilloscope: [0.0; OSC_SAMPLES],
        }
    }
}

struct VisTapState {
    fft: Option<Box<SpectrumAnalyzer>>,
    pending_frames: usize,
    last_analyze: Option<Instant>,
    agc_rms: f32,
}

impl Default for VisTapState {
    fn default() -> Self {
        Self {
            fft: None,
            pending_frames: 0,
            last_analyze: None,
            agc_rms: 0.0,
        }
    }
}

#[derive(Clone)]
pub struct SharedAudioBus {
    pub dsp: Arc<Mutex<SharedDspParams>>,
    pub vis: Arc<Mutex<LiveVisData>>,
    vis_tap: Arc<Mutex<VisTapState>>,
    external_vis_volume: Arc<AtomicU32>,
    preferred_output_device: Arc<Mutex<Option<String>>>,
    output_device_rev: Arc<AtomicU64>,
}

impl Default for SharedAudioBus {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedAudioBus {
    pub fn new() -> Self {
        Self {
            dsp: Arc::new(Mutex::new(SharedDspParams::default())),
            vis: Arc::new(Mutex::new(LiveVisData::default())),
            vis_tap: Arc::new(Mutex::new(VisTapState::default())),
            external_vis_volume: Arc::new(AtomicU32::new(1.0_f32.to_bits())),
            preferred_output_device: Arc::new(Mutex::new(None)),
            output_device_rev: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Selects the preferred local `cpal` output device name (`None` or empty string = System
    /// Default). Active [`ExternalPcmSink`] streams automatically reopen on the new device.
    pub fn set_output_device(&self, device_name: Option<String>) {
        let normalized = normalize_output_device_name(device_name);
        if let Ok(mut guard) = self.preferred_output_device.lock() {
            if *guard != normalized {
                *guard = normalized;
                self.output_device_rev.fetch_add(1, Ordering::AcqRel);
            }
        }
    }

    /// Returns the currently selected preferred local output device name (`None` = System Default).
    pub fn output_device(&self) -> Option<String> {
        self.preferred_output_device
            .lock()
            .ok()
            .and_then(|g| g.clone())
    }

    pub(crate) fn output_device_rev(&self) -> u64 {
        self.output_device_rev.load(Ordering::Acquire)
    }

    /// Returns `true` when the shared external-loopback FFT buffer is currently allocated.
    pub fn has_vis_analyzer_allocated(&self) -> bool {
        self.vis_tap
            .lock()
            .map(|t| t.fft.is_some())
            .unwrap_or(false)
    }

    pub fn set_volume(&self, volume: f32) {
        if let Ok(mut d) = self.dsp.lock() {
            d.volume = volume.clamp(0.0, 1.0);
        }
    }

    pub fn set_balance(&self, balance: f32) {
        if let Ok(mut d) = self.dsp.lock() {
            d.balance = balance.clamp(-1.0, 1.0);
        }
    }

    pub fn set_eq(&self, eq: EqSettings) {
        if let Ok(mut d) = self.dsp.lock() {
            d.eq = eq;
        }
    }

    pub fn set_normalize(&self, normalize: bool) {
        if let Ok(mut d) = self.dsp.lock() {
            d.normalize = normalize;
        }
    }

    pub fn normalize(&self) -> bool {
        self.dsp.lock().map(|d| d.normalize).unwrap_or(true)
    }

    pub fn set_mono(&self, mono: bool) {
        if let Ok(mut d) = self.dsp.lock() {
            d.mono = mono;
        }
    }

    pub fn mono(&self) -> bool {
        self.dsp.lock().map(|d| d.mono).unwrap_or(false)
    }

    pub fn set_track_gain_db(&self, gain_db: Option<f32>) {
        if let Ok(mut d) = self.dsp.lock() {
            d.track_gain_db = gain_db.filter(|g| g.is_finite());
        }
    }

    pub fn track_gain_db(&self) -> Option<f32> {
        self.dsp.lock().ok().and_then(|d| d.track_gain_db)
    }

    pub fn dsp_snapshot(&self) -> SharedDspParams {
        self.dsp.lock().map(|d| *d).unwrap_or_default()
    }

    pub fn vis_snapshot(&self) -> LiveVisData {
        self.vis.lock().map(|v| v.clone()).unwrap_or_default()
    }

    /// Sets the external loopback player's linear volume (`0.0..=1.0`, default `1.0`) so
    /// [`Self::push_vis_samples_with_rate`] can apply inverse gain compensation and preserve
    /// pre-volume Winamp visualizer levels.
    pub fn set_external_vis_volume(&self, volume: f32) {
        let clean = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            1.0
        };
        self.external_vis_volume
            .store(clean.to_bits(), Ordering::Release);
    }

    /// Returns the currently configured external loopback volume reference (`0.0..=1.0`).
    pub fn external_vis_volume(&self) -> f32 {
        f32::from_bits(self.external_vis_volume.load(Ordering::Acquire))
    }

    /// Returns the active inverse gain multiplier for external loopback visualizer samples.
    pub fn external_vis_compensation_gain(&self) -> f32 {
        external_vis_gain_for_volume(self.external_vis_volume())
    }

    /// Feeds interleaved `f32` PCM samples from an external capture source (such as WASAPI
    /// loopback) into the shared 2048-pt Hann FFT spectrum and 76-sample oscilloscope state
    /// without outputting audio to speakers. Assumes a 48 kHz mix rate; use
    /// [`Self::push_vis_samples_with_rate`] when the exact sample rate is known.
    pub fn push_vis_samples(&self, interleaved_f32: &[f32], channels: u16) {
        self.push_vis_samples_with_rate(interleaved_f32, channels, 48000);
    }

    /// Feeds interleaved `f32` PCM samples at `sample_rate_hz` into the shared visualizer FFT
    /// and oscilloscope analyzer without playing audio back out to speakers.
    ///
    /// Automatically applies inverse gain compensation based on [`Self::external_vis_volume`]
    /// so external loopback audio (e.g. Soloist WASAPI loopback) stays volume-independent.
    pub fn push_vis_samples_with_rate(
        &self,
        interleaved_f32: &[f32],
        channels: u16,
        sample_rate_hz: u32,
    ) {
        if interleaved_f32.is_empty() || channels == 0 {
            return;
        }
        let ch = channels as usize;
        let frame_count = interleaved_f32.len() / ch;
        if frame_count == 0 {
            return;
        }

        let sr = sample_rate_hz.max(8000) as f32;
        let frame_cadence = ((sr as usize) / 30).max(512);
        let ext_vol = self.external_vis_volume();
        let base_gain = self.external_vis_compensation_gain();

        // Compute pre-gain mono RMS for the incoming loopback packet so we can recover true
        // pre-volume Winamp visualizer levels even when Spotify/Soloist's non-linear cubic/dB
        // volume curve, ReplayGain normalization, or Windows Volume Mixer attenuates the stream
        // below linear `1/volume` compensation.
        let mut raw_sum_sq = 0.0_f64;
        match ch {
            1 => {
                for &s in interleaved_f32 {
                    if s.is_finite() {
                        let v = s as f64;
                        raw_sum_sq += v * v;
                    }
                }
            }
            2 => {
                for frame in interleaved_f32.chunks_exact(2) {
                    let l = if frame[0].is_finite() { frame[0] } else { 0.0 };
                    let r = if frame[1].is_finite() { frame[1] } else { 0.0 };
                    let m = ((l + r) * 0.5) as f64;
                    raw_sum_sq += m * m;
                }
            }
            _ => {
                let inv_ch = 1.0 / (ch as f64);
                for frame in interleaved_f32.chunks_exact(ch) {
                    let mut sum = 0.0_f64;
                    for &s in frame {
                        if s.is_finite() {
                            sum += s as f64;
                        }
                    }
                    let m = sum * inv_ch;
                    raw_sum_sq += m * m;
                }
            }
        }
        let raw_rms = (raw_sum_sq / (frame_count as f64)).sqrt() as f32;
        let scaled_rms = raw_rms * base_gain;

        let published = {
            let Ok(mut tap) = self.vis_tap.lock() else {
                return;
            };
            // Only engage adaptive recovery when unmuted (`ext_vol >= 0.01`), non-silent
            // (`raw_rms > 1e-5`), and post-linear-compensation RMS is still attenuated below
            // `-21 dBFS` (`0.09`) by cubic/log volume curves or Windows Volume Mixer.
            let gain = if ext_vol.is_finite() && ext_vol >= 0.01 && raw_rms > 1e-5 {
                if tap.agc_rms <= 1e-5 {
                    tap.agc_rms = scaled_rms;
                } else if scaled_rms > tap.agc_rms {
                    tap.agc_rms = tap.agc_rms * 0.72 + scaled_rms * 0.28;
                } else {
                    tap.agc_rms = tap.agc_rms * 0.965 + scaled_rms * 0.035;
                }
                if tap.agc_rms < 0.09 {
                    const TARGET_SCALED_RMS: f32 = 0.18;
                    let agc_boost = (TARGET_SCALED_RMS / tap.agc_rms.max(1e-5)).clamp(1.0, 48.0);
                    base_gain * agc_boost
                } else {
                    base_gain
                }
            } else {
                tap.agc_rms *= 0.85;
                base_gain
            };

            let fft = tap
                .fft
                .get_or_insert_with(|| Box::new(SpectrumAnalyzer::new()));
            match ch {
                1 => {
                    for &s in interleaved_f32 {
                        let clean = if s.is_finite() { s } else { 0.0 };
                        fft.push_mono((clean * gain).clamp(-2.0, 2.0));
                    }
                }
                2 => {
                    for frame in interleaved_f32.chunks_exact(2) {
                        let l = if frame[0].is_finite() { frame[0] } else { 0.0 };
                        let r = if frame[1].is_finite() { frame[1] } else { 0.0 };
                        fft.push_mono(((l + r) * 0.5 * gain).clamp(-2.0, 2.0));
                    }
                }
                _ => {
                    let inv_ch = 1.0 / (ch as f32);
                    for frame in interleaved_f32.chunks_exact(ch) {
                        let mut sum = 0.0_f32;
                        for &s in frame {
                            if s.is_finite() {
                                sum += s;
                            }
                        }
                        fft.push_mono((sum * inv_ch * gain).clamp(-2.0, 2.0));
                    }
                }
            }

            tap.pending_frames = tap.pending_frames.saturating_add(frame_count);
            let due_by_time = tap
                .last_analyze
                .map_or(true, |t| t.elapsed() >= Duration::from_millis(33));
            let due_by_frames = tap.pending_frames >= frame_cadence;

            if due_by_time || due_by_frames {
                let fft = tap
                .fft
                .get_or_insert_with(|| Box::new(SpectrumAnalyzer::new()));
                fft.analyze(sr);
                let out = (fft.bars, fft.peaks, fft.oscilloscope);
                tap.pending_frames = 0;
                tap.last_analyze = Some(Instant::now());
                Some(out)
            } else {
                None
            }
        };

        if let Some((bars, peaks, osc)) = published {
            if let Ok(mut v) = self.vis.lock() {
                v.active = true;
                v.spectrum_bars = bars;
                v.spectrum_peaks = peaks;
                v.oscilloscope = osc;
            }
        }
    }

    /// Gently decays live visualizer bars, peaks, and oscilloscope toward zero when an external
    /// capture source is temporarily silent or paused.
    pub fn decay_vis(&self) {
        let decayed = {
            let Ok(mut tap) = self.vis_tap.lock() else {
                return;
            };
            let Some(fft) = tap.fft.as_mut() else {
                return;
            };
            fft.decay_idle();
            for s in &mut fft.oscilloscope {
                if s.abs() < 0.002 {
                    *s = 0.0;
                }
            }
            let bars = fft.bars;
            let peaks = fft.peaks;
            let osc = fft.oscilloscope;
            let fully_quiet = bars.iter().all(|&v| v == 0.0)
                && peaks.iter().all(|&v| v == 0.0)
                && osc.iter().all(|&v| v == 0.0);
            if fully_quiet {
                // Release the FFT ring buffer once idle so 0 bytes stay allocated between sessions.
                tap.fft = None;
                tap.last_analyze = None;
                tap.agc_rms = 0.0;
            } else {
                tap.last_analyze = Some(Instant::now());
            }
            tap.pending_frames = 0;
            (bars, peaks, osc)
        };

        if let Ok(mut v) = self.vis.lock() {
            v.spectrum_bars = decayed.0;
            v.spectrum_peaks = decayed.1;
            v.oscilloscope = decayed.2;
        }
    }

    /// Immediately resets visualizer bars, peaks, oscilloscope, and analyzer state to zero.
    pub fn clear_vis(&self) {
        if let Ok(mut tap) = self.vis_tap.lock() {
            tap.fft = None;
            tap.pending_frames = 0;
            tap.last_analyze = None;
            tap.agc_rms = 0.0;
        }
        if let Ok(mut v) = self.vis.lock() {
            v.active = false;
            v.spectrum_bars = [0.0; NUM_BARS];
            v.spectrum_peaks = [0.0; NUM_BARS];
            v.oscilloscope = [0.0; OSC_SAMPLES];
        }
    }
}

/// Real-time stereo PCM sink used by streaming backends (e.g. `librespot`).
pub struct ExternalPcmSink {
    bus: SharedAudioBus,
    sink: Option<OutputSink>,
    prod: Option<ringbuf::HeapProd<f32>>,
    out_rate: u32,
    opened_device_rev: u64,
    eq: Equalizer,
    fft: Option<Box<SpectrumAnalyzer>>,
    resampled: Vec<f32>,
    last_vis_publish: Instant,
}

impl ExternalPcmSink {
    pub fn new(bus: SharedAudioBus) -> Self {
        let rev = bus.output_device_rev();
        Self {
            bus,
            sink: None,
            prod: None,
            out_rate: 48000,
            opened_device_rev: rev,
            eq: Equalizer::new(48000.0),
            fft: None,
            resampled: Vec::new(),
            last_vis_publish: Instant::now(),
        }
    }

    pub fn is_active(&self) -> bool {
        self.sink.is_some()
    }

    /// Returns the currently allocated scratch capacity in bytes (0 when idle/stopped).
    pub fn scratch_allocated_bytes(&self) -> usize {
        self.resampled.capacity() * std::mem::size_of::<f32>()
            + if self.fft.is_some() {
                std::mem::size_of::<SpectrumAnalyzer>()
            } else {
                0
            }
    }

    pub fn start(&mut self) -> Result<(), String> {
        let cur_rev = self.bus.output_device_rev();
        if self.sink.is_some() && self.opened_device_rev == cur_rev {
            return Ok(());
        }
        self.sink = None;
        self.prod = None;
        let preferred = self.bus.output_device();
        // ~200 ms stereo f32 buffer (~80 KB)
        let (out, p) = open_output_with_ringbuf(20480, preferred.as_deref())?;
        self.out_rate = out.sample_rate;
        self.opened_device_rev = cur_rev;
        self.eq.set_sample_rate(out.sample_rate as f32);
        self.eq.reset_state();
        self.sink = Some(out);
        self.prod = Some(p);
        if let Ok(mut v) = self.bus.vis.lock() {
            v.active = true;
        }
        Ok(())
    }

    pub fn stop(&mut self) {
        self.sink = None;
        self.prod = None;
        self.fft = None;
        self.resampled = Vec::new();
        if let Ok(mut v) = self.bus.vis.lock() {
            v.active = false;
            v.spectrum_bars = [0.0; NUM_BARS];
            v.spectrum_peaks = [0.0; NUM_BARS];
            v.oscilloscope = [0.0; OSC_SAMPLES];
        }
    }

    /// Writes interleaved stereo `f32` samples at `src_sample_rate` (e.g. 44100 Hz for Spotify).
    pub fn write_interleaved_f32(&mut self, samples: &[f32], src_sample_rate: u32) -> Result<(), String> {
        if self.sink.is_none() || self.bus.output_device_rev() != self.opened_device_rev {
            self.start()?;
        }
        let params = self.bus.dsp.lock().map(|d| *d).unwrap_or_default();
        self.eq.set_settings(params.eq);
        self.eq.set_normalize(params.normalize);
        self.eq.set_mono(params.mono);
        self.eq.set_track_gain_db(params.track_gain_db);

        resample_linear_stereo(samples, src_sample_rate, self.out_rate, &mut self.resampled);
        let fft = self
            .fft
            .get_or_insert_with(|| Box::new(SpectrumAnalyzer::new()));

        let mut offset = 0usize;
        while offset + 1 < self.resampled.len() {
            let Some(prod) = self.prod.as_mut() else {
                break;
            };
            if prod.vacant_len() < 2 {
                thread::sleep(Duration::from_millis(4));
                continue;
            }
            while offset + 1 < self.resampled.len() && prod.vacant_len() >= 2 {
                let l_in = self.resampled[offset];
                let r_in = self.resampled[offset + 1];
                offset += 2;
                let ((l_out, r_out), vis_mono) =
                    self.eq
                        .process_stereo_with_vis(l_in, r_in, params.volume, params.balance);
                let _ = prod.try_push(l_out);
                let _ = prod.try_push(r_out);
                fft.push_mono(vis_mono);
            }
        }

        if self.last_vis_publish.elapsed() >= Duration::from_millis(33) {
            self.last_vis_publish = Instant::now();
            fft.analyze(self.out_rate as f32);
            if let Ok(mut v) = self.bus.vis.lock() {
                v.active = true;
                v.spectrum_bars = fft.bars;
                v.spectrum_peaks = fft.peaks;
                v.oscilloscope = fft.oscilloscope;
            }
        }
        Ok(())
    }
}

impl Drop for ExternalPcmSink {
    fn drop(&mut self) {
        self.stop();
    }
}
