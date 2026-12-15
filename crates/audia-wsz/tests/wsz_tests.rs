use audia_wsz::bmp::decode_bmp;
use audia_wsz::text_configs::{PleditConfig, RegionMasks, VisColors};
use audia_wsz::{ClassicHit, ClassicRenderState, ClassicTrackRow, WszSkin};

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

    let pl = PleditConfig::parse("[Text]\nNormal=#00FF00\nCurrent=#FFFFFF\nNormalBG=#000000\nSelectedBG=#0000C6\nFont=Tahoma\n");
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
    assert_eq!(img.width, 275);
    assert_eq!(img.height, 116 + 116 + 145);

    assert_eq!(skin.hit_test(&st, 48.0, 95.0), Some(ClassicHit::Play));
    assert_eq!(skin.hit_test(&st, 70.0, 95.0), Some(ClassicHit::Pause));
    assert_eq!(skin.hit_test(&st, 225.0, 62.0), Some(ClassicHit::ToggleEq));
    assert_eq!(skin.hit_test(&st, 25.0, 116.0 + 22.0), Some(ClassicHit::EqToggleOn));
    assert_eq!(skin.hit_test(&st, 40.0, 116.0 + 116.0 + 24.0), Some(ClassicHit::PlaylistRow(0)));
}
