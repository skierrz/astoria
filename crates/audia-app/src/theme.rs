//! Bespoke precision audio-instrument visual palette and widget styling for Audia's
//! Modernized Winamp Unified Shell (machined dark graphite faceplate, hairline bevels,
//! warm amber + phosphor mint LCD telemetry, sharp 2px hardware corners).

use iced::widget::{button, container, slider, text_input};
use iced::{Border, Color, Shadow, Vector};

pub const CHASSIS_BG: Color = Color::from_rgb(0.090, 0.098, 0.114); // #17191D
pub const PANEL_BG: Color = Color::from_rgb(0.118, 0.129, 0.149);   // #1E2126
pub const WELL_BG: Color = Color::from_rgb(0.039, 0.047, 0.043);    // #0A0C0B
pub const ROW_ALT: Color = Color::from_rgb(0.102, 0.112, 0.129);
pub const ROW_ACTIVE: Color = Color::from_rgb(0.165, 0.145, 0.098);
pub const BORDER_SUBTLE: Color = Color::from_rgb(0.176, 0.192, 0.224); // #2D3139
pub const BORDER_STRONG: Color = Color::from_rgb(0.275, 0.298, 0.345);
pub const KEYCAP_BG: Color = Color::from_rgb(0.149, 0.165, 0.192);
pub const KEYCAP_HOVER: Color = Color::from_rgb(0.196, 0.216, 0.251);
pub const KEYCAP_DOWN: Color = Color::from_rgb(0.106, 0.118, 0.137);

pub const TEXT_PRIMARY: Color = Color::from_rgb(0.894, 0.910, 0.933); // #E4E8EE
pub const TEXT_MUTED: Color = Color::from_rgb(0.545, 0.580, 0.635);   // #8B94A2
pub const AMBER: Color = Color::from_rgb(0.949, 0.718, 0.286);        // #F2B749
pub const MINT: Color = Color::from_rgb(0.247, 0.847, 0.541);         // #3FD88A
pub const PEAK_RED: Color = Color::from_rgb(0.878, 0.322, 0.275);     // #E05246

pub fn chassis_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(CHASSIS_BG.into()),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: BORDER_STRONG,
            width: 1.0,
            radius: 0.0.into(),
        },
        shadow: Shadow::default(),
        snap: true,
    }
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

pub fn panel_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(PANEL_BG.into()),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 2.0.into(),
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

pub fn lcd_well_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(WELL_BG.into()),
        text_color: Some(AMBER),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 2.0.into(),
        },
        shadow: Shadow::default(),
        snap: true,
    }
}

pub fn classic_backdrop_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Color::from_rgba(0.03, 0.035, 0.045, 0.62).into()),
        text_color: Some(TEXT_PRIMARY),
        border: Border::default(),
        shadow: Shadow::default(),
        snap: true,
    }
}

pub fn classic_menu_card_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Color::from_rgba(0.086, 0.094, 0.110, 0.97).into()),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: AMBER,
            width: 1.0,
            radius: 2.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.65),
            offset: Vector::new(0.0, 3.0),
            blur_radius: 8.0,
        },
        snap: true,
    }
}

pub fn keycap_style(active: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let (bg, border_col, txt) = match status {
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
        };
        button::Style {
            background: Some(bg.into()),
            text_color: txt,
            border: Border {
                color: border_col,
                width: 1.0,
                radius: 2.0.into(),
            },
            shadow: Shadow::default(),
            snap: true,
        }
    }
}

pub fn tab_style(active: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| {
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
                radius: 2.0.into(),
            },
            shadow: Shadow::default(),
            snap: true,
        }
    }
}

pub fn row_style(is_current: bool, odd: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let bg = if is_current {
            ROW_ACTIVE
        } else if matches!(status, button::Status::Hovered) {
            Color::from_rgb(0.145, 0.158, 0.180)
        } else if odd {
            ROW_ALT
        } else {
            CHASSIS_BG
        };
        button::Style {
            background: Some(bg.into()),
            text_color: if is_current { AMBER } else { TEXT_PRIMARY },
            border: Border {
                color: if is_current {
                    Color::from_rgb(0.45, 0.35, 0.15)
                } else {
                    Color::TRANSPARENT
                },
                width: if is_current { 1.0 } else { 0.0 },
                radius: 1.0.into(),
            },
            shadow: Shadow::default(),
            snap: true,
        }
    }
}

pub fn hw_slider_style(_theme: &iced::Theme, status: slider::Status) -> slider::Style {
    let handle_bg = match status {
        slider::Status::Dragged | slider::Status::Hovered => AMBER,
        slider::Status::Active => Color::from_rgb(0.76, 0.80, 0.86),
    };
    slider::Style {
        rail: slider::Rail {
            backgrounds: (MINT.into(), WELL_BG.into()),
            width: 4.0,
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

pub fn eq_fader_style(_theme: &iced::Theme, status: slider::Status) -> slider::Style {
    let handle_bg = match status {
        slider::Status::Dragged | slider::Status::Hovered => AMBER,
        slider::Status::Active => Color::from_rgb(0.76, 0.80, 0.86),
    };
    slider::Style {
        rail: slider::Rail {
            backgrounds: (MINT.into(), WELL_BG.into()),
            width: 4.0,
            border: Border {
                color: BORDER_SUBTLE,
                width: 1.0,
                radius: 1.0.into(),
            },
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Rectangle {
                width: 10,
                border_radius: 1.0.into(),
            },
            background: handle_bg.into(),
            border_width: 1.0,
            border_color: CHASSIS_BG,
        },
    }
}

pub fn search_input_style(
    _theme: &iced::Theme,
    status: text_input::Status,
) -> text_input::Style {
    let border_col = match status {
        text_input::Status::Focused { .. } => AMBER,
        text_input::Status::Hovered => BORDER_STRONG,
        _ => BORDER_SUBTLE,
    };
    text_input::Style {
        background: WELL_BG.into(),
        border: Border {
            color: border_col,
            width: 1.0,
            radius: 2.0.into(),
        },
        icon: TEXT_MUTED,
        placeholder: TEXT_MUTED,
        value: TEXT_PRIMARY,
        selection: Color::from_rgba(0.949, 0.718, 0.286, 0.35),
    }
}
