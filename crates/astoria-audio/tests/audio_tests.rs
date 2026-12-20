use std::f32::consts::PI;
use std::io::Cursor;

use astoria_audio::decoder::{parse_replaygain_db, DecodedStream};
use astoria_audio::eq::{EqSettings, Equalizer};
use astoria_audio::external_pcm::{
    external_vis_gain_for_volume, ExternalPcmSink, SharedAudioBus, SharedDspParams,
};
use astoria_audio::fft::{bar_bin_spans, SpectrumAnalyzer, FFT_SIZE, NUM_BARS};
use astoria_audio::media_controls::{MediaTrackMeta, OsMediaControls};
use astoria_audio::{AudioEngine, AudioSnapshot, DspParams, PlayState};

/// Generates an uncompressed 16-bit PCM stereo WAV in memory for zero-disk roundtrip tests.
fn synthesize_stereo_wav(
    sample_rate: u32,
    num_frames: usize,
    freq_left_hz: f32,
    freq_right_hz: f32,
    amplitude: f32,
) -> Vec<u8> {
    let channels: u16 = 2;
    let bits_per_sample: u16 = 16;
    let block_align = channels * (bits_per_sample / 8);
    let byte_rate = sample_rate * block_align as u32;
    let data_bytes = (num_frames * block_align as usize) as u32;
    let riff_size = 36 + data_bytes;

    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM format
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    for i in 0..num_frames {
        let t = i as f32 / sample_rate as f32;
        let l = (amplitude * (2.0 * PI * freq_left_hz * t).sin()).clamp(-1.0, 1.0);
        let r = (amplitude * (2.0 * PI * freq_right_hz * t).sin()).clamp(-1.0, 1.0);
        out.extend_from_slice(&((l * 32767.0).round() as i16).to_le_bytes());
        out.extend_from_slice(&((r * 32767.0).round() as i16).to_le_bytes());
    }
    out
}

#[test]
fn eq_unity_preserves_signal_and_boost_and_cut_shape_target_band() {
    let sr = 48000.0;
    let freq = 1000.0;

    let mut flat = Equalizer::new(sr);
    let mut boosted = Equalizer::new(sr);
    let mut cut = Equalizer::new(sr);

    let mut s_boost = EqSettings::default();
    s_boost.bands_db[4] = 9.0; // 1000 Hz band (+9 dB)
    boosted.set_settings(s_boost);

    let mut s_cut = EqSettings::default();
    s_cut.bands_db[4] = -9.0; // 1000 Hz band (-9 dB)
    cut.set_settings(s_cut);

    let mut rms_in = 0.0_f64;
    let mut rms_flat = 0.0_f64;
    let mut rms_boost = 0.0_f64;
    let mut rms_cut = 0.0_f64;
    let n = 4096;
    for i in 0..n {
        let sample = 0.2 * (2.0 * PI * freq * (i as f32) / sr).sin();
        let (fl, fr) = flat.process_stereo(sample, sample, 1.0, 0.0);
        let (bl, _) = boosted.process_stereo(sample, sample, 1.0, 0.0);
        let (cl, _) = cut.process_stereo(sample, sample, 1.0, 0.0);
        assert!((fl - fr).abs() < 1e-6, "center balance must keep L == R");
        if i >= 512 {
            rms_in += (sample as f64) * (sample as f64);
            rms_flat += (fl as f64) * (fl as f64);
            rms_boost += (bl as f64) * (bl as f64);
            rms_cut += (cl as f64) * (cl as f64);
        }
    }

    let unity_ratio = (rms_flat / rms_in).sqrt();
    assert!(
        (unity_ratio - 1.0).abs() < 1e-4,
        "flat EQ should preserve unity gain, got {unity_ratio}"
    );

    let boost_ratio = (rms_boost / rms_flat).sqrt();
    // +9 dB is ~2.818x amplitude
    assert!(
        boost_ratio > 2.2 && boost_ratio < 3.4,
        "unexpected 1kHz boost ratio: {boost_ratio}"
    );

    let cut_ratio = (rms_cut / rms_flat).sqrt();
    // -9 dB is ~0.355x amplitude
    assert!(
        cut_ratio > 0.28 && cut_ratio < 0.45,
        "unexpected 1kHz cut ratio: {cut_ratio}"
    );
}

#[test]
fn eq_bypass_ignores_preamp_and_band_boosts() {
    let mut eq = Equalizer::new(48000.0);
    eq.set_settings(EqSettings {
        enabled: false,
        preamp_db: 12.0,
        bands_db: [12.0; 10],
    });
    let (l, r) = eq.process_stereo(0.25, -0.4, 1.0, 0.0);
    assert!((l - 0.25).abs() < 1e-6);
    assert!((r + 0.4).abs() < 1e-6);
}

#[test]
fn balance_panning_attenuates_opposite_channel() {
    let mut eq = Equalizer::new(48000.0);

    // Full left (-1.0): left intact, right silenced
    let (l, r) = eq.process_stereo(0.5, 0.5, 1.0, -1.0);
    assert!((l - 0.5).abs() < 1e-6, "full left L={l}");
    assert!(r.abs() < 1e-6, "full left R={r}");

    // Full right (+1.0): left silenced, right intact
    let (l, r) = eq.process_stereo(0.5, 0.5, 1.0, 1.0);
    assert!(l.abs() < 1e-6, "full right L={l}");
    assert!((r - 0.5).abs() < 1e-6, "full right R={r}");

    // Half right (+0.5): left halved, right intact
    let (l, r) = eq.process_stereo(0.4, 0.4, 1.0, 0.5);
    assert!((l - 0.2).abs() < 1e-6, "half right L={l}");
    assert!((r - 0.4).abs() < 1e-6, "half right R={r}");

    // Half volume + center balance
    let (l, r) = eq.process_stereo(0.6, -0.6, 0.5, 0.0);
    assert!((l - 0.3).abs() < 1e-6);
    assert!((r + 0.3).abs() < 1e-6);
}

#[test]
fn soft_clip_enforces_strict_unit_ceiling_and_smooth_knee() {
    let mut eq = Equalizer::new(48000.0);
    eq.set_settings(EqSettings {
        enabled: true,
        preamp_db: 12.0,
        bands_db: [0.0; 10],
    });

    // Extreme overdrive stays finite and strictly within (-1.0, 1.0)
    for &inp in &[0.95_f32, 1.5, 5.0, 50.0, -0.95, -2.5, -50.0] {
        let (l, r) = eq.process_stereo(inp, -inp, 1.0, 0.0);
        assert!(l.is_finite() && r.is_finite());
        assert!(l.abs() < 1.0 && l.abs() > 0.9, "expected clipped peak for {inp}, got {l}");
        assert!(r.abs() < 1.0 && r.abs() > 0.9, "expected clipped peak for {inp}, got {r}");
        assert_eq!(l.signum(), inp.signum());
    }

    // Continuity and monotonicity across the 0.90 knee with unity EQ
    let mut flat = Equalizer::new(48000.0);
    let mut prev = 0.0_f32;
    for step in 1..=200 {
        let x = step as f32 * 0.01;
        let (y, _) = flat.process_stereo(x, x, 1.0, 0.0);
        assert!(y >= prev, "soft clipper must be monotonic: prev={prev} y={y} at x={x}");
        assert!(y < 1.0, "soft clipper must stay below 1.0 at x={x}, got {y}");
        prev = y;
    }

    // Non-finite input produces 0.0 instead of NaN
    let (l, r) = flat.process_stereo(f32::NAN, f32::INFINITY, 1.0, 0.0);
    assert_eq!(l, 0.0);
    assert_eq!(r, 0.0);
}

#[test]
fn replaygain_normalization_applies_and_toggles_cleanly() {
    let mut eq = Equalizer::new(48000.0);
    assert!(eq.normalize_enabled(), "normalize must default to true");
    assert_eq!(eq.track_gain_db(), None);
    assert!((eq.effective_normalize_gain() - 1.0).abs() < 1e-6);

    // -6.02 dB should halve amplitude
    eq.set_track_gain_db(Some(-6.0206));
    let (l, r) = eq.process_stereo(0.4, -0.4, 1.0, 0.0);
    assert!((l - 0.2).abs() < 1e-3, "expected ~0.2 after -6 dB, got {l}");
    assert!((r + 0.2).abs() < 1e-3, "expected ~-0.2 after -6 dB, got {r}");

    // Turning normalize off bypasses track_gain_db completely
    eq.set_normalize(false);
    let (l2, _) = eq.process_stereo(0.4, 0.4, 1.0, 0.0);
    assert!((l2 - 0.4).abs() < 1e-5, "expected unity when normalize=false, got {l2}");

    // Turning normalize back on re-applies +6.02 dB (~2x)
    eq.set_normalize(true);
    eq.set_track_gain_db(Some(6.0206));
    let (l3, _) = eq.process_stereo(0.2, 0.2, 1.0, 0.0);
    assert!((l3 - 0.4).abs() < 1e-3, "expected ~0.4 after +6 dB, got {l3}");

    // SharedAudioBus and ExternalPcmSink defaults and toggles
    let defaults = SharedDspParams::default();
    assert!(defaults.normalize);
    assert_eq!(defaults.track_gain_db, None);

    let bus = SharedAudioBus::new();
    assert!(bus.normalize());
    bus.set_normalize(false);
    assert!(!bus.normalize());
    bus.set_track_gain_db(Some(-4.5));
    assert_eq!(bus.track_gain_db(), Some(-4.5));
    bus.set_track_gain_db(Some(f32::NAN));
    assert_eq!(bus.track_gain_db(), None);

    let sink = ExternalPcmSink::new(bus);
    assert!(!sink.is_active(), "new ExternalPcmSink should start inactive");
}

#[test]
fn fft_peaks_accurately_for_440hz_and_1khz_tones() {
    let sr = 48000.0_f32;

    // Helper: compute exact expected logarithmic bar index matching fft.rs
    let expected_bar = |freq_hz: f32| -> usize {
        let min_hz = 50.0_f32;
        let max_hz = (sr * 0.45).min(16000.0);
        let frac = (freq_hz / min_hz).ln() / (max_hz / min_hz).ln();
        ((frac * NUM_BARS as f32).floor() as usize).min(NUM_BARS - 1)
    };

    // 440 Hz tone
    let mut analyzer_440 = SpectrumAnalyzer::new();
    for i in 0..FFT_SIZE * 2 {
        let sample = 0.8 * (2.0 * PI * 440.0 * (i as f32) / sr).sin();
        analyzer_440.push_mono(sample);
    }
    analyzer_440.analyze(sr);
    let (peak_440, val_440) = analyzer_440
        .bars
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .unwrap();
    let exp_440 = expected_bar(440.0);
    assert!(
        peak_440.abs_diff(exp_440) <= 1,
        "440 Hz peaked at bar {peak_440}, expected near {exp_440} (val={val_440})"
    );
    assert!(*val_440 > 0.5, "expected strong 440 Hz magnitude, got {val_440}");

    // 1 kHz tone
    let mut analyzer_1k = SpectrumAnalyzer::new();
    for i in 0..FFT_SIZE * 2 {
        let sample = 0.8 * (2.0 * PI * 1000.0 * (i as f32) / sr).sin();
        analyzer_1k.push_mono(sample);
    }
    analyzer_1k.analyze(sr);
    let (peak_1k, val_1k) = analyzer_1k
        .bars
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .unwrap();
    let exp_1k = expected_bar(1000.0);
    assert!(
        peak_1k.abs_diff(exp_1k) <= 1,
        "1 kHz peaked at bar {peak_1k}, expected near {exp_1k} (val={val_1k})"
    );
    assert!(*val_1k > 0.5, "expected strong 1 kHz magnitude, got {val_1k}");
    assert!(peak_1k > peak_440, "1 kHz bar ({peak_1k}) must be higher than 440 Hz bar ({peak_440})");

    // Decay idle brings bars cleanly back to zero
    for _ in 0..40 {
        analyzer_1k.decay_idle();
    }
    assert!(
        analyzer_1k.bars.iter().all(|&v| v == 0.0),
        "bars should decay to zero when idle"
    );
}

#[test]
fn wav_in_memory_cursor_decode_roundtrip_and_seek() {
    let sample_rate = 44100_u32;
    let num_frames = 22050_usize; // 0.5 seconds
    let wav_bytes = synthesize_stereo_wav(sample_rate, num_frames, 440.0, 880.0, 0.5);

    let cursor = Cursor::new(wav_bytes.clone());
    let mut stream =
        DecodedStream::open_reader(Box::new(cursor), Some("wav")).expect("open in-memory WAV");

    assert_eq!(stream.meta.codec_name, "PCM");
    assert_eq!(stream.meta.sample_rate, sample_rate);
    assert_eq!(stream.meta.channels, 2);
    assert!(
        (stream.meta.duration_secs - 0.5).abs() < 0.01,
        "unexpected duration: {}",
        stream.meta.duration_secs
    );

    let mut all_samples = Vec::new();
    let mut frame_buf = Vec::new();
    while stream
        .next_stereo_frame(&mut frame_buf)
        .expect("decode WAV frame")
    {
        all_samples.extend_from_slice(&frame_buf);
    }

    let decoded_frames = all_samples.len() / 2;
    assert_eq!(
        decoded_frames, num_frames,
        "decoded frame count mismatch: got {decoded_frames}, expected {num_frames}"
    );

    // Compare decoded L (440 Hz) and R (880 Hz) against exact generated waveforms
    let mut max_err_l = 0.0_f32;
    let mut max_err_r = 0.0_f32;
    for i in 0..decoded_frames {
        let t = i as f32 / sample_rate as f32;
        let exp_l = 0.5 * (2.0 * PI * 440.0 * t).sin();
        let exp_r = 0.5 * (2.0 * PI * 880.0 * t).sin();
        max_err_l = max_err_l.max((all_samples[i * 2] - exp_l).abs());
        max_err_r = max_err_r.max((all_samples[i * 2 + 1] - exp_r).abs());
    }
    // 16-bit quantization error is <= 1/32768 (~3.1e-5)
    assert!(max_err_l < 1e-3, "left channel roundtrip error too high: {max_err_l}");
    assert!(max_err_r < 1e-3, "right channel roundtrip error too high: {max_err_r}");

    // Also verify open_bytes without extension hint (magic-byte probing) and seek_secs
    let mut stream2 = DecodedStream::open_bytes(wav_bytes, None).expect("open_bytes auto-probe");
    stream2.seek_secs(0.25).expect("seek to midpoint");
    let mut after_seek = Vec::new();
    assert!(stream2.next_stereo_frame(&mut after_seek).expect("decode after seek"));
    assert!(!after_seek.is_empty());
}

#[test]
fn replaygain_tag_parsing_handles_standard_and_edge_inputs() {
    assert_eq!(parse_replaygain_db("-6.42 dB"), Some(-6.42));
    assert_eq!(parse_replaygain_db("+2.5 DB"), Some(2.5));
    assert_eq!(parse_replaygain_db("  -3.125  "), Some(-3.125));
    assert_eq!(parse_replaygain_db("-50.0 dB"), Some(-24.0));
    assert_eq!(parse_replaygain_db("+40.0 dB"), Some(24.0));
    assert_eq!(parse_replaygain_db(""), None);
    assert_eq!(parse_replaygain_db("NaN dB"), None);
    assert_eq!(parse_replaygain_db("invalid"), None);
}

#[test]
fn os_media_controls_headless_fallback_never_panics() {
    let mut ctrl = OsMediaControls::disabled();
    assert!(!ctrl.is_active());
    assert!(ctrl.poll_events().is_empty());
    ctrl.set_metadata(&MediaTrackMeta {
        title: "Test Track".to_string(),
        artist: "Test Artist".to_string(),
        album: "Test Album".to_string(),
        cover_url: None,
        duration_secs: Some(180.0),
    });
    ctrl.set_playback(PlayState::Playing, Some(12.5));
    ctrl.set_playback(PlayState::Paused, Some(12.5));
    ctrl.set_playback(PlayState::Stopped, None);
    ctrl.detach();

    // On Windows, new(None) stays safely inactive without panicking
    #[cfg(target_os = "windows")]
    {
        let mut win_no_hwnd = OsMediaControls::new(None);
        assert!(!win_no_hwnd.is_active());
        assert!(win_no_hwnd.poll_events().is_empty());
        win_no_hwnd.set_playback(PlayState::Stopped, None);
    }
}

#[test]
fn mono_downmix_sums_channels_before_balance_and_volume() {
    let mut eq = Equalizer::new(48000.0);
    assert!(!eq.mono(), "mono must default to false");

    // Stereo passthrough keeps L and R distinct
    let (sl, sr) = eq.process_stereo(0.8, -0.2, 1.0, 0.0);
    assert!((sl - 0.8).abs() < 1e-6);
    assert!((sr + 0.2).abs() < 1e-6);

    // Mono enabled: exact (l + r) * 0.5 on both channels with center balance
    eq.set_mono(true);
    assert!(eq.mono());
    let (ml, mr) = eq.process_stereo(0.8, -0.2, 1.0, 0.0);
    assert!((ml - 0.3).abs() < 1e-6, "mono center L={ml}");
    assert!((mr - 0.3).abs() < 1e-6, "mono center R={mr}");

    // Mono + full left balance (-1.0): summed signal panned left, right silenced
    let (ml, mr) = eq.process_stereo(0.8, 0.2, 1.0, -1.0);
    assert!((ml - 0.5).abs() < 1e-6, "mono full left L={ml}");
    assert!(mr.abs() < 1e-6, "mono full left R={mr}");

    // Mono + full right balance (+1.0): summed signal panned right, left silenced
    let (ml, mr) = eq.process_stereo(0.8, 0.2, 1.0, 1.0);
    assert!(ml.abs() < 1e-6, "mono full right L={ml}");
    assert!((mr - 0.5).abs() < 1e-6, "mono full right R={mr}");

    // Mono + half right balance (+0.5) + half volume (0.5):
    // m = (0.8 + 0.0) * 0.5 = 0.4; l_gain = 0.25 -> 0.1, r_gain = 0.5 -> 0.2
    let (ml, mr) = eq.process_stereo(0.8, 0.0, 0.5, 0.5);
    assert!((ml - 0.1).abs() < 1e-6, "mono half right L={ml}");
    assert!((mr - 0.2).abs() < 1e-6, "mono half right R={mr}");

    // Turning mono back off restores stereo separation
    eq.set_mono(false);
    let (sl2, sr2) = eq.process_stereo(0.7, -0.3, 1.0, 0.0);
    assert!((sl2 - 0.7).abs() < 1e-6);
    assert!((sr2 + 0.3).abs() < 1e-6);

    // Verify defaults and bus/engine plumbing
    assert!(!SharedDspParams::default().mono);
    assert!(!DspParams::default().mono);
    assert!(!AudioSnapshot::default().mono);

    let bus = SharedAudioBus::new();
    assert!(!bus.mono());
    bus.set_mono(true);
    assert!(bus.mono());
    assert!(bus.dsp_snapshot().mono);
    bus.set_mono(false);
    assert!(!bus.mono());
}

#[test]
fn shared_audio_bus_push_vis_samples_analyzes_1khz_and_clear_vis_resets() {
    let bus = SharedAudioBus::new();

    // Edge cases: empty / zero channels are safe no-ops
    bus.push_vis_samples(&[], 2);
    bus.push_vis_samples(&[0.5, -0.5], 0);
    assert!(!bus.vis_snapshot().active);

    // Feed 1024 stereo frames of a 1 kHz sine wave at 48 kHz
    let sr = 48000.0_f32;
    let frames = FFT_SIZE * 2;
    let mut interleaved = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let sample = 0.8 * (2.0 * PI * 1000.0 * (i as f32) / sr).sin();
        interleaved.push(sample);
        interleaved.push(sample);
    }

    bus.push_vis_samples(&interleaved, 2);
    let vis = bus.vis_snapshot();
    assert!(vis.active, "push_vis_samples must activate live visualizer");

    let (peak_bar, peak_val) = vis
        .spectrum_bars
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .unwrap();
    assert!(
        *peak_val > 0.4,
        "expected strong 1 kHz bar magnitude, got {peak_val} at bar {peak_bar}"
    );
    assert!(
        vis.spectrum_peaks[peak_bar] >= *peak_val && vis.spectrum_peaks[peak_bar] > 0.4,
        "expected non-zero peak hold matching bar {peak_bar}, got {}",
        vis.spectrum_peaks[peak_bar]
    );

    let max_osc = vis
        .oscilloscope
        .iter()
        .fold(0.0_f32, |acc, &v| acc.max(v.abs()));
    assert!(
        max_osc > 0.5,
        "expected non-zero oscilloscope waveform for 1 kHz sine, got max={max_osc}"
    );

    // decay_vis smoothly decays bars, peaks, and oscilloscope to zero when idle
    for _ in 0..50 {
        bus.decay_vis();
    }
    let decayed = bus.vis_snapshot();
    assert!(decayed.spectrum_bars.iter().all(|&v| v == 0.0));
    assert!(decayed.spectrum_peaks.iter().all(|&v| v == 0.0));
    assert!(decayed.oscilloscope.iter().all(|&v| v == 0.0));

    // Re-push mono (1-channel) 1 kHz tone and verify clear_vis resets immediately
    let mono_1k: Vec<f32> = (0..frames)
        .map(|i| 0.75 * (2.0 * PI * 1000.0 * (i as f32) / sr).sin())
        .collect();
    bus.push_vis_samples(&mono_1k, 1);
    assert!(bus.vis_snapshot().spectrum_bars.iter().any(|&v| v > 0.4));

    // clear_vis resets bars, peaks, oscilloscope, and active flag cleanly to zero
    bus.clear_vis();
    let cleared = bus.vis_snapshot();
    assert!(!cleared.active);
    assert!(cleared.spectrum_bars.iter().all(|&v| v == 0.0));
    assert!(cleared.spectrum_peaks.iter().all(|&v| v == 0.0));
    assert!(cleared.oscilloscope.iter().all(|&v| v == 0.0));
}

#[test]
fn external_vis_pid_and_engine_drop_teardown_cleanly_without_hanging() {
    use std::time::{Duration, Instant};

    let engine = AudioEngine::start();
    assert!(!engine.mono());
    assert!(!engine.snapshot().mono);
    engine.set_mono(true);
    assert!(engine.mono());
    assert!(engine.snapshot().mono);
    assert!(engine.shared_bus().mono());

    assert_eq!(engine.external_vis_pid(), None);

    // Target current process PID, verify idempotent repeat call and fast teardown on None
    let pid = std::process::id();
    engine.set_external_vis_pid(Some(pid));
    assert_eq!(engine.external_vis_pid(), Some(pid));
    engine.set_external_vis_pid(Some(pid)); // idempotent
    std::thread::sleep(Duration::from_millis(60));

    let t0 = Instant::now();
    engine.set_external_vis_pid(None);
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "set_external_vis_pid(None) took too long: {:?}",
        t0.elapsed()
    );
    assert_eq!(engine.external_vis_pid(), None);
    assert!(!engine.shared_bus().vis_snapshot().active);

    // Restart tap and verify Drop cleans up promptly without hanging
    engine.set_external_vis_pid(Some(pid));
    std::thread::sleep(Duration::from_millis(40));

    let t1 = Instant::now();
    drop(engine);
    assert!(
        t1.elapsed() < Duration::from_secs(2),
        "AudioEngine::drop took too long: {:?}",
        t1.elapsed()
    );
}

#[test]
fn set_external_vis_pid_none_when_inactive_preserves_shared_bus_vis() {
    let engine = AudioEngine::start();
    assert_eq!(engine.external_vis_pid(), None);

    // Populate SharedAudioBus with a 1 kHz sine wave (as YouTube or legacy librespot would).
    let sr = 48000.0_f32;
    let frames = FFT_SIZE * 2;
    let mut interleaved = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let sample = 0.8 * (2.0 * PI * 1000.0 * (i as f32) / sr).sin();
        interleaved.push(sample);
        interleaved.push(sample);
    }
    let bus = engine.shared_bus();
    bus.push_vis_samples(&interleaved, 2);

    let before = bus.vis_snapshot();
    assert!(before.active);
    assert!(
        before.spectrum_bars.iter().any(|&v| v > 0.4),
        "expected strong 1 kHz bar before None no-op"
    );

    // Calling set_external_vis_pid(None) or Some(0) while already None must NOT wipe vis state.
    engine.set_external_vis_pid(None);
    engine.set_external_vis_pid(Some(0));
    engine.set_external_vis_pid(None);

    let after = bus.vis_snapshot();
    assert!(after.active, "None -> None must not clear active vis");
    assert_eq!(after.spectrum_bars, before.spectrum_bars);
    assert_eq!(after.spectrum_peaks, before.spectrum_peaks);
    assert_eq!(after.oscilloscope, before.oscilloscope);

    // Transitioning from an active PID back to None must still clear vis state cleanly.
    engine.set_external_vis_pid(Some(std::process::id()));
    std::thread::sleep(std::time::Duration::from_millis(30));
    engine.set_external_vis_pid(None);
    let cleared = bus.vis_snapshot();
    assert!(!cleared.active);
    assert!(cleared.spectrum_bars.iter().all(|&v| v == 0.0));
    assert!(cleared.spectrum_peaks.iter().all(|&v| v == 0.0));
    assert!(cleared.oscilloscope.iter().all(|&v| v == 0.0));
}

#[test]
fn fft_2048_separates_bass_bars_and_enforces_monotonic_bin_spans() {
    assert_eq!(FFT_SIZE, 2048);

    // Every bar across common sample rates must have strictly increasing, non-overlapping bins
    for &sr in &[32000.0_f32, 44100.0, 48000.0, 96000.0] {
        let spans = bar_bin_spans(sr);
        for b in 0..NUM_BARS {
            let (b0, b1) = spans[b];
            assert!(
                b0 >= 1 && b1 > b0 && b1 <= FFT_SIZE / 2,
                "invalid bin span [{b0}, {b1}) at sr={sr} bar={b}"
            );
            if b + 1 < NUM_BARS {
                let (next_b0, _) = spans[b + 1];
                assert!(
                    b0 < next_b0 && b1 <= next_b0,
                    "bars {b} and {} overlap or share bin0 at sr={sr}: [{b0},{b1}) vs {next_b0}",
                    b + 1
                );
            }
        }
    }

    // 60 Hz vs 120 Hz vs 220 Hz sine waves must peak in distinct, ascending bass bars
    let amp = 0.70795_f32; // -3 dBFS
    for &sr in &[44100.0_f32, 48000.0] {
        let analyze_tone = |freq_hz: f32| -> (usize, [f32; NUM_BARS]) {
            let mut analyzer = SpectrumAnalyzer::new();
            for frame in 0..3 {
                for i in 0..FFT_SIZE {
                    let idx = (frame * FFT_SIZE + i) as f32;
                    let s = amp * (2.0 * PI * freq_hz * idx / sr).sin();
                    analyzer.push_mono(s);
                }
                analyzer.analyze(sr);
            }
            let (peak_bar, _) = analyzer
                .bars
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .unwrap();
            (peak_bar, analyzer.bars)
        };

        let (bar_60, bars_60) = analyze_tone(60.0);
        let (bar_120, _) = analyze_tone(120.0);
        let (bar_220, _) = analyze_tone(220.0);

        assert!(
            bar_60 < bar_120 && bar_120 < bar_220,
            "expected distinct ascending bass bars at {sr} Hz: 60Hz->{bar_60}, 120Hz->{bar_120}, 220Hz->{bar_220}"
        );
        // Verify bass bars 0..5 are NOT cloned identical heights on a 60 Hz tone
        let min_bass = bars_60[0..5]
            .iter()
            .copied()
            .fold(f32::INFINITY, f32::min);
        let max_bass = bars_60[0..5]
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            (max_bass - min_bass) > 0.35,
            "bass bars 0..5 should separate sharply on 60 Hz at {sr} Hz, got {:?}",
            &bars_60[0..5]
        );
    }
}

#[test]
fn fft_full_scale_tones_punch_into_red_zone_with_tilt_and_gravity_peaks() {
    let sr = 48000.0_f32;

    let run_tone = |freq_hz: f32, amp: f32| -> (SpectrumAnalyzer, usize, f32) {
        let mut analyzer = SpectrumAnalyzer::new();
        for frame in 0..3 {
            for i in 0..FFT_SIZE {
                let idx = (frame * FFT_SIZE + i) as f32;
                let s = amp * (2.0 * PI * freq_hz * idx / sr).sin();
                analyzer.push_mono(s);
            }
            analyzer.analyze(sr);
        }
        let (bar, &val) = analyzer
            .bars
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap();
        (analyzer, bar, val)
    };

    // Full-scale 0 dBFS and -3 dBFS tones punch above 0.85 (Winamp orange/red top zone)
    for &(freq, amp, label) in &[
        (120.0_f32, 1.0_f32, "120 Hz 0 dBFS"),
        (120.0_f32, 0.70795_f32, "120 Hz -3 dBFS"),
        (1000.0_f32, 1.0_f32, "1 kHz 0 dBFS"),
        (1000.0_f32, 0.70795_f32, "1 kHz -3 dBFS"),
        (4000.0_f32, 0.70795_f32, "4 kHz -3 dBFS"),
    ] {
        let (_, bar, val) = run_tone(freq, amp);
        assert!(
            val > 0.85,
            "{label} should punch above 0.85 into red zone, got {val} at bar {bar}"
        );
    }

    // Perceptual high-frequency tilt (+2.2 dB/oct above 250 Hz) lifts 4 kHz over 120 Hz at equal -18 dBFS
    let (_, _, val_120_quiet) = run_tone(120.0, 0.12589);
    let (_, _, val_4k_quiet) = run_tone(4000.0, 0.12589);
    assert!(
        val_4k_quiet > val_120_quiet + 0.08,
        "expected +2.2 dB/oct tilt to lift 4 kHz ({val_4k_quiet}) above 120 Hz ({val_120_quiet})"
    );

    // Parabolic gravity peak hold: short hold, then accelerating drop, then clean zero
    let (mut analyzer, peak_bar, initial_bar) = run_tone(1000.0, 1.0);
    let initial_peak = analyzer.peaks[peak_bar];
    assert!(initial_peak >= initial_bar && initial_peak > 0.85);

    // Hold frames: bar drops quickly while peak hovers at initial_peak
    analyzer.decay_idle();
    assert!(
        analyzer.bars[peak_bar] < initial_bar * 0.80,
        "bar should fall snappily on first decay frame"
    );
    assert!(
        (analyzer.peaks[peak_bar] - initial_peak).abs() < 1e-6,
        "peak dot should hold briefly before gravity drop"
    );

    // Finish remaining hold frames and observe accelerating downward velocity
    for _ in 0..3 {
        analyzer.decay_idle();
    }
    let p_before = analyzer.peaks[peak_bar];
    analyzer.decay_idle();
    let p_fall_1 = analyzer.peaks[peak_bar];
    analyzer.decay_idle();
    let p_fall_2 = analyzer.peaks[peak_bar];
    let drop_1 = p_before - p_fall_1;
    let drop_2 = p_fall_1 - p_fall_2;
    assert!(
        drop_1 > 0.0 && drop_2 > drop_1,
        "peak dot must accelerate parabolically downward: drop_1={drop_1}, drop_2={drop_2}"
    );

    // Decay to complete silence within 30 frames
    for _ in 0..25 {
        analyzer.decay_idle();
    }
    assert!(analyzer.bars.iter().all(|&v| v == 0.0));
    assert!(analyzer.peaks.iter().all(|&v| v == 0.0));
}

#[test]
fn pre_volume_dsp_and_external_vis_volume_compensation_preserve_full_scale_levels() {
    // 1. Pre-volume visualizer tap in Equalizer::process_stereo_with_vis
    let mut eq_full = Equalizer::new(48000.0);
    let mut eq_quarter = Equalizer::new(48000.0);
    let mut eq_muted = Equalizer::new(48000.0);

    let ((l_full, r_full), vis_full) = eq_full.process_stereo_with_vis(0.7, 0.5, 1.0, 0.0);
    let ((l_q, r_q), vis_q) = eq_quarter.process_stereo_with_vis(0.7, 0.5, 0.25, -0.5);
    let ((l_m, r_m), vis_m) = eq_muted.process_stereo_with_vis(0.7, 0.5, 0.0, 0.0);

    assert!((l_full - 0.7).abs() < 1e-6 && (r_full - 0.5).abs() < 1e-6);
    assert!((l_q - 0.175).abs() < 1e-6 && (r_q - 0.0625).abs() < 1e-6);
    assert_eq!(l_m, 0.0);
    assert_eq!(r_m, 0.0);
    // Visualizer tap stays identical across 100%, 25% panned, and 0% muted volume
    assert!((vis_full - 0.6).abs() < 1e-6);
    assert!((vis_q - vis_full).abs() < 1e-6);
    assert!((vis_m - vis_full).abs() < 1e-6);

    // 2. Compensation gain curve invariants
    assert!((external_vis_gain_for_volume(1.0) - 1.0).abs() < 1e-6);
    assert!((external_vis_gain_for_volume(0.25) - 4.0).abs() < 1e-6);
    assert!((external_vis_gain_for_volume(0.10) - 8.0).abs() < 1e-6);
    assert!((external_vis_gain_for_volume(0.05) - 8.0).abs() < 1e-6);
    assert!((external_vis_gain_for_volume(0.005) - 1.0).abs() < 1e-6);
    assert!((external_vis_gain_for_volume(0.0) - 1.0).abs() < 1e-6);

    // 3. SharedAudioBus & AudioEngine external vis volume compensation on a 25%-volume tone
    let sr = 48000_u32;
    let make_stereo_sine = |amp: f32, offset: usize, frames: usize| -> Vec<f32> {
        let mut buf = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let s = amp * (2.0 * PI * 1000.0 * ((offset + i) as f32) / sr as f32).sin();
            buf.push(s);
            buf.push(s);
        }
        buf
    };

    let bus_full = SharedAudioBus::new();
    let bus_uncomp = SharedAudioBus::new();
    let engine = AudioEngine::start();
    assert!((engine.external_vis_volume() - 1.0).abs() < 1e-6);
    engine.set_external_vis_volume(0.25);
    assert!((engine.external_vis_volume() - 0.25).abs() < 1e-6);
    let bus_comp = engine.shared_bus();
    assert!((bus_comp.external_vis_volume() - 0.25).abs() < 1e-6);

    // Feed 3 analysis hops of full-scale (0.8) vs 25%-scaled (0.2) 1 kHz stereo sine
    for hop in 0..3 {
        let full_chunk = make_stereo_sine(0.8, hop * FFT_SIZE, FFT_SIZE);
        let quarter_chunk = make_stereo_sine(0.2, hop * FFT_SIZE, FFT_SIZE);
        bus_full.push_vis_samples_with_rate(&full_chunk, 2, sr);
        bus_uncomp.push_vis_samples_with_rate(&quarter_chunk, 2, sr);
        bus_comp.push_vis_samples_with_rate(&quarter_chunk, 2, sr);
    }

    let vis_full_snap = bus_full.vis_snapshot();
    let vis_uncomp_snap = bus_uncomp.vis_snapshot();
    let vis_comp_snap = bus_comp.vis_snapshot();

    let (peak_bar, &full_peak) = vis_full_snap
        .spectrum_bars
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .unwrap();
    let uncomp_val = vis_uncomp_snap.spectrum_bars[peak_bar];
    let comp_val = vis_comp_snap.spectrum_bars[peak_bar];

    assert!(full_peak > 0.85, "full-scale 1 kHz bar expected > 0.85, got {full_peak}");
    assert!(
        comp_val > 0.85,
        "compensated 25%-volume bar expected > 0.85, got {comp_val}"
    );
    assert!(
        (comp_val - full_peak).abs() < 1e-3,
        "compensated bar ({comp_val}) must match full-scale ({full_peak})"
    );
    assert!(
        comp_val > uncomp_val + 0.15,
        "compensated bar ({comp_val}) must lift significantly above uncompensated 25% bar ({uncomp_val})"
    );

    // Muted (< 0.01) reads natural silence without boosting noise floor
    let bus_mute = SharedAudioBus::new();
    bus_mute.set_external_vis_volume(0.005);
    let tiny_noise = make_stereo_sine(0.001, 0, FFT_SIZE);
    bus_mute.push_vis_samples_with_rate(&tiny_noise, 2, sr);
    assert!(
        bus_mute.vis_snapshot().spectrum_bars.iter().all(|&v| v == 0.0),
        "volume < 0.01 must not boost near-silent signal"
    );
}

#[test]
fn output_device_api_matching_normalization_and_selection_roundtrip() {
    let devices = vec![
        "Speakers (Realtek High Definition Audio)".to_string(),
        "Headphones (USB DAC)".to_string(),
    ];

    assert_eq!(
        astoria_audio::resolve_preferred_device_name(
            &devices,
            Some("Headphones (USB DAC)")
        ),
        Some("Headphones (USB DAC)")
    );
    assert_eq!(
        astoria_audio::resolve_preferred_device_name(
            &devices,
            Some("  headphones (usb dac) ")
        ),
        Some("Headphones (USB DAC)")
    );
    assert_eq!(
        astoria_audio::resolve_preferred_device_name(&devices, Some("Unplugged HDMI Monitor")),
        None,
        "missing saved device must fall back cleanly to system default (None)"
    );
    assert_eq!(
        astoria_audio::resolve_preferred_device_name(&devices, Some("   ")),
        None
    );
    assert_eq!(
        astoria_audio::resolve_preferred_device_name(&devices, None),
        None
    );

    // Host enumeration must never panic and must return unique, non-empty names.
    let enumerated = astoria_audio::list_output_devices();
    let mut seen = std::collections::HashSet::new();
    for name in &enumerated {
        assert!(!name.trim().is_empty());
        assert!(seen.insert(name.as_str()), "duplicate device name: {name}");
    }
    let _default_name = astoria_audio::default_output_device_name();

    let engine = AudioEngine::start();
    assert_eq!(engine.active_output_device(), None);
    assert_eq!(engine.list_output_devices(), enumerated);

    engine.set_output_device(Some("  Headphones (USB DAC)  ".to_string()));
    assert_eq!(
        engine.active_output_device().as_deref(),
        Some("Headphones (USB DAC)")
    );
    assert_eq!(
        engine.shared_bus().output_device().as_deref(),
        Some("Headphones (USB DAC)")
    );

    // Blank/whitespace input resets cleanly to System Default (None).
    engine.set_output_device(Some("   ".to_string()));
    assert_eq!(engine.active_output_device(), None);
    assert_eq!(engine.shared_bus().output_device(), None);
}

#[test]
fn audio_engine_lazy_worker_and_idle_buffer_release() {
    let engine = AudioEngine::start();
    // Idle engine (e.g. when Soloist handles playback) must not spawn local worker thread.
    assert!(
        !engine.has_active_local_worker(),
        "local audio worker thread must remain unspawned until load_file()"
    );

    // Configuring DSP & output device before any local file stays lazy and syncs SharedAudioBus.
    engine.set_volume(0.65);
    engine.set_balance(-0.2);
    engine.set_mono(true);
    engine.set_normalize(false);
    engine.set_output_device(Some("Missing Test Device".to_string()));
    assert!(!engine.has_active_local_worker());
    assert!(engine.snapshot().mono);
    assert!((engine.shared_bus().dsp_snapshot().volume - 0.65).abs() < 1e-6);

    // SharedAudioBus allocates its FFT lazily on first samples and releases on clear_vis().
    let bus = engine.shared_bus();
    assert!(!bus.has_vis_analyzer_allocated());
    let tone = vec![0.5_f32; FFT_SIZE * 2];
    bus.push_vis_samples_with_rate(&tone, 2, 48000);
    assert!(bus.has_vis_analyzer_allocated());
    bus.clear_vis();
    assert!(!bus.has_vis_analyzer_allocated());

    // Idle ExternalPcmSink holds 0 scratch/FFT bytes until playback starts, and boxes its FFT
    // so its inline struct footprint stays compact when idle.
    assert!(
        std::mem::size_of::<ExternalPcmSink>() < 4096,
        "ExternalPcmSink should box SpectrumAnalyzer when idle (got {} B)",
        std::mem::size_of::<ExternalPcmSink>()
    );
    let mut pcm_sink = ExternalPcmSink::new(bus);
    assert_eq!(pcm_sink.scratch_allocated_bytes(), 0);
    pcm_sink.stop();
    assert_eq!(pcm_sink.scratch_allocated_bytes(), 0);

    // Embedded cover art helper returns None cleanly for WAVs without art or missing files.
    let tmp_wav = std::env::temp_dir().join(format!(
        "astoria_cover_probe_test_{}.wav",
        std::process::id()
    ));
    let wav = synthesize_stereo_wav(44100, 4096, 440.0, 440.0, 0.5);
    std::fs::write(&tmp_wav, &wav).expect("write temp wav");
    assert_eq!(astoria_audio::extract_embedded_cover_art(&tmp_wav), None);
    let _ = std::fs::remove_file(&tmp_wav);
    assert_eq!(
        astoria_audio::extract_embedded_cover_art(std::path::Path::new(
            "nonexistent_astoria_audio_file.flac"
        )),
        None
    );

    // DecodedStream releases its symphonia scratch buffer cleanly and resumes seamlessly.
    let mut dec = DecodedStream::open_bytes(wav, Some("wav")).expect("open wav");
    assert!(!dec.has_scratch_buffer());
    let mut frame = Vec::new();
    assert!(dec.next_stereo_frame(&mut frame).expect("decode first frame"));
    assert!(!frame.is_empty());
    assert!(dec.has_scratch_buffer());

    dec.release_scratch_buffers();
    assert!(!dec.has_scratch_buffer());

    assert!(dec.next_stereo_frame(&mut frame).expect("decode after release"));
    assert!(!frame.is_empty());
    assert!(dec.has_scratch_buffer());
}

#[test]
fn loopback_vis_agc_recovers_low_volume_audio_and_keeps_silence_flat() {
    let bus = SharedAudioBus::new();
    bus.set_external_vis_volume(0.35);

    // Simulate Soloist cubic/dB low-volume output (~-30 dBFS, amp = 0.03) with bass + mid + high tones.
    let sr = 48000.0_f32;
    let mut quiet_stereo = Vec::with_capacity(FFT_SIZE * 4);
    for i in 0..(FFT_SIZE * 2) {
        let t = i as f32 / sr;
        let s = 0.014 * (2.0 * PI * 90.0 * t).sin()
            + 0.012 * (2.0 * PI * 650.0 * t).sin()
            + 0.010 * (2.0 * PI * 4200.0 * t).sin();
        quiet_stereo.push(s);
        quiet_stereo.push(s);
    }
    bus.push_vis_samples_with_rate(&quiet_stereo, 2, 48000);
    let snap = bus.vis_snapshot();
    let max_bar = snap
        .spectrum_bars
        .iter()
        .copied()
        .fold(0.0_f32, f32::max);
    assert!(
        max_bar > 0.55,
        "expected strong loopback bars at low volume (~-30 dBFS), got max_bar={max_bar}"
    );
    let active_bars = snap.spectrum_bars.iter().filter(|&&v| v > 0.35).count();
    assert!(
        active_bars >= 3,
        "expected bass, mid, and high bands to light up, got {active_bars} active bars"
    );

    // Pure silence must never be boosted by AGC.
    bus.clear_vis();
    let silence = vec![0.0_f32; FFT_SIZE * 4];
    bus.push_vis_samples_with_rate(&silence, 2, 48000);
    let silent_snap = bus.vis_snapshot();
    assert!(
        silent_snap.spectrum_bars.iter().all(|&v| v == 0.0),
        "AGC must keep digital silence flat at 0.0"
    );
}
