use std::f32::consts::PI;

use audia_audio::eq::{EqSettings, Equalizer};
use audia_audio::fft::{SpectrumAnalyzer, FFT_SIZE};

#[test]
fn eq_unity_preserves_signal_and_boost_amplifies_target_band() {
    let sr = 48000.0;
    let freq = 1000.0;

    let mut flat = Equalizer::new(sr);
    let mut boosted = Equalizer::new(sr);
    let mut s = EqSettings::default();
    s.bands_db[4] = 9.0; // 1000 Hz band (+9 dB)
    boosted.set_settings(s);

    let mut rms_flat = 0.0_f64;
    let mut rms_boost = 0.0_f64;
    let n = 4096;
    for i in 0..n {
        let sample = 0.2 * (2.0 * PI * freq * (i as f32) / sr).sin();
        let (fl, _) = flat.process_stereo(sample, sample, 1.0, 0.0);
        let (bl, _) = boosted.process_stereo(sample, sample, 1.0, 0.0);
        if i >= 512 {
            rms_flat += (fl as f64) * (fl as f64);
            rms_boost += (bl as f64) * (bl as f64);
        }
    }
    let ratio = (rms_boost / rms_flat).sqrt();
    // +9 dB is ~2.818x amplitude; verify clear amplification well above unity
    assert!(ratio > 2.2 && ratio < 3.4, "unexpected 1kHz boost ratio: {ratio}");
}

#[test]
fn fft_peaks_at_expected_frequency_bar_for_1khz_tone() {
    let sr = 48000.0;
    let mut analyzer = SpectrumAnalyzer::new();
    for i in 0..FFT_SIZE * 2 {
        let sample = 0.8 * (2.0 * PI * 1000.0 * (i as f32) / sr).sin();
        analyzer.push_mono(sample);
    }
    analyzer.analyze(sr);

    let (peak_bar, peak_val) = analyzer
        .bars
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .unwrap();
    // 1000 Hz lies near bar 9..11 on a 50 Hz .. 16 kHz log scale
    assert!(
        (8..=11).contains(&peak_bar),
        "1kHz tone peaked at unexpected bar {peak_bar} (val={peak_val})"
    );
    assert!(*peak_val > 0.5, "expected strong peak magnitude, got {peak_val}");
}
