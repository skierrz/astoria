use audia_wsz::bmp::{decode_bmp, RgbaImage};
use audia_wsz::text_configs::{PleditConfig, RegionMasks, VisColors};
use audia_wsz::{
    playlist_visible_rows, ClassicHit, ClassicPlayState, ClassicRenderState, ClassicRepeatMode,
    ClassicShuffleMode, ClassicTrackRow, WszSkin, EQ_HEIGHT, MAIN_HEIGHT, MARQUEE_HEIGHT,
    MARQUEE_WIDTH, MARQUEE_X, MARQUEE_Y, PL_HEIGHT, PL_MAX_HEIGHT, PL_MIN_HEIGHT, SHADE_HEIGHT,
    WINAMP_WIDTH,
};

/// Builds a valid 8-bit BI_RLE8 BMP with an intentionally oversized `biSizeImage` header,
/// matching the real-world quirk found in classic Winamp 2.x skins.
fn make_quirky_rle8_bmp(w: u32, h: u32, color_rgb: [u8; 3]) -> Vec<u8> {
    let mut rle = Vec::new();
    for _ in 0..h {
        rle.push(w as u8);
        rle.push(1); // palette index 1
        rle.push(0);
        rle.push(0); // EOL
    }
    // Intentionally omit RLE EOF (0x00, 0x01) and declare bogus biSizeImage
    let palette_bytes = 256 * 4;
    let offset = 14 + 40 + palette_bytes;
    let file_size = offset + rle.len();
    let mut out = Vec::with_capacity(file_size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(offset as u32).to_le_bytes());
    // BITMAPINFOHEADER
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&8u16.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // BI_RLE8
    out.extend_from_slice(&99999u32.to_le_bytes()); // intentionally oversized biSizeImage
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&256u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    for i in 0..256 {
        if i == 1 {
            out.extend_from_slice(&[color_rgb[2], color_rgb[1], color_rgb[0], 0]);
        } else {
            out.extend_from_slice(&[0, 0, 0, 0]);
        }
    }
    out.extend_from_slice(&rle);
    out
}

fn region_differs(a: &RgbaImage, b: &RgbaImage, x0: u32, y0: u32, w: u32, h: u32) -> bool {
    for y in y0..(y0 + h) {
        for x in x0..(x0 + w) {
            if a.get_pixel(x, y) != b.get_pixel(x, y) {
                return true;
            }
        }
    }
    false
}

fn region_contains_color(img: &RgbaImage, x0: u32, y0: u32, w: u32, h: u32, target: [u8; 4]) -> bool {
    for y in y0..(y0 + h) {
        for x in x0..(x0 + w) {
            if img.get_pixel(x, y) == target {
                return true;
            }
        }
    }
    false
}

#[test]
fn decodes_quirky_rle8_bmp_with_bogus_image_size() {
    let raw = make_quirky_rle8_bmp(12, 6, [40, 220, 120]);
    let img = decode_bmp(&raw).expect("quirky BI_RLE8 BMP should decode cleanly");
    assert_eq!(img.width, 12);
    assert_eq!(img.height, 6);
    assert_eq!(img.get_pixel(0, 0), [40, 220, 120, 255]);
    assert_eq!(img.get_pixel(11, 5), [40, 220, 120, 255]);
}

#[test]
fn parses_viscolor_pledit_and_region_configs() {
    let vis = VisColors::parse("0,0,0 // bg\n10,20,30\n255,0,128 // peak top\n");
    assert_eq!(vis.colors[0], [0, 0, 0, 255]);
    assert_eq!(vis.colors[1], [10, 20, 30, 255]);
    assert_eq!(vis.colors[2], [255, 0, 128, 255]);

    let pl = PleditConfig::parse(
        "[Text]\nNormal=#00FF00\nCurrent=#FFFFFF\nNormalBG=#000000\nSelectedBG=#0000C6\nFont=Tahoma\n",
    );
    assert_eq!(pl.normal, [0, 255, 0, 255]);
    assert_eq!(pl.selected_bg, [0, 0, 198, 255]);
    assert_eq!(pl.font, "Tahoma");

    let reg = RegionMasks::parse("[Normal]\nNumPoints=4\nPointList=10,10, 100,10, 100,50, 10,50\n");
    assert!(reg.normal.contains(50, 25));
    assert!(!reg.normal.contains(5, 5));
}

#[test]
fn renders_clean_room_default_and_maps_controls() {
    let skin = WszSkin::default_clean_room();
    let mut st = ClassicRenderState::default();
    st.playlist_rows.push(ClassicTrackRow {
        label: "TEST TRACK".to_string(),
        duration_text: "03:21".to_string(),
        is_current: true,
    });
    let img = skin.render_composite(&st);
    assert_eq!(img.width, WINAMP_WIDTH);
    assert_eq!(img.height, MAIN_HEIGHT + EQ_HEIGHT + PL_HEIGHT);

    assert_eq!(skin.hit_test(&st, 48.0, 95.0), Some(ClassicHit::Play));
    assert_eq!(skin.hit_test(&st, 70.0, 95.0), Some(ClassicHit::Pause));
    assert_eq!(skin.hit_test(&st, 225.0, 62.0), Some(ClassicHit::ToggleEq));
    assert_eq!(skin.hit_test(&st, 25.0, 116.0 + 22.0), Some(ClassicHit::EqToggleOn));
    assert_eq!(
        skin.hit_test(&st, 40.0, 116.0 + 116.0 + 24.0),
        Some(ClassicHit::PlaylistRow(0))
    );
}

#[test]
fn renders_authentic_pressed_sprites_and_active_inactive_titlebars() {
    let skin = WszSkin::default_clean_room();
    let mut base_state = ClassicRenderState::default();
    base_state.duration_secs = 200;
    base_state.elapsed_secs = 100;
    base_state.volume = 0.5;
    base_state.balance = 0.0;
    let base = skin.render_composite(&base_state);

    // Inactive window changes titlebars across main, EQ, and playlist
    let mut inactive = base_state.clone();
    inactive.window_active = false;
    let img_inactive = skin.render_composite(&inactive);
    assert!(region_differs(&base, &img_inactive, 20, 0, 220, 14));
    assert!(region_differs(&base, &img_inactive, 20, MAIN_HEIGHT, 220, 14));
    assert!(region_differs(
        &base,
        &img_inactive,
        20,
        MAIN_HEIGHT + EQ_HEIGHT,
        220,
        14
    ));

    // Verify pressed state visually updates each control's exact bounding box
    let cases: &[(ClassicHit, (u32, u32, u32, u32))] = &[
        (ClassicHit::Prev, (16, 88, 23, 18)),
        (ClassicHit::Play, (39, 88, 23, 18)),
        (ClassicHit::Pause, (62, 88, 23, 18)),
        (ClassicHit::Stop, (85, 88, 23, 18)),
        (ClassicHit::Next, (108, 88, 22, 18)),
        (ClassicHit::Eject, (136, 89, 22, 16)),
        (ClassicHit::Shuffle, (164, 89, 47, 15)),
        (ClassicHit::Repeat, (210, 89, 28, 15)),
        (ClassicHit::ToggleEq, (219, 58, 23, 12)),
        (ClassicHit::TogglePl, (242, 58, 23, 12)),
        (ClassicHit::MainMenu, (6, 3, 9, 9)),
        (ClassicHit::MinimizeWindow, (244, 3, 9, 9)),
        (ClassicHit::ToggleShade, (254, 3, 9, 9)),
        (ClassicHit::CloseWindow, (264, 3, 9, 9)),
        (ClassicHit::ClutterInfo, (10, 22, 8, 43)),
        (ClassicHit::ClutterDoubleSize, (10, 22, 8, 43)),
        (ClassicHit::Seek(0.5), (16, 72, 248, 10)),
        (ClassicHit::Volume(0.5), (107, 57, 68, 13)),
        (ClassicHit::Balance(0.0), (177, 57, 38, 13)),
        (ClassicHit::EqToggleOn, (14, MAIN_HEIGHT + 18, 25, 12)),
        (ClassicHit::EqToggleAuto, (39, MAIN_HEIGHT + 18, 33, 12)),
        (ClassicHit::EqPresets, (217, MAIN_HEIGHT + 18, 44, 12)),
        (ClassicHit::EqPreamp(0.0), (21, MAIN_HEIGHT + 38, 14, 63)),
        (ClassicHit::EqBand(3, 0.0), (78 + 3 * 18, MAIN_HEIGHT + 38, 14, 63)),
        (
            ClassicHit::PlaylistScroll(1),
            (260, MAIN_HEIGHT + EQ_HEIGHT + 20, 8, 87),
        ),
    ];

    for &(hit, (x, y, w, h)) in cases {
        let mut st = base_state.clone();
        st.pressed = Some(hit);
        let pressed_img = skin.render_composite(&st);
        assert!(
            region_differs(&base, &pressed_img, x, y, w, h),
            "pressed sprite for {hit:?} did not change pixels in ({x}, {y}, {w}, {h})"
        );
    }
}

#[test]
fn hit_tests_clutterbar_clock_menu_and_playlist_scrollbar() {
    let skin = WszSkin::default_clean_room();
    let mut st = ClassicRenderState::default();
    for i in 0..20 {
        st.playlist_rows.push(ClassicTrackRow {
            label: format!("Track {i}"),
            duration_text: "03:00".to_string(),
            is_current: i == 0,
        });
    }
    st.playlist_scroll = 6; // thumb positioned near middle of track

    // Clock toggle (elapsed vs remaining)
    assert_eq!(skin.hit_test(&st, 65.0, 32.0), Some(ClassicHit::ToggleTimeMode));
    assert_eq!(skin.hit_test(&st, 95.0, 30.0), Some(ClassicHit::ToggleTimeMode));

    // Clutterbar D (Double Size) and O (MainMenu)
    assert_eq!(skin.hit_test(&st, 13.0, 50.0), Some(ClassicHit::ClutterDoubleSize));
    assert_eq!(skin.hit_test(&st, 13.0, 26.0), Some(ClassicHit::MainMenu));

    // Top-left O button and bottom-right logo both open MainMenu
    assert_eq!(skin.hit_test(&st, 10.0, 6.0), Some(ClassicHit::MainMenu));
    assert_eq!(skin.hit_test(&st, 258.0, 96.0), Some(ClassicHit::MainMenu));

    // EQ AUTO and PRESETS buttons
    assert_eq!(
        skin.hit_test(&st, 52.0, (MAIN_HEIGHT + 22) as f32),
        Some(ClassicHit::EqToggleAuto)
    );
    assert_eq!(
        skin.hit_test(&st, 235.0, (MAIN_HEIGHT + 22) as f32),
        Some(ClassicHit::EqPresets)
    );

    // Playlist scrollbar above thumb -> negative scroll, below thumb -> positive scroll
    let pl_y = (MAIN_HEIGHT + EQ_HEIGHT) as f32;
    match skin.hit_test(&st, 263.0, pl_y + 24.0) {
        Some(ClassicHit::PlaylistScroll(delta)) => assert!(delta < 0, "expected negative scroll"),
        other => panic!("expected negative PlaylistScroll, got {other:?}"),
    }
    match skin.hit_test(&st, 263.0, pl_y + 98.0) {
        Some(ClassicHit::PlaylistScroll(delta)) => assert!(delta > 0, "expected positive scroll"),
        other => panic!("expected positive PlaylistScroll, got {other:?}"),
    }

    // Playlist bottom ADD / LIST OPTS buttons and mini-clock toggle
    assert_eq!(skin.hit_test(&st, 22.0, pl_y + 124.0), Some(ClassicHit::PlAdd));
    assert_eq!(skin.hit_test(&st, 240.0, pl_y + 124.0), Some(ClassicHit::PlListOpts));
    assert_eq!(
        skin.hit_test(&st, 205.0, pl_y + 132.0),
        Some(ClassicHit::ToggleTimeMode)
    );

    // Shade mode menu and time toggle
    st.shade_mode = true;
    assert_eq!(skin.hit_test(&st, 10.0, 6.0), Some(ClassicHit::MainMenu));
    assert_eq!(skin.hit_test(&st, 140.0, 6.0), Some(ClassicHit::ToggleTimeMode));
    assert_eq!(skin.hit_test(&st, 258.0, 6.0), Some(ClassicHit::ToggleShade));
}

#[test]
fn renders_time_remaining_minus_sign_for_nums_ex_and_classic_99px_numbers() {
    let mut st = ClassicRenderState::default();
    st.play_state = ClassicPlayState::Playing;
    st.elapsed_secs = 75;  // 01:15
    st.duration_secs = 200; // remaining = 125 = 02:05

    // 1. NUMS_EX (108px wide, clean-room default)
    let skin_ex = WszSkin::default_clean_room();
    assert_eq!(skin_ex.numbers.width, 108);
    let img_elapsed = skin_ex.render_composite(&st);
    st.time_remaining = true;
    let img_rem = skin_ex.render_composite(&st);
    assert!(
        region_differs(&img_elapsed, &img_rem, 36, 26, 9, 13),
        "NUMS_EX minus sign cell should change in time_remaining mode"
    );
    assert!(
        region_differs(&img_elapsed, &img_rem, 48, 26, 51, 13),
        "LCD digits should switch from elapsed 01:15 to remaining 02:05"
    );

    // 2. Classic 99x13 NUMBERS.BMP fallback (crop clean-room numbers to 99x13)
    let mut skin_99 = skin_ex.clone();
    let mut nums_99 = RgbaImage::new(99, 13, [0, 0, 0, 255]);
    nums_99.blit_sub(&skin_ex.numbers, 0, 0, 99, 13, 0, 0);
    skin_99.numbers = nums_99;

    st.time_remaining = false;
    let img99_elapsed = skin_99.render_composite(&st);
    st.time_remaining = true;
    let img99_rem = skin_99.render_composite(&st);
    assert!(
        region_differs(&img99_elapsed, &img99_rem, 36, 26, 9, 13),
        "99px NUMBERS.BMP should draw minus stroke from digit '2' in time_remaining mode"
    );

    // 3. Shade mode time_remaining renders minus sign at x=128
    st.shade_mode = true;
    st.time_remaining = false;
    let shade_elapsed = skin_ex.render_composite(&st);
    assert_eq!(shade_elapsed.height, SHADE_HEIGHT);
    st.time_remaining = true;
    let shade_rem = skin_ex.render_composite(&st);
    assert!(region_differs(&shade_elapsed, &shade_rem, 128, 4, 5, 6));
}

#[test]
fn eq_spline_uses_authentic_eqmain_gradient_column() {
    let mut skin = WszSkin::default_clean_room();
    let sentinel = [17, 233, 199, 255];
    // Paint sentinel color along EQMAIN.BMP spline gradient column (x=115, y=294..=312)
    for y in 294..=312 {
        skin.eqmain.set_pixel(115, y, sentinel);
    }
    // Ensure vis_colors does NOT contain sentinel
    for c in &mut skin.vis_colors.colors {
        *c = [200, 10, 10, 255];
    }

    let mut st = ClassicRenderState::default();
    st.eq_enabled = true;
    st.eq_bands_db = [0.0; 10]; // flat 0dB line across middle of 113x19 graph
    let img = skin.render_composite(&st);

    // EQ graph sits at (86, MAIN_HEIGHT + 17), size 113x19
    assert!(
        region_contains_color(&img, 86, MAIN_HEIGHT + 17, 113, 19, sentinel),
        "EQ spline curve must sample gradient from EQMAIN.BMP (x=115, y=294..=312)"
    );

    // Short EQMAIN.BMP (height 294, lacking gradient column) falls back cleanly to vis_colors
    let mut short_eq = RgbaImage::new(275, 294, [0, 0, 0, 255]);
    short_eq.blit_sub(&skin.eqmain, 0, 0, 275, 294, 0, 0);
    skin.eqmain = short_eq;
    let img_fallback = skin.render_composite(&st);
    assert!(
        region_contains_color(&img_fallback, 86, MAIN_HEIGHT + 17, 113, 19, [200, 10, 10, 255]),
        "short EQMAIN.BMP (h=294) should gracefully fall back to VISCOLOR.TXT"
    );
}

#[test]
fn render_static_scaled_matches_exact_nearest_upscale_and_omits_live_vis() {
    let skin = WszSkin::default_clean_room();
    let mut st = ClassicRenderState::default();
    st.spectrum_bars = [0.9; 19];
    st.spectrum_peaks = [1.0; 19];

    let static_1x = skin.render_static_composite(&st);
    let scaled_1x = skin.render_static_scaled(&st, 1);
    assert_eq!(static_1x.width, scaled_1x.width);
    assert_eq!(static_1x.height, scaled_1x.height);
    assert_eq!(static_1x.pixels, scaled_1x.pixels);

    let scaled_2x = skin.render_static_scaled(&st, 2);
    assert_eq!(scaled_2x.width, WINAMP_WIDTH * 2);
    assert_eq!(scaled_2x.height, skin.logical_height(&st) * 2);
    // Spot-check exact 2x2 nearest-neighbor block mapping
    for &(x, y) in &[(0u32, 0u32), (50, 30), (140, 95), (260, MAIN_HEIGHT + 50)] {
        let p = static_1x.get_pixel(x, y);
        assert_eq!(scaled_2x.get_pixel(x * 2, y * 2), p);
        assert_eq!(scaled_2x.get_pixel(x * 2 + 1, y * 2), p);
        assert_eq!(scaled_2x.get_pixel(x * 2, y * 2 + 1), p);
        assert_eq!(scaled_2x.get_pixel(x * 2 + 1, y * 2 + 1), p);
    }

    // Changing live visualizer bars must NOT change static_scaled, while composite DOES change
    let mut st_quiet = st.clone();
    st_quiet.spectrum_bars = [0.0; 19];
    st_quiet.spectrum_peaks = [0.0; 19];
    let scaled_2x_quiet = skin.render_static_scaled(&st_quiet, 2);
    assert_eq!(scaled_2x.pixels, scaled_2x_quiet.pixels);

    let full_loud = skin.render_composite(&st);
    let full_quiet = skin.render_composite(&st_quiet);
    assert!(region_differs(&full_loud, &full_quiet, 24, 43, 76, 16));
}

#[test]
fn text_bmp_maps_three_rows_and_scrolls_marquee_pixel_smooth() {
    let skin = WszSkin::default_clean_room();

    // Uppercase and lowercase fold identically
    let mut st_upper = ClassicRenderState::default();
    st_upper.track_marquee = "HELLO: (TEST) - ?*".to_string();
    let mut st_lower = st_upper.clone();
    st_lower.track_marquee = "hello: (test) - ?*".to_string();
    let img_u = skin.render_composite(&st_upper);
    let img_l = skin.render_composite(&st_lower);
    assert!(
        !region_differs(&img_u, &img_l, 111, 27, 154, 6),
        "uppercase and lowercase marquee strings should map identically in TEXT.BMP"
    );

    // Pixel-smooth scroll shifts marquee left by exactly 1 pixel when marquee_offset increments by 1
    let mut st0 = ClassicRenderState::default();
    st0.track_marquee = "A VERY LONG TRACK TITLE THAT EXCEEDS THIRTY CHARACTERS EASILY".to_string();
    st0.marquee_offset = 0;
    let mut st1 = st0.clone();
    st1.marquee_offset = 1;
    let img0 = skin.render_composite(&st0);
    let img1 = skin.render_composite(&st1);
    assert!(region_differs(&img0, &img1, 111, 27, 154, 6));
    for y in 27..33 {
        for x in 111..264 {
            assert_eq!(
                img1.get_pixel(x, y),
                img0.get_pixel(x + 1, y),
                "marquee pixel ({x},{y}) at offset=1 should match ({},{y}) at offset=0",
                x + 1
            );
        }
    }
}

#[test]
fn pledit_renders_colors_total_time_and_moving_scrollbar_thumb() {
    let mut skin = WszSkin::default_clean_room();
    skin.pledit_config = PleditConfig {
        normal: [12, 244, 88, 255],
        current: [255, 250, 240, 255],
        normal_bg: [5, 7, 9, 255],
        selected_bg: [22, 44, 188, 255],
        font: "Arial".to_string(),
    };

    let mut st = ClassicRenderState::default();
    for i in 0..16 {
        st.playlist_rows.push(ClassicTrackRow {
            label: format!("Artist - Song Number {i}"),
            duration_text: "03:30".to_string(),
            is_current: i == 1,
        });
    }
    st.playlist_scroll = 0;
    let img_top = skin.render_composite(&st);
    let pl_y = MAIN_HEIGHT + EQ_HEIGHT;

    assert!(region_contains_color(&img_top, 12, pl_y + 20, 243, 87, skin.pledit_config.normal_bg));
    assert!(region_contains_color(&img_top, 12, pl_y + 20, 243, 87, skin.pledit_config.selected_bg));
    assert!(region_contains_color(&img_top, 12, pl_y + 20, 243, 87, skin.pledit_config.normal));
    assert!(region_contains_color(&img_top, 12, pl_y + 20, 243, 87, skin.pledit_config.current));

    // Bottom total-time box (130..221, pl_y + 115..124) displays readout in PLEDIT.TXT normal color
    assert!(region_contains_color(
        &img_top,
        130,
        pl_y + 115,
        92,
        10,
        skin.pledit_config.normal
    ));

    // Scrolling playlist moves the authentic PLEDIT.BMP scrollbar thumb downward
    st.playlist_scroll = 8;
    let img_bot = skin.render_composite(&st);
    assert!(
        region_differs(&img_top, &img_bot, 260, pl_y + 20, 8, 87),
        "playlist scrollbar thumb should move when playlist_scroll changes"
    );
}

#[test]
fn renders_three_state_shuffle_repeat_leds_and_eq_auto() {
    let skin = WszSkin::default_clean_room();
    let amber = [242, 183, 73, 255];

    // Defaults are Off / Off / eq_auto = false
    let base_st = ClassicRenderState::default();
    assert_eq!(base_st.shuffle, ClassicShuffleMode::Off);
    assert_eq!(base_st.repeat, ClassicRepeatMode::Off);
    assert!(!base_st.eq_auto);

    let mut st_shuf_on = base_st.clone();
    st_shuf_on.shuffle = ClassicShuffleMode::On;
    let mut st_shuf_smart = base_st.clone();
    st_shuf_smart.shuffle = ClassicShuffleMode::Smart;

    let img_shuf_off = skin.render_composite(&base_st);
    let img_shuf_on = skin.render_composite(&st_shuf_on);
    let img_shuf_smart = skin.render_composite(&st_shuf_smart);

    // Shuffle button occupies (164..210, 89..104)
    assert!(region_differs(&img_shuf_off, &img_shuf_on, 164, 89, 46, 15));
    assert!(region_differs(&img_shuf_on, &img_shuf_smart, 164, 89, 46, 15));
    assert!(region_differs(&img_shuf_off, &img_shuf_smart, 164, 89, 46, 15));
    assert!(
        region_contains_color(&img_shuf_smart, 164, 89, 46, 15, amber),
        "Smart Shuffle must render warm amber LED + spark"
    );
    assert!(
        !region_contains_color(&img_shuf_on, 164, 89, 46, 15, amber),
        "Normal Shuffle should keep classic skin LED without amber overlay"
    );

    let mut st_rep_all = base_st.clone();
    st_rep_all.repeat = ClassicRepeatMode::All;
    let mut st_rep_one = base_st.clone();
    st_rep_one.repeat = ClassicRepeatMode::One;

    let img_rep_off = skin.render_composite(&base_st);
    let img_rep_all = skin.render_composite(&st_rep_all);
    let img_rep_one = skin.render_composite(&st_rep_one);

    // Repeat button occupies (210..238, 89..104)
    assert!(region_differs(&img_rep_off, &img_rep_all, 210, 89, 28, 15));
    assert!(region_differs(&img_rep_all, &img_rep_one, 210, 89, 28, 15));
    assert!(region_differs(&img_rep_off, &img_rep_one, 210, 89, 28, 15));
    assert!(
        region_contains_color(&img_rep_one, 210, 89, 28, 15, amber),
        "Repeat One must render warm amber LED and '1' glyph"
    );
    // Right side of Repeat button (230..238, 89..104) must contain the amber '1' glyph
    assert!(
        region_contains_color(&img_rep_one, 230, 89, 8, 15, amber),
        "Repeat One must draw the crisp 3x5 '1' glyph on the right side of the Repeat button"
    );

    // Fallback LED overlay path: skin whose active SHUFREP changes the full button (>48 px diff)
    let mut full_restyle_skin = skin.clone();
    full_restyle_skin.shufrep.fill_rect(0, 30, 75, 15, [220, 224, 230, 255]);
    let img_restyle_on = full_restyle_skin.render_composite(&st_shuf_on);
    let img_restyle_smart = full_restyle_skin.render_composite(&st_shuf_smart);
    assert!(region_differs(&img_restyle_on, &img_restyle_smart, 164, 89, 46, 15));
    assert!(region_contains_color(&img_restyle_smart, 164, 89, 46, 15, amber));

    let img_restyle_rep_all = full_restyle_skin.render_composite(&st_rep_all);
    let img_restyle_rep_one = full_restyle_skin.render_composite(&st_rep_one);
    assert!(region_differs(&img_restyle_rep_all, &img_restyle_rep_one, 210, 89, 28, 15));
    assert!(region_contains_color(&img_restyle_rep_one, 210, 89, 28, 15, amber));

    // EQ AUTO button toggles visually when eq_auto changes (both unpressed and pressed)
    let mut st_auto_on = base_st.clone();
    st_auto_on.eq_auto = true;
    let img_auto_off = skin.render_composite(&base_st);
    let img_auto_on = skin.render_composite(&st_auto_on);
    assert!(
        region_differs(&img_auto_off, &img_auto_on, 39, MAIN_HEIGHT + 18, 33, 12),
        "eq_auto=true must light up the EQ AUTO sprite from EQMAIN.BMP"
    );

    let mut st_auto_off_pressed = base_st.clone();
    st_auto_off_pressed.pressed = Some(ClassicHit::EqToggleAuto);
    let mut st_auto_on_pressed = st_auto_on.clone();
    st_auto_on_pressed.pressed = Some(ClassicHit::EqToggleAuto);
    let img_auto_off_p = skin.render_composite(&st_auto_off_pressed);
    let img_auto_on_p = skin.render_composite(&st_auto_on_pressed);
    assert!(
        region_differs(&img_auto_off_p, &img_auto_on_p, 39, MAIN_HEIGHT + 18, 33, 12),
        "pressed EQ AUTO sprite must reflect eq_auto lit vs unlit state"
    );

    // Mono / Stereo sprites visually swap lit/dim states when st.stereo flips
    let mut st_mono = base_st.clone();
    st_mono.stereo = false;
    let img_stereo = skin.render_composite(&base_st);
    let img_mono = skin.render_composite(&st_mono);
    assert!(
        region_differs(&img_stereo, &img_mono, 212, 41, 27, 12),
        "mono indicator should light up when stereo=false"
    );
    assert!(
        region_differs(&img_stereo, &img_mono, 239, 41, 29, 12),
        "stereo indicator should dim when stereo=false"
    );
}

#[test]
fn hit_tests_mono_stereo_clutter_info_all_pl_buttons_and_resize_grips() {
    let skin = WszSkin::default_clean_room();
    let st = ClassicRenderState::default();

    // Mono / Stereo clickable zones in Main window
    assert_eq!(skin.hit_test(&st, 224.0, 46.0), Some(ClassicHit::SetMono(true)));
    assert_eq!(skin.hit_test(&st, 212.0, 41.0), Some(ClassicHit::SetMono(true)));
    assert_eq!(skin.hit_test(&st, 238.0, 52.0), Some(ClassicHit::SetMono(true)));
    assert_eq!(skin.hit_test(&st, 250.0, 46.0), Some(ClassicHit::SetMono(false)));
    assert_eq!(skin.hit_test(&st, 239.0, 41.0), Some(ClassicHit::SetMono(false)));
    assert_eq!(skin.hit_test(&st, 267.0, 52.0), Some(ClassicHit::SetMono(false)));

    // Clutterbar I (Info)
    assert_eq!(skin.hit_test(&st, 13.0, 42.0), Some(ClassicHit::ClutterInfo));

    // All 5 Playlist bottom buttons at default PL_HEIGHT (145)
    let pl_y = (MAIN_HEIGHT + EQ_HEIGHT) as f32;
    assert_eq!(skin.hit_test(&st, 22.0, pl_y + 124.0), Some(ClassicHit::PlAdd));
    assert_eq!(skin.hit_test(&st, 52.0, pl_y + 124.0), Some(ClassicHit::PlRem));
    assert_eq!(skin.hit_test(&st, 80.0, pl_y + 124.0), Some(ClassicHit::PlSel));
    assert_eq!(skin.hit_test(&st, 110.0, pl_y + 124.0), Some(ClassicHit::PlMisc));
    assert_eq!(skin.hit_test(&st, 240.0, pl_y + 124.0), Some(ClassicHit::PlListOpts));

    // Bottom edge vertical PL stretch handle and bottom-right uniform resize grip
    assert_eq!(
        skin.hit_test(&st, 120.0, pl_y + (PL_HEIGHT - 2) as f32),
        Some(ClassicHit::ResizePlHeight)
    );
    assert_eq!(
        skin.hit_test(&st, 265.0, pl_y + (PL_HEIGHT - 8) as f32),
        Some(ClassicHit::ResizeGrip)
    );

    // ResizeGrip falls back to EQ bottom-right when PL is hidden
    let mut st_no_pl = st.clone();
    st_no_pl.show_pl = false;
    assert_eq!(
        skin.hit_test(&st_no_pl, 265.0, (MAIN_HEIGHT + EQ_HEIGHT - 8) as f32),
        Some(ClassicHit::ResizeGrip)
    );

    // ResizeGrip falls back to Main bottom-right when both EQ and PL are hidden
    let mut st_main_only = st_no_pl.clone();
    st_main_only.show_eq = false;
    assert_eq!(
        skin.hit_test(&st_main_only, 265.0, (MAIN_HEIGHT - 8) as f32),
        Some(ClassicHit::ResizeGrip)
    );
    // Main crest logo above bottom-right grip still opens MainMenu
    assert_eq!(
        skin.hit_test(&st_main_only, 258.0, 96.0),
        Some(ClassicHit::MainMenu)
    );
}

#[test]
fn marquee_strip_transliterates_accented_latin_and_matches_composite() {
    let skin = WszSkin::default_clean_room();
    let accented = "PAON - M\u{00C9}TAMORPHOSE";
    let plain = "PAON - METAMORPHOSE";

    let strip_acc = skin.render_marquee_strip(accented, 0);
    let strip_plain = skin.render_marquee_strip(plain, 0);
    let strip_blank = skin.render_marquee_strip("", 0);

    assert_eq!(strip_acc.width, MARQUEE_WIDTH);
    assert_eq!(strip_acc.height, MARQUEE_HEIGHT);
    assert_eq!(
        strip_acc.pixels, strip_plain.pixels,
        "M\\u{{00C9}}TAMORPHOSE must transliterate E-acute cleanly to 'E' with zero blank gap"
    );
    // Verify character index 8 ('E' at x = 8*5 = 40) has non-blank glyph pixels
    assert!(
        region_differs(&strip_acc, &strip_blank, 8 * 5, 0, 5, 6),
        "glyph at x=40 ('E' from E-acute) must not be blank"
    );

    // Other accented Latin characters must never collapse to blank space cells
    let samples = "\u{00C8}\u{00CA}\u{00CB}\u{00CD}\u{00CE}\u{00DA}\u{00DC}\u{00D1}\u{00C7}\u{00DD}\u{0178}\u{00C0}\u{00C1}\u{00C2}\u{00C3}\u{00C4}\u{00C5}";
    let strip_samples = skin.render_marquee_strip(samples, 0);
    for (idx, ch) in samples.chars().enumerate() {
        assert!(
            region_differs(&strip_samples, &strip_blank, (idx as u32) * 5, 0, 5, 6),
            "accented char {ch:?} (U+{:04X}) at index {idx} rendered as blank space",
            ch as u32
        );
    }

    // 2-row TEXT.BMP (height 12) gracefully falls back row-2 accented glyphs to ASCII A / O
    let mut short_text_skin = skin.clone();
    let mut text_12 = RgbaImage::new(155, 12, [7, 10, 13, 255]);
    text_12.blit_sub(&skin.text, 0, 0, 155, 12, 0, 0);
    short_text_skin.text = text_12;
    let strip_2row = short_text_skin.render_marquee_strip("\u{00C5}\u{00D6}\u{00C4}", 0);
    let strip_2row_ascii = short_text_skin.render_marquee_strip("AOA", 0);
    assert_eq!(strip_2row.pixels, strip_2row_ascii.pixels);

    // Marquee strip matches the exact (111, 27, 154x6) slot of render_composite
    let mut st = ClassicRenderState::default();
    st.track_marquee = accented.to_string();
    st.marquee_offset = 0;
    let full = skin.render_composite(&st);
    for y in 0..MARQUEE_HEIGHT {
        for x in 0..MARQUEE_WIDTH {
            assert_eq!(
                strip_acc.get_pixel(x, y),
                full.get_pixel(MARQUEE_X + x, MARQUEE_Y + y),
                "marquee strip mismatch at ({x}, {y})"
            );
        }
    }

    // render_static_frame_without_marquee is invariant to track_marquee and marquee_offset
    let mut st_other = st.clone();
    st_other.track_marquee = "COMPLETELY DIFFERENT VERY LONG TITLE THAT SCROLLS".to_string();
    st_other.marquee_offset = 17;
    let static_a = skin.render_static_frame_without_marquee(&st);
    let static_b = skin.render_static_frame_without_marquee(&st_other);
    assert_eq!(static_a.pixels, static_b.pixels);
}

#[test]
fn smooth_vertical_playlist_stretching_renders_and_hit_tests_cleanly() {
    let skin = WszSkin::default_clean_room();
    let mut st = ClassicRenderState::default();
    st.pl_height = 240;
    for i in 0..25 {
        st.playlist_rows.push(ClassicTrackRow {
            label: format!("Stretched Track {i}"),
            duration_text: "04:10".to_string(),
            is_current: i == 12,
        });
    }

    assert_eq!(playlist_visible_rows(PL_MIN_HEIGHT), 5);
    assert_eq!(playlist_visible_rows(PL_HEIGHT), 8);
    assert_eq!(playlist_visible_rows(240), 18);
    assert_eq!(playlist_visible_rows(PL_MAX_HEIGHT), 40);

    let expected_h = MAIN_HEIGHT + EQ_HEIGHT + 240;
    assert_eq!(skin.logical_height(&st), expected_h);

    let img = skin.render_composite(&st);
    assert_eq!(img.width, WINAMP_WIDTH);
    assert_eq!(img.height, expected_h);

    // Side border tiles and bottom bar should have zero transparent/unrendered gaps
    let pl_y_u32 = MAIN_HEIGHT + EQ_HEIGHT;
    for y in pl_y_u32..expected_h {
        assert_eq!(img.get_pixel(0, y)[3], 255, "left border gap at y={y}");
        assert_eq!(img.get_pixel(274, y)[3], 255, "right border gap at y={y}");
    }
    // Row 12 (current, beyond default 8 rows) is rendered with selected_bg
    assert!(
        region_contains_color(
            &img,
            12,
            pl_y_u32 + 20 + 12 * 10,
            243,
            10,
            skin.pledit_config.selected_bg
        ),
        "stretched playlist should render row 12 visibly"
    );

    // Hit-test stretched bottom bar controls, ResizePlHeight, and ResizeGrip
    let pl_y = pl_y_u32 as f32;
    let bot_y = pl_y + (240 - 38) as f32;
    assert_eq!(skin.hit_test(&st, 22.0, bot_y + 16.0), Some(ClassicHit::PlAdd));
    assert_eq!(skin.hit_test(&st, 52.0, bot_y + 16.0), Some(ClassicHit::PlRem));
    assert_eq!(skin.hit_test(&st, 80.0, bot_y + 16.0), Some(ClassicHit::PlSel));
    assert_eq!(skin.hit_test(&st, 110.0, bot_y + 16.0), Some(ClassicHit::PlMisc));
    assert_eq!(skin.hit_test(&st, 240.0, bot_y + 16.0), Some(ClassicHit::PlListOpts));
    assert_eq!(
        skin.hit_test(&st, 100.0, pl_y + 238.0),
        Some(ClassicHit::ResizePlHeight)
    );
    assert_eq!(
        skin.hit_test(&st, 265.0, pl_y + 232.0),
        Some(ClassicHit::ResizeGrip)
    );
    assert_eq!(
        skin.hit_test(&st, 40.0, pl_y + 21.0 + 12.0 * 10.0 + 3.0),
        Some(ClassicHit::PlaylistRow(12))
    );

    // Out-of-bounds pl_height clamps cleanly to PL_MIN_HEIGHT..=PL_MAX_HEIGHT
    let mut st_tiny = st.clone();
    st_tiny.pl_height = 20;
    assert_eq!(skin.logical_height(&st_tiny), MAIN_HEIGHT + EQ_HEIGHT + PL_MIN_HEIGHT);

    let mut st_huge = st.clone();
    st_huge.pl_height = 9999;
    assert_eq!(skin.logical_height(&st_huge), MAIN_HEIGHT + EQ_HEIGHT + PL_MAX_HEIGHT);
}
