//! 10-band peaking biquad equalizer matching Winamp's classic frequency centers
//! (60, 170, 310, 600, 1K, 3K, 6K, 12K, 14K, 16K Hz), plus preamp and stereo balance.

use std::f32::consts::PI;

pub const EQ_BAND_FREQS: [f32; 10] = [
    60.0, 170.0, 310.0, 600.0, 1000.0, 3000.0, 6000.0, 12000.0, 14000.0, 16000.0,
];

pub const EQ_BAND_LABELS: [&str; 10] = [
    "60", "170", "310", "600", "1K", "3K", "6K", "12K", "14K", "16K",
];

#[derive(Debug, Clone, Copy)]
struct BiquadCoeffs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Default for BiquadCoeffs {
    fn default() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
        }
    }
}

impl BiquadCoeffs {
    fn peaking(freq_hz: f32, sample_rate: f32, q: f32, gain_db: f32) -> Self {
        if gain_db.abs() < 0.01 || freq_hz >= sample_rate * 0.48 {
            return Self::default();
        }
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * (freq_hz / sample_rate);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct BiquadState {
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl BiquadState {
    #[inline]
    fn process(&mut self, c: &BiquadCoeffs, x: f32) -> f32 {
        let y = c.b0 * x + c.b1 * self.x1 + c.b2 * self.x2 - c.a1 * self.y1 - c.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = if y.is_finite() { y } else { 0.0 };
        self.y1
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EqSettings {
    pub enabled: bool,
    pub preamp_db: f32,
    pub bands_db: [f32; 10],
}

impl Default for EqSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            preamp_db: 0.0,
            bands_db: [0.0; 10],
        }
    }
}

#[derive(Debug, Clone)]
pub struct Equalizer {
    sample_rate: f32,
    settings: EqSettings,
    normalize: bool,
    mono: bool,
    track_gain_db: Option<f32>,
    normalize_gain: f32,
    preamp_gain: f32,
    coeffs: [BiquadCoeffs; 10],
    left: [BiquadState; 10],
    right: [BiquadState; 10],
}

impl Equalizer {
    pub fn new(sample_rate: f32) -> Self {
        let mut eq = Self {
            sample_rate: sample_rate.max(8000.0),
            settings: EqSettings::default(),
            normalize: true,
            mono: false,
            track_gain_db: None,
            normalize_gain: 1.0,
            preamp_gain: 1.0,
            coeffs: [BiquadCoeffs::default(); 10],
            left: [BiquadState::default(); 10],
            right: [BiquadState::default(); 10],
        };
        eq.recompute();
        eq
    }

    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sr = sample_rate.max(8000.0);
        if (sr - self.sample_rate).abs() > 1.0 {
            self.sample_rate = sr;
            self.reset_state();
            self.recompute();
        }
    }

    pub fn set_settings(&mut self, settings: EqSettings) {
        if settings != self.settings {
            self.settings = settings;
            self.recompute();
        }
    }

    pub fn settings(&self) -> EqSettings {
        self.settings
    }

    /// Enables or disables ReplayGain / loudness normalization.
    pub fn set_normalize(&mut self, enabled: bool) {
        if self.normalize != enabled {
            self.normalize = enabled;
            self.recompute_normalize_gain();
        }
    }

    pub fn normalize_enabled(&self) -> bool {
        self.normalize
    }

    /// Enables or disables mono downmix `(l + r) * 0.5` applied before balance and master volume.
    pub fn set_mono(&mut self, mono: bool) {
        self.mono = mono;
    }

    pub fn mono(&self) -> bool {
        self.mono
    }

    /// Sets optional per-track ReplayGain / loudness gain in dB (clamped to [-18, +12] dB).
    /// Pass `None` to reset to unity (0 dB).
    pub fn set_track_gain_db(&mut self, gain_db: Option<f32>) {
        let sanitized = gain_db.filter(|g| g.is_finite());
        if self.track_gain_db != sanitized {
            self.track_gain_db = sanitized;
            self.recompute_normalize_gain();
        }
    }

    pub fn track_gain_db(&self) -> Option<f32> {
        self.track_gain_db
    }

    /// Returns the effective linear gain currently applied by loudness normalization.
    pub fn effective_normalize_gain(&self) -> f32 {
        self.normalize_gain
    }

    pub fn reset_state(&mut self) {
        self.left = [BiquadState::default(); 10];
        self.right = [BiquadState::default(); 10];
    }

    fn recompute_normalize_gain(&mut self) {
        self.normalize_gain = match (self.normalize, self.track_gain_db) {
            (true, Some(db)) if db.abs() >= 0.01 => 10.0_f32.powf(db.clamp(-18.0, 12.0) / 20.0),
            _ => 1.0,
        };
    }

    fn recompute(&mut self) {
        self.recompute_normalize_gain();
        self.preamp_gain = 10.0_f32.powf(self.settings.preamp_db.clamp(-12.0, 12.0) / 20.0);
        for i in 0..10 {
            self.coeffs[i] = BiquadCoeffs::peaking(
                EQ_BAND_FREQS[i],
                self.sample_rate,
                1.41,
                self.settings.bands_db[i].clamp(-12.0, 12.0),
            );
        }
    }

    #[inline]
    pub fn process_stereo(
        &mut self,
        l: f32,
        r: f32,
        volume: f32,
        balance: f32,
    ) -> (f32, f32) {
        self.process_stereo_with_vis(l, r, volume, balance).0
    }

    /// Processes stereo samples through ReplayGain normalization, 10-band EQ, optional mono
    /// downmix, master volume, balance, and soft-clipping, returning `((l_out, r_out), vis_mono)`
    /// where `vis_mono` is tapped pre-volume and pre-balance (matching Winamp 2.91 pre-fader
    /// visualizer levels).
    #[inline]
    pub fn process_stereo_with_vis(
        &mut self,
        mut l: f32,
        mut r: f32,
        volume: f32,
        balance: f32,
    ) -> ((f32, f32), f32) {
        if self.normalize && (self.normalize_gain - 1.0).abs() > 1e-6 {
            l *= self.normalize_gain;
            r *= self.normalize_gain;
        }
        if self.settings.enabled {
            l *= self.preamp_gain;
            r *= self.preamp_gain;
            for i in 0..10 {
                let c = &self.coeffs[i];
                l = self.left[i].process(c, l);
                r = self.right[i].process(c, r);
            }
        }
        if self.mono {
            let m = (l + r) * 0.5;
            l = m;
            r = m;
        }
        let raw_vis = (l + r) * 0.5;
        let vis_mono = if raw_vis.is_finite() {
            raw_vis.clamp(-2.0, 2.0)
        } else {
            0.0
        };
        let vol = volume.clamp(0.0, 1.0);
        let bal = balance.clamp(-1.0, 1.0);
        let l_gain = vol * (1.0 - bal.max(0.0));
        let r_gain = vol * (1.0 + bal.min(0.0));
        ((soft_clip(l * l_gain), soft_clip(r * r_gain)), vis_mono)
    }
}

/// Smooth C1-continuous soft-clipper: bit-exact passthrough up to +/-0.90,
/// smoothly saturating toward +/-0.999 above threshold to avoid 0 dBFS DAC rail clipping.
#[inline]
fn soft_clip(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    const KNEE: f32 = 0.90;
    const CEILING: f32 = 0.999;
    let ax = x.abs();
    if ax <= KNEE {
        x
    } else {
        let headroom = CEILING - KNEE;
        let compressed = KNEE + headroom * ((ax - KNEE) / headroom).tanh();
        compressed.copysign(x)
    }
}
