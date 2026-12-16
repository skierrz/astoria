use std::f32::consts::PI;
use std::io::Cursor;

use audia_audio::decoder::{parse_replaygain_db, DecodedStream};
use audia_audio::eq::{EqSettings, Equalizer};
use audia_audio::external_pcm::{ExternalPcmSink, SharedAudioBus, SharedDspParams};
use audia_audio::fft::{SpectrumAnalyzer, FFT_SIZE, NUM_BARS};
use audia_audio::media_controls::{MediaTrackMeta, OsMediaControls};
use audia_audio::{AudioEngine, AudioSnapshot, DspParams, PlayState};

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
