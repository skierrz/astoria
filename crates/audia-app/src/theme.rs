//! Bespoke precision audio-instrument visual palette and widget styling for Audia's
//! Modernized Winamp Unified Shell (machined dark graphite faceplate, hairline bevels,
//! warm amber + phosphor mint LCD telemetry, sharp 2px hardware corners).

use iced::widget::{button, container, slider, text_input};
use iced::{Border, Color, Shadow};

pub const CHASSIS_BG: Color = Color::from_rgb(0.098, 0.106, 0.122); // #191B1F
pub const PANEL_BG: Color = Color::from_rgb(0.125, 0.137, 0.157);   // #202328
pub const WELL_BG: Color = Color::from_rgb(0.043, 0.051, 0.047);    // #0B0D0C
pub const ROW_ALT: Color = Color::from_rgb(0.108, 0.118, 0.135);
pub const ROW_ACTIVE: Color = Color::from_rgb(0.165, 0.148, 0.105);
pub const BORDER_SUBTLE: Color = Color::from_rgb(0.188, 0.204, 0.235); // #30343C
pub const BORDER_STRONG: Color = Color::from_rgb(0.282, 0.306, 0.353);
pub const KEYCAP_BG: Color = Color::from_rgb(0.157, 0.173, 0.200);
pub const KEYCAP_HOVER: Color = Color::from_rgb(0.200, 0.220, 0.255);
pub const KEYCAP_DOWN: Color = Color::from_rgb(0.110, 0.122, 0.141);

pub const TEXT_PRIMARY: Color = Color::from_rgb(0.894, 0.910, 0.933); // #E4E8EE
pub const TEXT_MUTED: Color = Color::from_rgb(0.553, 0.588, 0.643);   // #8D96A4
pub const AMBER: Color = Color::from_rgb(0.949, 0.718, 0.286);        // #F2B749
pub const MINT: Color = Color::from_rgb(0.247, 0.847, 0.541);         // #3FD88A
pub const PEAK_RED: Color = Color::from_rgb(0.878, 0.322, 0.275);     // #E05246

pub fn chassis_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(CHASSIS_BG.into()),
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
                if active { Color::from_rgb(0.180, 0.165, 0.120) } else { KEYCAP_BG },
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
                color: if is_current { Color::from_rgb(0.45, 0.35, 0.15) } else { Color::TRANSPARENT },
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
                width: 9,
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
