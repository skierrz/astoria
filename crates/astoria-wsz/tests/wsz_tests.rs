use astoria_wsz::bmp::{decode_bmp, RgbaImage};
use astoria_wsz::text_configs::{PleditConfig, RegionMasks, VisColors};
use astoria_wsz::{
    playlist_visible_rows, playlist_visible_rows_for, rgba_to_bgra_u32, ClassicHit, ClassicPlTab,
    ClassicPlayState, ClassicRenderState, ClassicRepeatMode, ClassicShuffleMode, ClassicTrackRow,
    ClassicVisMode, SkinUiPalette, WinampWindowKind, WszSkin, DIALOG_BORDER_PAD,
    DIALOG_TITLE_HEIGHT, EQ_HEIGHT, MAIN_HEIGHT, MARQUEE_HEIGHT, MARQUEE_WIDTH, MARQUEE_X,
    MARQUEE_Y, PL_HEIGHT, PL_MAX_HEIGHT, PL_MIN_HEIGHT, SHADE_HEIGHT, VIS_HEIGHT, VIS_WIDTH,
    VIS_X, VIS_Y, WINAMP_WIDTH,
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
        Some(ClassicHit::PlTab(ClassicPlTab::Queue))
    );
    assert_eq!(
        skin.hit_test(&st, 40.0, 116.0 + 116.0 + 36.0),
        Some(ClassicHit::PlaylistRow(0))
    );

    let mut st_legacy = st.clone();
    st_legacy.pl_nav_enabled = false;
    assert_eq!(
        skin.hit_test(&st_legacy, 40.0, 116.0 + 116.0 + 24.0),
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

    // Clutterbar D (Double Size), O (Options), and A (Always on Top)
    assert_eq!(skin.hit_test(&st, 13.0, 50.0), Some(ClassicHit::ClutterDoubleSize));
    assert_eq!(skin.hit_test(&st, 13.0, 26.0), Some(ClassicHit::ClutterOptions));
    assert_eq!(skin.hit_test(&st, 13.0, 34.0), Some(ClassicHit::ClutterAlwaysOnTop));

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
    let has_warm_gold = |img: &RgbaImage, x0: u32, y0: u32, w: u32, h: u32| -> bool {
        for y in y0..(y0 + h) {
            for x in x0..(x0 + w) {
                let p = img.get_pixel(x, y);
                if p[0] >= 180 && p[0] > p[1] && p[1] > p[2] && (p[0] as i32 - p[2] as i32) >= 70 {
                    return true;
                }
            }
        }
        false
    };
    let has_electric_cyan = |img: &RgbaImage, x0: u32, y0: u32, w: u32, h: u32| -> bool {
        for y in y0..(y0 + h) {
            for x in x0..(x0 + w) {
                let p = img.get_pixel(x, y);
                if p[2] >= 180 && p[1] >= 140 && (p[2] as i32 - p[0] as i32) >= 70 {
                    return true;
                }
            }
        }
        false
    };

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

    // Shuffle button occupies (164..211, 89..104)
    assert!(region_differs(&img_shuf_off, &img_shuf_on, 164, 89, 47, 15));
    assert!(region_differs(&img_shuf_on, &img_shuf_smart, 164, 89, 47, 15));
    assert!(region_differs(&img_shuf_off, &img_shuf_smart, 164, 89, 47, 15));
    assert!(
        has_warm_gold(&img_shuf_smart, 164, 89, 47, 15),
        "Smart Shuffle must recolor the skin's own lit LED to warm gold"
    );
    assert!(
        !has_warm_gold(&img_shuf_on, 164, 89, 47, 15),
        "Normal Shuffle should keep classic skin LED without gold recolor"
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
        has_warm_gold(&img_rep_one, 210, 89, 28, 15),
        "Repeat One must recolor the skin's own lit LED to warm gold"
    );
    // Must NOT stamp hardcoded glyphs over unrelated pixels outside the LED area
    assert!(
        !region_differs(&img_rep_all, &img_rep_one, 230, 89, 8, 15),
        "Repeat One must not stamp hardcoded glyphs onto arbitrary skin pixels outside its LED"
    );

    // Noise-resistant LED recoloring (Sony-style 100+ compression-noise pixels + real right/mid LED)
    let mut noisy_skin = skin.clone();
    noisy_skin.shufrep.fill_rect(0, 0, 75, 15, [190, 190, 190, 255]);
    noisy_skin.shufrep.fill_rect(0, 30, 75, 15, [192, 189, 191, 255]);
    noisy_skin.shufrep.fill_rect(17, 36, 4, 4, [60, 210, 70, 255]);
    noisy_skin.shufrep.fill_rect(28 + 18, 36, 4, 4, [60, 210, 70, 255]);
    let img_noisy_on = noisy_skin.render_composite(&st_shuf_on);
    let img_noisy_smart = noisy_skin.render_composite(&st_shuf_smart);
    assert!(
        has_warm_gold(&img_noisy_smart, 164 + 18, 89 + 6, 4, 4),
        "noisy skin Smart Shuffle must recolor the actual middle LED"
    );
    assert!(
        !region_differs(&img_noisy_on, &img_noisy_smart, 164, 89, 12, 15),
        "noisy skin Smart Shuffle must NOT stamp a floating fallback box at the left edge"
    );

    // Adaptive hue collision guard: warm-gold ON skin shifts to electric cyan for 3rd state
    let mut gold_on_skin = skin.clone();
    gold_on_skin.shufrep.fill_rect(0, 0, 75, 15, [40, 40, 48, 255]);
    gold_on_skin.shufrep.fill_rect(0, 30, 75, 15, [40, 40, 48, 255]);
    gold_on_skin.shufrep.fill_rect(10, 35, 6, 5, [245, 200, 40, 255]);
    let img_gold_one = gold_on_skin.render_composite(&st_rep_one);
    assert!(
        has_electric_cyan(&img_gold_one, 210 + 10, 89 + 5, 6, 5),
        "warm-gold ON skin must shift to electric cyan for Repeat One"
    );

    // Full-button achromatic restyle path (Win95 sunken bevel): warm-tints cleanly
    let mut full_restyle_skin = skin.clone();
    full_restyle_skin.shufrep.fill_rect(0, 30, 75, 15, [220, 224, 230, 255]);
    let img_restyle_on = full_restyle_skin.render_composite(&st_shuf_on);
    let img_restyle_smart = full_restyle_skin.render_composite(&st_shuf_smart);
    assert!(region_differs(&img_restyle_on, &img_restyle_smart, 164, 89, 47, 15));

    let img_restyle_rep_all = full_restyle_skin.render_composite(&st_rep_all);
    let img_restyle_rep_one = full_restyle_skin.render_composite(&st_rep_one);
    assert!(region_differs(&img_restyle_rep_all, &img_restyle_rep_one, 210, 89, 28, 15));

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

    assert_eq!(playlist_visible_rows_for(PL_MIN_HEIGHT, false), 5);
    assert_eq!(playlist_visible_rows_for(PL_HEIGHT, false), 8);
    assert_eq!(playlist_visible_rows_for(240, false), 18);
    assert_eq!(playlist_visible_rows_for(PL_MAX_HEIGHT, false), 40);

    assert_eq!(playlist_visible_rows_for(PL_MIN_HEIGHT, true), 3);
    assert_eq!(playlist_visible_rows_for(PL_HEIGHT, true), 6);
    assert_eq!(playlist_visible_rows_for(240, true), 15);
    assert_eq!(playlist_visible_rows_for(PL_MAX_HEIGHT, true), 38);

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
    // Row 12 (current, beyond default 6 nav rows) is rendered with selected_bg
    assert!(
        region_contains_color(
            &img,
            12,
            pl_y_u32 + 32 + 12 * 10,
            243,
            10,
            skin.pledit_config.selected_bg
        ),
        "stretched playlist (nav enabled) should render row 12 visibly"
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
        skin.hit_test(&st, 40.0, pl_y + 32.0 + 12.0 * 10.0 + 3.0),
        Some(ClassicHit::PlaylistRow(12))
    );

    // Legacy mode (pl_nav_enabled = false) preserves exact py=21 row layout and hit-testing
    let mut st_legacy = st.clone();
    st_legacy.pl_nav_enabled = false;
    let img_legacy = skin.render_composite(&st_legacy);
    assert!(
        region_contains_color(
            &img_legacy,
            12,
            pl_y_u32 + 20 + 12 * 10,
            243,
            10,
            skin.pledit_config.selected_bg
        ),
        "stretched playlist (legacy mode) should render row 12 visibly"
    );
    assert_eq!(
        skin.hit_test(&st_legacy, 40.0, pl_y + 21.0 + 12.0 * 10.0 + 3.0),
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

#[test]
fn pl_nav_tabs_hit_test_contiguously_with_zero_gaps_or_overlaps() {
    let skin = WszSkin::default_clean_room();
    let st = ClassicRenderState::default();
    assert!(st.pl_nav_enabled);
    assert_eq!(st.pl_active_tab, ClassicPlTab::Queue);
    assert!(st.pl_breadcrumb.is_none());
    assert!(st.pl_search_text.is_empty());
    assert!(!st.pl_search_focused);

    let pl_y = (MAIN_HEIGHT + EQ_HEIGHT) as f32;
    let expected_order = [
        ClassicPlTab::Queue,
        ClassicPlTab::Liked,
        ClassicPlTab::Playlists,
        ClassicPlTab::Recent,
        ClassicPlTab::Dj,
        ClassicPlTab::Search,
    ];

    for py in 20..31 {
        let mut seen: Vec<ClassicPlTab> = Vec::new();
        let mut counts = [0usize; 6];
        for xi in 12..=255 {
            let hit = skin.hit_test(&st, xi as f32, pl_y + py as f32);
            let Some(ClassicHit::PlTab(tab)) = hit else {
                panic!("gap at ({xi}, py={py}): expected PlTab, got {hit:?}");
            };
            if seen.last().copied() != Some(tab) {
                assert!(
                    !seen.contains(&tab),
                    "overlapping or non-contiguous tab {tab:?} at x={xi}, py={py}"
                );
                seen.push(tab);
            }
            let tab_idx = expected_order
                .iter()
                .position(|&t| t == tab)
                .expect("tab should be one of the 6 default ClassicPlTab variants");
            counts[tab_idx] += 1;
        }
        assert_eq!(seen, expected_order, "tab order mismatch at py={py}");
        let expected_layout = astoria_wsz::pl_tab_layout(astoria_wsz::PL_MIN_WIDTH);
        for (i, &w) in counts.iter().enumerate() {
            let expected_w = (expected_layout[i].3 - expected_layout[i].2) as usize;
            let expected_w = if i == expected_order.len() - 1 {
                expected_w + 1
            } else {
                expected_w
            };
            assert_eq!(
                w, expected_w,
                "tab {i} width {w} at py={py} should match pl_tab_layout"
            );
        }
    }

    // 1px gap row (py=31) between nav strip and row 0 must not hit a tab
    assert_eq!(skin.hit_test(&st, 40.0, pl_y + 31.0), None);
}

#[test]
fn pl_breadcrumb_renders_and_hit_tests_back_and_play_all() {
    let mut skin = WszSkin::default_clean_room();
    skin.pledit_config = PleditConfig {
        normal: [28, 224, 104, 255],
        current: [255, 248, 224, 255],
        normal_bg: [8, 10, 14, 255],
        selected_bg: [36, 72, 208, 255],
        font: "Arial".to_string(),
    };

    let mut st = ClassicRenderState::default();
    st.pl_breadcrumb = Some("Late Night Classics - Playlist".to_string());

    let pl_y_u32 = MAIN_HEIGHT + EQ_HEIGHT;
    let pl_y = pl_y_u32 as f32;

    for py in 20..31 {
        for xi in 12..=30 {
            assert_eq!(
                skin.hit_test(&st, xi as f32, pl_y + py as f32),
                Some(ClassicHit::PlBreadcrumbBack),
                "expected PlBreadcrumbBack at ({xi}, py={py})"
            );
        }
        for xi in 31..=221 {
            assert_eq!(
                skin.hit_test(&st, xi as f32, pl_y + py as f32),
                None,
                "expected None in breadcrumb title span at ({xi}, py={py})"
            );
        }
        for xi in 222..=255 {
            assert_eq!(
                skin.hit_test(&st, xi as f32, pl_y + py as f32),
                Some(ClassicHit::PlBreadcrumbPlayAll),
                "expected PlBreadcrumbPlayAll at ({xi}, py={py})"
            );
        }
    }

    let img = skin.render_composite(&st);
    // [<] back chip: x=12..30, py=20..30
    assert!(region_contains_color(
        &img,
        12,
        pl_y_u32 + 20,
        18,
        10,
        skin.pledit_config.selected_bg
    ));
    assert!(region_contains_color(
        &img,
        12,
        pl_y_u32 + 20,
        18,
        10,
        skin.pledit_config.current
    ));
    // Crumb title: x=33..220, py=20..30 (text in current, no selected_bg)
    assert!(region_contains_color(
        &img,
        33,
        pl_y_u32 + 20,
        187,
        10,
        skin.pledit_config.current
    ));
    assert!(!region_contains_color(
        &img,
        33,
        pl_y_u32 + 20,
        187,
        10,
        skin.pledit_config.selected_bg
    ));
    // [PLAY] chip: x=223..255, py=20..30
    assert!(region_contains_color(
        &img,
        223,
        pl_y_u32 + 20,
        32,
        10,
        skin.pledit_config.selected_bg
    ));
    assert!(region_contains_color(
        &img,
        223,
        pl_y_u32 + 20,
        32,
        10,
        skin.pledit_config.current
    ));
}

#[test]
fn pl_search_bar_hit_tests_at_default_and_stretched_heights() {
    let skin = WszSkin::default_clean_room();
    let pl_y = (MAIN_HEIGHT + EQ_HEIGHT) as f32;

    for &pl_h in &[PL_HEIGHT, 260u32] {
        let mut st = ClassicRenderState::default();
        st.pl_height = pl_h;
        for i in 0..30 {
            st.playlist_rows.push(ClassicTrackRow {
                label: format!("Track {i}"),
                duration_text: "03:00".to_string(),
                is_current: i == 0,
            });
        }

        let search_top = pl_h - 50;
        let search_bot = pl_h - 38;
        for py in search_top..search_bot {
            // Non-Search tab with empty filter: [FILTER... (12..205)] [LYR (206..230)] [DEV (231..255)]
            for xi in 12..206 {
                assert_eq!(
                    skin.hit_test(&st, xi as f32, pl_y + py as f32),
                    Some(ClassicHit::PlSearchBox),
                    "expected PlSearchBox at pl_h={pl_h}, ({xi}, py={py})"
                );
            }
            for xi in 206..231 {
                assert_eq!(
                    skin.hit_test(&st, xi as f32, pl_y + py as f32),
                    Some(ClassicHit::PlQuickLyrics),
                    "expected PlQuickLyrics at pl_h={pl_h}, ({xi}, py={py})"
                );
            }
            for xi in 231..=255 {
                assert_eq!(
                    skin.hit_test(&st, xi as f32, pl_y + py as f32),
                    Some(ClassicHit::PlQuickConnect),
                    "expected PlQuickConnect at pl_h={pl_h}, ({xi}, py={py})"
                );
            }
        }

        // Last visible row hits cleanly and 1px gap above search bar does not leak
        let vis = playlist_visible_rows_for(pl_h, true);
        let last_row_py = 32 + (vis - 1) * 10 + 4;
        assert_eq!(
            skin.hit_test(&st, 40.0, pl_y + last_row_py as f32),
            Some(ClassicHit::PlaylistRow(vis - 1))
        );
        assert_eq!(skin.hit_test(&st, 40.0, pl_y + (pl_h - 51) as f32), None);
    }
}

#[test]
fn pl_active_tab_highlight_uses_pledit_selected_bg_exclusively() {
    let mut skin = WszSkin::default_clean_room();
    skin.pledit_config = PleditConfig {
        normal: [20, 230, 90, 255],
        current: [252, 248, 220, 255],
        normal_bg: [6, 8, 10, 255],
        selected_bg: [34, 72, 204, 255],
        font: "Arial".to_string(),
    };

    let tab_rects: Vec<(ClassicPlTab, u32, u32)> =
        astoria_wsz::pl_tab_layout(astoria_wsz::PL_MIN_WIDTH)
            .iter()
            .map(|&(tab, _, x0, x1)| (tab, x0 as u32, (x1 - x0) as u32))
            .collect();
    let pl_y = MAIN_HEIGHT + EQ_HEIGHT;

    let mut rendered: Vec<(ClassicPlTab, RgbaImage)> = Vec::new();
    for &(active_tab, _, _) in &tab_rects {
        let mut st = ClassicRenderState::default();
        st.pl_active_tab = active_tab;
        let img = skin.render_composite(&st);

        for &(tab, x0, w) in &tab_rects {
            if tab == active_tab {
                assert!(
                    region_contains_color(&img, x0, pl_y + 20, w, 10, skin.pledit_config.selected_bg),
                    "active tab {active_tab:?} must fill with PLEDIT.TXT selected_bg"
                );
                assert!(
                    region_contains_color(&img, x0, pl_y + 20, w, 10, skin.pledit_config.current),
                    "active tab {active_tab:?} must draw label in PLEDIT.TXT current"
                );
            } else {
                assert!(
                    !region_contains_color(&img, x0, pl_y + 20, w, 10, skin.pledit_config.selected_bg),
                    "inactive tab {tab:?} must NOT contain selected_bg when {active_tab:?} is active"
                );
                assert!(
                    region_contains_color(&img, x0, pl_y + 20, w, 10, skin.pledit_config.normal_bg),
                    "inactive tab {tab:?} must use normal_bg"
                );
                assert!(
                    region_contains_color(&img, x0, pl_y + 20, w, 10, skin.pledit_config.normal),
                    "inactive tab {tab:?} must draw label in PLEDIT.TXT normal"
                );
            }
        }

        // Horizontal divider at py=30 must differ from normal_bg across the well
        assert_ne!(img.get_pixel(20, pl_y + 30), skin.pledit_config.normal_bg);
        rendered.push((active_tab, img));
    }

    // Switching active tab changes each tab's pixels cleanly
    for (idx, &(tab, x0, w)) in tab_rects.iter().enumerate() {
        let other = (idx + 1) % tab_rects.len();
        assert!(
            region_differs(&rendered[idx].1, &rendered[other].1, x0, pl_y + 20, w, 10),
            "tab {tab:?} pixels must differ between active and inactive states"
        );
    }
}

#[test]
fn pl_search_bar_renders_focused_text_cursor_and_prevents_row_overlap() {
    let mut skin = WszSkin::default_clean_room();
    skin.pledit_config = PleditConfig {
        normal: [36, 232, 112, 255],
        current: [255, 250, 232, 255],
        normal_bg: [5, 7, 9, 255],
        selected_bg: [42, 82, 214, 255],
        font: "Arial".to_string(),
    };

    let pl_y = MAIN_HEIGHT + EQ_HEIGHT;

    for &pl_h in &[PL_HEIGHT, 260u32] {
        let mut st_idle = ClassicRenderState::default();
        st_idle.pl_height = pl_h;
        for i in 0..20 {
            st_idle.playlist_rows.push(ClassicTrackRow {
                label: format!("Row {i}"),
                duration_text: "03:45".to_string(),
                is_current: true,
            });
        }
        let img_idle = skin.render_composite(&st_idle);

        let search_top = pl_y + pl_h - 50;
        // Unfocused empty search bar: muted placeholder, idle border, inactive GO chip
        assert_ne!(img_idle.get_pixel(20, search_top), skin.pledit_config.current);
        assert_ne!(img_idle.get_pixel(20, search_top), skin.pledit_config.normal_bg);
        assert!(!region_contains_color(
            &img_idle,
            236,
            search_top + 1,
            19,
            10,
            skin.pledit_config.selected_bg
        ));
        // Rows never overwrite nav divider (py=30) or search border (py=pl_h-50)
        assert_ne!(img_idle.get_pixel(20, pl_y + 30), skin.pledit_config.selected_bg);
        assert_ne!(img_idle.get_pixel(20, search_top), skin.pledit_config.selected_bg);

        // Focused search bar with query text
        let mut st_focus = st_idle.clone();
        st_focus.pl_search_focused = true;
        st_focus.pl_search_text = "daft punk".to_string();
        let img_focus = skin.render_composite(&st_focus);

        assert!(region_differs(&img_idle, &img_focus, 12, search_top, 223, 12));
        // Focused top border uses current text color
        assert_eq!(img_focus.get_pixel(20, search_top), skin.pledit_config.current);
        // Focused input contains both FIND: / cursor (current) and query glyphs (normal)
        assert!(region_contains_color(
            &img_focus,
            12,
            search_top + 1,
            223,
            11,
            skin.pledit_config.current
        ));
        assert!(region_contains_color(
            &img_focus,
            39,
            search_top + 1,
            196,
            11,
            skin.pledit_config.normal
        ));

        // Verify exact 4x7 solid cursor bar in current color inside (12..235, pl_h-50..pl_h-38)
        let mut found_cursor = false;
        let cursor_y = search_top + 3;
        for cx in 39..=(235 - 4) {
            let mut solid = true;
            for dy in 0..7u32 {
                for dx in 0..4u32 {
                    if img_focus.get_pixel(cx + dx, cursor_y + dy) != skin.pledit_config.current {
                        solid = false;
                        break;
                    }
                }
                if !solid {
                    break;
                }
            }
            if solid {
                found_cursor = true;
                break;
            }
        }
        assert!(
            found_cursor,
            "focused search bar at pl_h={pl_h} must draw a solid 4x7 pixel cursor inside x=12..235"
        );

        // Active [X] clear chip (x=192..205) lights up with selected_bg + current text
        assert!(region_contains_color(
            &img_focus,
            192,
            search_top + 1,
            13,
            10,
            skin.pledit_config.selected_bg
        ));
        assert!(region_contains_color(
            &img_focus,
            192,
            search_top + 1,
            13,
            10,
            skin.pledit_config.current
        ));

        // Active [LYR] (x=206..230) and [JAM]/[DEV] (x=231..255) pills highlight cleanly
        let mut st_pills = st_focus.clone();
        st_pills.show_lyrics = true;
        st_pills.pl_jam_active = true;
        let img_pills = skin.render_composite(&st_pills);
        assert!(region_contains_color(
            &img_pills,
            206,
            search_top + 1,
            24,
            10,
            skin.pledit_config.selected_bg
        ));
        assert!(region_contains_color(
            &img_pills,
            231,
            search_top + 1,
            24,
            10,
            skin.pledit_config.selected_bg
        ));

        // Very long query scrolls to trailing visible slice inside x=39..190
        let mut st_long_a = st_focus.clone();
        st_long_a.pl_search_text =
            "A VERY LONG SPOTIFY PLAYLIST SEARCH QUERY THAT OVERFLOWS THE INPUT WELL ALPHA"
                .to_string();
        let mut st_long_b = st_focus.clone();
        st_long_b.pl_search_text =
            "A VERY LONG SPOTIFY PLAYLIST SEARCH QUERY THAT OVERFLOWS THE INPUT WELL OMEGA"
                .to_string();
        let img_long_a = skin.render_composite(&st_long_a);
        let img_long_b = skin.render_composite(&st_long_b);
        assert!(
            region_differs(&img_long_a, &img_long_b, 39, search_top + 1, 150, 11),
            "long search query must display its trailing visible slice"
        );
    }
}

fn wcag_luminance(rgba: [u8; 4]) -> f64 {
    let lin = |c: u8| {
        let s = c as f64 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(rgba[0]) + 0.7152 * lin(rgba[1]) + 0.0722 * lin(rgba[2])
}

fn wcag_contrast(a: [u8; 4], b: [u8; 4]) -> f64 {
    let la = wcag_luminance(a);
    let lb = wcag_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn assert_palette_wcag(label: &str, pal: &SkinUiPalette) {
    let all = [
        pal.chassis,
        pal.panel,
        pal.chassis_text,
        pal.chassis_text_muted,
        pal.bevel_light,
        pal.bevel_dark,
        pal.button_bg,
        pal.button_hover,
        pal.button_down,
        pal.button_text,
        pal.well_bg,
        pal.well_text,
        pal.well_text_muted,
        pal.well_current,
        pal.selected_bg,
        pal.selected_text,
        pal.accent,
        pal.accent_alt,
        pal.titlebar_bg,
        pal.titlebar_text,
    ];
    for (idx, c) in all.iter().enumerate() {
        assert_eq!(c[3], 255, "{label}: palette field {idx} must be opaque");
    }

    assert!(
        wcag_contrast(pal.chassis_text, pal.chassis) >= 4.5,
        "{label}: chassis_text {:?} on chassis {:?} contrast {:.2} < 4.5",
        pal.chassis_text,
        pal.chassis,
        wcag_contrast(pal.chassis_text, pal.chassis)
    );
    assert!(
        wcag_contrast(pal.chassis_text_muted, pal.chassis) >= 3.0,
        "{label}: chassis_text_muted contrast < 3.0"
    );
    assert!(
        wcag_contrast(pal.button_text, pal.button_bg) >= 4.5,
        "{label}: button_text {:?} on button_bg {:?} contrast {:.2} < 4.5",
        pal.button_text,
        pal.button_bg,
        wcag_contrast(pal.button_text, pal.button_bg)
    );
    assert!(
        wcag_contrast(pal.button_text, pal.button_hover) >= 4.5,
        "{label}: button_text {:?} on button_hover {:?} contrast {:.2} < 4.5",
        pal.button_text,
        pal.button_hover,
        wcag_contrast(pal.button_text, pal.button_hover)
    );
    assert!(
        wcag_contrast(pal.well_text, pal.well_bg) >= 4.5,
        "{label}: well_text {:?} on well_bg {:?} contrast {:.2} < 4.5",
        pal.well_text,
        pal.well_bg,
        wcag_contrast(pal.well_text, pal.well_bg)
    );
    assert!(
        wcag_contrast(pal.well_text_muted, pal.well_bg) >= 3.0,
        "{label}: well_text_muted contrast < 3.0"
    );
    assert!(
        wcag_contrast(pal.well_current, pal.well_bg) >= 4.5,
        "{label}: well_current contrast < 4.5"
    );
    assert!(
        wcag_contrast(pal.selected_text, pal.selected_bg) >= 4.5,
        "{label}: selected_text {:?} on selected_bg {:?} contrast {:.2} < 4.5",
        pal.selected_text,
        pal.selected_bg,
        wcag_contrast(pal.selected_text, pal.selected_bg)
    );
    assert!(
        wcag_contrast(pal.titlebar_text, pal.titlebar_bg) >= 4.5,
        "{label}: titlebar_text {:?} on titlebar_bg {:?} contrast {:.2} < 4.5",
        pal.titlebar_text,
        pal.titlebar_bg,
        wcag_contrast(pal.titlebar_text, pal.titlebar_bg)
    );
    assert!(
        wcag_contrast(pal.accent, pal.chassis) >= 3.0,
        "{label}: accent {:?} on chassis {:?} contrast {:.2} < 3.0",
        pal.accent,
        pal.chassis,
        wcag_contrast(pal.accent, pal.chassis)
    );
    assert_ne!(pal.panel, pal.chassis, "{label}: panel should differ from chassis");
    assert_ne!(pal.button_hover, pal.button_bg, "{label}: button_hover should differ");
    assert_ne!(pal.button_down, pal.button_bg, "{label}: button_down should differ");
    assert_ne!(pal.selected_bg, pal.well_bg, "{label}: selected_bg should differ from well_bg");
}

#[test]
fn sample_ui_palette_enforces_wcag_contrast_across_default_dark_and_light_skins() {
    // 1. Clean-room Astoria Slate default
    let default_skin = WszSkin::default_clean_room();
    let pal_default = default_skin.sample_ui_palette();
    assert_palette_wcag("clean_default", &pal_default);
    assert_eq!(pal_default.well_bg, default_skin.pledit_config.normal_bg);
    assert!(wcag_luminance(pal_default.chassis) < 0.15);

    // 2. Synthetic dark neon skin (with broken low-contrast selected_bg & current)
    let mut dark_skin = default_skin.clone();
    dark_skin.main = RgbaImage::new(275, 116, [12, 16, 14, 255]);
    dark_skin.cbuttons = RgbaImage::new(136, 36, [24, 30, 26, 255]);
    dark_skin.titlebar = RgbaImage::new(344, 87, [14, 20, 16, 255]);
    dark_skin.titlebar.fill_rect(47, 5, 70, 4, [0, 224, 96, 255]);
    dark_skin.pledit_config = PleditConfig {
        normal: [0, 255, 72, 255],
        current: [18, 22, 18, 255],    // intentionally bad contrast on black
        normal_bg: [4, 6, 4, 255],
        selected_bg: [6, 8, 6, 255],   // intentionally indistinguishable from well_bg
        font: "Arial".to_string(),
    };
    let pal_dark = dark_skin.sample_ui_palette();
    assert_palette_wcag("synthetic_dark", &pal_dark);
    assert_eq!(pal_dark.chassis, [12, 16, 14, 255]);
    assert!(wcag_luminance(pal_dark.chassis_text) > 0.5);

    // 3. Synthetic light platinum skin (Windows Classic style)
    let mut light_skin = default_skin.clone();
    light_skin.main = RgbaImage::new(275, 116, [204, 204, 204, 255]);
    light_skin.cbuttons = RgbaImage::new(136, 36, [212, 212, 212, 255]);
    light_skin.cbuttons.fill_rect(1, 1, 44, 1, [252, 252, 252, 255]);
    light_skin.cbuttons.fill_rect(2, 16, 44, 1, [76, 76, 76, 255]);
    light_skin.titlebar = RgbaImage::new(344, 87, [0, 0, 128, 255]);
    light_skin.pledit_config = PleditConfig {
        normal: [16, 16, 20, 255],
        current: [255, 255, 255, 255],
        normal_bg: [252, 252, 252, 255],
        selected_bg: [0, 0, 128, 255],
        font: "Tahoma".to_string(),
    };
    let pal_light = light_skin.sample_ui_palette();
    assert_palette_wcag("synthetic_light_platinum", &pal_light);
    assert_eq!(pal_light.chassis, [204, 204, 204, 255]);
    assert!(wcag_luminance(pal_light.chassis_text) < 0.12);
    assert_eq!(pal_light.titlebar_bg, [0, 0, 128, 255]);
    assert!(wcag_luminance(pal_light.titlebar_text) > 0.7);

    // 4. Synthetic yellow high-chroma skin & mid-gray worst-case crossover skin
    let mut yellow_skin = default_skin.clone();
    yellow_skin.main = RgbaImage::new(275, 116, [244, 210, 44, 255]);
    yellow_skin.cbuttons = RgbaImage::new(136, 36, [250, 224, 92, 255]);
    yellow_skin.titlebar = RgbaImage::new(344, 87, [224, 176, 22, 255]);
    yellow_skin.pledit_config = PleditConfig {
        normal: [215, 205, 45, 255],
        current: [245, 240, 120, 255],
        normal_bg: [255, 244, 180, 255],
        selected_bg: [232, 180, 16, 255],
        font: "Arial".to_string(),
    };
    assert_palette_wcag("synthetic_yellow", &yellow_skin.sample_ui_palette());

    let mut midgray_skin = default_skin.clone();
    midgray_skin.main = RgbaImage::new(275, 116, [110, 110, 110, 255]);
    midgray_skin.cbuttons = RgbaImage::new(136, 36, [110, 110, 110, 255]);
    midgray_skin.titlebar = RgbaImage::new(344, 87, [118, 118, 118, 255]);
    assert_palette_wcag("synthetic_midgray", &midgray_skin.sample_ui_palette());
}

#[test]
fn render_dialog_frame_draws_exact_opaque_1x_chrome_bevel_and_title() {
    assert_eq!(DIALOG_TITLE_HEIGHT, 14);
    assert_eq!(DIALOG_BORDER_PAD, 4);

    let skin = WszSkin::default_clean_room();
    let pal = skin.sample_ui_palette();
    let frame = skin.render_dialog_frame(264, 180, "TRACK MENU");
    assert_eq!(frame.width, 264);
    assert_eq!(frame.height, 180);

    // Every pixel must be opaque RGBA
    for (idx, px) in frame.pixels.chunks_exact(4).enumerate() {
        assert_eq!(px[3], 255, "dialog pixel {idx} must be fully opaque");
    }

    // Top 14px titlebar must render non-uniform chrome + stamped title badge
    let blank_title = skin.render_dialog_frame(264, 180, "");
    assert!(
        region_differs(&frame, &blank_title, 70, 2, 124, 10),
        "dialog titlebar must render visible TEXT.BMP title badge"
    );
    let other_title = skin.render_dialog_frame(264, 180, "SPOTIFY");
    assert!(
        region_differs(&frame, &other_title, 70, 2, 124, 10),
        "different dialog titles must produce distinct titlebar badge pixels"
    );

    // Crisp outer 1px hairline + inner 1px raised 3D bevel + chassis fill
    assert_eq!(frame.get_pixel(0, 40), pal.bevel_dark);
    assert_eq!(frame.get_pixel(263, 40), pal.bevel_dark);
    assert_eq!(frame.get_pixel(130, 179), pal.bevel_dark);
    assert_eq!(frame.get_pixel(1, 40), pal.bevel_light);
    assert_eq!(frame.get_pixel(130, 14), pal.bevel_light);
    assert_eq!(frame.get_pixel(262, 40), pal.bevel_dark);
    assert_eq!(frame.get_pixel(130, 178), pal.bevel_dark);
    assert_eq!(frame.get_pixel(40, 60), pal.chassis);

    // Fallback path when titlebar/text sprites are minimal still renders cleanly
    let mut minimal_skin = skin.clone();
    minimal_skin.titlebar = RgbaImage::new(16, 8, [30, 40, 60, 255]);
    minimal_skin.text = RgbaImage::new(10, 6, [0, 0, 0, 255]);
    let min_pal = minimal_skin.sample_ui_palette();
    let min_a = minimal_skin.render_dialog_frame(200, 120, "OPTIONS");
    let min_b = minimal_skin.render_dialog_frame(200, 120, "");
    assert_eq!(min_a.width, 200);
    assert_eq!(min_a.height, 120);
    assert!(region_differs(&min_a, &min_b, 40, 2, 120, 10));
    // Fallback titlebar draws crisp 9x9 [X] close icon at top-right (width-12..width-3, y=2..11)
    assert!(
        region_contains_color(&min_a, 188, 2, 9, 9, min_pal.button_text),
        "fallback dialog titlebar must draw crisp 9x9 [X] close icon at top-right"
    );
}

#[test]
fn hit_rect_matches_hit_test_across_main_shade_eq_and_playlist() {
    let skin = WszSkin::default_clean_room();

    let same_variant = |a: ClassicHit, b: ClassicHit| -> bool {
        match (a, b) {
            (ClassicHit::Seek(_), ClassicHit::Seek(_))
            | (ClassicHit::Volume(_), ClassicHit::Volume(_))
            | (ClassicHit::Balance(_), ClassicHit::Balance(_))
            | (ClassicHit::EqPreamp(_), ClassicHit::EqPreamp(_))
            | (ClassicHit::PlaylistScroll(_), ClassicHit::PlaylistScroll(_)) => true,
            (ClassicHit::EqBand(ba, _), ClassicHit::EqBand(bb, _)) => ba == bb,
            _ => a == b,
        }
    };

    let check_roundtrip = |st: &ClassicRenderState, hits: &[ClassicHit]| {
        let total_h = skin.logical_height(st) as f32;
        for &hit in hits {
            let (x, y, w, h) = skin
                .hit_rect(st, hit)
                .unwrap_or_else(|| panic!("expected Some hit_rect for {hit:?}"));
            assert!(w > 0.0 && h > 0.0, "non-positive rect for {hit:?}: ({x},{y},{w},{h})");
            assert!(
                x >= 0.0 && y >= 0.0 && x + w <= WINAMP_WIDTH as f32 && y + h <= total_h,
                "out-of-bounds rect for {hit:?}: ({x},{y},{w},{h}) vs {WINAMP_WIDTH}x{total_h}"
            );
            let cx = x + w * 0.5;
            let cy = y + h * 0.5;
            let got = skin
                .hit_test(st, cx, cy)
                .unwrap_or_else(|| panic!("center ({cx},{cy}) of {hit:?} missed hit_test"));
            assert!(
                same_variant(got, hit),
                "center ({cx},{cy}) of {hit:?} hit {got:?} instead"
            );
        }
    };

    // 1. Standard full Classic layout (Main + EQ + Playlist with Nav/Search)
    let st = ClassicRenderState::default();
    assert_eq!(skin.hit_rect(&st, ClassicHit::DragWindow), None);
    assert_eq!(skin.hit_rect(&st, ClassicHit::PlaylistRow(0)), None);
    assert_eq!(skin.hit_rect(&st, ClassicHit::PlBreadcrumbBack), None);
    assert_eq!(skin.hit_rect(&st, ClassicHit::PlBreadcrumbPlayAll), None);
    assert_eq!(skin.hit_rect(&st, ClassicHit::EqBand(10, 0.0)), None);

    check_roundtrip(
        &st,
        &[
            ClassicHit::MainMenu,
            ClassicHit::MinimizeWindow,
            ClassicHit::ToggleShade,
            ClassicHit::CloseWindow,
            ClassicHit::ClutterInfo,
            ClassicHit::ClutterDoubleSize,
            ClassicHit::ToggleTimeMode,
            ClassicHit::SetMono(true),
            ClassicHit::SetMono(false),
            ClassicHit::ToggleVis,
            ClassicHit::Volume(0.5),
            ClassicHit::Balance(0.0),
            ClassicHit::ToggleEq,
            ClassicHit::TogglePl,
            ClassicHit::Seek(0.5),
            ClassicHit::Prev,
            ClassicHit::Play,
            ClassicHit::Pause,
            ClassicHit::Stop,
            ClassicHit::Next,
            ClassicHit::Eject,
            ClassicHit::Shuffle,
            ClassicHit::Repeat,
            ClassicHit::EqToggleOn,
            ClassicHit::EqToggleAuto,
            ClassicHit::EqPresets,
            ClassicHit::EqPreamp(0.0),
            ClassicHit::EqBand(0, 0.0),
            ClassicHit::EqBand(9, 0.0),
            ClassicHit::PlaylistScroll(1),
            ClassicHit::PlTab(ClassicPlTab::Queue),
            ClassicHit::PlTab(ClassicPlTab::Liked),
            ClassicHit::PlTab(ClassicPlTab::Playlists),
            ClassicHit::PlTab(ClassicPlTab::Recent),
            ClassicHit::PlTab(ClassicPlTab::Dj),
            ClassicHit::PlTab(ClassicPlTab::Search),
            ClassicHit::PlSearchBox,
            ClassicHit::PlQuickLyrics,
            ClassicHit::PlQuickConnect,
            ClassicHit::PlAdd,
            ClassicHit::PlRem,
            ClassicHit::PlSel,
            ClassicHit::PlMisc,
            ClassicHit::PlListOpts,
            ClassicHit::ResizePlHeight,
            ClassicHit::ResizeGrip,
        ],
    );

    // 2. Drilled breadcrumb mode & stretched playlist height
    let mut st_crumb = st.clone();
    st_crumb.pl_height = 260;
    st_crumb.pl_breadcrumb = Some("DISCOVER WEEKLY".to_string());
    st_crumb.pl_search_text = "djo".to_string();
    assert_eq!(skin.hit_rect(&st_crumb, ClassicHit::PlTab(ClassicPlTab::Queue)), None);
    check_roundtrip(
        &st_crumb,
        &[
            ClassicHit::PlBreadcrumbBack,
            ClassicHit::PlBreadcrumbPlayAll,
            ClassicHit::PlSearchBox,
            ClassicHit::PlSearchSubmit,
            ClassicHit::PlQuickLyrics,
            ClassicHit::PlQuickConnect,
            ClassicHit::PlAdd,
            ClassicHit::ResizePlHeight,
            ClassicHit::ResizeGrip,
        ],
    );

    // 3. Shade mode
    let mut st_shade = st.clone();
    st_shade.shade_mode = true;
    assert_eq!(skin.hit_rect(&st_shade, ClassicHit::EqToggleOn), None);
    assert_eq!(skin.hit_rect(&st_shade, ClassicHit::PlAdd), None);
    assert_eq!(skin.hit_rect(&st_shade, ClassicHit::ResizeGrip), None);
    check_roundtrip(
        &st_shade,
        &[
            ClassicHit::MainMenu,
            ClassicHit::ToggleTimeMode,
            ClassicHit::Prev,
            ClassicHit::Play,
            ClassicHit::Pause,
            ClassicHit::Stop,
            ClassicHit::Next,
            ClassicHit::Eject,
            ClassicHit::MinimizeWindow,
            ClassicHit::ToggleShade,
            ClassicHit::CloseWindow,
        ],
    );

    // 4. Hidden EQ / hidden PL fallback ResizeGrip rects
    let mut st_no_pl = st.clone();
    st_no_pl.show_pl = false;
    assert_eq!(skin.hit_rect(&st_no_pl, ClassicHit::PlAdd), None);
    assert_eq!(skin.hit_rect(&st_no_pl, ClassicHit::ResizePlHeight), None);
    check_roundtrip(&st_no_pl, &[ClassicHit::EqBand(4, 0.0), ClassicHit::ResizeGrip]);

    let mut st_main_only = st_no_pl.clone();
    st_main_only.show_eq = false;
    assert_eq!(skin.hit_rect(&st_main_only, ClassicHit::EqBand(0, 0.0)), None);
    check_roundtrip(&st_main_only, &[ClassicHit::Shuffle, ClassicHit::ResizeGrip]);
}

#[test]
fn hit_test_with_rect_returns_distinct_exact_rects_for_duplicate_controls() {
    let skin = WszSkin::default_clean_room();
    let st = ClassicRenderState::default();
    let eq_y = MAIN_HEIGHT as f32;
    let pl_y = (MAIN_HEIGHT + EQ_HEIGHT) as f32;
    let pl_bot_y = pl_y + (PL_HEIGHT - 38) as f32;

    // 1. Playlist bottom mini-transport Play vs Main window Play
    let (h_main_play, r_main_play) = skin.hit_test_with_rect(&st, 48.0, 95.0).unwrap();
    let (h_pl_play, r_pl_play) = skin
        .hit_test_with_rect(&st, 145.0, pl_bot_y + 25.0)
        .unwrap();
    assert_eq!(h_main_play, ClassicHit::Play);
    assert_eq!(h_pl_play, ClassicHit::Play);
    assert_ne!(r_main_play, r_pl_play);
    assert_eq!(r_main_play, (39.0, 88.0, 23.0, 18.0));
    assert_eq!(r_pl_play, (142.0, pl_bot_y + 20.0, 9.0, 13.0));

    // Playlist bottom mini-clock ToggleTimeMode vs Main LCD clock
    let (h_main_clk, r_main_clk) = skin.hit_test_with_rect(&st, 65.0, 32.0).unwrap();
    let (h_pl_clk, r_pl_clk) = skin
        .hit_test_with_rect(&st, 205.0, pl_bot_y + 25.0)
        .unwrap();
    assert_eq!(h_main_clk, ClassicHit::ToggleTimeMode);
    assert_eq!(h_pl_clk, ClassicHit::ToggleTimeMode);
    assert_ne!(r_main_clk, r_pl_clk);
    assert_eq!(r_pl_clk, (188.0, pl_bot_y + 20.0, 35.0, 13.0));

    // 2. EQ top-right [X] vs Main EQ toggle button
    let (h_main_eq, r_main_eq) = skin.hit_test_with_rect(&st, 225.0, 62.0).unwrap();
    let (h_eq_x, r_eq_x) = skin.hit_test_with_rect(&st, 268.0, eq_y + 6.0).unwrap();
    assert_eq!(h_main_eq, ClassicHit::ToggleEq);
    assert_eq!(h_eq_x, ClassicHit::ToggleEq);
    assert_ne!(r_main_eq, r_eq_x);
    assert_eq!(r_eq_x, (264.0, eq_y + 3.0, 10.0, 9.0));

    // 3. PL top-right [X] vs Main PL toggle button
    let (h_main_pl, r_main_pl) = skin.hit_test_with_rect(&st, 250.0, 62.0).unwrap();
    let (h_pl_x, r_pl_x) = skin.hit_test_with_rect(&st, 268.0, pl_y + 6.0).unwrap();
    assert_eq!(h_main_pl, ClassicHit::TogglePl);
    assert_eq!(h_pl_x, ClassicHit::TogglePl);
    assert_ne!(r_main_pl, r_pl_x);
    assert_eq!(r_pl_x, (264.0, pl_y + 3.0, 10.0, 9.0));

    // 4. Main top-left O, Clutterbar O (Options), and Main bottom-right lightning bolt return distinct rects
    let (h_tb_menu, r_tb_menu) = skin.hit_test_with_rect(&st, 10.0, 6.0).unwrap();
    let (h_cl_menu, r_cl_menu) = skin.hit_test_with_rect(&st, 13.0, 26.0).unwrap();
    let (h_bolt_menu, r_bolt_menu) = skin.hit_test_with_rect(&st, 258.0, 96.0).unwrap();
    assert_eq!(h_tb_menu, ClassicHit::MainMenu);
    assert_eq!(h_cl_menu, ClassicHit::ClutterOptions);
    assert_eq!(h_bolt_menu, ClassicHit::MainMenu);
    assert_eq!(r_tb_menu, (6.0, 3.0, 10.0, 9.0));
    assert_eq!(r_cl_menu, (10.0, 22.0, 8.0, 9.0));
    assert_eq!(r_bolt_menu, (250.0, 88.0, 19.0, 18.0));

    // 5. Clutterbar V vs Main Visualizer well (both ToggleVis, distinct rects)
    let (h_vis_well, r_vis_well) = skin.hit_test_with_rect(&st, 50.0, 50.0).unwrap();
    let (h_cl_vis, r_cl_vis) = skin.hit_test_with_rect(&st, 13.0, 58.0).unwrap();
    assert_eq!(h_vis_well, ClassicHit::ToggleVis);
    assert_eq!(h_cl_vis, ClassicHit::ToggleVis);
    assert_ne!(r_vis_well, r_cl_vis);
    assert_eq!(r_vis_well, (24.0, 43.0, 76.0, 16.0));
    assert_eq!(r_cl_vis, (10.0, 55.0, 8.0, 10.0));
}

#[test]
fn modular_per_window_renderers_match_dimensions_and_composite_pixels() {
    let skin = WszSkin::default_clean_room();
    let mut st = ClassicRenderState::default();
    st.play_state = ClassicPlayState::Playing;
    st.elapsed_secs = 83;
    st.duration_secs = 245;
    st.track_marquee = "MODULAR WINAMP 2.91 DOCKING ENGINE TEST TRACK".to_string();
    st.marquee_offset = 19;
    st.volume = 0.65;
    st.balance = -0.25;
    st.shuffle = ClassicShuffleMode::Smart;
    st.repeat = ClassicRepeatMode::One;
    st.eq_enabled = true;
    st.eq_auto = true;
    st.eq_preamp_db = 3.5;
    st.eq_bands_db = [6.0, 4.0, 2.0, 0.0, -2.0, -4.0, -1.0, 2.5, 5.0, 7.0];
    for i in 0..19 {
        st.spectrum_bars[i] = (i as f32 + 1.0) / 19.0;
        st.spectrum_peaks[i] = ((i as f32 + 2.0) / 20.0).min(1.0);
    }
    for i in 0..15 {
        st.playlist_rows.push(ClassicTrackRow {
            label: format!("Modular Track {i}"),
            duration_text: "03:42".to_string(),
            is_current: i == 2,
        });
    }
    st.playlist_scroll = 1;
    st.pl_search_text = "modular".to_string();
    st.pl_search_focused = true;

    // 1. Default pl_height (145)
    st.pl_height = PL_HEIGHT;
    let composite = skin.render_composite(&st);
    let main_img = skin.render_main_window(&st);
    let eq_img = skin.render_eq_window(&st);
    let pl_145 = skin.render_playlist_window(&st);

    assert_eq!((main_img.width, main_img.height), (WINAMP_WIDTH, MAIN_HEIGHT));
    assert_eq!((eq_img.width, eq_img.height), (WINAMP_WIDTH, EQ_HEIGHT));
    assert_eq!((pl_145.width, pl_145.height), (WINAMP_WIDTH, 145));

    for y in 0..MAIN_HEIGHT {
        for x in 0..WINAMP_WIDTH {
            assert_eq!(
                main_img.get_pixel(x, y),
                composite.get_pixel(x, y),
                "main pixel mismatch at ({x}, {y})"
            );
        }
    }
    for y in 0..EQ_HEIGHT {
        for x in 0..WINAMP_WIDTH {
            assert_eq!(
                eq_img.get_pixel(x, y),
                composite.get_pixel(x, MAIN_HEIGHT + y),
                "eq pixel mismatch at ({x}, {y})"
            );
        }
    }
    for y in 0..145 {
        for x in 0..WINAMP_WIDTH {
            assert_eq!(
                pl_145.get_pixel(x, y),
                composite.get_pixel(x, MAIN_HEIGHT + EQ_HEIGHT + y),
                "playlist(145) pixel mismatch at ({x}, {y})"
            );
        }
    }

    // 2. Stretched pl_height (232)
    let mut st_232 = st.clone();
    st_232.pl_height = 232;
    let comp_232 = skin.render_composite(&st_232);
    let pl_232 = skin.render_playlist_window(&st_232);
    assert_eq!((pl_232.width, pl_232.height), (WINAMP_WIDTH, 232));
    for y in 0..232 {
        for x in 0..WINAMP_WIDTH {
            assert_eq!(
                pl_232.get_pixel(x, y),
                comp_232.get_pixel(x, MAIN_HEIGHT + EQ_HEIGHT + y),
                "playlist(232) pixel mismatch at ({x}, {y})"
            );
        }
    }

    // 3. Shade mode (275x14)
    let mut st_shade = st.clone();
    st_shade.shade_mode = true;
    let comp_shade = skin.render_composite(&st_shade);
    let main_shade = skin.render_main_window(&st_shade);
    assert_eq!((main_shade.width, main_shade.height), (WINAMP_WIDTH, SHADE_HEIGHT));
    assert_eq!(main_shade.pixels, comp_shade.pixels);
}

#[test]
fn zero_alloc_bgra_blitters_write_exact_pixels_strictly_in_bounds() {
    assert_eq!(rgba_to_bgra_u32([0x12, 0x34, 0x56, 0xFF]), 0xFF12_3456);
    assert_eq!(rgba_to_bgra_u32([0xAA, 0xBB, 0xCC, 0x80]), 0x80AA_BBCC);

    let skin = WszSkin::default_clean_room();
    let sentinel: u32 = 0xDEAD_BEEF;

    // 1. blit_rgba_to_bgra with extra row stride padding
    let mut st = ClassicRenderState::default();
    st.play_state = ClassicPlayState::Playing;
    st.vis_mode = ClassicVisMode::Spectrum;
    for i in 0..19 {
        st.spectrum_bars[i] = ((i % 7) as f32 + 1.0) / 7.0;
        st.spectrum_peaks[i] = ((i % 5) as f32 + 1.0) / 5.0;
    }
    let main_rgba = skin.render_main_window(&st);
    let stride = WINAMP_WIDTH as usize + 5;
    let mut strided_buf = vec![sentinel; stride * MAIN_HEIGHT as usize];
    WszSkin::blit_rgba_to_bgra(&main_rgba, &mut strided_buf, stride);
    for y in 0..MAIN_HEIGHT as usize {
        for x in 0..WINAMP_WIDTH as usize {
            let expected = rgba_to_bgra_u32(main_rgba.get_pixel(x as u32, y as u32));
            assert_eq!(strided_buf[y * stride + x], expected);
        }
        for pad in WINAMP_WIDTH as usize..stride {
            assert_eq!(strided_buf[y * stride + pad], sentinel);
        }
    }

    // 2. blit_vis_bgra (Spectrum) strictly inside (24..100, 43..59) and pixel-identical
    let w = WINAMP_WIDTH as usize;
    let h = MAIN_HEIGHT as usize;
    let mut buf = vec![sentinel; w * h];
    skin.blit_vis_bgra(
        ClassicVisMode::Spectrum,
        &st.spectrum_bars,
        &st.spectrum_peaks,
        &st.oscilloscope,
        &mut buf,
        w,
        VIS_X as usize,
        VIS_Y as usize,
    );
    let bg_u32 = rgba_to_bgra_u32(skin.vis_colors.colors[0]);
    let mut non_bg_count = 0usize;
    for y in 0..h {
        for x in 0..w {
            let inside = x >= VIS_X as usize
                && x < (VIS_X + VIS_WIDTH) as usize
                && y >= VIS_Y as usize
                && y < (VIS_Y + VIS_HEIGHT) as usize;
            let got = buf[y * w + x];
            if inside {
                let expected = rgba_to_bgra_u32(main_rgba.get_pixel(x as u32, y as u32));
                assert_eq!(got, expected, "spectrum BGRA mismatch at ({x}, {y})");
                assert_ne!(got, 0);
                if got != bg_u32 {
                    non_bg_count += 1;
                }
            } else {
                assert_eq!(got, sentinel, "blit_vis_bgra touched outside pixel ({x}, {y})");
            }
        }
    }
    assert!(non_bg_count > 100, "spectrum should draw non-background bar/peak pixels");

    // 3. blit_vis_bgra (Oscilloscope) strictly inside (24..100, 43..59) and pixel-identical
    let mut st_osc = st.clone();
    st_osc.vis_mode = ClassicVisMode::Oscilloscope;
    for i in 0..76 {
        st_osc.oscilloscope[i] = ((i as f32) * 0.25).sin();
    }
    let main_osc_rgba = skin.render_main_window(&st_osc);
    buf.fill(sentinel);
    skin.blit_vis_bgra(
        ClassicVisMode::Oscilloscope,
        &st_osc.spectrum_bars,
        &st_osc.spectrum_peaks,
        &st_osc.oscilloscope,
        &mut buf,
        w,
        VIS_X as usize,
        VIS_Y as usize,
    );
    let mut osc_non_bg = 0usize;
    for y in 0..h {
        for x in 0..w {
            let inside = x >= VIS_X as usize
                && x < (VIS_X + VIS_WIDTH) as usize
                && y >= VIS_Y as usize
                && y < (VIS_Y + VIS_HEIGHT) as usize;
            let got = buf[y * w + x];
            if inside {
                let expected = rgba_to_bgra_u32(main_osc_rgba.get_pixel(x as u32, y as u32));
                assert_eq!(got, expected, "oscilloscope BGRA mismatch at ({x}, {y})");
                if got != bg_u32 {
                    osc_non_bg += 1;
                }
            } else {
                assert_eq!(got, sentinel, "oscilloscope touched outside pixel ({x}, {y})");
            }
        }
    }
    assert!(osc_non_bg >= 76, "oscilloscope should render 76 waveform pixels");

    // 4. blit_marquee_bgra strictly inside (111..265, 27..33), both static and scrolling
    for &(text, offset) in &[
        ("ASTORIA CLASSIC", 0usize),
        ("A VERY LONG TRACK TITLE THAT SCROLLS PIXEL SMOOTHLY ACROSS THE LCD", 17usize),
    ] {
        let strip = skin.render_marquee_strip(text, offset);
        buf.fill(sentinel);
        skin.blit_marquee_bgra(
            text,
            offset,
            &mut buf,
            w,
            MARQUEE_X as usize,
            MARQUEE_Y as usize,
        );
        let marquee_bg = rgba_to_bgra_u32(skin.main.get_pixel(MARQUEE_X, MARQUEE_Y));
        let mut lit_pixels = 0usize;
        for y in 0..h {
            for x in 0..w {
                let inside = x >= MARQUEE_X as usize
                    && x < (MARQUEE_X + MARQUEE_WIDTH) as usize
                    && y >= MARQUEE_Y as usize
                    && y < (MARQUEE_Y + MARQUEE_HEIGHT) as usize;
                let got = buf[y * w + x];
                if inside {
                    let sx = (x - MARQUEE_X as usize) as u32;
                    let sy = (y - MARQUEE_Y as usize) as u32;
                    let expected = rgba_to_bgra_u32(strip.get_pixel(sx, sy));
                    assert_eq!(got, expected, "marquee BGRA mismatch at ({x}, {y})");
                    assert_ne!(got, 0);
                    if got != marquee_bg {
                        lit_pixels += 1;
                    }
                } else {
                    assert_eq!(got, sentinel, "marquee touched outside pixel ({x}, {y})");
                }
            }
        }
        assert!(lit_pixels > 20, "marquee should draw visible lit glyph pixels");
    }

    // 5. blit_marquee_bgra samples MAIN.BMP (111, 27) background when clearing empty marquee
    let mut custom_bg_skin = skin.clone();
    let custom_bg = [17, 29, 43, 255];
    custom_bg_skin.main.set_pixel(MARQUEE_X, MARQUEE_Y, custom_bg);
    buf.fill(sentinel);
    custom_bg_skin.blit_marquee_bgra("", 0, &mut buf, w, MARQUEE_X as usize, MARQUEE_Y as usize);
    let expected_custom = rgba_to_bgra_u32(custom_bg);
    for y in MARQUEE_Y as usize..(MARQUEE_Y + MARQUEE_HEIGHT) as usize {
        for x in MARQUEE_X as usize..(MARQUEE_X + MARQUEE_WIDTH) as usize {
            assert_eq!(buf[y * w + x], expected_custom);
        }
    }
    assert_eq!(buf[0], sentinel);
}

#[test]
fn hit_test_window_with_rect_covers_main_eq_and_playlist_independently() {
    let skin = WszSkin::default_clean_room();
    let mut st = ClassicRenderState::default();
    st.pl_height = 232;
    for i in 0..10 {
        st.playlist_rows.push(ClassicTrackRow {
            label: format!("Row {i}"),
            duration_text: "02:30".to_string(),
            is_current: i == 0,
        });
    }

    // 1. Main window (normal)
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Main, &st, 100.0, 6.0),
        Some((ClassicHit::DragWindow, (0.0, 0.0, WINAMP_WIDTH as f32, 14.0)))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Main, &st, 268.0, 6.0),
        Some((ClassicHit::CloseWindow, (264.0, 2.0, 10.0, 10.0)))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Main, &st, 48.0, 95.0),
        Some((ClassicHit::Play, (39.0, 88.0, 23.0, 18.0)))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Main, &st, 225.0, 62.0),
        Some((ClassicHit::ToggleEq, (219.0, 58.0, 23.0, 12.0)))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Main, &st, 250.0, 62.0),
        Some((ClassicHit::TogglePl, (242.0, 58.0, 23.0, 12.0)))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Main, &st, 100.0, MAIN_HEIGHT as f32),
        None
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Main, &st, -1.0, 6.0),
        None
    );

    // 2. Main window (shade mode)
    let mut st_shade = st.clone();
    st_shade.shade_mode = true;
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Main, &st_shade, 60.0, 6.0),
        Some((ClassicHit::DragWindow, (0.0, 0.0, WINAMP_WIDTH as f32, SHADE_HEIGHT as f32)))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Main, &st_shade, 258.0, 6.0),
        Some((ClassicHit::ToggleShade, (254.0, 2.0, 10.0, 11.0)))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Main, &st_shade, 60.0, SHADE_HEIGHT as f32),
        None
    );

    // 3. Equalizer window (local 0..275 x 0..116, including titlebar DragWindow + [X] + faders)
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Eq, &st, 120.0, 6.0),
        Some((ClassicHit::DragWindow, (0.0, 0.0, WINAMP_WIDTH as f32, 14.0)))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Eq, &st, 268.0, 6.0),
        Some((ClassicHit::ToggleEq, (264.0, 3.0, 10.0, 9.0)))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Eq, &st, 25.0, 22.0),
        Some((ClassicHit::EqToggleOn, (14.0, 18.0, 25.0, 12.0)))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Eq, &st, 52.0, 22.0),
        Some((ClassicHit::EqToggleAuto, (39.0, 18.0, 33.0, 12.0)))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Eq, &st, 235.0, 22.0),
        Some((ClassicHit::EqPresets, (217.0, 18.0, 44.0, 12.0)))
    );
    match skin.hit_test_window_with_rect(WinampWindowKind::Eq, &st, 27.0, 69.0) {
        Some((ClassicHit::EqPreamp(db), rect)) => {
            assert!(db.abs() < 1.0, "mid preamp expected near 0dB, got {db}");
            assert_eq!(rect, (21.0, 38.0, 14.0, 63.0));
        }
        other => panic!("expected EqPreamp, got {other:?}"),
    }
    match skin.hit_test_window_with_rect(WinampWindowKind::Eq, &st, 78.0 + 4.0 * 18.0 + 5.0, 38.0) {
        Some((ClassicHit::EqBand(4, db), rect)) => {
            assert!((db - 12.0).abs() < 0.01);
            assert_eq!(rect, (78.0 + 4.0 * 18.0, 38.0, 14.0, 63.0));
        }
        other => panic!("expected EqBand(4, 12.0), got {other:?}"),
    }
    // EQ remains independently hit-testable even when Main is shaded
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Eq, &st_shade, 120.0, 6.0),
        Some((ClassicHit::DragWindow, (0.0, 0.0, WINAMP_WIDTH as f32, 14.0)))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Eq, &st, 120.0, EQ_HEIGHT as f32),
        None
    );

    // 4. Playlist window (local 0..275 x 0..pl_h, including titlebar DragWindow + [X] + tabs + search + resize)
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Playlist, &st, 100.0, 6.0),
        Some((ClassicHit::DragWindow, (0.0, 0.0, WINAMP_WIDTH as f32, 20.0)))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Playlist, &st, 100.0, 16.0),
        Some((ClassicHit::DragWindow, (0.0, 0.0, WINAMP_WIDTH as f32, 20.0)))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Playlist, &st, 268.0, 6.0),
        Some((ClassicHit::TogglePl, (264.0, 3.0, 10.0, 9.0)))
    );
    let tabs = astoria_wsz::pl_tab_layout(WINAMP_WIDTH);
    assert_eq!(tabs.len(), 6);
    assert_eq!(tabs[1].0, ClassicPlTab::Liked);
    assert_eq!(tabs[4].0, ClassicPlTab::Dj);
    assert_eq!(tabs[5].0, ClassicPlTab::Search);
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Playlist, &st, (tabs[0].2 + 4) as f32, 24.0),
        Some((
            ClassicHit::PlTab(ClassicPlTab::Queue),
            (tabs[0].2 as f32, 20.0, (tabs[0].3 - tabs[0].2) as f32, 11.0)
        ))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Playlist, &st, (tabs[5].2 + 4) as f32, 24.0),
        Some((
            ClassicHit::PlTab(ClassicPlTab::Search),
            (tabs[5].2 as f32, 20.0, (tabs[5].3 - tabs[5].2) as f32, 11.0)
        ))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Playlist, &st, 40.0, 36.0),
        Some((ClassicHit::PlaylistRow(0), (12.0, 32.0, 243.0, 10.0)))
    );
    let search_y = (232 - 50) as f32;
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Playlist, &st, 80.0, search_y + 4.0),
        Some((ClassicHit::PlSearchBox, (12.0, search_y, 193.0, 12.0)))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Playlist, &st, 215.0, search_y + 4.0),
        Some((ClassicHit::PlQuickLyrics, (206.0, search_y, 24.0, 12.0)))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Playlist, &st, 245.0, search_y + 4.0),
        Some((ClassicHit::PlQuickConnect, (231.0, search_y, 24.0, 12.0)))
    );
    let mut st_search = st.clone();
    st_search.pl_active_tab = ClassicPlTab::Search;
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Playlist, &st_search, 195.0, search_y + 4.0),
        Some((ClassicHit::PlSearchSubmit, (186.0, search_y, 19.0, 12.0)))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Playlist, &st, 265.0, 232.0 - 8.0),
        Some((ClassicHit::ResizePlCorner, (256.0, 232.0 - 18.0, 19.0, 18.0)))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Playlist, &st, 120.0, 232.0 - 2.0),
        Some((ClassicHit::ResizePlHeight, (0.0, 232.0 - 5.0, 256.0, 5.0)))
    );
    assert_eq!(
        skin.hit_test_window_with_rect(WinampWindowKind::Playlist, &st, 120.0, 232.0),
        None
    );
}

#[test]
fn region_mask_for_returns_parsed_masks_for_main_shade_and_eq() {
    let default_skin = WszSkin::default_clean_room();
    assert!(default_skin.region_mask_for(WinampWindowKind::Main, false).is_none());
    assert!(default_skin.region_mask_for(WinampWindowKind::Main, true).is_none());
    assert!(default_skin.region_mask_for(WinampWindowKind::Eq, false).is_none());
    assert!(default_skin.region_mask_for(WinampWindowKind::Playlist, false).is_none());

    // Build an in-memory .wsz archive with MAIN.BMP + REGION.TXT covering Normal, WindowShade, Equalizer
    let region_txt = "\
[Normal]
NumPoints=4
PointList=10,10, 265,10, 265,106, 10,106

[WindowShade]
NumPoints=4
PointList=4,0, 271,0, 271,14, 4,14

[Equalizer]
NumPoints=4
PointList=12,8, 263,8, 263,108, 12,108
";
    let bmp_bytes = make_quirky_rle8_bmp(12, 6, [30, 40, 50]);
    let mut zip_buf = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut zip_buf);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer.start_file("MAIN.BMP", opts).unwrap();
        std::io::Write::write_all(&mut writer, &bmp_bytes).unwrap();
        writer.start_file("REGION.TXT", opts).unwrap();
        std::io::Write::write_all(&mut writer, region_txt.as_bytes()).unwrap();
        writer.finish().unwrap();
    }

    let skin = WszSkin::from_zip_bytes("region-test", zip_buf.get_ref())
        .expect("in-memory .wsz with REGION.TXT should parse");

    let (m_norm, w_norm, h_norm) = skin
        .region_mask_for(WinampWindowKind::Main, false)
        .expect("Main normal mask should be Some");
    assert_eq!((w_norm, h_norm), (WINAMP_WIDTH, MAIN_HEIGHT));
    assert_eq!(m_norm.len(), (WINAMP_WIDTH * MAIN_HEIGHT) as usize);
    assert_eq!(m_norm[0], 0);
    assert_eq!(m_norm[(50 * WINAMP_WIDTH + 100) as usize], 1);

    let (m_shade, w_shade, h_shade) = skin
        .region_mask_for(WinampWindowKind::Main, true)
        .expect("Main shade mask should be Some");
    assert_eq!((w_shade, h_shade), (WINAMP_WIDTH, SHADE_HEIGHT));
    assert_eq!(m_shade.len(), (WINAMP_WIDTH * SHADE_HEIGHT) as usize);
    assert_eq!(m_shade[0], 0);
    assert_eq!(m_shade[(7 * WINAMP_WIDTH + 100) as usize], 1);

    let (m_eq, w_eq, h_eq) = skin
        .region_mask_for(WinampWindowKind::Eq, false)
        .expect("Eq mask should be Some");
    assert_eq!((w_eq, h_eq), (WINAMP_WIDTH, EQ_HEIGHT));
    assert_eq!(m_eq.len(), (WINAMP_WIDTH * EQ_HEIGHT) as usize);
    assert_eq!(m_eq[0], 0);
    assert_eq!(m_eq[(50 * WINAMP_WIDTH + 100) as usize], 1);

    assert!(skin.region_mask_for(WinampWindowKind::Playlist, false).is_none());

    // Verify per-window renderers apply the corresponding REGION.TXT alpha mask
    let st = ClassicRenderState::default();
    let main_masked = skin.render_main_window(&st);
    assert_eq!(main_masked.get_pixel(0, 0)[3], 0);
    assert_eq!(main_masked.get_pixel(100, 50)[3], 255);

    let mut st_shade = st.clone();
    st_shade.shade_mode = true;
    let shade_masked = skin.render_main_window(&st_shade);
    assert_eq!(shade_masked.get_pixel(0, 7)[3], 0);
    assert_eq!(shade_masked.get_pixel(100, 7)[3], 255);

    let eq_masked = skin.render_eq_window(&st);
    assert_eq!(eq_masked.get_pixel(0, 0)[3], 0);
    assert_eq!(eq_masked.get_pixel(100, 50)[3], 255);
}

#[test]
fn eq_pl_windowshade_wide_playlist_and_lyrics_window_render_and_hit_test() {
    let skin = WszSkin::default_clean_room();

    // 1. EQ WindowShade (275x14) & [ = ] / [ X ] hit-tests
    let mut st = ClassicRenderState::default();
    st.eq_shaded = true;
    let eq_sh = skin.render_eq_window(&st);
    assert_eq!((eq_sh.width, eq_sh.height), (WINAMP_WIDTH, SHADE_HEIGHT));
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Eq, &st, 258.0, 6.0),
        Some(ClassicHit::ToggleEqShade)
    );
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Eq, &st, 268.0, 6.0),
        Some(ClassicHit::ToggleEq)
    );
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Eq, &st, 100.0, 6.0),
        Some(ClassicHit::DragWindow)
    );

    // 2. Variable-width tiled Playlist (375px wide = 275 + 4*25) + expanded tab labels + corner resize
    st.pl_width = 375;
    st.pl_height = 203;
    let wide_tabs = astoria_wsz::pl_tab_layout(375);
    assert_eq!(wide_tabs.len(), 6);
    assert_eq!(wide_tabs[0].1, "QUEUE");
    assert_eq!(wide_tabs[1].1, "LIKED");
    assert_eq!(wide_tabs[2].1, "PLAYLISTS");
    assert_eq!(wide_tabs[3].1, "RECENT");
    assert_eq!(wide_tabs[4].1, "DJ");
    assert_eq!(wide_tabs[5].1, "SEARCH");

    let radio_tabs = astoria_wsz::pl_tab_layout_for(375, true);
    assert_eq!(radio_tabs.len(), 7);
    assert_eq!(radio_tabs[4].0, ClassicPlTab::Radio);
    assert_eq!(radio_tabs[4].1, "RADIO");
    assert_eq!(radio_tabs[5].0, ClassicPlTab::Dj);
    assert_eq!(radio_tabs[5].1, "DJ");

    // Compact 275px also uses zero abbreviations even with RADIO + DJ active
    let compact_radio = astoria_wsz::pl_tab_layout_for(WINAMP_WIDTH, true);
    assert_eq!(compact_radio.len(), 7);
    assert_eq!(compact_radio[3].1, "RECENT");
    assert_eq!(compact_radio[4].1, "RADIO");
    assert_eq!(compact_radio[5].1, "DJ");
    assert_eq!(compact_radio[6].1, "SEARCH");
    let pl_wide = skin.render_playlist_window(&st);
    assert_eq!((pl_wide.width, pl_wide.height), (375, 203));
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Playlist, &st, 358.0, 6.0),
        Some(ClassicHit::TogglePlShade)
    );
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Playlist, &st, 368.0, 6.0),
        Some(ClassicHit::TogglePl)
    );
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Playlist, &st, 370.0, 198.0),
        Some(ClassicHit::ResizePlCorner)
    );
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Playlist, &st, 335.0, 180.0),
        Some(ClassicHit::PlListOpts)
    );

    // Playlist WindowShade (375x14)
    st.pl_shaded = true;
    let pl_sh = skin.render_playlist_window(&st);
    assert_eq!((pl_sh.width, pl_sh.height), (375, SHADE_HEIGHT));
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Playlist, &st, 358.0, 6.0),
        Some(ClassicHit::TogglePlShade)
    );

    // 3. 4th dockable Lyrics window (both PLEDIT fallback and GEN.BMP path, plus WindowShade)
    st.show_lyrics = true;
    st.lyrics_width = 325;
    st.lyrics_height = 203;
    st.lyrics_title = "KAGAMI - Perfect Wave".to_string();
    st.lyrics_lines = vec![
        "First synced lyric line".to_string(),
        "Second active lyric line".to_string(),
        "Third upcoming lyric line".to_string(),
    ];
    st.lyrics_active_line = Some(1);
    let lyr_img = skin.render_lyrics_window(&st);
    assert_eq!((lyr_img.width, lyr_img.height), (325, 203));
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Lyrics, &st, 308.0, 6.0),
        Some(ClassicHit::ToggleLyricsShade)
    );
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Lyrics, &st, 318.0, 6.0),
        Some(ClassicHit::CloseLyrics)
    );
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Lyrics, &st, 320.0, 198.0),
        Some(ClassicHit::ResizeLyricsCorner)
    );
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Lyrics, &st, 60.0, 48.0),
        Some(ClassicHit::LyricsLine(1))
    );

    st.lyrics_shaded = true;
    let lyr_sh = skin.render_lyrics_window(&st);
    assert_eq!((lyr_sh.width, lyr_sh.height), (325, SHADE_HEIGHT));
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Lyrics, &st, 308.0, 6.0),
        Some(ClassicHit::ToggleLyricsShade)
    );

    // 4. 5th dockable Options window (GEN.BMP / PLEDIT fallback, [+/-], [=], [X], resize, shade)
    st.show_options = true;
    st.options_width = 400;
    st.options_height = 319;
    st.options_shaded = false;
    let (opt_img, opt_rect) = skin.render_options_frame(&st);
    assert_eq!((opt_img.width, opt_img.height), (400, 319));
    assert!(opt_rect.2 > 300 && opt_rect.3 > 200);
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Options, &st, 372.0, 6.0),
        Some(ClassicHit::ToggleOptionsExpand)
    );
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Options, &st, 383.0, 6.0),
        Some(ClassicHit::ToggleOptionsShade)
    );
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Options, &st, 393.0, 6.0),
        Some(ClassicHit::CloseOptions)
    );
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Options, &st, 395.0, 314.0),
        Some(ClassicHit::ResizeOptionsCorner)
    );
    st.options_shaded = true;
    let (opt_sh, opt_sh_rect) = skin.render_options_frame(&st);
    assert_eq!((opt_sh.width, opt_sh.height), (400, SHADE_HEIGHT));
    assert_eq!(opt_sh_rect.3, 0);

    // 5. ClassicVisMode::Off clears visualizer well cleanly (only bg/dot-grid pixels, zero bars)
    let mut st_off = ClassicRenderState::default();
    st_off.vis_mode = ClassicVisMode::Off;
    st_off.spectrum_bars = [1.0; 19];
    let img_off = skin.render_main_window(&st_off);
    let vis_bg = skin.vis_colors.colors[0];
    let vis_dot = skin.vis_colors.colors[1];
    for vy in VIS_Y..(VIS_Y + VIS_HEIGHT) {
        for vx in VIS_X..(VIS_X + VIS_WIDTH) {
            let px = img_off.get_pixel(vx, vy);
            assert!(
                px == vis_bg || px == vis_dot,
                "ClassicVisMode::Off drew non-bg pixel {px:?} at ({vx},{vy})"
            );
        }
    }

    let mut st_flash = ClassicRenderState::default();
    st_flash.pl_status_flash = Some("+ SAVED TO LIKED: TEST".to_string());
    let pl_plain = skin.render_playlist_window(&ClassicRenderState::default());
    let pl_flash = skin.render_playlist_window(&st_flash);
    assert!(region_differs(&pl_plain, &pl_flash, 12, PL_HEIGHT - 50, 243, 12));
}

#[test]
fn virtualized_million_row_playlist_and_radio_steering_chips_render_and_hit_test() {
    let skin = WszSkin::default_clean_room();

    // 1. Virtualized 1,000,000-row playlist viewport (only 8 visible rows materialized at offset 500,000)
    let mut st = ClassicRenderState::default();
    st.pl_height = 203;
    st.playlist_total_rows = 1_000_000;
    st.playlist_window_start = 500_000;
    st.playlist_scroll = 500_000;
    st.playlist_total_secs = Some(200_000_000);
    st.playlist_rows = (0..12)
        .map(|i| ClassicTrackRow {
            label: format!("Artist - Track {}", 500_000 + i),
            duration_text: "03:20".to_string(),
            is_current: i == 2,
        })
        .collect();
    let img = skin.render_playlist_window(&st);
    assert_eq!((img.width, img.height), (WINAMP_WIDTH, 203));
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Playlist, &st, 40.0, 35.0),
        Some(ClassicHit::PlaylistRow(500_000))
    );
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Playlist, &st, 40.0, 55.0),
        Some(ClassicHit::PlaylistRow(500_002))
    );

    // 2. Radio steering chips render below tab strip and shift row hit-testing down by 12px
    let mut st_rad = ClassicRenderState::default();
    st_rad.pl_height = 203;
    st_rad.pl_has_radio = true;
    st_rad.pl_active_tab = ClassicPlTab::Radio;
    st_rad.pl_radio_chips = vec![
        astoria_wsz::ClassicRadioChip {
            label: "Make it non-personalized".to_string(),
            selected: false,
        },
        astoria_wsz::ClassicRadioChip {
            label: "More discovery tracks".to_string(),
            selected: true,
        },
        astoria_wsz::ClassicRadioChip {
            label: "Lean into bedroom pop".to_string(),
            selected: false,
        },
        astoria_wsz::ClassicRadioChip {
            label: "Make it more bubblegum pop".to_string(),
            selected: false,
        },
    ];
    st_rad.playlist_rows = vec![
        ClassicTrackRow {
            label: "Seed Track".to_string(),
            duration_text: "03:32".to_string(),
            is_current: true,
        },
        ClassicTrackRow {
            label: "Radio Track 2".to_string(),
            duration_text: "03:45".to_string(),
            is_current: false,
        },
    ];
    let chips = astoria_wsz::pl_radio_chip_layout(WINAMP_WIDTH, &st_rad.pl_radio_chips, 0);
    assert!(chips.iter().any(|(h, ..)| *h == ClassicHit::PlRadioChip(0)));
    assert!(chips.iter().any(|(h, ..)| *h == ClassicHit::PlRadioChipScroll(1)));
    let rad_img = skin.render_playlist_window(&st_rad);
    assert_eq!((rad_img.width, rad_img.height), (WINAMP_WIDTH, 203));
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Playlist, &st_rad, 20.0, 36.0),
        Some(ClassicHit::PlRadioChip(0))
    );
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Playlist, &st_rad, 40.0, 47.0),
        Some(ClassicHit::PlaylistRow(0))
    );
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Playlist, &st_rad, 40.0, 57.0),
        Some(ClassicHit::PlaylistRow(1))
    );
}

#[test]
fn winamp_sliders_reach_exact_endpoints_at_thumb_center_stops() {
    use astoria_wsz::{
        balance_slider_from_x, eq_slider_db_from_y, seek_slider_from_x, volume_slider_from_x,
    };

    // Volume: 68px track (107..175), 14px thumb travels 107..=161 -> center 114..=168.
    assert_eq!(volume_slider_from_x(107.0), 0.0);
    assert_eq!(volume_slider_from_x(114.0), 0.0);
    assert!((volume_slider_from_x(141.0) - 0.5).abs() < 1e-6);
    assert_eq!(volume_slider_from_x(168.0), 1.0);
    assert_eq!(volume_slider_from_x(175.0), 1.0);

    // Balance: 38px track (177..215), 14px thumb travels 177..=201 -> center 184..=208.
    assert_eq!(balance_slider_from_x(177.0), -1.0);
    assert_eq!(balance_slider_from_x(184.0), -1.0);
    assert_eq!(balance_slider_from_x(195.5), 0.0);
    assert_eq!(balance_slider_from_x(196.0), 0.0);
    assert_eq!(balance_slider_from_x(196.5), 0.0);
    assert_eq!(balance_slider_from_x(208.0), 1.0);
    assert_eq!(balance_slider_from_x(215.0), 1.0);

    // Seekbar: 248px track (16..264), 29px thumb travels 16..=235 -> center 30.5..=249.5.
    assert_eq!(seek_slider_from_x(16.0), 0.0);
    assert_eq!(seek_slider_from_x(30.5), 0.0);
    assert!((seek_slider_from_x(140.0) - 0.5).abs() < 1e-6);
    assert_eq!(seek_slider_from_x(249.5), 1.0);
    assert_eq!(seek_slider_from_x(264.0), 1.0);

    // EQ sliders: 63px track (38..101), 11px thumb travels 38..=89 -> center 43.5..=94.5.
    assert_eq!(eq_slider_db_from_y(38.0), 12.0);
    assert_eq!(eq_slider_db_from_y(43.5), 12.0);
    assert_eq!(eq_slider_db_from_y(69.0), 0.0);
    assert_eq!(eq_slider_db_from_y(94.5), -12.0);
    assert_eq!(eq_slider_db_from_y(101.0), -12.0);

    // Clicking the right thumb stop on the Main window Volume bar must yield 1.0 (100%).
    let skin = WszSkin::default_clean_room();
    let st = ClassicRenderState::default();
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Main, &st, 168.0, 62.0),
        Some(ClassicHit::Volume(1.0))
    );
    assert_eq!(
        skin.hit_test_window(WinampWindowKind::Main, &st, 114.0, 62.0),
        Some(ClassicHit::Volume(0.0))
    );
}
