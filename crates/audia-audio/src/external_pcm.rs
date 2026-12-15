//! Shared external PCM playback pipe allowing streaming providers (such as Spotify or YouTube)
//! to route decoded stereo `f32` audio directly through Audia's 10-band biquad EQ, volume/balance,
//! live FFT spectrum/oscilloscope analyzer, and cross-platform `cpal` output.

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ringbuf::traits::{Observer, Producer, Split};
use ringbuf::HeapRb;

use crate::eq::{EqSettings, Equalizer};
use crate::fft::{SpectrumAnalyzer, NUM_BARS, OSC_SAMPLES};
use crate::{open_output, resample_linear_stereo, OutputSink};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SharedDspParams {
    pub volume: f32,
    pub balance: f32,
    pub eq: EqSettings,
    pub normalize: bool,
    pub track_gain_db: Option<f32>,
}

impl Default for SharedDspParams {
    fn default() -> Self {
        Self {
            volume: 0.80,
            balance: 0.0,
            eq: EqSettings::default(),
            normalize: true,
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

#[derive(Clone)]
pub struct SharedAudioBus {
    pub dsp: Arc<Mutex<SharedDspParams>>,
    pub vis: Arc<Mutex<LiveVisData>>,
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
        self.fft.decay_idle();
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
                let (l_out, r_out) =
                    self.eq
                        .process_stereo(l_in, r_in, params.volume, params.balance);
                let _ = prod.try_push(l_out);
                let _ = prod.try_push(r_out);
                self.fft.push_mono((l_out + r_out) * 0.5);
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
