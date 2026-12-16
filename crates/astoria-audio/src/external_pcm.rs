//! Shared external PCM playback pipe allowing streaming providers (such as Spotify or YouTube)
//! to route decoded stereo `f32` audio directly through Astoria's 10-band biquad EQ, volume/balance,
//! live FFT spectrum/oscilloscope analyzer, and cross-platform `cpal` output.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ringbuf::traits::{Observer, Producer, Split};
use ringbuf::HeapRb;

use crate::eq::{EqSettings, Equalizer};
use crate::fft::{SpectrumAnalyzer, NUM_BARS, OSC_SAMPLES};
use crate::{open_output, resample_linear_stereo, OutputSink};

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
    fft: SpectrumAnalyzer,
    pending_frames: usize,
    last_analyze: Option<Instant>,
}

impl Default for VisTapState {
    fn default() -> Self {
        Self {
            fft: SpectrumAnalyzer::new(),
            pending_frames: 0,
            last_analyze: None,
        }
    }
}

#[derive(Clone)]
pub struct SharedAudioBus {
    pub dsp: Arc<Mutex<SharedDspParams>>,
    pub vis: Arc<Mutex<LiveVisData>>,
    vis_tap: Arc<Mutex<VisTapState>>,
    external_vis_volume: Arc<AtomicU32>,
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
        }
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
        let gain = self.external_vis_compensation_gain();

        let published = {
            let Ok(mut tap) = self.vis_tap.lock() else {
                return;
            };
            match ch {
                1 => {
                    for &s in interleaved_f32 {
                        let clean = if s.is_finite() { s } else { 0.0 };
                        tap.fft.push_mono((clean * gain).clamp(-2.0, 2.0));
                    }
                }
                2 => {
                    for frame in interleaved_f32.chunks_exact(2) {
                        let l = if frame[0].is_finite() { frame[0] } else { 0.0 };
                        let r = if frame[1].is_finite() { frame[1] } else { 0.0 };
                        tap.fft.push_mono(((l + r) * 0.5 * gain).clamp(-2.0, 2.0));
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
                        tap.fft.push_mono((sum * inv_ch * gain).clamp(-2.0, 2.0));
                    }
                }
            }

            tap.pending_frames = tap.pending_frames.saturating_add(frame_count);
            let due_by_time = tap
                .last_analyze
                .map_or(true, |t| t.elapsed() >= Duration::from_millis(33));
            let due_by_frames = tap.pending_frames >= frame_cadence;

            if due_by_time || due_by_frames {
                tap.fft.analyze(sr);
                tap.pending_frames = 0;
                tap.last_analyze = Some(Instant::now());
                Some((tap.fft.bars, tap.fft.peaks, tap.fft.oscilloscope))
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
            tap.fft.decay_idle();
            for s in &mut tap.fft.oscilloscope {
                if s.abs() < 0.002 {
                    *s = 0.0;
                }
            }
            let bars = tap.fft.bars;
            let peaks = tap.fft.peaks;
            let osc = tap.fft.oscilloscope;
            let fully_quiet = bars.iter().all(|&v| v == 0.0)
                && peaks.iter().all(|&v| v == 0.0)
                && osc.iter().all(|&v| v == 0.0);
            if fully_quiet {
                // Clear stale samples from the FFT ring buffer and allow immediate wakeup on resume.
                tap.fft.reset();
                tap.last_analyze = None;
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
            tap.fft.reset();
            tap.pending_frames = 0;
            tap.last_analyze = None;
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
    eq: Equalizer,
    fft: SpectrumAnalyzer,
    resampled: Vec<f32>,
    last_vis_publish: Instant,
}

impl ExternalPcmSink {
    pub fn new(bus: SharedAudioBus) -> Self {
        Self {
            bus,
            sink: None,
            prod: None,
            out_rate: 48000,
            eq: Equalizer::new(48000.0),
            fft: SpectrumAnalyzer::new(),
            resampled: Vec::with_capacity(4096),
            last_vis_publish: Instant::now(),
        }
    }

    pub fn is_active(&self) -> bool {
        self.sink.is_some()
    }

    pub fn start(&mut self) -> Result<(), String> {
        if self.sink.is_some() {
            return Ok(());
        }
        // ~200 ms stereo f32 buffer (~40 KB)
        let rb = HeapRb::<f32>::new(20480);
        let (p, c) = rb.split();
        let out = open_output(c)?;
        self.out_rate = out.sample_rate;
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
        self.fft.reset();
        if let Ok(mut v) = self.bus.vis.lock() {
            v.active = false;
            v.spectrum_bars = [0.0; NUM_BARS];
            v.spectrum_peaks = [0.0; NUM_BARS];
            v.oscilloscope = [0.0; OSC_SAMPLES];
        }
    }

    /// Writes interleaved stereo `f32` samples at `src_sample_rate` (e.g. 44100 Hz for Spotify).
    pub fn write_interleaved_f32(&mut self, samples: &[f32], src_sample_rate: u32) -> Result<(), String> {
        if self.sink.is_none() {
            self.start()?;
        }
        let params = self.bus.dsp.lock().map(|d| *d).unwrap_or_default();
        self.eq.set_settings(params.eq);
        self.eq.set_normalize(params.normalize);
        self.eq.set_mono(params.mono);
        self.eq.set_track_gain_db(params.track_gain_db);

        resample_linear_stereo(samples, src_sample_rate, self.out_rate, &mut self.resampled);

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
                self.fft.push_mono(vis_mono);
            }
        }

        if self.last_vis_publish.elapsed() >= Duration::from_millis(33) {
            self.last_vis_publish = Instant::now();
            self.fft.analyze(self.out_rate as f32);
            if let Ok(mut v) = self.bus.vis.lock() {
                v.active = true;
                v.spectrum_bars = self.fft.bars;
                v.spectrum_peaks = self.fft.peaks;
                v.oscilloscope = self.fft.oscilloscope;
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
