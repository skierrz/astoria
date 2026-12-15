//! Custom iced Canvas widgets for Audia:
//! 1. Live FFT spectrum / oscilloscope instrument display (Modernized mode).
//! 2. Clickable Classic Winamp `.wsz` composite viewport with static cached skin layer +
//!    direct 30fps live `VISCOLOR.TXT` visualizer overlay and selectable Crisp/Smooth filter.

use std::sync::Arc;

use audia_audio::{NUM_BARS, OSC_SAMPLES};
use audia_wsz::{ClassicHit, ClassicRenderState, ClassicVisMode, WszSkin};
use iced::mouse;
use iced::widget::canvas::{self, Canvas, Event, Frame, Geometry, Path, Stroke};
use iced::widget::image;
use iced::{Color, Element, Point, Rectangle, Renderer, Size, Theme};

use crate::theme::{AMBER, MINT, PEAK_RED, WELL_BG};

pub struct VisualizerWidget {
    pub bars: [f32; NUM_BARS],
    pub peaks: [f32; NUM_BARS],
    pub osc: [f32; OSC_SAMPLES],
    pub mode: ClassicVisMode,
    pub on_click: fn() -> crate::Message,
}

impl canvas::Program<crate::Message> for VisualizerWidget {
    type State = ();

    fn update(
        &self,
        _state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<crate::Message>> {
        if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) = event {
            if cursor.is_over(bounds) {
                return Some(canvas::Action::publish((self.on_click)()));
            }
        }
        None
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), WELL_BG);

        let grid_col = Color::from_rgba(1.0, 1.0, 1.0, 0.05);
        let mut gx = 4.0;
        while gx < bounds.width {
            let mut gy = 4.0;
            while gy < bounds.height {
                frame.fill_rectangle(Point::new(gx, gy), Size::new(1.0, 1.0), grid_col);
                gy += 6.0;
            }
            gx += 6.0;
        }

        match self.mode {
            ClassicVisMode::Spectrum => {
                let pad = 3.0;
                let gap = 2.0;
                let usable_w = (bounds.width - pad * 2.0).max(19.0);
                let usable_h = (bounds.height - pad * 2.0).max(8.0);
                let bw = ((usable_w - gap * (NUM_BARS as f32 - 1.0)) / NUM_BARS as f32).max(2.0);

                for i in 0..NUM_BARS {
                    let bx = pad + i as f32 * (bw + gap);
                    let val = self.bars[i].clamp(0.0, 1.0);
                    let bh = (val * usable_h).round();
                    if bh >= 1.0 {
                        let seg_h = 2.0;
                        let seg_gap = 1.0;
                        let mut y = 0.0;
                        while y < bh {
                            let frac = y / usable_h;
                            let col = if frac > 0.78 {
                                PEAK_RED
                            } else if frac > 0.45 {
                                AMBER
                            } else {
                                MINT
                            };
                            let py = bounds.height - pad - y - seg_h;
                            if py >= pad {
                                frame.fill_rectangle(Point::new(bx, py), Size::new(bw, seg_h), col);
                            }
                            y += seg_h + seg_gap;
                        }
                    }
                    let peak = self.peaks[i].clamp(0.0, 1.0);
                    if peak > 0.03 {
                        let py = (bounds.height - pad - (peak * usable_h).round() - 2.0).max(pad);
                        frame.fill_rectangle(
                            Point::new(bx, py),
                            Size::new(bw, 1.5),
                            Color::from_rgb(0.88, 0.91, 0.95),
                        );
                    }
                }
            }
            ClassicVisMode::Oscilloscope => {
                let mid_y = bounds.height * 0.5;
                let amp = (bounds.height * 0.42).max(4.0);
                let path = Path::new(|b| {
                    for (i, &s) in self.osc.iter().enumerate() {
                        let x = (i as f32 / (OSC_SAMPLES - 1) as f32) * bounds.width;
                        let y = mid_y - s.clamp(-1.0, 1.0) * amp;
                        if i == 0 {
                            b.move_to(Point::new(x, y));
                        } else {
                            b.line_to(Point::new(x, y));
                        }
                    }
                });
                frame.stroke(&path, Stroke::default().with_color(MINT).with_width(1.5));
            }
        }

        vec![frame.into_geometry()]
    }
}

pub fn visualizer_canvas<'a>(
    bars: [f32; NUM_BARS],
    peaks: [f32; NUM_BARS],
    osc: [f32; OSC_SAMPLES],
    mode: ClassicVisMode,
    width: f32,
    height: f32,
) -> Element<'a, crate::Message> {
    Canvas::new(VisualizerWidget {
        bars,
        peaks,
        osc,
        mode,
        on_click: || crate::Message::ToggleVisMode,
    })
    .width(width)
    .height(height)
    .into()
}

/// Interactive Classic Winamp `.wsz` viewport.
/// Renders the static skin layer from a cached `image::Handle` (rebuilt only on control/second changes)
/// and overlays the 30fps live `VISCOLOR.TXT` spectrum/oscilloscope directly on canvas for ultra-low CPU.
pub struct ClassicViewport {
    pub handle: image::Handle,
    pub skin: Arc<WszSkin>,
    pub state: ClassicRenderState,
    pub scale: u32,
    pub smooth_filter: bool,
    pub bars: [f32; NUM_BARS],
    pub peaks: [f32; NUM_BARS],
    pub osc: [f32; OSC_SAMPLES],
}

#[derive(Default)]
pub struct ClassicViewportState {
    dragging: bool,
}

fn rgba_to_color(c: [u8; 4]) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], c[3] as f32 / 255.0)
}

impl canvas::Program<crate::Message> for ClassicViewport {
    type State = ClassicViewportState;

    fn update(
        &self,
        local: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<crate::Message>> {
        let pos = cursor.position_in(bounds)?;
        let scale = self.scale.max(1) as f32;
        let lx = pos.x / scale;
        let ly = pos.y / scale;

        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                local.dragging = true;
                if let Some(hit) = self.skin.hit_test(&self.state, lx, ly) {
                    if matches!(hit, ClassicHit::DragWindow) {
                        local.dragging = false;
                    }
                    return Some(canvas::Action::publish(crate::Message::ClassicHit(hit)));
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if local.dragging => {
                if let Some(hit) = self.skin.hit_test(&self.state, lx, ly) {
                    if matches!(
                        hit,
                        ClassicHit::Seek(_)
                            | ClassicHit::Volume(_)
                            | ClassicHit::Balance(_)
                            | ClassicHit::EqPreamp(_)
                            | ClassicHit::EqBand(_, _)
                    ) {
                        return Some(canvas::Action::publish(crate::Message::ClassicHit(hit)));
                    }
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                local.dragging = false;
            }
            _ => {}
        }
        None
    }

    fn draw(
        &self,
        _local: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let filter = if self.smooth_filter {
            image::FilterMethod::Linear
        } else {
            image::FilterMethod::Nearest
        };
        let img = canvas::Image::new(self.handle.clone()).filter_method(filter);
        frame.draw_image(Rectangle::new(Point::ORIGIN, bounds.size()), img);

        // Draw live 76x16 visualizer directly over (24, 43) when not shaded
        if !self.state.shade_mode {
            let s = self.scale.max(1) as f32;
            let vis_x = 24.0 * s;
            let vis_y = 43.0 * s;
            let vc = &self.skin.vis_colors.colors;

            match self.state.vis_mode {
                ClassicVisMode::Spectrum => {
                    for i in 0..NUM_BARS {
                        let bx = vis_x + (i as f32 * 4.0) * s;
                        let bh = (self.bars[i].clamp(0.0, 1.0) * 16.0).round() as usize;
                        for row in 0..bh {
                            let py = vis_y + (15 - row) as f32 * s;
                            let c_idx = 17usize.saturating_sub(row).clamp(2, 17);
                            frame.fill_rectangle(
                                Point::new(bx, py),
                                Size::new(3.0 * s, s),
                                rgba_to_color(vc[c_idx]),
                            );
                        }
                        let ph = (self.peaks[i].clamp(0.0, 1.0) * 15.0).round() as usize;
                        if ph > 0 {
                            let py = vis_y + (15 - ph) as f32 * s;
                            frame.fill_rectangle(
                                Point::new(bx, py),
                                Size::new(3.0 * s, s),
                                rgba_to_color(vc[23]),
                            );
                        }
                    }
                }
                ClassicVisMode::Oscilloscope => {
                    for (i, &sample) in self.osc.iter().enumerate() {
                        let y_off = ((1.0 - sample.clamp(-1.0, 1.0)) * 7.5).round().clamp(0.0, 15.0);
                        let dist = (sample.abs() * 4.0).round() as usize;
                        let col = rgba_to_color(vc[18 + dist.min(4)]);
                        frame.fill_rectangle(
                            Point::new(vis_x + (i as f32) * s, vis_y + y_off * s),
                            Size::new(s, s),
                            col,
                        );
                    }
                }
            }
        }

        vec![frame.into_geometry()]
    }
}
