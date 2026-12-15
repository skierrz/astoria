//! Pure-Rust radix-2 FFT spectrum analyzer (19 Winamp-style logarithmic bands)
//! and 76-sample oscilloscope trace with zero external DSP dependencies.

use std::f32::consts::PI;

pub const FFT_SIZE: usize = 512;
pub const NUM_BARS: usize = 19;
pub const OSC_SAMPLES: usize = 76;

#[derive(Debug, Clone)]
pub struct SpectrumAnalyzer {
    ring: [f32; FFT_SIZE],
    write_pos: usize,
    hann: [f32; FFT_SIZE],
    pub bars: [f32; NUM_BARS],
    pub peaks: [f32; NUM_BARS],
    pub oscilloscope: [f32; OSC_SAMPLES],
}

impl Default for SpectrumAnalyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl SpectrumAnalyzer {
    pub fn new() -> Self {
        let mut hann = [0.0; FFT_SIZE];
        for (i, w) in hann.iter_mut().enumerate() {
            *w = 0.5 * (1.0 - (2.0 * PI * i as f32 / (FFT_SIZE - 1) as f32).cos());
        }
        Self {
            ring: [0.0; FFT_SIZE],
            write_pos: 0,
            hann,
            bars: [0.0; NUM_BARS],
            peaks: [0.0; NUM_BARS],
            oscilloscope: [0.0; OSC_SAMPLES],
        }
    }

    #[inline]
    pub fn push_mono(&mut self, sample: f32) {
        self.ring[self.write_pos] = sample;
        self.write_pos = (self.write_pos + 1) & (FFT_SIZE - 1);
    }

    pub fn decay_idle(&mut self) {
        for i in 0..NUM_BARS {
            self.bars[i] *= 0.80;
            if self.bars[i] < 0.005 {
                self.bars[i] = 0.0;
            }
            self.peaks[i] = (self.peaks[i] - 0.03).max(self.bars[i]);
        }
        for s in &mut self.oscilloscope {
            *s *= 0.7;
        }
    }

    /// Computes updated 19-bar logarithmic spectrum + peak hold and 76-sample oscilloscope.
    pub fn analyze(&mut self, sample_rate: f32) {
        let mut re = [0.0_f32; FFT_SIZE];
        let mut im = [0.0_f32; FFT_SIZE];
        for i in 0..FFT_SIZE {
            let idx = (self.write_pos + i) & (FFT_SIZE - 1);
            re[i] = self.ring[idx] * self.hann[i];
        }

        // Capture most recent 76 samples for oscilloscope
        let osc_start = (self.write_pos + FFT_SIZE - OSC_SAMPLES) & (FFT_SIZE - 1);
        for i in 0..OSC_SAMPLES {
            self.oscilloscope[i] = self.ring[(osc_start + i) & (FFT_SIZE - 1)].clamp(-1.0, 1.0);
        }

        fft_radix2(&mut re, &mut im);

        let sr = sample_rate.max(8000.0);
        let min_hz = 50.0_f32;
        let max_hz = (sr * 0.45).min(16000.0);
        let log_ratio = (max_hz / min_hz).ln();

        for b in 0..NUM_BARS {
            let f0 = min_hz * (log_ratio * (b as f32 / NUM_BARS as f32)).exp();
            let f1 = min_hz * (log_ratio * ((b + 1) as f32 / NUM_BARS as f32)).exp();
            let bin0 = ((f0 * FFT_SIZE as f32) / sr).floor().max(1.0) as usize;
            let bin1 = (((f1 * FFT_SIZE as f32) / sr).ceil() as usize)
                .max(bin0 + 1)
                .min(FFT_SIZE / 2);

            let mut max_mag = 0.0_f32;
            for k in bin0..bin1 {
                let mag = (re[k] * re[k] + im[k] * im[k]).sqrt() / (FFT_SIZE as f32 * 0.25);
                if mag > max_mag {
                    max_mag = mag;
                }
            }
            // Convert to perceptual dB scale (-55 dB .. 0 dB)
            let db = 20.0 * (max_mag.max(1e-6)).log10();
            let norm = ((db + 52.0) / 52.0).clamp(0.0, 1.0);

            self.bars[b] = if norm > self.bars[b] {
                self.bars[b] * 0.35 + norm * 0.65
            } else {
                self.bars[b] * 0.72 + norm * 0.28
            };
            self.peaks[b] = self.bars[b].max((self.peaks[b] - 0.025).max(0.0));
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
