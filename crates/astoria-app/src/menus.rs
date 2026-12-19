//! Authentic `.wsz`-sampled Winamp context menus and embedded 4-tab `GEN.BMP` Options drawer.
//!
//! Uses `astoria_engine::DialogSpec::context_menu(...)` (zero titlebar, zero `[X]`, tight 1px
//! Winamp 3D bevel using `SkinUiPalette` colors) for every context-aware right-click menu and
//! playlist bottom-button popup, while rendering all persistent preferences, Soloist Lossless
//! setup, and local/Museum skin browsing inside the 5th dockable `GEN.BMP` Options window.

#![forbid(unsafe_code)]

use std::path::PathBuf;

use astoria_engine::{
    DialogButton, DialogItem, DialogSpec, DockLayout, MoveResizeMode, ScaleQuality,
};
use astoria_providers::{QualityTier, Track};
use astoria_spotify::{
    SoloistStatus, SpotifyAuthState, SpotifyDevice, SpotifyJamMember, SpotifyJamSession,
    SpotifySnapshot,
};
use astoria_wsz::{ClassicPlTab, ClassicVisMode};

use crate::settings::{AppSettings, SCALE_PRESETS};
use crate::skin_museum::MuseumSkinEntry;
use crate::updater::{UpdateReleaseInfo, CURRENT_VERSION};

#[derive(Debug, Clone, Default)]
pub enum UpdateUiState {
    #[default]
    Idle,
    Checking,
    UpToDate(String),
    Available(UpdateReleaseInfo),
    Downloading(String),
    Error(String),
}

pub const EQ_PRESET_NAMES: [&str; 5] = ["FLAT", "WARM", "BASS", "VOCAL", "ROCK"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionsTab {
    Display,
    Audio,
    Spotify,
    Skins,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionsSkinSubtab {
    Local,
    Museum,
}

#[derive(Debug, Clone)]
pub struct OptionsWindowState {
    pub tab: OptionsTab,
    pub skin_subtab: OptionsSkinSubtab,
    pub audio_scroll: usize,
    pub spotify_scroll: usize,
    pub local_skins_scroll: usize,
    pub jam_link_input: String,
    pub jam_link_focused: bool,
    pub soloist_key_input: String,
    pub soloist_key_focused: bool,
    pub museum_query: String,
    pub museum_query_focused: bool,
    pub museum_scroll: usize,
    pub museum_loading: bool,
    pub museum_status: Option<String>,
    pub museum_results: Vec<MuseumSkinEntry>,
}

impl Default for OptionsWindowState {
    fn default() -> Self {
        Self {
            tab: OptionsTab::Display,
            skin_subtab: OptionsSkinSubtab::Local,
            audio_scroll: 0,
            spotify_scroll: 0,
            local_skins_scroll: 0,
            jam_link_input: String::new(),
            jam_link_focused: false,
            soloist_key_input: String::new(),
            soloist_key_focused: false,
            museum_query: String::new(),
            museum_query_focused: false,
            museum_scroll: 0,
            museum_loading: false,
            museum_status: None,
            museum_results: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MainSubmenu {
    Root,
    Play,
    Windows,
    Spotify,
    Skins { scroll: usize },
    Scale,
    Options,
}

#[derive(Debug, Clone)]
pub enum ActivePopup {
    MainMenu(MainSubmenu),
    NowPlayingMenu,
    VisMenu,
    ClockMenu,
    TransportMenu,
    EqMenu {
        presets_only: bool,
    },
    TrackMenu {
        track: Track,
        playlist_id: Option<String>,
        adding_to_playlist: bool,
        pl_scroll: usize,
        from_plus_button: bool,
    },
    PlaylistItemMenu {
        id: String,
        name: String,
    },
    PlEmptyMenu,
    LyricsMenu,
    OptionsMenu,
    PlAddMenu,
    PlRemMenu,
    PlSelMenu,
    PlMiscMenu,
    PlListOptsMenu,
    DevicesMenu,
}

pub struct MenuBuildContext<'a> {
    pub settings: &'a AppSettings,
    pub dock: &'a DockLayout,
    pub spotify: &'a SpotifySnapshot,
    pub cached_skins: &'a [PathBuf],
    pub active_skin_name: &'a str,
    pub scale_quality: ScaleQuality,
    pub move_resize_mode: MoveResizeMode,
    pub vis_mode: ClassicVisMode,
    pub active_tab: ClassicPlTab,
    pub eq_preset_idx: usize,
    pub eq_preset_name: &'a str,
    pub is_playing: bool,
    pub has_local_tracks: bool,
    pub has_now_playing_spotify: bool,
    pub now_playing_liked: bool,
    pub has_active_filter: bool,
    pub has_radio: bool,
    pub drill_playlist_editable: bool,
    pub options_tab: OptionsTab,
    pub update_state: &'a UpdateUiState,
    pub output_devices: &'a [String],
    pub default_output_device: Option<&'a str>,
    pub active_output_device: Option<&'a str>,
    pub remote_volume_override: Option<(&'a str, u8)>,
}

fn row(id: &str, label: impl Into<String>, right: impl Into<String>, active: bool) -> DialogItem {
    DialogItem::MenuRow {
        id: id.to_string(),
        label: label.into(),
        right_label: right.into(),
        active,
        accent: false,
        right_actions: Vec::new(),
    }
}

fn accent_row(id: &str, label: impl Into<String>, right: impl Into<String>) -> DialogItem {
    DialogItem::MenuRow {
        id: id.to_string(),
        label: label.into(),
        right_label: right.into(),
        active: false,
        accent: true,
        right_actions: Vec::new(),
    }
}

fn check_label(checked: bool, text: &str) -> String {
    if checked {
        format!("* {text}")
    } else {
        format!("  {text}")
    }
}

fn skin_display_name(path: &PathBuf) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Skin")
        .replace('_', " ")
}

pub(crate) fn connect_device_tag(dev: &SpotifyDevice) -> &'static str {
    if dev.is_social_connect {
        return "[JAM]";
    }
    match dev.device_type.trim().to_ascii_lowercase().as_str() {
        "computer" | "pc" => "[PC]",
        "smartphone" | "phone" | "tablet" => "[PHONE]",
        "tv" | "cast_video" | "castvideo" | "game_console" | "gameconsole" => "[TV]",
        "speaker" | "avr" | "stb" | "audio_dongle" | "audiodongle" | "cast_audio"
        | "castaudio" | "automobile" | "car" => "[SPEAKER]",
        _ => "[SPEAKER]",
    }
}

pub(crate) fn format_connect_device_name(dev: &SpotifyDevice, soloist_is_active: bool) -> String {
    let name = dev.name.trim();
    if let Some(out) = dev
        .audio_output_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if name.is_empty() || name.eq_ignore_ascii_case(out) {
            return out.to_string();
        }
        return format!("{name} ({out})");
    }
    if soloist_is_active && name.eq_ignore_ascii_case("Astoria") {
        return "Astoria (Soloist)".to_string();
    }
    if !name.is_empty() {
        name.to_string()
    } else {
        "Spotify Device".to_string()
    }
}

pub(crate) fn is_external_connect_device(dev: &SpotifyDevice) -> bool {
    dev.is_active && !dev.name.trim().eq_ignore_ascii_case("Astoria")
}

pub(crate) fn effective_device_volume(
    dev: &SpotifyDevice,
    override_vol: Option<(&str, u8)>,
) -> Option<u8> {
    if let Some((oid, pct)) = override_vol {
        if oid == dev.id {
            return Some(pct.min(100));
        }
    }
    dev.volume_percent.map(|v| v.min(100) as u8)
}

pub(crate) fn jam_member_display(member: &SpotifyJamMember) -> &str {
    let disp = member.display_name.trim();
    if !disp.is_empty() {
        return disp;
    }
    let user = member.username.trim();
    if !user.is_empty() {
        return user;
    }
    member.id.as_str()
}

pub(crate) fn format_jam_status(jam: &SpotifyJamSession) -> String {
    let count = jam.members.len().max(1);
    let noun = if count == 1 { "listener" } else { "listeners" };
    let role = if jam.is_owner { "Host" } else { "Guest" };
    format!("Jam Active ({count} {noun}) [{role}]")
}

/// Builds the embedded `DialogSpec` rendered inside the 5th dockable Winamp `GEN.BMP` Options window.
pub fn build_options_window_spec(
    state: &OptionsWindowState,
    ctx: &MenuBuildContext<'_>,
) -> DialogSpec {
    let win_w = ctx.dock.options_width.max(275);
    let win_h = ctx.dock.options_height.max(174);
    let interior_w = win_w.saturating_sub(20);
    let interior_h = win_h.saturating_sub(34);
    let chars_cap = ((interior_w.saturating_sub(16)) / 6).max(24) as usize;

    let mut items = vec![
        DialogItem::ButtonRow(vec![
            DialogButton::new("optwin:tab:display", "DISPLAY")
                .with_active(state.tab == OptionsTab::Display),
            DialogButton::new("optwin:tab:audio", "AUDIO")
                .with_active(state.tab == OptionsTab::Audio),
            DialogButton::new("optwin:tab:spotify", "SPOTIFY")
                .with_active(state.tab == OptionsTab::Spotify),
            DialogButton::new("optwin:tab:skins", "SKINS")
                .with_active(state.tab == OptionsTab::Skins),
        ]),
        DialogItem::Divider,
    ];

    match state.tab {
        OptionsTab::Display => {
            items.push(DialogItem::Header {
                text: format!("UI SCALE ({}%)", ctx.dock.scale_percent),
                right_button: Some(("scale:set:100".to_string(), "100%".to_string())),
            });
            items.push(DialogItem::ButtonRow(vec![
                DialogButton::new("scale:dec5", "-5%"),
                DialogButton::new("scale:dec1", "-1%"),
                DialogButton::new("scale:inc1", "+1%"),
                DialogButton::new("scale:inc5", "+5%"),
            ]));
            items.push(DialogItem::ButtonRow(vec![
                DialogButton::new("scale:set:100", "100%")
                    .with_active(ctx.dock.scale_percent == 100),
                DialogButton::new("scale:set:125", "125%")
                    .with_active(ctx.dock.scale_percent == 125),
                DialogButton::new("scale:set:150", "150%")
                    .with_active(ctx.dock.scale_percent == 150),
                DialogButton::new("scale:set:200", "200%")
                    .with_active(ctx.dock.scale_percent == 200),
            ]));
            items.push(DialogItem::Divider);
            items.push(DialogItem::Header {
                text: "FILTER & WINDOW DRAG".to_string(),
                right_button: None,
            });
            items.push(DialogItem::ButtonRow(vec![
                DialogButton::new("opt:filter_smooth", "SMOOTH")
                    .with_active(ctx.scale_quality == ScaleQuality::Smooth),
                DialogButton::new("opt:filter_crisp", "CRISP")
                    .with_active(ctx.scale_quality == ScaleQuality::Crisp),
                DialogButton::new("opt:drag_ghost", "GHOST")
                    .with_active(ctx.move_resize_mode == MoveResizeMode::Ghost),
                DialogButton::new("opt:drag_live", "LIVE")
                    .with_active(ctx.move_resize_mode == MoveResizeMode::FastLive),
            ]));
            items.push(DialogItem::Divider);
            items.push(row(
                "win:toggle_aot",
                check_label(ctx.settings.always_on_top, "Always on Top (Pin)"),
                "Ctrl+A",
                ctx.settings.always_on_top,
            ));
            items.push(DialogItem::ButtonRow(vec![
                DialogButton::new("win:toggle_eq", "EQ").with_active(ctx.dock.eq.visible),
                DialogButton::new("win:toggle_pl", "PLAYLIST")
                    .with_active(ctx.dock.playlist.visible),
                DialogButton::new("win:toggle_lyrics", "LYRICS")
                    .with_active(ctx.dock.lyrics.visible),
            ]));
            items.push(DialogItem::Divider);
            items.push(DialogItem::ButtonRow(vec![
                DialogButton::new("win:reset_layout", "RESET LAYOUT"),
                DialogButton::new("app:reload_ui", "RELOAD UI"),
            ]));
            items.push(DialogItem::Divider);
            items.push(DialogItem::Header {
                text: format!("ASTORIA v{CURRENT_VERSION}"),
                right_button: Some(("app:open_releases".to_string(), "RELEASES".to_string())),
            });
            match ctx.update_state {
                UpdateUiState::Idle => {
                    items.push(DialogItem::ButtonRow(vec![DialogButton::new(
                        "app:check_updates",
                        "CHECK FOR UPDATES",
                    )]));
                }
                UpdateUiState::Checking => {
                    items.push(DialogItem::Label {
                        text: "Checking GitHub Releases...".to_string(),
                        muted: true,
                        accent: false,
                    });
                }
                UpdateUiState::UpToDate(ver) => {
                    items.push(DialogItem::Label {
                        text: format!("Up to date (v{ver})"),
                        muted: true,
                        accent: false,
                    });
                    items.push(DialogItem::ButtonRow(vec![DialogButton::new(
                        "app:check_updates",
                        "CHECK AGAIN",
                    )]));
                }
                UpdateUiState::Available(info) => {
                    items.push(DialogItem::Label {
                        text: format!("Update ready: v{} (SHA-256 verified)", info.version),
                        muted: false,
                        accent: true,
                    });
                    items.push(DialogItem::ButtonRow(vec![
                        DialogButton::new("app:apply_update", format!("UPDATE TO v{}", info.version))
                            .with_accent(true),
                        DialogButton::new("app:open_release_notes", "NOTES"),
                    ]));
                }
                UpdateUiState::Downloading(ver) => {
                    items.push(DialogItem::Label {
                        text: format!("Downloading & verifying v{ver}..."),
                        muted: false,
                        accent: true,
                    });
                }
                UpdateUiState::Error(err) => {
                    items.push(DialogItem::Label {
                        text: truncate_line(err, chars_cap),
                        muted: true,
                        accent: false,
                    });
                    items.push(DialogItem::ButtonRow(vec![
                        DialogButton::new("app:check_updates", "RETRY"),
                        DialogButton::new("app:open_releases", "OPEN RELEASES"),
                    ]));
                }
            }
        }
        OptionsTab::Audio => {
            let body_chars = ((interior_w.saturating_sub(24)) / 6).max(20) as usize;
            let mut body: Vec<DialogItem> = Vec::new();
            let q = ctx.settings.quality;

            body.push(DialogItem::Header {
                text: "LOCAL AUDIO OUTPUT".to_string(),
                right_button: Some(("audio:refresh_outputs".to_string(), "REFRESH".to_string())),
            });
            body.push(DialogItem::Label {
                text: "Local/librespot use selected device.\nSoloist uses Windows default output."
                    .to_string(),
                muted: true,
                accent: false,
            });
            let default_is_active = ctx.active_output_device.is_none();
            let default_lbl = match ctx.default_output_device {
                Some(name) if !name.trim().is_empty() => format!(
                    "System Default ({})",
                    truncate_line(name.trim(), body_chars.saturating_sub(20).max(8))
                ),
                _ => "System Default".to_string(),
            };
            body.push(row(
                "audio:out_default",
                check_label(default_is_active, &default_lbl),
                if default_is_active { "ACTIVE" } else { "" },
                default_is_active,
            ));
            for (idx, dev_name) in ctx.output_devices.iter().enumerate() {
                let is_sel = ctx.active_output_device == Some(dev_name.as_str());
                body.push(row(
                    &format!("audio:out:{idx}"),
                    check_label(
                        is_sel,
                        &truncate_line(dev_name, body_chars.saturating_sub(10).max(12)),
                    ),
                    if is_sel { "ACTIVE" } else { "" },
                    is_sel,
                ));
            }
            if let Some(ref saved) = ctx.settings.output_device {
                if !ctx.output_devices.iter().any(|d| d == saved) {
                    body.push(DialogItem::Label {
                        text: format!(
                            "Saved \"{}\" offline\n(using Windows default output).",
                            truncate_line(saved, body_chars.saturating_sub(16).max(12))
                        ),
                        muted: true,
                        accent: false,
                    });
                }
            }
            body.push(DialogItem::Divider);
            body.push(DialogItem::Header {
                text: "STREAMING QUALITY".to_string(),
                right_button: None,
            });
            body.push(row(
                "opt:qual_highest",
                check_label(q == QualityTier::Highest, "Highest (FLAC 24-bit / 320k)"),
                "",
                q == QualityTier::Highest,
            ));
            body.push(row(
                "opt:qual_high",
                check_label(q == QualityTier::High, "High (320 kbps)"),
                "",
                q == QualityTier::High,
            ));
            body.push(row(
                "opt:qual_med",
                check_label(q == QualityTier::Medium, "Medium (160 kbps)"),
                "",
                q == QualityTier::Medium,
            ));
            body.push(row(
                "opt:qual_low",
                check_label(q == QualityTier::DataSaver, "Data Saver (96 kbps)"),
                "",
                q == QualityTier::DataSaver,
            ));
            body.push(DialogItem::Divider);
            body.push(row(
                "opt:toggle_norm",
                check_label(ctx.settings.normalize, "Auto-Level (Volume Normalization)"),
                "EQ AUTO",
                ctx.settings.normalize,
            ));
            body.push(row(
                "opt:toggle_mono",
                check_label(ctx.settings.mono, "Mono Downmix"),
                "",
                ctx.settings.mono,
            ));
            body.push(row(
                "eq:toggle_on",
                check_label(ctx.settings.eq_enabled, "10-Band Equalizer"),
                "EQ ON",
                ctx.settings.eq_enabled,
            ));
            body.push(DialogItem::Divider);
            body.push(DialogItem::Header {
                text: "VISUALIZER & EQ PRESET".to_string(),
                right_button: Some(("eq:reset_flat".to_string(), "FLAT".to_string())),
            });
            body.push(DialogItem::ButtonRow(vec![
                DialogButton::new("vis:spectrum", "SPECTRUM")
                    .with_active(ctx.vis_mode == ClassicVisMode::Spectrum),
                DialogButton::new("vis:osc", "OSC")
                    .with_active(ctx.vis_mode == ClassicVisMode::Oscilloscope),
                DialogButton::new("vis:off", "OFF")
                    .with_active(ctx.vis_mode == ClassicVisMode::Off),
            ]));
            body.push(DialogItem::ButtonRow(
                EQ_PRESET_NAMES
                    .iter()
                    .enumerate()
                    .map(|(idx, name)| {
                        DialogButton::new(format!("eq:preset:{idx}"), *name)
                            .with_active(ctx.eq_preset_idx == idx)
                    })
                    .collect(),
            ));

            let scroll_h = interior_h.saturating_sub(28).max(80);
            items.push(DialogItem::ScrollRegion {
                id: "opt_audio_scroll".to_string(),
                height: scroll_h,
                scroll_offset: state.audio_scroll,
                rows: body,
            });
        }
        OptionsTab::Spotify => {
            let sp = ctx.spotify;
            let body_chars = ((interior_w.saturating_sub(24)) / 6).max(20) as usize;
            let mut body: Vec<DialogItem> = Vec::new();
            let is_connected = matches!(sp.auth, SpotifyAuthState::Connected { .. });

            match &sp.auth {
                SpotifyAuthState::Connected { username } => {
                    let mode = if sp.soloist_is_active {
                        format!("{} {}k FLAC", sp.codec, sp.bitrate_kbps)
                    } else if sp.audio_key_blocked {
                        "Needs Soloist".to_string()
                    } else {
                        "spclient".to_string()
                    };
                    body.push(DialogItem::Label {
                        text: truncate_line(&format!("Signed in: @{username} ({mode})"), body_chars),
                        muted: false,
                        accent: true,
                    });
                    body.push(DialogItem::ButtonRow(vec![
                        DialogButton::new("sp:refresh_all", "REFRESH"),
                        DialogButton::new("sp:tab_devices", "CONNECT & JAM"),
                        DialogButton::new("sp:sign_out", "SIGN OUT"),
                    ]));
                }
                SpotifyAuthState::WaitingForBrowser => {
                    body.push(DialogItem::Label {
                        text: "Waiting for browser sign-in...".to_string(),
                        muted: false,
                        accent: true,
                    });
                    body.push(DialogItem::ButtonRow(vec![DialogButton::new(
                        "sp:cancel_auth",
                        "CANCEL SIGN-IN",
                    )]));
                }
                SpotifyAuthState::Connecting => {
                    body.push(DialogItem::Label {
                        text: "Connecting to Spotify...".to_string(),
                        muted: false,
                        accent: true,
                    });
                }
                SpotifyAuthState::SignedOut | SpotifyAuthState::Error(_) => {
                    if let SpotifyAuthState::Error(err) = &sp.auth {
                        body.push(DialogItem::Label {
                            text: truncate_line(err, body_chars),
                            muted: true,
                            accent: false,
                        });
                    }
                    body.push(DialogItem::ButtonRow(vec![
                        DialogButton::new("sp:sign_in", "SIGN IN TO SPOTIFY").with_accent(true),
                    ]));
                }
            }

            if is_connected {
                body.push(DialogItem::Divider);
                body.push(DialogItem::Header {
                    text: "SPOTIFY CONNECT".to_string(),
                    right_button: Some(("dev:refresh".to_string(), "SYNC".to_string())),
                });
                let active_dev = sp.devices.iter().find(|d| d.is_active);
                if let Some(dev) = active_dev {
                    let disp = format_connect_device_name(dev, sp.soloist_is_active);
                    let vol_tag = effective_device_volume(dev, ctx.remote_volume_override)
                        .map(|v| format!(" [{v}%]"))
                        .unwrap_or_default();
                    let name_cap = body_chars
                        .saturating_sub(8 + vol_tag.len())
                        .max(10);
                    body.push(DialogItem::Label {
                        text: format!("Active: {}{}", truncate_line(&disp, name_cap), vol_tag),
                        muted: false,
                        accent: true,
                    });
                    if is_external_connect_device(dev) {
                        body.push(DialogItem::ButtonRow(vec![
                            DialogButton::new("dev:vol_down", "VOL -10%"),
                            DialogButton::new("dev:vol_up", "VOL +10%"),
                        ]));
                    }
                } else if sp.soloist_is_active {
                    body.push(DialogItem::Label {
                        text: "Active: Astoria (Soloist)".to_string(),
                        muted: false,
                        accent: true,
                    });
                } else {
                    body.push(DialogItem::Label {
                        text: "Active: No active device".to_string(),
                        muted: true,
                        accent: false,
                    });
                }
                if sp.devices.is_empty() {
                    body.push(DialogItem::Label {
                        text: "No Connect devices found (click SYNC).".to_string(),
                        muted: true,
                        accent: false,
                    });
                } else {
                    for dev in &sp.devices {
                        let disp = format_connect_device_name(dev, sp.soloist_is_active);
                        body.push(row(
                            &format!("dev:pick:{}", dev.id),
                            check_label(
                                dev.is_active,
                                &truncate_line(&disp, body_chars.saturating_sub(11).max(12)),
                            ),
                            connect_device_tag(dev),
                            dev.is_active,
                        ));
                    }
                }

                body.push(DialogItem::Divider);
                body.push(DialogItem::Header {
                    text: "SPOTIFY JAM".to_string(),
                    right_button: Some(("jam:refresh".to_string(), "SYNC".to_string())),
                });
                if sp.jam_loading {
                    body.push(DialogItem::Label {
                        text: "Syncing Spotify Jam...".to_string(),
                        muted: false,
                        accent: true,
                    });
                }
                if let Some(ref jam) = sp.jam {
                    body.push(DialogItem::Label {
                        text: truncate_line(&format_jam_status(jam), body_chars),
                        muted: false,
                        accent: true,
                    });
                    if jam.is_owner {
                        let guests_can_ctrl = !jam.queue_only_mode;
                        body.push(DialogItem::ButtonRow(vec![
                            DialogButton::new("jam:copy_link", "COPY LINK").with_accent(true),
                            DialogButton::new(
                                "jam:toggle_guest_ctrl",
                                if guests_can_ctrl {
                                    "GUESTS: CTRL"
                                } else {
                                    "GUESTS: QUEUE"
                                },
                            )
                            .with_active(guests_can_ctrl),
                            DialogButton::new("jam:end", "END JAM"),
                        ]));
                    } else {
                        body.push(DialogItem::ButtonRow(vec![
                            DialogButton::new("jam:copy_link", "COPY LINK").with_accent(true),
                            DialogButton::new("jam:leave", "LEAVE JAM"),
                        ]));
                    }
                    for member in &jam.members {
                        let mname = jam_member_display(member);
                        if member.is_owner {
                            body.push(DialogItem::Label {
                                text: format!(
                                    "* {} [HOST]",
                                    truncate_line(mname, body_chars.saturating_sub(9).max(10))
                                ),
                                muted: false,
                                accent: false,
                            });
                        } else if jam.is_owner {
                            body.push(DialogItem::MenuRow {
                                id: format!("jam:kick:{}", member.id),
                                label: format!(
                                    "  {}",
                                    truncate_line(mname, body_chars.saturating_sub(9).max(10))
                                ),
                                right_label: String::new(),
                                active: false,
                                accent: false,
                                right_actions: vec![(
                                    format!("jam:kick:{}", member.id),
                                    "KICK".to_string(),
                                    false,
                                )],
                            });
                        } else {
                            body.push(DialogItem::Label {
                                text: format!(
                                    "  {} [GUEST]",
                                    truncate_line(mname, body_chars.saturating_sub(10).max(10))
                                ),
                                muted: true,
                                accent: false,
                            });
                        }
                    }
                } else {
                    body.push(DialogItem::Label {
                        text: "Listen with friends anywhere.".to_string(),
                        muted: true,
                        accent: false,
                    });
                    body.push(DialogItem::ButtonRow(vec![
                        DialogButton::new("jam:start", "START A JAM").with_accent(true),
                        DialogButton::new("jam:join_clipboard", "PASTE & JOIN"),
                    ]));
                }
                body.push(DialogItem::TextInput {
                    id: "jam_link".to_string(),
                    placeholder: "Paste Jam link or code...".to_string(),
                    value: state.jam_link_input.clone(),
                    focused: state.jam_link_focused,
                    masked: false,
                    submit_id: "jam:join_input".to_string(),
                    submit_label: "JOIN JAM".to_string(),
                });
            }

            body.push(DialogItem::Divider);
            body.push(row(
                "sp:toggle_autoplay",
                check_label(sp.autoplay_enabled, "Spotify Autoplay Similar"),
                "",
                sp.autoplay_enabled,
            ));
            body.push(DialogItem::ButtonRow(vec![
                DialogButton::new("sp:start_dj", "AI DJ (DJ X)").with_active(sp.is_dj_active),
                DialogButton::new("sp:dj_next_vibe", "SWITCH VIBE"),
            ]));
            body.push(DialogItem::Divider);

            // Inline Official Spotify Soloist Lossless Engine setup
            let status_line = match &sp.soloist_status {
                SoloistStatus::NotConfigured => "Not configured".to_string(),
                SoloistStatus::Stopped => "Stopped (click START)".to_string(),
                SoloistStatus::Downloading => "Downloading official Soloist...".to_string(),
                SoloistStatus::Starting => "Starting Soloist engine...".to_string(),
                SoloistStatus::NeedsPairing => {
                    "Pair: pick \"Astoria\" in Spotify Devices".to_string()
                }
                SoloistStatus::Ready => {
                    format!("ACTIVE: {} {} kbps Lossless", sp.codec, sp.bitrate_kbps)
                }
                SoloistStatus::BuildExpired => "Build expired - click DOWNLOAD".to_string(),
                SoloistStatus::Error(e) => format!("Err: {}", truncate_line(e, body_chars)),
            };
            let bin_key_line = format!(
                "Bin: {} | Key: {}",
                if sp.soloist_binary_installed {
                    "Installed"
                } else {
                    "Missing"
                },
                if sp.soloist_has_api_key {
                    "Saved"
                } else {
                    "Not set"
                }
            );
            body.push(DialogItem::Header {
                text: "SOLOIST LOSSLESS ENGINE".to_string(),
                right_button: Some(("solo:docs".to_string(), "DOCS".to_string())),
            });
            body.push(DialogItem::Label {
                text: format!("{}\n{}", truncate_line(&status_line, body_chars), bin_key_line),
                muted: false,
                accent: sp.soloist_is_active || sp.audio_key_blocked,
            });
            body.push(DialogItem::ButtonRow(vec![
                DialogButton::new("solo:download", "DOWNLOAD")
                    .with_accent(!sp.soloist_binary_installed),
                DialogButton::new("solo:browse", "LOCATE EXE"),
                if sp.soloist_is_active {
                    DialogButton::new("solo:stop", "STOP")
                } else {
                    DialogButton::new("solo:start", "START")
                        .with_accent(sp.soloist_binary_installed && sp.soloist_has_api_key)
                },
            ]));
            body.push(DialogItem::TextInput {
                id: "soloist_key".to_string(),
                placeholder: "Paste Soloist API key + Save...".to_string(),
                value: state.soloist_key_input.clone(),
                focused: state.soloist_key_focused,
                masked: true,
                submit_id: "solo:save_key".to_string(),
                submit_label: "SAVE".to_string(),
            });
            if sp.soloist_has_api_key {
                body.push(DialogItem::ButtonRow(vec![DialogButton::new(
                    "solo:clear_key",
                    "CLEAR SAVED KEY",
                )]));
            }

            let scroll_h = interior_h.saturating_sub(28).max(80);
            items.push(DialogItem::ScrollRegion {
                id: "opt_spotify_scroll".to_string(),
                height: scroll_h,
                scroll_offset: state.spotify_scroll,
                rows: body,
            });
        }
        OptionsTab::Skins => {
            items.push(DialogItem::ButtonRow(vec![
                DialogButton::new(
                    "optwin:skins:local",
                    format!("LOCAL ({})", ctx.cached_skins.len() + 1),
                )
                .with_active(state.skin_subtab == OptionsSkinSubtab::Local),
                DialogButton::new("optwin:skins:museum", "MUSEUM")
                    .with_active(state.skin_subtab == OptionsSkinSubtab::Museum),
                DialogButton::new("skin:load_file", "LOAD .WSZ"),
            ]));
            items.push(DialogItem::Divider);

            match state.skin_subtab {
                OptionsSkinSubtab::Local => {
                    items.push(DialogItem::Label {
                        text: format!(
                            "Active: {}",
                            truncate_line(ctx.active_skin_name, chars_cap.saturating_sub(8))
                        ),
                        muted: true,
                        accent: false,
                    });
                    let mut skin_rows: Vec<DialogItem> =
                        Vec::with_capacity(ctx.cached_skins.len() + 1);
                    let builtin_active = ctx.settings.prefer_builtin_skin
                        && ctx.settings.active_skin_path.is_none();
                    skin_rows.push(row(
                        "skin:builtin",
                        check_label(builtin_active, "Astoria Slate (Built-In)"),
                        "",
                        builtin_active,
                    ));
                    for (idx, path) in ctx.cached_skins.iter().enumerate() {
                        let is_active = ctx
                            .settings
                            .active_skin_path
                            .as_ref()
                            .is_some_and(|p| p == path);
                        skin_rows.push(row(
                            &format!("skin:idx:{idx}"),
                            check_label(is_active, &truncate_line(&skin_display_name(path), chars_cap.saturating_sub(4))),
                            "",
                            is_active,
                        ));
                    }
                    let list_h = interior_h.saturating_sub(76).max(56);
                    items.push(DialogItem::ScrollRegion {
                        id: "opt_skins_list".to_string(),
                        height: list_h,
                        scroll_offset: state.local_skins_scroll,
                        rows: skin_rows,
                    });
                }
                OptionsSkinSubtab::Museum => {
                    items.push(DialogItem::TextInput {
                        id: "museum_query".to_string(),
                        placeholder: "Search Winamp Skin Museum...".to_string(),
                        value: state.museum_query.clone(),
                        focused: state.museum_query_focused,
                        masked: false,
                        submit_id: "mus:search".to_string(),
                        submit_label: "GO".to_string(),
                    });
                    let mut overhead = 88u32;
                    if let Some(ref msg) = state.museum_status {
                        items.push(DialogItem::Label {
                            text: truncate_line(msg, chars_cap),
                            muted: false,
                            accent: true,
                        });
                        overhead += 16;
                    }
                    let mut rows: Vec<DialogItem> = state
                        .museum_results
                        .iter()
                        .enumerate()
                        .map(|(i, e)| {
                            row(
                                &format!("mus:dl:{i}"),
                                truncate_line(&e.title, chars_cap.saturating_sub(6)),
                                format!("{}k", (e.downloads / 1000).max(1)),
                                false,
                            )
                        })
                        .collect();
                    if rows.is_empty() {
                        rows.push(DialogItem::Label {
                            text: if state.museum_loading {
                                "Searching Archive.org Skin Museum...".to_string()
                            } else {
                                "Type a skin name and press Enter or GO.".to_string()
                            },
                            muted: true,
                            accent: false,
                        });
                    }
                    let list_h = interior_h.saturating_sub(overhead).max(56);
                    items.push(DialogItem::ScrollRegion {
                        id: "opt_museum_list".to_string(),
                        height: list_h,
                        scroll_offset: state.museum_scroll,
                        rows,
                    });
                }
            }
        }
    }

    DialogSpec::new("OPTIONS", interior_w, interior_h, false).with_items(items)
}

pub fn build_popup_spec(popup: &ActivePopup, ctx: &MenuBuildContext<'_>) -> DialogSpec {
    match popup {
        ActivePopup::MainMenu(sub) => build_main_menu(sub, ctx),
        ActivePopup::NowPlayingMenu => build_now_playing_menu(ctx),
        ActivePopup::VisMenu => build_vis_menu(ctx),
        ActivePopup::ClockMenu => build_clock_menu(ctx),
        ActivePopup::TransportMenu => build_transport_menu(ctx),
        ActivePopup::EqMenu { presets_only } => build_eq_menu(*presets_only, ctx),
        ActivePopup::TrackMenu {
            track,
            playlist_id,
            adding_to_playlist,
            pl_scroll,
            from_plus_button,
        } => build_track_menu(
            track,
            playlist_id.as_deref(),
            *adding_to_playlist,
            *pl_scroll,
            *from_plus_button,
            ctx,
        ),
        ActivePopup::PlaylistItemMenu { name, .. } => build_playlist_item_menu(name),
        ActivePopup::PlEmptyMenu => build_pl_empty_menu(ctx),
        ActivePopup::LyricsMenu => build_lyrics_menu(ctx),
        ActivePopup::OptionsMenu => build_options_menu(ctx),
        ActivePopup::PlAddMenu => build_pl_add_menu(ctx),
        ActivePopup::PlRemMenu => build_pl_rem_menu(ctx),
        ActivePopup::PlSelMenu => build_pl_sel_menu(ctx),
        ActivePopup::PlMiscMenu => build_pl_misc_menu(ctx),
        ActivePopup::PlListOptsMenu => build_pl_list_opts_menu(ctx),
        ActivePopup::DevicesMenu => build_devices_menu(ctx),
    }
}

fn build_main_menu(sub: &MainSubmenu, ctx: &MenuBuildContext<'_>) -> DialogSpec {
    match sub {
        MainSubmenu::Root => {
            let sp_tag = match &ctx.spotify.auth {
                SpotifyAuthState::Connected { .. } => {
                    if ctx.spotify.soloist_is_active {
                        "FLAC >"
                    } else {
                        "ON >"
                    }
                }
                SpotifyAuthState::WaitingForBrowser => "AUTH >",
                SpotifyAuthState::Connecting => "... >",
                SpotifyAuthState::SignedOut | SpotifyAuthState::Error(_) => "SIGN IN >",
            };
            DialogSpec::context_menu(176).with_items(vec![
                row("sub:play", "Play", ">", false),
                row("sub:windows", "Windows", ">", false),
                row("sub:spotify", "Spotify", sp_tag, false),
                row("sub:skins", "Skins", ">", false),
                row(
                    "sub:scale",
                    "Scale",
                    format!("{}% >", ctx.dock.scale_percent),
                    false,
                ),
                row("sub:options", "Options", ">", false),
                DialogItem::Divider,
                row(
                    "win:toggle_aot",
                    check_label(ctx.settings.always_on_top, "Always on Top"),
                    "Ctrl+A",
                    false,
                ),
                row("win:toggle_options", "Preferences...", "Ctrl+P", ctx.dock.options.visible),
                row(
                    "win:shade_main",
                    check_label(ctx.dock.main.shaded, "WindowShade"),
                    "",
                    false,
                ),
                DialogItem::Divider,
                row("app:reload_ui", "Reload UI", "C+S+R", false),
                row("app:quit", "Exit Astoria", "Alt+F4", false),
            ])
        }
        MainSubmenu::Play => {
            let mut items = vec![
                accent_row("sub:root", "< Back", "PLAY"),
                DialogItem::Divider,
                row("play:open_files", "Open Audio Files...", "L", false),
                row("play:open_folder", "Open Music Folder...", "", false),
                DialogItem::Divider,
                row("pl:tab:search", "Search Spotify...", "Ctrl+K", false),
                row("sp:start_dj", "Start Spotify AI DJ", "", ctx.spotify.is_dj_active),
                row("sp:dj_next_vibe", "Switch AI DJ Vibe", "", false),
            ];
            if ctx.has_now_playing_spotify {
                items.push(row("sp:radio_now", "Start Song Radio", "", false));
            }
            items.push(row("sp:refresh_all", "Refresh Library", "", false));
            DialogSpec::context_menu(180).with_items(items)
        }
        MainSubmenu::Windows => DialogSpec::context_menu(192).with_items(vec![
            accent_row("sub:root", "< Back", "WINDOWS"),
            DialogItem::Divider,
            row(
                "win:toggle_eq",
                check_label(ctx.dock.eq.visible, "Equalizer"),
                "Alt+G",
                false,
            ),
            row(
                "win:toggle_pl",
                check_label(ctx.dock.playlist.visible, "Playlist Editor"),
                "Alt+E",
                false,
            ),
            row(
                "win:toggle_lyrics",
                check_label(ctx.dock.lyrics.visible, "Synced Lyrics"),
                "Alt+L",
                false,
            ),
            row(
                "win:toggle_options",
                check_label(ctx.dock.options.visible, "Options / Preferences"),
                "Ctrl+P",
                false,
            ),
            row(
                "win:toggle_aot",
                check_label(ctx.settings.always_on_top, "Always on Top (Pin)"),
                "Ctrl+A",
                false,
            ),
            DialogItem::Divider,
            row(
                "win:shade_main",
                check_label(ctx.dock.main.shaded, "Shade Main"),
                "",
                false,
            ),
            row(
                "win:shade_eq",
                check_label(ctx.dock.eq.shaded, "Shade Equalizer"),
                "",
                false,
            ),
            row(
                "win:shade_pl",
                check_label(ctx.dock.playlist.shaded, "Shade Playlist"),
                "",
                false,
            ),
            row(
                "win:shade_lyrics",
                check_label(ctx.dock.lyrics.shaded, "Shade Lyrics"),
                "",
                false,
            ),
            row(
                "win:shade_options",
                check_label(ctx.dock.options.shaded, "Shade Options"),
                "",
                false,
            ),
            DialogItem::Divider,
            row("win:reset_layout", "Reset Window Layout", "", false),
        ]),
        MainSubmenu::Spotify => {
            let mut items = vec![
                accent_row("sub:root", "< Back", "SPOTIFY"),
                DialogItem::Divider,
            ];
            match &ctx.spotify.auth {
                SpotifyAuthState::Connected { username } => {
                    let mode = if ctx.spotify.soloist_is_active {
                        "Soloist Lossless FLAC"
                    } else if ctx.spotify.audio_key_blocked {
                        "Needs Soloist Audio"
                    } else {
                        "Native spclient"
                    };
                    items.push(DialogItem::Label {
                        text: format!("@{username} ({mode})"),
                        muted: false,
                        accent: true,
                    });
                    items.push(DialogItem::Divider);
                    items.push(row("sp:soloist_setup", "Soloist Lossless Setup...", "", false));
                    items.push(row("sp:tab_devices", "Connect & Jam...", "C+S+D", false));
                    items.push(row("sp:start_dj", "Start Spotify AI DJ", "", ctx.spotify.is_dj_active));
                    items.push(row("sp:dj_next_vibe", "Switch AI DJ Vibe", "", false));
                    items.push(row(
                        "sp:toggle_autoplay",
                        check_label(ctx.spotify.autoplay_enabled, "Autoplay Similar"),
                        "",
                        false,
                    ));
                    items.push(row("sp:refresh_all", "Refresh Library & Queue", "", false));
                    items.push(DialogItem::Divider);
                    items.push(row("sp:sign_out", "Sign Out of Spotify", "", false));
                }
                SpotifyAuthState::WaitingForBrowser => {
                    items.push(DialogItem::Label {
                        text: "Waiting for browser login...".to_string(),
                        muted: false,
                        accent: true,
                    });
                    items.push(row("sp:cancel_auth", "Cancel Sign-In", "", false));
                }
                SpotifyAuthState::Connecting => {
                    items.push(DialogItem::Label {
                        text: "Connecting to Spotify...".to_string(),
                        muted: false,
                        accent: true,
                    });
                }
                SpotifyAuthState::SignedOut | SpotifyAuthState::Error(_) => {
                    if let SpotifyAuthState::Error(err) = &ctx.spotify.auth {
                        items.push(DialogItem::Label {
                            text: truncate_line(err, 32),
                            muted: true,
                            accent: false,
                        });
                    }
                    items.push(accent_row("sp:sign_in", "Sign In to Spotify...", ""));
                    items.push(row("sp:soloist_setup", "Soloist Lossless Setup...", "", false));
                }
            }
            DialogSpec::context_menu(196).with_items(items)
        }
        MainSubmenu::Skins { scroll } => {
            let mut skin_rows: Vec<DialogItem> = Vec::with_capacity(ctx.cached_skins.len() + 1);
            let builtin_active = ctx.settings.prefer_builtin_skin
                && ctx.settings.active_skin_path.is_none();
            skin_rows.push(row(
                "skin:builtin",
                check_label(builtin_active, "Astoria Slate (Built-In)"),
                "",
                builtin_active,
            ));
            for (idx, path) in ctx.cached_skins.iter().enumerate() {
                let is_active = ctx
                    .settings
                    .active_skin_path
                    .as_ref()
                    .is_some_and(|p| p == path);
                skin_rows.push(row(
                    &format!("skin:idx:{idx}"),
                    check_label(is_active, &skin_display_name(path)),
                    "",
                    is_active,
                ));
            }
            let list_h = ((skin_rows.len().min(10)) as u32 * 14 + 4).max(36);
            DialogSpec::context_menu(210).with_items(vec![
                accent_row("sub:root", "< Back", "SKINS"),
                DialogItem::Divider,
                row("skin:load_file", "Load .wsz Skin File...", "", false),
                row("skin:museum", "Winamp Skin Museum...", "Alt+S", false),
                DialogItem::Divider,
                DialogItem::Label {
                    text: format!("Active: {}", truncate_line(ctx.active_skin_name, 26)),
                    muted: true,
                    accent: false,
                },
                DialogItem::ScrollRegion {
                    id: "skins_list".to_string(),
                    height: list_h,
                    scroll_offset: *scroll,
                    rows: skin_rows,
                },
            ])
        }
        MainSubmenu::Scale => {
            let mut items = vec![
                accent_row("sub:root", "< Back", "SCALE"),
                DialogItem::Divider,
                DialogItem::ButtonRow(vec![
                    DialogButton::new("scale:dec5", "-5%"),
                    DialogButton::new("scale:dec1", "-1%"),
                    DialogButton::new("scale:inc1", "+1%"),
                    DialogButton::new("scale:inc5", "+5%"),
                ]),
                DialogItem::Divider,
            ];
            for &pct in SCALE_PRESETS {
                let active = ctx.dock.scale_percent == pct;
                let right = if pct == 100 {
                    "Ctrl+0"
                } else if pct == 200 {
                    "Ctrl+D"
                } else {
                    ""
                };
                items.push(row(
                    &format!("scale:set:{pct}"),
                    check_label(active, &format!("{pct}%")),
                    right,
                    active,
                ));
            }
            DialogSpec::context_menu(164).with_items(items)
        }
        MainSubmenu::Options => {
            let q = ctx.settings.quality;
            DialogSpec::context_menu(204).with_items(vec![
                accent_row("sub:root", "< Back", "OPTIONS"),
                DialogItem::Divider,
                accent_row("win:open_options:display", "Open Preferences Window...", "Ctrl+P"),
                DialogItem::Divider,
                row(
                    "opt:filter_smooth",
                    check_label(ctx.scale_quality == ScaleQuality::Smooth, "Filter: Smooth (Linear)"),
                    "F",
                    false,
                ),
                row(
                    "opt:filter_crisp",
                    check_label(ctx.scale_quality == ScaleQuality::Crisp, "Filter: Crisp (Nearest)"),
                    "",
                    false,
                ),
                DialogItem::Divider,
                row(
                    "opt:drag_ghost",
                    check_label(ctx.move_resize_mode == MoveResizeMode::Ghost, "Drag: Ghost Outline"),
                    "G",
                    false,
                ),
                row(
                    "opt:drag_live",
                    check_label(ctx.move_resize_mode == MoveResizeMode::FastLive, "Drag: Fast Live"),
                    "",
                    false,
                ),
                DialogItem::Divider,
                row(
                    "opt:qual_highest",
                    check_label(q == QualityTier::Highest, "Quality: Highest (FLAC/320k)"),
                    "",
                    false,
                ),
                row(
                    "opt:qual_high",
                    check_label(q == QualityTier::High, "Quality: High (320k)"),
                    "",
                    false,
                ),
                row(
                    "opt:qual_med",
                    check_label(q == QualityTier::Medium, "Quality: Medium (160k)"),
                    "",
                    false,
                ),
                row(
                    "opt:qual_low",
                    check_label(q == QualityTier::DataSaver, "Quality: Data Saver (96k)"),
                    "",
                    false,
                ),
                DialogItem::Divider,
                row(
                    "opt:toggle_norm",
                    check_label(ctx.settings.normalize, "Auto-Level (Normalize)"),
                    "",
                    false,
                ),
                row(
                    "opt:toggle_mono",
                    check_label(ctx.settings.mono, "Mono Downmix"),
                    "",
                    false,
                ),
                row(
                    "opt:toggle_vis",
                    match ctx.vis_mode {
                        ClassicVisMode::Spectrum => "Visualizer: Spectrum",
                        ClassicVisMode::Oscilloscope => "Visualizer: Oscilloscope",
                        ClassicVisMode::Off => "Visualizer: Off",
                    },
                    "",
                    false,
                ),
                row(
                    "opt:cycle_eq",
                    format!("EQ Preset: {}", ctx.eq_preset_name),
                    "",
                    false,
                ),
                DialogItem::Divider,
                match ctx.update_state {
                    UpdateUiState::Available(info) => accent_row(
                        "app:apply_update",
                        format!("Update to v{}...", info.version),
                        "",
                    ),
                    _ => row(
                        "app:check_updates",
                        "Check for Updates...",
                        format!("v{CURRENT_VERSION}"),
                        false,
                    ),
                },
                row("app:reload_ui", "Reload UI (Keep Audio)", "C+S+R", false),
            ])
        }
    }
}

fn build_now_playing_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let mut items = vec![row(
        "pb:play_pause",
        if ctx.is_playing { "Pause" } else { "Play" },
        "Space",
        false,
    )];
    if let Some(ref np) = ctx.spotify.now_playing {
        items.push(row(
            "sp:toggle_like_now",
            if ctx.now_playing_liked {
                "Remove from Liked Songs"
            } else {
                "Save to Liked Songs"
            },
            "",
            ctx.now_playing_liked,
        ));
        items.push(row("sp:add_now_to_pl", "Add to Playlist", ">", false));
        items.push(row("sp:add_now_queue", "Add to Queue", "", false));
        items.push(DialogItem::Divider);
        items.push(row("sp:radio_now", "Start Song Radio", "", false));
        if !np.artist.trim().is_empty() {
            items.push(row("sp:search_now_artist", "Go to Artist", "", false));
        }
        if !np.album.trim().is_empty() {
            items.push(row("sp:search_now_album", "Go to Album", "", false));
        }
        items.push(row(
            "win:toggle_lyrics",
            check_label(ctx.dock.lyrics.visible, "Synced Lyrics"),
            "Alt+L",
            false,
        ));
        items.push(DialogItem::Divider);
        items.push(row("sp:copy_now_link", "Copy Track Link", "", false));
    } else {
        items.push(row("pb:stop", "Stop", "V", false));
        items.push(DialogItem::Divider);
        items.push(row("play:open_files", "Open Audio Files...", "L", false));
        items.push(row("pl:tab:search", "Search Spotify...", "Ctrl+K", false));
        items.push(DialogItem::Divider);
        items.push(row("win:toggle_options", "Preferences...", "Ctrl+P", false));
    }
    DialogSpec::context_menu(188).with_items(items)
}

fn build_vis_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    DialogSpec::context_menu(168).with_items(vec![
        row(
            "vis:spectrum",
            check_label(ctx.vis_mode == ClassicVisMode::Spectrum, "Spectrum Analyzer"),
            "",
            ctx.vis_mode == ClassicVisMode::Spectrum,
        ),
        row(
            "vis:osc",
            check_label(ctx.vis_mode == ClassicVisMode::Oscilloscope, "Oscilloscope"),
            "",
            ctx.vis_mode == ClassicVisMode::Oscilloscope,
        ),
        row(
            "vis:off",
            check_label(ctx.vis_mode == ClassicVisMode::Off, "Off (Save CPU)"),
            "",
            ctx.vis_mode == ClassicVisMode::Off,
        ),
        DialogItem::Divider,
        row("win:open_options:audio", "Audio Preferences...", "Ctrl+P", false),
    ])
}

fn build_clock_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    DialogSpec::context_menu(152).with_items(vec![
        row(
            "clock:elapsed",
            check_label(!ctx.settings.time_remaining, "Time Elapsed"),
            "",
            !ctx.settings.time_remaining,
        ),
        row(
            "clock:remaining",
            check_label(ctx.settings.time_remaining, "Time Remaining"),
            "",
            ctx.settings.time_remaining,
        ),
    ])
}

fn build_transport_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let shuf_off = !ctx.settings.shuffle && !ctx.settings.smart_shuffle;
    let shuf_on = ctx.settings.shuffle && !ctx.settings.smart_shuffle;
    let shuf_smart = ctx.settings.smart_shuffle;
    let rep_off = !ctx.settings.repeat && !ctx.settings.repeat_track;
    let rep_all = ctx.settings.repeat && !ctx.settings.repeat_track;
    let rep_one = ctx.settings.repeat_track;
    DialogSpec::context_menu(184).with_items(vec![
        row("pb:play", "Play", "X", false),
        row("pb:pause", "Pause", "C", false),
        row("pb:stop", "Stop", "V", false),
        row("pb:prev", "Previous Track", "Z", false),
        row("pb:next", "Next Track", "B", false),
        DialogItem::Divider,
        row("shuf:off", check_label(shuf_off, "Shuffle: Off"), "", shuf_off),
        row("shuf:on", check_label(shuf_on, "Shuffle: On"), "S", shuf_on),
        row("shuf:smart", check_label(shuf_smart, "Smart Shuffle"), "", shuf_smart),
        DialogItem::Divider,
        row("rep:off", check_label(rep_off, "Repeat: Off"), "", rep_off),
        row("rep:all", check_label(rep_all, "Repeat: All"), "R", rep_all),
        row("rep:one", check_label(rep_one, "Repeat: One"), "", rep_one),
        DialogItem::Divider,
        row(
            "sp:toggle_autoplay",
            check_label(ctx.spotify.autoplay_enabled, "Spotify Autoplay Similar"),
            "",
            false,
        ),
        row("sp:start_dj", "Start Spotify AI DJ", "", ctx.spotify.is_dj_active),
        row("sp:dj_next_vibe", "Switch AI DJ Vibe", "", false),
    ])
}

fn build_eq_menu(presets_only: bool, ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let mut items = Vec::new();
    if !presets_only {
        items.push(row(
            "eq:toggle_on",
            check_label(ctx.settings.eq_enabled, "Equalizer Enabled"),
            "ON",
            ctx.settings.eq_enabled,
        ));
        items.push(row(
            "opt:toggle_norm",
            check_label(ctx.settings.normalize, "Auto-Level (Normalize)"),
            "AUTO",
            ctx.settings.normalize,
        ));
        items.push(DialogItem::Divider);
    }
    for (idx, name) in EQ_PRESET_NAMES.iter().enumerate() {
        let active = ctx.eq_preset_idx == idx;
        items.push(row(
            &format!("eq:preset:{idx}"),
            check_label(active, &format!("Preset: {name}")),
            "",
            active,
        ));
    }
    items.push(DialogItem::Divider);
    items.push(row("eq:reset_flat", "Reset Flat (0 dB)", "", false));
    if presets_only {
        items.push(row(
            "eq:toggle_on",
            check_label(ctx.settings.eq_enabled, "Equalizer Enabled"),
            "",
            false,
        ));
        items.push(row(
            "opt:toggle_norm",
            check_label(ctx.settings.normalize, "Auto-Level (Normalize)"),
            "",
            false,
        ));
    } else {
        items.push(DialogItem::Divider);
        items.push(row(
            "win:shade_eq",
            check_label(ctx.dock.eq.shaded, "WindowShade Equalizer"),
            "",
            false,
        ));
        items.push(row("win:toggle_eq", "Close Equalizer", "Alt+G", false));
    }
    DialogSpec::context_menu(184).with_items(items)
}

fn build_track_menu(
    track: &Track,
    playlist_id: Option<&str>,
    adding_to_playlist: bool,
    pl_scroll: usize,
    from_plus_button: bool,
    ctx: &MenuBuildContext<'_>,
) -> DialogSpec {
    let is_spotify = track.source.spotify_uri().is_some();
    let is_liked = track
        .source
        .spotify_uri()
        .is_some_and(|u| ctx.spotify.liked_uris.contains(u));

    if adding_to_playlist {
        let mut pl_rows: Vec<DialogItem> = ctx
            .spotify
            .playlists
            .iter()
            .filter(|p| p.can_edit)
            .map(|p| {
                row(
                    &format!("trk:add_pl:{}", p.id),
                    truncate_line(&p.name, 26),
                    format!("{}", p.track_count),
                    false,
                )
            })
            .collect();
        if pl_rows.is_empty() {
            pl_rows.push(DialogItem::Label {
                text: "No editable playlists found.".to_string(),
                muted: true,
                accent: false,
            });
        }
        let list_h = ((pl_rows.len().min(9)) as u32 * 14 + 4).max(36);
        let mut items = Vec::new();
        if from_plus_button {
            items.push(DialogItem::Label {
                text: truncate_line(&format!("{} - {}", track.artist, track.title), 29),
                muted: false,
                accent: true,
            });
            items.push(row(
                "trk:toggle_like",
                check_label(is_liked, "Liked Songs"),
                if is_liked { "REMOVE" } else { "SAVE" },
                is_liked,
            ));
            items.push(DialogItem::Divider);
        } else {
            items.push(accent_row("trk:back", "< Back", "ADD TO PL"));
            items.push(DialogItem::Divider);
        }
        items.push(DialogItem::ScrollRegion {
            id: "add_pl_list".to_string(),
            height: list_h,
            scroll_offset: pl_scroll,
            rows: pl_rows,
        });
        if from_plus_button {
            items.push(DialogItem::Divider);
            items.push(row("trk:add_queue", "Add to Queue", "", false));
            items.push(row("play:open_files", "Add Local Audio Files...", "", false));
        }
        return DialogSpec::context_menu(204).with_items(items);
    }

    let mut items = vec![
        row("trk:play_now", "Play Now", "Enter", false),
        row("trk:add_queue", "Add to Queue", "Q", false),
    ];

    if is_spotify {
        items.push(row(
            "trk:toggle_like",
            if is_liked {
                "Remove from Liked Songs"
            } else {
                "Save to Liked Songs"
            },
            "L",
            is_liked,
        ));
        items.push(row("trk:sub_add_pl", "Add to Playlist", ">", false));
        if playlist_id.is_some() {
            let can_remove = playlist_id.is_some_and(|pid| {
                ctx.spotify
                    .playlists
                    .iter()
                    .any(|p| p.id == pid && p.can_edit)
            });
            if can_remove {
                items.push(row("trk:remove_pl", "Remove from Playlist", "", false));
            }
        }
        items.push(DialogItem::Divider);
        items.push(row("trk:song_radio", "Go to Song Radio", "R", false));
        if !track.artist.trim().is_empty() {
            items.push(row("trk:search_artist", "Go to Artist", "", false));
        }
        if !track.album.trim().is_empty() {
            items.push(row("trk:search_album", "Go to Album", "", false));
        }
        items.push(row("trk:show_lyrics", "Show Synced Lyrics", "", false));
        items.push(DialogItem::Divider);
        items.push(row("trk:copy_link", "Copy Track Link", "", false));
    }

    DialogSpec::context_menu(188).with_items(items)
}

fn build_playlist_item_menu(name: &str) -> DialogSpec {
    DialogSpec::context_menu(184).with_items(vec![
        DialogItem::Label {
            text: truncate_line(name, 28),
            muted: false,
            accent: true,
        },
        DialogItem::Divider,
        row("plitem:play", "Play Playlist", "", false),
        row("plitem:open", "Open Playlist", "Enter", false),
        DialogItem::Divider,
        row("sp:refresh_all", "Refresh Playlists", "", false),
        row("plitem:copy_link", "Copy Playlist Link", "", false),
    ])
}

fn build_pl_empty_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let mut items = Vec::new();
    if ctx.active_tab == ClassicPlTab::Radio && !ctx.spotify.radio_chips.is_empty() {
        items.push(DialogItem::Label {
            text: "RADIO STEERING".to_string(),
            muted: false,
            accent: true,
        });
        let any_selected = ctx.spotify.radio_chips.iter().any(|c| c.selected);
        for (idx, chip) in ctx.spotify.radio_chips.iter().enumerate() {
            items.push(row(
                &format!("rad:sig:{idx}"),
                check_label(chip.selected, &truncate_line(&chip.label, 30)),
                "",
                chip.selected,
            ));
        }
        if any_selected && ctx.spotify.radio_has_reset {
            items.push(row("rad:reset", "Reset Radio Steering", "", false));
        }
        items.push(DialogItem::Divider);
    }
    items.extend([
        row("pl:tab:search", "Search Spotify Catalog...", "Ctrl+K", false),
        row("pl:focus_filter", "Filter Current List...", "Ctrl+F", false),
        row("sp:refresh_all", "Refresh Spotify Library", "", false),
        DialogItem::Divider,
        row("play:open_files", "Add Local Audio Files...", "L", false),
        row("play:open_folder", "Add Local Folder...", "", false),
        DialogItem::Divider,
        row("pl:reset_size", "Reset Playlist Size", "", false),
        row(
            "win:shade_pl",
            check_label(ctx.dock.playlist.shaded, "WindowShade Playlist"),
            "",
            false,
        ),
        row("win:toggle_options", "Preferences...", "Ctrl+P", false),
        row("win:toggle_pl", "Close Playlist", "Alt+E", false),
    ]);
    DialogSpec::context_menu(210).with_items(items)
}

fn build_lyrics_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    DialogSpec::context_menu(176).with_items(vec![
        row("lyr:jump_current", "Jump to Current Line", "", false),
        row("lyr:refresh", "Refresh Synced Lyrics", "", false),
        DialogItem::Divider,
        row("lyr:reset_size", "Reset Lyrics Size", "", false),
        row(
            "win:shade_lyrics",
            check_label(ctx.dock.lyrics.shaded, "WindowShade Lyrics"),
            "",
            false,
        ),
        row("win:toggle_lyrics", "Close Lyrics", "Alt+L", false),
    ])
}

fn build_options_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let expanded = ctx.dock.options_width > 275;
    DialogSpec::context_menu(184).with_items(vec![
        row(
            "optwin:tab:display",
            check_label(ctx.options_tab == OptionsTab::Display, "Display"),
            "",
            ctx.options_tab == OptionsTab::Display,
        ),
        row(
            "optwin:tab:audio",
            check_label(ctx.options_tab == OptionsTab::Audio, "Audio & EQ"),
            "",
            ctx.options_tab == OptionsTab::Audio,
        ),
        row(
            "optwin:tab:spotify",
            check_label(ctx.options_tab == OptionsTab::Spotify, "Spotify, Connect & Jam"),
            "",
            ctx.options_tab == OptionsTab::Spotify,
        ),
        row(
            "optwin:tab:skins",
            check_label(ctx.options_tab == OptionsTab::Skins, "Skins & Museum"),
            "",
            ctx.options_tab == OptionsTab::Skins,
        ),
        DialogItem::Divider,
        row(
            "optwin:toggle_expand",
            if expanded {
                "Compact Width (275px)"
            } else {
                "Wide View (400px)"
            },
            "",
            false,
        ),
        row(
            "win:shade_options",
            check_label(ctx.dock.options.shaded, "WindowShade Options"),
            "",
            false,
        ),
        row("win:toggle_options", "Close Options", "Ctrl+P", false),
    ])
}

fn build_pl_add_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let mut items = Vec::new();
    if ctx.has_now_playing_spotify {
        items.push(row(
            "sp:toggle_like_now",
            if ctx.now_playing_liked {
                "Remove Now Playing from Liked"
            } else {
                "Save Now Playing to Liked"
            },
            "",
            ctx.now_playing_liked,
        ));
        items.push(row("sp:add_now_to_pl", "Add Now Playing to Playlist", ">", false));
        items.push(row("sp:add_now_queue", "Add Now Playing to Queue", "", false));
        items.push(DialogItem::Divider);
    }
    items.push(row("play:open_files", "Add Local Audio Files...", "L", false));
    items.push(row("play:open_folder", "Add Local Folder...", "", false));
    items.push(DialogItem::Divider);
    items.push(row("pl:tab:search", "Search Spotify Catalog...", "Ctrl+K", false));
    DialogSpec::context_menu(204).with_items(items)
}

fn build_pl_rem_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let mut items = Vec::new();
    if ctx.has_now_playing_spotify && ctx.now_playing_liked {
        items.push(row("sp:toggle_like_now", "Remove Now Playing from Liked", "", false));
    }
    if ctx.has_now_playing_spotify && ctx.drill_playlist_editable {
        items.push(row("sp:remove_now_from_pl", "Remove Now Playing from Playlist", "", false));
    }
    if ctx.has_active_filter {
        items.push(row("pl:clear_search", "Clear List Filter / Search", "", false));
    }
    if ctx.has_radio {
        items.push(row("pl:close_radio", "Close Radio Tab", "", false));
    }
    if ctx.has_local_tracks {
        if !items.is_empty() {
            items.push(DialogItem::Divider);
        }
        items.push(row("pl:rem_current_local", "Remove Selected Local", "", false));
        items.push(row("pl:clear_local", "Clear Local Queue", "", false));
    }
    if items.is_empty() {
        items.push(row("pl:clear_search", "Clear Filter / Reset View", "", false));
    }
    DialogSpec::context_menu(204).with_items(items)
}

fn build_pl_sel_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let mut items = Vec::new();
    if let Some(ref np) = ctx.spotify.now_playing {
        items.push(row("sp:radio_now", "Start Song Radio", "", false));
        if !np.artist.trim().is_empty() {
            items.push(row("sp:search_now_artist", "Go to Artist", "", false));
        }
        if !np.album.trim().is_empty() {
            items.push(row("sp:search_now_album", "Go to Album", "", false));
        }
        items.push(DialogItem::Divider);
    }
    items.push(row("pl:tab:search", "Search Spotify Catalog...", "Ctrl+K", false));
    items.push(row("pl:focus_filter", "Filter Current List...", "Ctrl+F", false));
    items.push(DialogItem::Divider);
    items.push(row(
        "sp:start_dj",
        check_label(ctx.spotify.is_dj_active, "Spotify AI DJ (DJ X)"),
        "",
        ctx.spotify.is_dj_active,
    ));
    items.push(row("sp:dj_next_vibe", "Switch AI DJ Vibe", "", false));
    items.push(row(
        "sp:toggle_autoplay",
        check_label(ctx.spotify.autoplay_enabled, "Spotify Autoplay Similar"),
        "",
        false,
    ));
    if ctx.has_local_tracks {
        items.push(DialogItem::Divider);
        items.push(row("pl:sort_local", "Sort Local Tracks A-Z", "", false));
    }
    DialogSpec::context_menu(196).with_items(items)
}

fn build_pl_misc_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let mut items = vec![
        row(
            "win:toggle_lyrics",
            check_label(ctx.dock.lyrics.visible, "Synced Lyrics Window"),
            "Alt+L",
            false,
        ),
        row("sp:tab_devices", "Connect & Jam...", "C+S+D", false),
    ];
    if ctx.has_now_playing_spotify {
        items.push(row("sp:copy_now_link", "Copy Now Playing Link", "", false));
    }
    items.push(DialogItem::Divider);
    items.push(row(
        "sp:toggle_autoplay",
        check_label(ctx.spotify.autoplay_enabled, "Spotify Autoplay Similar"),
        "",
        false,
    ));
    items.push(row(
        "win:toggle_aot",
        check_label(ctx.settings.always_on_top, "Always on Top (Pin)"),
        "Ctrl+A",
        false,
    ));
    items.push(row("sp:refresh_all", "Refresh Spotify Library", "", false));
    DialogSpec::context_menu(192).with_items(items)
}

fn build_pl_list_opts_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    DialogSpec::context_menu(192).with_items(vec![
        accent_row("win:toggle_options", "Preferences / Options...", "Ctrl+P"),
        row("win:open_options:skins", "Switch Skin / Museum...", "Alt+S", false),
        row("win:open_options:spotify", "Soloist Lossless Setup...", "", false),
        DialogItem::Divider,
        row("pl:reset_size", "Reset Playlist Size", "", false),
        row(
            "win:shade_pl",
            check_label(ctx.dock.playlist.shaded, "WindowShade Playlist"),
            "",
            false,
        ),
        row("play:open_files", "Add Local Audio Files...", "L", false),
        DialogItem::Divider,
        row("sub:root", "Full Astoria Menu", ">", false),
    ])
}

fn build_devices_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let sp = ctx.spotify;
    let mut items = vec![
        DialogItem::Label {
            text: "SPOTIFY CONNECT & JAM".to_string(),
            muted: false,
            accent: true,
        },
        DialogItem::Divider,
    ];

    if !matches!(sp.auth, SpotifyAuthState::Connected { .. }) {
        items.push(accent_row("sp:sign_in", "Sign In to Spotify...", ""));
    } else {
        // Active Device header + optional remote volume controls
        let active_dev = sp.devices.iter().find(|d| d.is_active);
        if let Some(dev) = active_dev {
            let disp = format_connect_device_name(dev, sp.soloist_is_active);
            let vol_suffix = effective_device_volume(dev, ctx.remote_volume_override)
                .map(|v| format!(" [{v}%]"))
                .unwrap_or_default();
            let cap = 31usize.saturating_sub(vol_suffix.len()).max(10);
            items.push(DialogItem::Label {
                text: format!("Active: {}{}", truncate_line(&disp, cap), vol_suffix),
                muted: false,
                accent: true,
            });
            if is_external_connect_device(dev) {
                items.push(DialogItem::ButtonRow(vec![
                    DialogButton::new("dev:vol_down", "VOL -10%"),
                    DialogButton::new("dev:vol_up", "VOL +10%"),
                ]));
            }
        } else if sp.soloist_is_active {
            items.push(DialogItem::Label {
                text: "Active: Astoria (Soloist)".to_string(),
                muted: false,
                accent: true,
            });
        } else {
            items.push(DialogItem::Label {
                text: "Active: No active device".to_string(),
                muted: true,
                accent: false,
            });
        }

        items.push(DialogItem::Divider);

        // Spotify Jam section right under the active device
        if sp.jam_loading {
            items.push(DialogItem::Label {
                text: "Syncing Spotify Jam...".to_string(),
                muted: false,
                accent: true,
            });
        }
        if let Some(ref jam) = sp.jam {
            items.push(DialogItem::Label {
                text: truncate_line(&format_jam_status(jam), 38),
                muted: false,
                accent: true,
            });
            items.push(accent_row("jam:copy_link", "Copy Jam Invite Link", "COPY"));
            if jam.is_owner {
                let guests_can_ctrl = !jam.queue_only_mode;
                items.push(row(
                    "jam:toggle_guest_ctrl",
                    format!(
                        "Allow Guests to Control: {}",
                        if guests_can_ctrl { "ON" } else { "OFF" }
                    ),
                    "",
                    guests_can_ctrl,
                ));
                for member in jam.members.iter().filter(|m| !m.is_owner) {
                    let mname = jam_member_display(member);
                    items.push(row(
                        &format!("jam:kick:{}", member.id),
                        format!("Kick {}", truncate_line(mname, 24)),
                        "KICK",
                        false,
                    ));
                }
                items.push(row("jam:end", "End Jam", "", false));
            } else {
                items.push(row("jam:leave", "Leave Jam", "", false));
            }
        } else {
            items.push(DialogItem::Label {
                text: "Spotify Jam - Listen with friends".to_string(),
                muted: true,
                accent: false,
            });
            items.push(accent_row("jam:start", "Start a Jam", "COPY LINK"));
            items.push(row(
                "jam:join_clipboard",
                "Join Jam from Clipboard",
                "PASTE",
                false,
            ));
        }

        items.push(DialogItem::Divider);

        // Connect Devices list with type tags and 1-click transfer
        items.push(DialogItem::Label {
            text: "CONNECT DEVICES".to_string(),
            muted: true,
            accent: false,
        });
        if sp.devices.is_empty() {
            items.push(DialogItem::Label {
                text: "No active Connect devices found.".to_string(),
                muted: true,
                accent: false,
            });
        } else {
            for dev in &sp.devices {
                let disp = format_connect_device_name(dev, sp.soloist_is_active);
                items.push(row(
                    &format!("dev:pick:{}", dev.id),
                    check_label(dev.is_active, &truncate_line(&disp, 25)),
                    connect_device_tag(dev),
                    dev.is_active,
                ));
            }
        }
    }

    items.push(DialogItem::Divider);
    items.push(row("dev:refresh", "Refresh Devices & Jam", "", false));
    items.push(row(
        "win:open_options:audio",
        "Local Audio Output...",
        "",
        false,
    ));
    items.push(row(
        "win:open_options:spotify",
        "Soloist Lossless Setup...",
        "",
        false,
    ));
    DialogSpec::context_menu(244).with_items(items)
}

fn truncate_line(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i >= max_chars {
            if max_chars >= 3 {
                out.truncate(out.chars().take(max_chars - 3).map(char::len_utf8).sum());
                out.push_str("...");
            }
            break;
        }
        out.push(ch);
    }
    out
}
