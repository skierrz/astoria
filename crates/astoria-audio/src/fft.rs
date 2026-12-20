//! Pure-Rust radix-2 FFT spectrum analyzer (19 Winamp-style logarithmic bands)
//! and 76-sample oscilloscope trace with zero external DSP dependencies.

use std::f32::consts::PI;
use std::sync::OnceLock;

pub const FFT_SIZE: usize = 2048;

fn hann_window() -> &'static [f32; FFT_SIZE] {
    static HANN: OnceLock<Box<[f32; FFT_SIZE]>> = OnceLock::new();
    HANN.get_or_init(|| {
        let mut table = vec![0.0_f32; FFT_SIZE].into_boxed_slice();
        for (i, w) in table.iter_mut().enumerate() {
            *w = 0.5 * (1.0 - (2.0 * PI * i as f32 / (FFT_SIZE - 1) as f32).cos());
        }
        table
            .try_into()
            .expect("Hann window length matches FFT_SIZE")
    })
}
pub const NUM_BARS: usize = 19;
pub const OSC_SAMPLES: usize = 76;
pub const MIN_FREQ_HZ: f32 = 32.0;
pub const MAX_FREQ_HZ: f32 = 16000.0;

const TILT_REF_HZ: f32 = 250.0;
const TILT_DB_PER_OCTAVE: f32 = 1.2;
const DB_FLOOR: f32 = -44.0;
const DB_CEIL: f32 = -5.0;
const DYNAMIC_GAMMA: f32 = 1.05;
const PEAK_ENERGY_WEIGHT: f32 = 0.45;
const BAND_ENERGY_WEIGHT: f32 = 0.55;

const BAR_ATTACK: f32 = 0.85;
const BAR_FALLOFF: f32 = 0.76;
const PEAK_HOLD_FRAMES: u8 = 4;
const PEAK_GRAVITY: f32 = 0.0055;
const PEAK_MAX_VEL: f32 = 0.12;

/// Computes strictly monotonic, non-overlapping FFT bin spans `[bin0, bin1)` for all 19
/// Winamp spectrum bars from `~32 Hz` up to `16 kHz` (clamped below Nyquist).
pub fn bar_bin_spans(sample_rate: f32) -> [(usize, usize); NUM_BARS] {
    let sr = sample_rate.max(8000.0);
    let min_hz = MIN_FREQ_HZ;
    let max_hz = (sr * 0.45).min(MAX_FREQ_HZ);
    let nyquist_bin = FFT_SIZE / 2;
    let log_ratio = (max_hz / min_hz).ln();

    let mut spans = [(1usize, 2usize); NUM_BARS];
    let mut prev_bin1 = 1usize;
    for (b, slot) in spans.iter_mut().enumerate() {
        let f0 = min_hz * (log_ratio * (b as f32 / NUM_BARS as f32)).exp();
        let f1 = min_hz * (log_ratio * ((b + 1) as f32 / NUM_BARS as f32)).exp();

        let raw_bin0 = ((f0 * FFT_SIZE as f32) / sr).round().max(1.0) as usize;
        let max_bin0 = nyquist_bin.saturating_sub(NUM_BARS - b);
        let bin0 = raw_bin0.max(prev_bin1).min(max_bin0);

        let raw_bin1 = ((f1 * FFT_SIZE as f32) / sr).round() as usize;
        let max_bin1 = nyquist_bin.saturating_sub(NUM_BARS - 1 - b);
        let bin1 = raw_bin1.max(bin0 + 1).min(max_bin1);

        *slot = (bin0, bin1);
        prev_bin1 = bin1;
    }
    spans
}

#[derive(Debug, Clone)]
pub struct SpectrumAnalyzer {
    ring: [f32; FFT_SIZE],
    write_pos: usize,
    pub bars: [f32; NUM_BARS],
    pub peaks: [f32; NUM_BARS],
    peak_vel: [f32; NUM_BARS],
    peak_hold: [u8; NUM_BARS],
    pub oscilloscope: [f32; OSC_SAMPLES],
}

impl Default for SpectrumAnalyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl SpectrumAnalyzer {
    pub fn new() -> Self {
        Self {
            ring: [0.0; FFT_SIZE],
            write_pos: 0,
            bars: [0.0; NUM_BARS],
            peaks: [0.0; NUM_BARS],
            peak_vel: [0.0; NUM_BARS],
            peak_hold: [0; NUM_BARS],
            oscilloscope: [0.0; OSC_SAMPLES],
        }
    }

    /// Resets the sample ring buffer, spectrum bars, gravity peak hold, and oscilloscope to zero
    /// while preserving the precomputed Hann window.
    pub fn reset(&mut self) {
        self.ring.fill(0.0);
        self.write_pos = 0;
        self.bars = [0.0; NUM_BARS];
        self.peaks = [0.0; NUM_BARS];
        self.peak_vel = [0.0; NUM_BARS];
        self.peak_hold = [0; NUM_BARS];
        self.oscilloscope = [0.0; OSC_SAMPLES];
    }

    #[inline]
    pub fn push_mono(&mut self, sample: f32) {
        self.ring[self.write_pos] = sample;
        self.write_pos = (self.write_pos + 1) & (FFT_SIZE - 1);
    }

    #[inline]
    fn update_peak(&mut self, b: usize) {
        if self.bars[b] >= self.peaks[b] {
            self.peaks[b] = self.bars[b];
            self.peak_vel[b] = 0.0;
            self.peak_hold[b] = PEAK_HOLD_FRAMES;
        } else if self.peak_hold[b] > 0 {
            self.peak_hold[b] -= 1;
        } else {
            self.peak_vel[b] = (self.peak_vel[b] + PEAK_GRAVITY).min(PEAK_MAX_VEL);
            self.peaks[b] = (self.peaks[b] - self.peak_vel[b]).max(self.bars[b]);
            if self.peaks[b] <= self.bars[b] {
                self.peak_vel[b] = 0.0;
            }
            if self.peaks[b] < 0.005 && self.bars[b] == 0.0 {
                self.peaks[b] = 0.0;
                self.peak_vel[b] = 0.0;
            }
        }
    }

    pub fn decay_idle(&mut self) {
        for i in 0..NUM_BARS {
            self.bars[i] *= BAR_FALLOFF;
            if self.bars[i] < 0.005 {
                self.bars[i] = 0.0;
            }
            self.update_peak(i);
        }
        for s in &mut self.oscilloscope {
            *s *= 0.7;
        }
    }

    /// Computes updated 19-bar logarithmic Winamp 2.91 spectrum + parabolic gravity peak hold
    /// and 76-sample oscilloscope.
    pub fn analyze(&mut self, sample_rate: f32) {
        let hann = hann_window();
        let mut re = [0.0_f32; FFT_SIZE];
        let mut im = [0.0_f32; FFT_SIZE];
        for i in 0..FFT_SIZE {
            let idx = (self.write_pos + i) & (FFT_SIZE - 1);
            re[i] = self.ring[idx] * hann[i];
        }

        // Capture most recent 76 samples for oscilloscope
        let osc_start = (self.write_pos + FFT_SIZE - OSC_SAMPLES) & (FFT_SIZE - 1);
        for i in 0..OSC_SAMPLES {
            self.oscilloscope[i] = self.ring[(osc_start + i) & (FFT_SIZE - 1)].clamp(-1.0, 1.0);
        }

        fft_radix2(&mut re, &mut im);

        let sr = sample_rate.max(8000.0);
        let spans = bar_bin_spans(sr);
        let norm_scale = FFT_SIZE as f32 * 0.25;
        let hz_per_bin = sr / FFT_SIZE as f32;
        let db_span = DB_CEIL - DB_FLOOR;

        for (b, &(bin0, bin1)) in spans.iter().enumerate() {
            let mut max_mag = 0.0_f32;
            let mut sum_sq = 0.0_f32;
            for k in bin0..bin1 {
                let mag = (re[k] * re[k] + im[k] * im[k]).sqrt() / norm_scale;
                if mag > max_mag {
                    max_mag = mag;
                }
                sum_sq += mag * mag;
            }
            // True Parseval band energy (`sum_sq.sqrt()`) avoids crushing wider mid/high
            // logarithmic bands, blended with peak bin magnitude for sharp tonal peaks.
            let band_rms = sum_sq.sqrt();
            let energy = max_mag * PEAK_ENERGY_WEIGHT + band_rms * BAND_ENERGY_WEIGHT;

            // Gentle perceptual tilt (+1.0 dB/octave above 250 Hz)
            let center_hz = ((bin0 + bin1 - 1) as f32 * 0.5) * hz_per_bin;
            let tilt_db = if center_hz > TILT_REF_HZ {
                TILT_DB_PER_OCTAVE * (center_hz / TILT_REF_HZ).log2()
            } else {
                0.0
            };

            // Punchy Winamp 2.91 dynamic mapping (-48 dB .. -12 dB)
            let db = 20.0 * energy.max(1e-6).log10() + tilt_db;
            let linear = ((db - DB_FLOOR) / db_span).clamp(0.0, 1.0);
            let norm = if linear > 0.0 {
                linear.powf(DYNAMIC_GAMMA)
            } else {
                0.0
            };

            self.bars[b] = if norm > self.bars[b] {
                self.bars[b] * (1.0 - BAR_ATTACK) + norm * BAR_ATTACK
            } else {
                self.bars[b] * BAR_FALLOFF + norm * (1.0 - BAR_FALLOFF)
            };
            if self.bars[b] < 0.005 && norm == 0.0 {
                self.bars[b] = 0.0;
            }
            self.update_peak(b);
        }
    }
}

fn fft_radix2(re: &mut [f32; FFT_SIZE], im: &mut [f32; FFT_SIZE]) {
    let n = FFT_SIZE;
    // Bit-reversal permutation
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let angle = -2.0 * PI / len as f32;
        let w_len_re = angle.cos();
        let w_len_im = angle.sin();
        let mut i = 0usize;
        while i < n {
            let mut w_re = 1.0_f32;
            let mut w_im = 0.0_f32;
            for k in 0..half {
                let u_re = re[i + k];
                let u_im = im[i + k];
                let v_re = re[i + k + half] * w_re - im[i + k + half] * w_im;
                let v_im = re[i + k + half] * w_im + im[i + k + half] * w_re;
                re[i + k] = u_re + v_re;
                im[i + k] = u_im + v_im;
                re[i + k + half] = u_re - v_re;
                im[i + k + half] = u_im - v_im;
                let next_re = w_re * w_len_re - w_im * w_len_im;
                let next_im = w_re * w_len_im + w_im * w_len_re;
                w_re = next_re;
                w_im = next_im;
            }
            i += len;
        }
        len <<= 1;
    }
}
