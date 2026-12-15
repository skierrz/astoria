//! Pixel-exact Winamp Classic single-window composite renderer and hit-tester.

use crate::bmp::RgbaImage;
use crate::clean_default::draw_mini_label;
use crate::WszSkin;

pub const WINAMP_WIDTH: u32 = 275;
pub const MAIN_HEIGHT: u32 = 116;
pub const SHADE_HEIGHT: u32 = 14;
pub const EQ_HEIGHT: u32 = 116;
pub const PL_HEIGHT: u32 = 145; // 20 top + 3*29 mid + 38 bottom

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassicPlayState {
    Stopped,
    Playing,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassicVisMode {
    Spectrum,
    Oscilloscope,
}

#[derive(Debug, Clone)]
pub struct ClassicTrackRow {
    pub label: String,
    pub duration_text: String,
    pub is_current: bool,
}

#[derive(Debug, Clone)]
pub struct ClassicRenderState {
    pub play_state: ClassicPlayState,
    pub elapsed_secs: u32,
    pub duration_secs: u32,
    pub track_marquee: String,
    pub marquee_offset: usize,
    pub bitrate_kbps: u32,
    pub sample_rate_khz: u32,
    pub stereo: bool,
    pub volume: f32,  // 0.0..=1.0
    pub balance: f32, // -1.0..=1.0
    pub shuffle: bool,
    pub repeat: bool,
    pub show_eq: bool,
    pub show_pl: bool,
    pub shade_mode: bool,
    pub eq_enabled: bool,
    pub eq_preamp_db: f32,      // -12.0..=12.0
    pub eq_bands_db: [f32; 10], // -12.0..=12.0
    pub vis_mode: ClassicVisMode,
    pub spectrum_bars: [f32; 19],
    pub spectrum_peaks: [f32; 19],
    pub oscilloscope: [f32; 76],
    pub playlist_rows: Vec<ClassicTrackRow>,
    pub playlist_scroll: usize,
}

impl Default for ClassicRenderState {
    fn default() -> Self {
        Self {
            play_state: ClassicPlayState::Stopped,
            elapsed_secs: 0,
            duration_secs: 0,
            track_marquee: "AUDIA - DROP AUDIO OR LOAD .WSZ SKIN".to_string(),
            marquee_offset: 0,
            bitrate_kbps: 320,
            sample_rate_khz: 44,
            stereo: true,
            volume: 0.80,
            balance: 0.0,
            shuffle: false,
            repeat: false,
            show_eq: true,
            show_pl: true,
            shade_mode: false,
            eq_enabled: true,
            eq_preamp_db: 0.0,
            eq_bands_db: [0.0; 10],
            vis_mode: ClassicVisMode::Spectrum,
            spectrum_bars: [0.0; 19],
            spectrum_peaks: [0.0; 19],
            oscilloscope: [0.0; 76],
            playlist_rows: Vec::new(),
            playlist_scroll: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ClassicHit {
    Prev,
    Play,
    Pause,
    Stop,
    Next,
    Eject,
    Shuffle,
    Repeat,
    ToggleEq,
    TogglePl,
    ToggleVis,
    DragWindow,
    MinimizeWindow,
    ToggleShade,
    CloseWindow,
    Seek(f32),
    Volume(f32),
    Balance(f32),
    EqToggleOn,
    EqPreamp(f32),
    EqBand(usize, f32),
    PlaylistRow(usize),
}

fn glyph_coords(ch: char) -> (u32, u32) {
    let c = ch.to_ascii_uppercase();
    const ROW0: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ\"@";
    const ROW1: &str = "0123456789\0:()-'!_+\\/[]^&%.=$#";
    if let Some(idx) = ROW0.find(c) {
        return ((idx as u32) * 5, 0);
    }
    if let Some(idx) = ROW1.find(c) {
        return ((idx as u32) * 5, 6);
    }
    // Blank glyph at end of row 0
    (30 * 5, 0)
}

fn draw_skin_text(
    dst: &mut RgbaImage,
    font: &RgbaImage,
    text: &str,
    x0: i32,
    y0: i32,
    max_chars: usize,
) {
    let mut x = x0;
    for ch in text.chars().take(max_chars) {
        let (gx, gy) = glyph_coords(ch);
        dst.blit_sub(font, gx, gy, 5, 6, x, y0);
        x += 5;
    }
}

fn apply_precomputed_mask(img: &mut RgbaImage, mask: Option<&[u8]>) {
    let Some(mask) = mask else {
        return;
    };
    for (px, &keep) in img.pixels.chunks_exact_mut(4).zip(mask.iter()) {
        if keep == 0 {
            px.copy_from_slice(&[0, 0, 0, 0]);
        }
    }
}

impl WszSkin {
    pub fn logical_height(&self, st: &ClassicRenderState) -> u32 {
        if st.shade_mode {
            return SHADE_HEIGHT;
        }
        let mut h = MAIN_HEIGHT;
        if st.show_eq {
            h += EQ_HEIGHT;
        }
        if st.show_pl {
            h += PL_HEIGHT;
        }
        h
    }

    pub fn render_composite(&self, st: &ClassicRenderState) -> RgbaImage {
        self.render_composite_opts(st, true)
    }

    /// Renders the static Classic skin frame without the 30fps live visualizer bars,
    /// allowing the UI canvas to cache the frame and draw only the 76x16 visualizer live.
    pub fn render_static_composite(&self, st: &ClassicRenderState) -> RgbaImage {
        self.render_composite_opts(st, false)
    }

    fn render_composite_opts(&self, st: &ClassicRenderState, draw_live_vis: bool) -> RgbaImage {
        let total_h = self.logical_height(st);
        let mut canvas = RgbaImage::new(WINAMP_WIDTH, total_h, [0, 0, 0, 0]);

        if st.shade_mode {
            canvas.blit_sub(&self.titlebar, 27, 29, WINAMP_WIDTH, SHADE_HEIGHT, 0, 0);
            let mins = (st.elapsed_secs / 60).min(99);
            let secs = st.elapsed_secs % 60;
            let time_str = format!("{mins:02}:{secs:02}");
            draw_skin_text(&mut canvas, &self.text, &time_str, 130, 4, 5);
            return canvas;
        }

        // 1. Main Window (275x116)
        let mut main = RgbaImage::new(WINAMP_WIDTH, MAIN_HEIGHT, [0, 0, 0, 255]);
        main.blit_sub(&self.main, 0, 0, WINAMP_WIDTH, MAIN_HEIGHT, 0, 0);
        main.blit_sub(&self.titlebar, 27, 0, WINAMP_WIDTH, 14, 0, 0);

        // Transport buttons (Prev, Play, Pause, Stop, Next, Eject)
        main.blit_sub(&self.cbuttons, 0, 0, 114, 18, 16, 88);
        main.blit_sub(&self.cbuttons, 114, 0, 22, 16, 136, 89);

        // Shuffle / Repeat / EQ / PL toggles
        let shuf_y = if st.shuffle { 30 } else { 0 };
        let rep_y = if st.repeat { 30 } else { 0 };
        main.blit_sub(&self.shufrep, 28, shuf_y, 47, 15, 164, 89);
        main.blit_sub(&self.shufrep, 0, rep_y, 28, 15, 210, 89);
        main.blit_sub(&self.shufrep, 0, if st.show_eq { 73 } else { 61 }, 23, 12, 219, 58);
        main.blit_sub(&self.shufrep, 23, if st.show_pl { 73 } else { 61 }, 23, 12, 242, 58);

        // Volume slider (0..27 frames, 68x13 track at (107, 57))
        let vol_frame = ((st.volume.clamp(0.0, 1.0) * 27.0).round() as u32).min(27);
        main.blit_sub(&self.volume, 0, vol_frame * 15, 68, 13, 107, 57);
        let vol_thumb_x = 107 + (st.volume.clamp(0.0, 1.0) * 51.0).round() as i32;
        if self.volume.height >= 433 {
            main.blit_sub(&self.volume, 15, 422, 14, 11, vol_thumb_x, 58);
        }

        // Balance slider (frame depends on abs(balance))
        let bal_frame = ((st.balance.abs().clamp(0.0, 1.0) * 27.0).round() as u32).min(27);
        main.blit_sub(&self.balance, 9, bal_frame * 15, 38, 13, 177, 57);
        let bal_norm = (st.balance.clamp(-1.0, 1.0) + 1.0) * 0.5;
        let bal_thumb_x = 177 + (bal_norm * 24.0).round() as i32;
        if self.balance.height >= 433 {
            main.blit_sub(&self.balance, 15, 422, 14, 11, bal_thumb_x, 58);
        }

        // Position seekbar (248x10 at (16, 72))
        main.blit_sub(&self.posbar, 0, 0, 248, 10, 16, 72);
        let frac = if st.duration_secs > 0 {
            (st.elapsed_secs as f32 / st.duration_secs as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let pos_thumb_x = 16 + (frac * 219.0).round() as i32;
        main.blit_sub(&self.posbar, 248, 0, 29, 10, pos_thumb_x, 72);

        // Mono / Stereo indicators
        main.blit_sub(&self.monoster, 29, if st.stereo { 12 } else { 0 }, 29, 12, 212, 41);
        main.blit_sub(&self.monoster, 0, if st.stereo { 0 } else { 12 }, 29, 12, 239, 41);

        // Play/Pause/Stop glyph
        let pp_x = match st.play_state {
            ClassicPlayState::Playing => 0,
            ClassicPlayState::Paused => 9,
            ClassicPlayState::Stopped => 18,
        };
        main.blit_sub(&self.playpaus, pp_x, 0, 9, 9, 26, 28);

        // LCD Time digits (MM:SS)
        let mins = (st.elapsed_secs / 60).min(99);
        let secs = st.elapsed_secs % 60;
        let digits = [mins / 10, mins % 10, secs / 10, secs % 10];
        let xs = [48, 60, 78, 90];
        for (d, x) in digits.iter().zip(xs.iter()) {
            main.blit_sub(&self.numbers, (*d) * 9, 0, 9, 13, *x, 26);
        }

        // Marquee text (30 chars max in 154px slot)
        let padded = format!("{}  ***  ", st.track_marquee);
        let chars: Vec<char> = padded.chars().collect();
        let view_str: String = if chars.len() <= 30 {
            st.track_marquee.clone()
        } else {
            (0..30)
                .map(|i| chars[(st.marquee_offset + i) % chars.len()])
                .collect()
        };
        draw_skin_text(&mut main, &self.text, &view_str, 111, 27, 30);

        // Bitrate & sample rate readouts
        let kbps_str = format!("{:>3}", st.bitrate_kbps.min(999));
        let khz_str = format!("{:>2}", st.sample_rate_khz.min(99));
        draw_skin_text(&mut main, &self.text, &kbps_str, 111, 43, 3);
        draw_skin_text(&mut main, &self.text, &khz_str, 156, 43, 2);

        // Live Visualizer well: 76x16 at (24, 43)
        main.fill_rect(24, 43, 76, 16, self.vis_colors.colors[0]);
        for gx in (24..100).step_by(2) {
            for gy in (43..59).step_by(2) {
                main.set_pixel(gx, gy, self.vis_colors.colors[1]);
            }
        }
        if draw_live_vis {
            match st.vis_mode {
                ClassicVisMode::Spectrum => {
                    for (i, (&val, &peak)) in st
                        .spectrum_bars
                        .iter()
                        .zip(st.spectrum_peaks.iter())
                        .enumerate()
                    {
                        let bx = 24 + (i as u32) * 4;
                        let bh = (val.clamp(0.0, 1.0) * 16.0).round() as u32;
                        for row in 0..bh {
                            let py = 58u32.saturating_sub(row);
                            let c_idx = 17usize.saturating_sub(row as usize).clamp(2, 17);
                            let col = self.vis_colors.colors[c_idx];
                            for dx in 0..3 {
                                main.set_pixel(bx + dx, py, col);
                            }
                        }
                        let ph = (peak.clamp(0.0, 1.0) * 15.0).round() as u32;
                        let py = 58u32.saturating_sub(ph);
                        let pk_col = self.vis_colors.colors[23];
                        for dx in 0..3 {
                            main.set_pixel(bx + dx, py, pk_col);
                        }
                    }
                }
                ClassicVisMode::Oscilloscope => {
                    for (i, &sample) in st.oscilloscope.iter().enumerate() {
                        let y_off = ((1.0 - sample.clamp(-1.0, 1.0)) * 7.5).round() as u32;
                        let py = (43 + y_off).min(58);
                        let dist = (sample.abs() * 4.0).round() as usize;
                        let col = self.vis_colors.colors[18 + dist.min(4)];
                        main.set_pixel(24 + i as u32, py, col);
                    }
                }
            }
        }

        apply_precomputed_mask(&mut main, self.region_mask_normal.as_deref());
        canvas.blit_sub(&main, 0, 0, WINAMP_WIDTH, MAIN_HEIGHT, 0, 0);

        let mut y_cursor = MAIN_HEIGHT as i32;

        // 2. Equalizer Window (275x116)
        if st.show_eq {
            let mut eq = RgbaImage::new(WINAMP_WIDTH, EQ_HEIGHT, [0, 0, 0, 255]);
            eq.blit_sub(&self.eqmain, 0, 0, WINAMP_WIDTH, EQ_HEIGHT, 0, 0);
            eq.blit_sub(&self.eqmain, 0, 134, WINAMP_WIDTH, 14, 0, 0);
            // ON button at (14, 18)
            eq.blit_sub(&self.eqmain, if st.eq_enabled { 69 } else { 10 }, 119, 25, 12, 14, 18);
            // AUTO button at (39, 18)
            eq.blit_sub(&self.eqmain, 35, 119, 33, 12, 39, 18);
            // PRESETS button at (217, 18)
            eq.blit_sub(&self.eqmain, 224, 164, 44, 12, 217, 18);

            // Draw Preamp + 10 EQ sliders
            let draw_eq_slider = |eq: &mut RgbaImage, x: i32, db: f32| {
                let norm = ((db.clamp(-12.0, 12.0) + 12.0) / 24.0).clamp(0.0, 1.0);
                let frame = (norm * 27.0).round() as u32;
                let col = frame % 14;
                let row = frame / 14;
                let sx = 13 + col * 15;
                let sy = 164 + row * 65;
                eq.blit_sub(&self.eqmain, sx, sy, 14, 63, x, 38);
                let thumb_y = 38 + ((1.0 - norm) * 51.0).round() as i32;
                eq.blit_sub(&self.eqmain, 0, 164, 11, 11, x + 1, thumb_y);
            };
            draw_eq_slider(&mut eq, 21, st.eq_preamp_db);
            for (i, &db) in st.eq_bands_db.iter().enumerate() {
                draw_eq_slider(&mut eq, 78 + (i as i32) * 18, db);
            }

            // Draw live EQ curve inside graph box (86, 17, 113x19)
            eq.fill_rect(87, 18, 111, 17, self.vis_colors.colors[0]);
            eq.fill_rect(87, 26, 111, 1, self.vis_colors.colors[1]);
            for px in 0..109usize {
                let pos = (px as f32 / 108.0) * 9.0;
                let i0 = (pos.floor() as usize).min(9);
                let i1 = (i0 + 1).min(9);
                let frac = pos - i0 as f32;
                let db = st.eq_bands_db[i0] * (1.0 - frac) + st.eq_bands_db[i1] * frac;
                let norm = ((db + 12.0) / 24.0).clamp(0.0, 1.0);
                let py = 34u32.saturating_sub((norm * 16.0).round() as u32).clamp(18, 34);
                let c_idx = 17usize.saturating_sub(((norm * 15.0).round()) as usize).clamp(2, 17);
                let col = if st.eq_enabled {
                    self.vis_colors.colors[c_idx]
                } else {
                    self.vis_colors.colors[1]
                };
                eq.set_pixel(88 + px as u32, py, col);
            }

            apply_precomputed_mask(&mut eq, self.region_mask_eq.as_deref());
            canvas.blit_sub(&eq, 0, 0, WINAMP_WIDTH, EQ_HEIGHT, 0, y_cursor);
            y_cursor += EQ_HEIGHT as i32;
        }

        // 3. Playlist Window (275 x PL_HEIGHT)
        if st.show_pl {
            let mut pl = RgbaImage::new(WINAMP_WIDTH, PL_HEIGHT, self.pledit_config.normal_bg);
            // Top chrome
            pl.blit_sub(&self.pledit, 0, 0, 25, 20, 0, 0);
            for x in (25..250).step_by(25) {
                pl.blit_sub(&self.pledit, 127, 0, 25, 20, x, 0);
            }
            pl.blit_sub(&self.pledit, 26, 0, 100, 20, 87, 0);
            pl.blit_sub(&self.pledit, 153, 0, 25, 20, 250, 0);
            // Side tiles (3 tiles x 29px = 87px middle area)
            for tile in 0..3 {
                let ty = 20 + tile * 29;
                pl.blit_sub(&self.pledit, 0, 42, 12, 29, 0, ty);
                pl.blit_sub(&self.pledit, 31, 42, 20, 29, 255, ty);
            }
            // Bottom bar
            pl.blit_sub(&self.pledit, 0, 72, 125, 38, 0, 107);
            pl.blit_sub(&self.pledit, 126, 72, 150, 38, 125, 107);

            // Track list area: x=12..255, y=20..107 (87px tall -> 8 rows of 10px)
            pl.fill_rect(12, 20, 243, 87, self.pledit_config.normal_bg);
            for vis_row in 0..8usize {
                let idx = st.playlist_scroll + vis_row;
                let Some(row) = st.playlist_rows.get(idx) else {
                    break;
                };
                let ry = 22 + (vis_row as i32) * 10;
                if row.is_current {
                    pl.fill_rect(13, ry - 1, 241, 9, self.pledit_config.selected_bg);
                }
                let col = if row.is_current {
                    self.pledit_config.current
                } else {
                    self.pledit_config.normal
                };
                let numbered = format!("{}. {}", idx + 1, row.label);
                let trunc: String = numbered.chars().take(48).collect();
                draw_mini_label(&mut pl, &trunc, 15, ry + 1, col);
                let dur_x = 252 - (row.duration_text.len() as i32 * 4);
                draw_mini_label(&mut pl, &row.duration_text, dur_x, ry + 1, col);
            }
            canvas.blit_sub(&pl, 0, 0, WINAMP_WIDTH, PL_HEIGHT, 0, y_cursor);
        }

        canvas
    }

    /// Maps a logical 1x Winamp pixel coordinate `(x, y)` to a clickable Classic control.
    pub fn hit_test(&self, st: &ClassicRenderState, x: f32, y: f32) -> Option<ClassicHit> {
        let xi = x as i32;
        let yi = y as i32;

        if st.shade_mode {
            if xi >= 244 && xi <= 253 && yi >= 2 && yi <= 12 {
                return Some(ClassicHit::MinimizeWindow);
            }
            if xi >= 254 && xi <= 263 && yi >= 2 && yi <= 12 {
                return Some(ClassicHit::ToggleShade);
            }
            if xi >= 264 && xi <= 273 && yi >= 2 && yi <= 12 {
                return Some(ClassicHit::CloseWindow);
            }
            if yi >= 0 && yi < SHADE_HEIGHT as i32 {
                return Some(ClassicHit::DragWindow);
            }
            return None;
        }

        // Main window (0..116)
        if yi >= 0 && yi < MAIN_HEIGHT as i32 {
            // Native Winamp TITLEBAR.BMP buttons & drag region (y = 0..14)
            if yi < 14 {
                if xi >= 244 && xi <= 253 && yi >= 2 && yi <= 11 {
                    return Some(ClassicHit::MinimizeWindow);
                }
                if xi >= 254 && xi <= 263 && yi >= 2 && yi <= 11 {
                    return Some(ClassicHit::ToggleShade);
                }
                if xi >= 264 && xi <= 273 && yi >= 2 && yi <= 11 {
                    return Some(ClassicHit::CloseWindow);
                }
                return Some(ClassicHit::DragWindow);
            }
            if xi >= 24 && xi <= 100 && yi >= 43 && yi <= 59 {
                return Some(ClassicHit::ToggleVis);
            }
            // Volume (107..175, 57..70)
            if xi >= 107 && xi <= 175 && yi >= 56 && yi <= 70 {
                let frac = ((x - 107.0) / 68.0).clamp(0.0, 1.0);
                return Some(ClassicHit::Volume(frac));
            }
            // Balance (177..215, 57..70)
            if xi >= 177 && xi <= 215 && yi >= 56 && yi <= 70 {
                let frac = (((x - 177.0) / 38.0).clamp(0.0, 1.0) * 2.0) - 1.0;
                return Some(ClassicHit::Balance(frac));
            }
            // EQ / PL buttons
            if xi >= 219 && xi < 242 && yi >= 58 && yi <= 70 {
                return Some(ClassicHit::ToggleEq);
            }
            if xi >= 242 && xi < 265 && yi >= 58 && yi <= 70 {
                return Some(ClassicHit::TogglePl);
            }
            // Seekbar (16..264, 72..82)
            if xi >= 16 && xi <= 264 && yi >= 71 && yi <= 83 {
                let frac = ((x - 16.0) / 248.0).clamp(0.0, 1.0);
                return Some(ClassicHit::Seek(frac));
            }
            // Transport buttons (y=88..106)
            if yi >= 88 && yi <= 106 {
                if xi >= 16 && xi < 39 {
                    return Some(ClassicHit::Prev);
                }
                if xi >= 39 && xi < 62 {
                    return Some(ClassicHit::Play);
                }
                if xi >= 62 && xi < 85 {
                    return Some(ClassicHit::Pause);
                }
                if xi >= 85 && xi < 108 {
                    return Some(ClassicHit::Stop);
                }
                if xi >= 108 && xi < 130 {
                    return Some(ClassicHit::Next);
                }
                if xi >= 136 && xi < 158 {
                    return Some(ClassicHit::Eject);
                }
                if xi >= 164 && xi < 210 {
                    return Some(ClassicHit::Shuffle);
                }
                if xi >= 210 && xi < 238 {
                    return Some(ClassicHit::Repeat);
                }
            }
            return None;
        }

        let mut y_cursor = MAIN_HEIGHT as i32;

        // Equalizer window
        if st.show_eq {
            if yi >= y_cursor && yi < y_cursor + EQ_HEIGHT as i32 {
                let ey = yi - y_cursor;
                if xi >= 14 && xi < 39 && ey >= 18 && ey <= 30 {
                    return Some(ClassicHit::EqToggleOn);
                }
                if ey >= 38 && ey <= 101 {
                    let db = (1.0 - ((ey - 38) as f32 / 63.0).clamp(0.0, 1.0)) * 24.0 - 12.0;
                    if xi >= 20 && xi <= 36 {
                        return Some(ClassicHit::EqPreamp(db));
                    }
                    for band in 0..10 {
                        let bx = 78 + (band as i32) * 18;
                        if xi >= bx - 2 && xi <= bx + 15 {
                            return Some(ClassicHit::EqBand(band, db));
                        }
                    }
                }
                return None;
            }
            y_cursor += EQ_HEIGHT as i32;
        }

        // Playlist window
        if st.show_pl && yi >= y_cursor && yi < y_cursor + PL_HEIGHT as i32 {
            let py = yi - y_cursor;
            if xi >= 12 && xi <= 255 && py >= 21 && py < 107 {
                let vis_row = ((py - 21) / 10) as usize;
                let idx = st.playlist_scroll + vis_row;
                if idx < st.playlist_rows.len() {
                    return Some(ClassicHit::PlaylistRow(idx));
                }
            }
        }

        None
    }
}
