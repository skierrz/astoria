//! Bespoke precision audio-instrument visual palette and widget styling for Astoria's
//! Modernized Winamp Unified Shell AND `.wsz`-sampled 1x pixel-art Classic dialogs/menus.
//!
//! Every style across both Modernized and `.wsz` Classic palettes enforces zero `Shadow`
//! (`Shadow::default()`) to guarantee clean partial-damage rendering under `iced_tiny_skia`.

use astoria_wsz::SkinUiPalette;
use iced::widget::{button, container, scrollable, slider, text_input};
use iced::{Border, Color, Shadow};

pub const CHASSIS_BG: Color = Color::from_rgb(0.090, 0.098, 0.114); // #17191D
pub const PANEL_BG: Color = Color::from_rgb(0.118, 0.129, 0.149); // #1E2126
pub const WELL_BG: Color = Color::from_rgb(0.039, 0.047, 0.043); // #0A0C0B
pub const ROW_ALT: Color = Color::from_rgb(0.102, 0.112, 0.129);
pub const ROW_ACTIVE: Color = Color::from_rgb(0.165, 0.145, 0.098);
pub const BORDER_SUBTLE: Color = Color::from_rgb(0.176, 0.192, 0.224); // #2D3139
pub const BORDER_STRONG: Color = Color::from_rgb(0.275, 0.298, 0.345);
pub const KEYCAP_BG: Color = Color::from_rgb(0.149, 0.165, 0.192);
pub const KEYCAP_HOVER: Color = Color::from_rgb(0.196, 0.216, 0.251);
pub const KEYCAP_DOWN: Color = Color::from_rgb(0.106, 0.118, 0.137);

pub const TEXT_PRIMARY: Color = Color::from_rgb(0.894, 0.910, 0.933); // #E4E8EE
pub const TEXT_MUTED: Color = Color::from_rgb(0.545, 0.580, 0.635); // #8B94A2
pub const AMBER: Color = Color::from_rgb(0.949, 0.718, 0.286); // #F2B749
pub const MINT: Color = Color::from_rgb(0.247, 0.847, 0.541); // #3FD88A
pub const PEAK_RED: Color = Color::from_rgb(0.878, 0.322, 0.275); // #E05246

#[inline]
fn rgba_u8(c: [u8; 4]) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], c[3] as f32 / 255.0)
}

#[inline]
fn blend_color(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color::from_rgb(
        a.r + (b.r - a.r) * t,
        a.g + (b.g - a.g) * t,
        a.b + (b.b - a.b) * t,
    )
}

/// Unified theme palette supporting Astoria's Modernized dark hardware faceplate (`radius: 2.0`)
/// and authentic `.wsz`-sampled 1x Winamp Classic pixel-art chrome (`radius: 0.0`).
#[derive(Debug, Clone, Copy)]
pub struct UiPalette {
    pub is_classic_wsz: bool,
    pub radius: f32,
    pub chassis: Color,
    pub panel: Color,
    pub well_bg: Color,
    pub row_alt: Color,
    pub row_hover: Color,
    pub row_active: Color,
    pub row_active_border: Color,
    pub border_subtle: Color,
    pub border_strong: Color,
    pub bevel_light: Color,
    pub bevel_dark: Color,
    pub button_bg: Color,
    pub button_hover: Color,
    pub button_down: Color,
    pub button_text: Color,
    pub chassis_text: Color,
    pub chassis_text_muted: Color,
    pub well_text: Color,
    pub well_text_muted: Color,
    pub well_current: Color,
    pub selected_bg: Color,
    pub selected_text: Color,
    pub accent: Color,
    pub accent_alt: Color,
    pub peak_red: Color,
}

impl UiPalette {
    pub const fn modern() -> Self {
        Self {
            is_classic_wsz: false,
            radius: 2.0,
            chassis: CHASSIS_BG,
            panel: PANEL_BG,
            well_bg: WELL_BG,
            row_alt: ROW_ALT,
            row_hover: Color::from_rgb(0.145, 0.158, 0.180),
            row_active: ROW_ACTIVE,
            row_active_border: Color::from_rgb(0.45, 0.35, 0.15),
            border_subtle: BORDER_SUBTLE,
            border_strong: BORDER_STRONG,
            bevel_light: BORDER_STRONG,
            bevel_dark: BORDER_SUBTLE,
            button_bg: KEYCAP_BG,
            button_hover: KEYCAP_HOVER,
            button_down: KEYCAP_DOWN,
            button_text: TEXT_PRIMARY,
            chassis_text: TEXT_PRIMARY,
            chassis_text_muted: TEXT_MUTED,
            well_text: TEXT_PRIMARY,
            well_text_muted: TEXT_MUTED,
            well_current: AMBER,
            selected_bg: Color::from_rgb(0.180, 0.160, 0.112),
            selected_text: AMBER,
            accent: AMBER,
            accent_alt: MINT,
            peak_red: PEAK_RED,
        }
    }

    pub fn from_wsz(p: SkinUiPalette) -> Self {
        let well_bg = rgba_u8(p.well_bg);
        let well_text = rgba_u8(p.well_text);
        let selected_bg = rgba_u8(p.selected_bg);
        let accent = rgba_u8(p.accent);
        Self {
            is_classic_wsz: true,
            radius: 0.0,
            chassis: rgba_u8(p.chassis),
            panel: rgba_u8(p.panel),
            well_bg,
            row_alt: blend_color(well_bg, well_text, 0.06),
            row_hover: blend_color(well_bg, well_text, 0.13),
            row_active: selected_bg,
            row_active_border: accent,
            border_subtle: rgba_u8(p.bevel_dark),
            border_strong: rgba_u8(p.bevel_light),
            bevel_light: rgba_u8(p.bevel_light),
            bevel_dark: rgba_u8(p.bevel_dark),
            button_bg: rgba_u8(p.button_bg),
            button_hover: rgba_u8(p.button_hover),
            button_down: rgba_u8(p.button_down),
            button_text: rgba_u8(p.button_text),
            chassis_text: rgba_u8(p.chassis_text),
            chassis_text_muted: rgba_u8(p.chassis_text_muted),
            well_text,
            well_text_muted: rgba_u8(p.well_text_muted),
            well_current: rgba_u8(p.well_current),
            selected_bg,
            selected_text: rgba_u8(p.selected_text),
            accent,
            accent_alt: rgba_u8(p.accent_alt),
            peak_red: PEAK_RED,
        }
    }
}

pub fn chassis_style_themed(pal: UiPalette) -> impl Fn(&iced::Theme) -> container::Style {
    move |_theme| container::Style {
        background: Some(pal.chassis.into()),
        text_color: Some(pal.chassis_text),
        border: Border {
            color: pal.border_strong,
            width: 1.0,
            radius: 0.0.into(),
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

pub fn chassis_style(theme: &iced::Theme) -> container::Style {
    chassis_style_themed(UiPalette::modern())(theme)
}

pub fn transparent_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: None,
        text_color: Some(TEXT_PRIMARY),
        border: Border::default(),
        shadow: Shadow::default(),
        snap: true,
    }
}

pub fn panel_style_themed(pal: UiPalette) -> impl Fn(&iced::Theme) -> container::Style {
    move |_theme| container::Style {
        background: Some(pal.panel.into()),
        text_color: Some(pal.chassis_text),
        border: Border {
            color: pal.border_subtle,
            width: 1.0,
            radius: pal.radius.into(),
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

pub fn panel_style(theme: &iced::Theme) -> container::Style {
    panel_style_themed(UiPalette::modern())(theme)
}

pub fn lcd_well_style_themed(pal: UiPalette) -> impl Fn(&iced::Theme) -> container::Style {
    move |_theme| container::Style {
        background: Some(pal.well_bg.into()),
        text_color: Some(pal.well_text),
        border: Border {
            color: pal.bevel_dark,
            width: 1.0,
            radius: pal.radius.into(),
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

pub fn lcd_well_style(theme: &iced::Theme) -> container::Style {
    lcd_well_style_themed(UiPalette::modern())(theme)
}

pub fn classic_tooltip_style(pal: UiPalette) -> impl Fn(&iced::Theme) -> container::Style {
    move |_theme| container::Style {
        background: Some(pal.well_bg.into()),
        text_color: Some(pal.well_current),
        border: Border {
            color: pal.accent,
            width: 1.0,
            radius: pal.radius.into(),
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

pub fn classic_backdrop_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: None,
        text_color: Some(TEXT_PRIMARY),
        border: Border::default(),
        shadow: Shadow::default(),
        snap: true,
    }
}

pub fn classic_menu_card_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(CHASSIS_BG.into()),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: AMBER,
            width: 1.0,
            radius: 2.0.into(),
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

pub fn classic_card_frame_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Color::from_rgb(0.020, 0.024, 0.031).into()),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 3.0.into(),
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

pub fn hairline_style_themed(pal: UiPalette) -> impl Fn(&iced::Theme) -> container::Style {
    move |_theme| container::Style {
        background: Some(pal.bevel_dark.into()),
        text_color: None,
        border: Border::default(),
        shadow: Shadow::default(),
        snap: true,
    }
}

pub fn keycap_style_themed(
    pal: UiPalette,
    active: bool,
) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let (bg, border_col, txt) = if pal.is_classic_wsz {
            match status {
                button::Status::Pressed => (pal.button_down, pal.bevel_dark, pal.button_text),
                button::Status::Hovered => {
                    if active {
                        (pal.selected_bg, pal.accent, pal.selected_text)
                    } else {
                        (pal.button_hover, pal.accent, pal.button_text)
                    }
                }
                _ => {
                    if active {
                        (pal.selected_bg, pal.accent, pal.selected_text)
                    } else {
                        (pal.button_bg, pal.bevel_light, pal.button_text)
                    }
                }
            }
        } else {
            match status {
                button::Status::Pressed => (KEYCAP_DOWN, AMBER, AMBER),
                button::Status::Hovered => (
                    KEYCAP_HOVER,
                    if active { AMBER } else { BORDER_STRONG },
                    if active { AMBER } else { TEXT_PRIMARY },
                ),
                _ => (
                    if active {
                        Color::from_rgb(0.180, 0.160, 0.112)
                    } else {
                        KEYCAP_BG
                    },
                    if active { AMBER } else { BORDER_SUBTLE },
                    if active { AMBER } else { TEXT_PRIMARY },
                ),
            }
        };
        button::Style {
            background: Some(bg.into()),
            text_color: txt,
            border: Border {
                color: border_col,
                width: 1.0,
                radius: pal.radius.into(),
            },
            shadow: Shadow::default(),
            snap: true,
        }
    }
}

pub fn keycap_style(active: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    keycap_style_themed(UiPalette::modern(), active)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeycapTone {
    Off,
    Mint,
    Amber,
}

pub fn keycap_tone_style_themed(
    pal: UiPalette,
    tone: KeycapTone,
) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let (bg, border_col, txt) = if pal.is_classic_wsz {
            match (tone, status) {
                (_, button::Status::Pressed) => (pal.button_down, pal.bevel_dark, pal.button_text),
                (KeycapTone::Amber, button::Status::Hovered) => {
                    (pal.selected_bg, pal.accent, pal.selected_text)
                }
                (KeycapTone::Mint, button::Status::Hovered) => {
                    (pal.selected_bg, pal.accent_alt, pal.selected_text)
                }
                (KeycapTone::Off, button::Status::Hovered) => {
                    (pal.button_hover, pal.accent, pal.button_text)
                }
                (KeycapTone::Amber, _) => (pal.selected_bg, pal.accent, pal.selected_text),
                (KeycapTone::Mint, _) => (pal.selected_bg, pal.accent_alt, pal.selected_text),
                (KeycapTone::Off, _) => (pal.button_bg, pal.bevel_light, pal.button_text),
            }
        } else {
            match (tone, status) {
                (KeycapTone::Amber, button::Status::Pressed) => (KEYCAP_DOWN, AMBER, AMBER),
                (KeycapTone::Mint, button::Status::Pressed) => (KEYCAP_DOWN, MINT, MINT),
                (KeycapTone::Off, button::Status::Pressed) => (KEYCAP_DOWN, AMBER, AMBER),
                (KeycapTone::Amber, button::Status::Hovered) => (KEYCAP_HOVER, AMBER, AMBER),
                (KeycapTone::Mint, button::Status::Hovered) => (KEYCAP_HOVER, MINT, MINT),
                (KeycapTone::Off, button::Status::Hovered) => {
                    (KEYCAP_HOVER, BORDER_STRONG, TEXT_PRIMARY)
                }
                (KeycapTone::Amber, _) => (Color::from_rgb(0.180, 0.160, 0.112), AMBER, AMBER),
                (KeycapTone::Mint, _) => (Color::from_rgb(0.086, 0.165, 0.125), MINT, MINT),
                (KeycapTone::Off, _) => (KEYCAP_BG, BORDER_SUBTLE, TEXT_PRIMARY),
            }
        };
        button::Style {
            background: Some(bg.into()),
            text_color: txt,
            border: Border {
                color: border_col,
                width: 1.0,
                radius: pal.radius.into(),
            },
            shadow: Shadow::default(),
            snap: true,
        }
    }
}

pub fn keycap_tone_style(
    tone: KeycapTone,
) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    keycap_tone_style_themed(UiPalette::modern(), tone)
}

pub fn keycap_mint_style_themed(
    pal: UiPalette,
    active: bool,
) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| {
        if pal.is_classic_wsz {
            let tone = if active {
                KeycapTone::Mint
            } else {
                KeycapTone::Off
            };
            return keycap_tone_style_themed(pal, tone)(_theme, status);
        }
        let (bg, border_col, txt) = match status {
            button::Status::Pressed => (KEYCAP_DOWN, MINT, MINT),
            button::Status::Hovered => (
                KEYCAP_HOVER,
                if active { MINT } else { BORDER_STRONG },
                if active { MINT } else { TEXT_PRIMARY },
            ),
            _ => (
                if active {
                    Color::from_rgb(0.086, 0.165, 0.125)
                } else {
                    KEYCAP_BG
                },
                if active { MINT } else { BORDER_SUBTLE },
                if active { MINT } else { TEXT_PRIMARY },
            ),
        };
        button::Style {
            background: Some(bg.into()),
            text_color: txt,
            border: Border {
                color: border_col,
                width: 1.0,
                radius: pal.radius.into(),
            },
            shadow: Shadow::default(),
            snap: true,
        }
    }
}

pub fn keycap_mint_style(active: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    keycap_mint_style_themed(UiPalette::modern(), active)
}

pub fn tab_style_themed(
    pal: UiPalette,
    active: bool,
) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| {
        if pal.is_classic_wsz {
            return keycap_style_themed(pal, active)(_theme, status);
        }
        let bg = if active {
            PANEL_BG
        } else if matches!(status, button::Status::Hovered) {
            Color::from_rgb(0.115, 0.125, 0.145)
        } else {
            CHASSIS_BG
        };
        button::Style {
            background: Some(bg.into()),
            text_color: if active { AMBER } else { TEXT_MUTED },
            border: Border {
                color: if active { BORDER_STRONG } else { BORDER_SUBTLE },
                width: 1.0,
                radius: pal.radius.into(),
            },
            shadow: Shadow::default(),
            snap: true,
        }
    }
}

pub fn tab_style(active: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    tab_style_themed(UiPalette::modern(), active)
}

pub fn row_style_themed(
    pal: UiPalette,
    is_current: bool,
    odd: bool,
) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let base_even = if pal.is_classic_wsz {
            pal.well_bg
        } else {
            CHASSIS_BG
        };
        let bg = if is_current {
            pal.row_active
        } else if matches!(status, button::Status::Hovered) {
            pal.row_hover
        } else if odd {
            pal.row_alt
        } else {
            base_even
        };
        let txt = if is_current {
            pal.selected_text
        } else {
            pal.well_text
        };
        button::Style {
            background: Some(bg.into()),
            text_color: txt,
            border: Border {
                color: if is_current {
                    pal.row_active_border
                } else {
                    Color::TRANSPARENT
                },
                width: if is_current { 1.0 } else { 0.0 },
                radius: if pal.is_classic_wsz { 0.0 } else { 1.0 }.into(),
            },
            shadow: Shadow::default(),
            snap: true,
        }
    }
}

pub fn row_style(is_current: bool, odd: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    row_style_themed(UiPalette::modern(), is_current, odd)
}

pub fn hw_slider_style_themed(
    pal: UiPalette,
) -> impl Fn(&iced::Theme, slider::Status) -> slider::Style {
    move |_theme, status| {
        let handle_bg = match status {
            slider::Status::Dragged | slider::Status::Hovered => pal.accent,
            slider::Status::Active => {
                if pal.is_classic_wsz {
                    pal.button_text
                } else {
                    Color::from_rgb(0.76, 0.80, 0.86)
                }
            }
        };
        let r = if pal.is_classic_wsz { 0.0 } else { 1.0 };
        slider::Style {
            rail: slider::Rail {
                backgrounds: (pal.accent_alt.into(), pal.well_bg.into()),
                width: 4.0,
                border: Border {
                    color: pal.bevel_dark,
                    width: 1.0,
                    radius: r.into(),
                },
            },
            handle: slider::Handle {
                shape: slider::HandleShape::Rectangle {
                    width: 8,
                    border_radius: r.into(),
                },
                background: handle_bg.into(),
                border_width: 1.0,
                border_color: pal.chassis,
            },
        }
    }
}

pub fn hw_slider_style(theme: &iced::Theme, status: slider::Status) -> slider::Style {
    hw_slider_style_themed(UiPalette::modern())(theme, status)
}

pub fn eq_fader_style(_theme: &iced::Theme, status: slider::Status) -> slider::Style {
    let handle_bg = match status {
        slider::Status::Dragged | slider::Status::Hovered => AMBER,
        slider::Status::Active => Color::from_rgb(0.76, 0.80, 0.86),
    };
    slider::Style {
        rail: slider::Rail {
            backgrounds: (MINT.into(), WELL_BG.into()),
            width: 3.0,
            border: Border {
                color: BORDER_SUBTLE,
                width: 1.0,
                radius: 1.0.into(),
            },
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Rectangle {
                width: 8,
                border_radius: 1.0.into(),
            },
            background: handle_bg.into(),
            border_width: 1.0,
            border_color: CHASSIS_BG,
        },
    }
}

pub fn search_input_style_themed(
    pal: UiPalette,
) -> impl Fn(&iced::Theme, text_input::Status) -> text_input::Style {
    move |_theme, status| {
        let border_col = match status {
            text_input::Status::Focused { .. } => pal.accent,
            text_input::Status::Hovered => pal.bevel_light,
            _ => pal.bevel_dark,
        };
        text_input::Style {
            background: pal.well_bg.into(),
            border: Border {
                color: border_col,
                width: 1.0,
                radius: pal.radius.into(),
            },
            icon: pal.well_text_muted,
            placeholder: pal.well_text_muted,
            value: pal.well_text,
            selection: Color {
                a: 0.35,
                ..pal.accent
            },
        }
    }
}

pub fn scrollable_style_themed(
    pal: UiPalette,
) -> impl Fn(&iced::Theme, scrollable::Status) -> scrollable::Style {
    move |_theme, status| {
        let scroller_bg = match status {
            scrollable::Status::Dragged {
                is_vertical_scrollbar_dragged: true,
                ..
            }
            | scrollable::Status::Dragged {
                is_horizontal_scrollbar_dragged: true,
                ..
            } => pal.accent,
            scrollable::Status::Hovered {
                is_vertical_scrollbar_hovered: true,
                ..
            }
            | scrollable::Status::Hovered {
                is_horizontal_scrollbar_hovered: true,
                ..
            } => {
                if pal.is_classic_wsz {
                    pal.accent_alt
                } else {
                    Color::from_rgb(0.490, 0.525, 0.592)
                }
            }
            _ => pal.border_strong,
        };

        let r = if pal.is_classic_wsz { 0.0 } else { 2.5 };
        let rail = scrollable::Rail {
            background: Some(pal.well_bg.into()),
            border: Border {
                color: pal.bevel_dark,
                width: 1.0,
                radius: r.into(),
            },
            scroller: scrollable::Scroller {
                background: scroller_bg.into(),
                border: Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: r.into(),
                },
            },
        };

        scrollable::Style {
            container: container::Style {
                background: None,
                text_color: None,
                border: Border::default(),
                shadow: Shadow::default(),
                snap: true,
            },
            vertical_rail: rail,
            horizontal_rail: rail,
            gap: None,
            auto_scroll: scrollable::AutoScroll {
                background: pal.panel.into(),
                border: Border {
                    color: pal.border_strong,
                    width: 1.0,
                    radius: pal.radius.into(),
                },
                shadow: Shadow::default(),
                icon: pal.chassis_text,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use astoria_wsz::WszSkin;
    use iced::Background;

    fn assert_palette_zero_shadow(label: &str, pal: UiPalette) {
        let theme = iced::Theme::Dark;

        let container_styles = [
            ("chassis_style_themed", chassis_style_themed(pal)(&theme)),
            ("panel_style_themed", panel_style_themed(pal)(&theme)),
            ("lcd_well_style_themed", lcd_well_style_themed(pal)(&theme)),
            ("hairline_style_themed", hairline_style_themed(pal)(&theme)),
            ("classic_tooltip_style", classic_tooltip_style(pal)(&theme)),
        ];
        for (name, style) in container_styles {
            assert_eq!(
                style.shadow.color.a, 0.0,
                "[{label}] {name} must not emit a non-zero shadow"
            );
        }

        let statuses = [
            button::Status::Active,
            button::Status::Hovered,
            button::Status::Pressed,
            button::Status::Disabled,
        ];
        for active in [false, true] {
            let keycap = keycap_style_themed(pal, active);
            let keycap_mint = keycap_mint_style_themed(pal, active);
            let tab = tab_style_themed(pal, active);
            for status in statuses {
                assert_eq!(
                    keycap(&theme, status).shadow.color.a,
                    0.0,
                    "[{label}] keycap_style_themed({active}) {status:?} must have zero shadow"
                );
                assert_eq!(
                    keycap_mint(&theme, status).shadow.color.a,
                    0.0,
                    "[{label}] keycap_mint_style_themed({active}) {status:?} must have zero shadow"
                );
                assert_eq!(
                    tab(&theme, status).shadow.color.a,
                    0.0,
                    "[{label}] tab_style_themed({active}) {status:?} must have zero shadow"
                );
            }
        }
        for tone in [KeycapTone::Off, KeycapTone::Mint, KeycapTone::Amber] {
            let styled = keycap_tone_style_themed(pal, tone);
            for status in statuses {
                assert_eq!(
                    styled(&theme, status).shadow.color.a,
                    0.0,
                    "[{label}] keycap_tone_style_themed({tone:?}) {status:?} must have zero shadow"
                );
            }
        }
        for is_current in [false, true] {
            for odd in [false, true] {
                let row = row_style_themed(pal, is_current, odd);
                for status in statuses {
                    assert_eq!(
                        row(&theme, status).shadow.color.a,
                        0.0,
                        "[{label}] row_style_themed({is_current}, {odd}) {status:?} must have zero shadow"
                    );
                }
            }
        }

        let scroll_statuses = [
            scrollable::Status::Active {
                is_horizontal_scrollbar_disabled: true,
                is_vertical_scrollbar_disabled: false,
            },
            scrollable::Status::Hovered {
                is_horizontal_scrollbar_hovered: false,
                is_vertical_scrollbar_hovered: true,
                is_horizontal_scrollbar_disabled: true,
                is_vertical_scrollbar_disabled: false,
            },
            scrollable::Status::Dragged {
                is_horizontal_scrollbar_dragged: false,
                is_vertical_scrollbar_dragged: true,
                is_horizontal_scrollbar_disabled: true,
                is_vertical_scrollbar_disabled: false,
            },
        ];
        let scroll_fn = scrollable_style_themed(pal);
        for status in scroll_statuses {
            let s = scroll_fn(&theme, status);
            assert_eq!(
                s.container.shadow.color.a, 0.0,
                "[{label}] scrollable container {status:?} must have zero shadow"
            );
            assert_eq!(
                s.auto_scroll.shadow.color.a, 0.0,
                "[{label}] scrollable auto_scroll {status:?} must have zero shadow"
            );
        }
    }

    #[test]
    fn all_styles_have_zero_shadow_and_classic_overlay_is_opaque_unshaded() {
        let theme = iced::Theme::Dark;

        assert_palette_zero_shadow("modern", UiPalette::modern());

        let wsz_pal = UiPalette::from_wsz(WszSkin::default_clean_room().sample_ui_palette());
        assert!(wsz_pal.is_classic_wsz);
        assert_eq!(wsz_pal.radius, 0.0, "Classic .wsz palette must use sharp 1x corners");
        assert_palette_zero_shadow("wsz_classic", wsz_pal);

        let extra_containers = [
            ("transparent_style", transparent_style(&theme)),
            ("classic_backdrop_style", classic_backdrop_style(&theme)),
            ("classic_menu_card_style", classic_menu_card_style(&theme)),
            ("classic_card_frame_style", classic_card_frame_style(&theme)),
        ];
        for (name, style) in extra_containers {
            assert_eq!(
                style.shadow.color.a, 0.0,
                "{name} must not emit a non-zero shadow"
            );
        }

        // Classic backdrop must be completely transparent (no darkening of the .wsz skin).
        assert!(
            classic_backdrop_style(&theme).background.is_none(),
            "classic_backdrop_style must have background: None"
        );

        // Classic menu card and its outer frame must be 100% opaque.
        match classic_menu_card_style(&theme).background {
            Some(Background::Color(c)) => {
                assert_eq!(c.a, 1.0, "classic_menu_card_style must be opaque (a == 1.0)");
            }
            other => panic!("classic_menu_card_style must use solid opaque color, got {other:?}"),
        }
        match classic_card_frame_style(&theme).background {
            Some(Background::Color(c)) => {
                assert_eq!(
                    c.a, 1.0,
                    "classic_card_frame_style must be opaque (a == 1.0)"
                );
            }
            other => panic!("classic_card_frame_style must use solid opaque color, got {other:?}"),
        }
    }
}
