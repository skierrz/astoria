//! Authentic `.wsz`-sampled Winamp context menus and embedded 4-tab `GEN.BMP` Options drawer.
//!
//! Enforces a unified Golden Rulebook across all menus and preferences:
//! - Flat, zero-submenu-maze context menus (`MENU_W_STD = 204px`, `MENU_W_PANEL = 244px`; only
//!   `Track -> Add to Playlist >` drills into a picker)
//! - Hover-only selection purity on transient menus (`* ` gutter for checked/radio states)
//! - Strictly verified keyboard shortcuts in the right column (never verbs or fake hotkeys)
//! - Identical 4-group Spotify Track Ladder on Playlist rows and the Main Now Playing ticker
//! - Uniform Winamp Window Chrome footer across all dockable windows
//! - Clean 4-tab scrollable `GEN.BMP` Options drawer (`DISPLAY`, `AUDIO`, `SPOTIFY`, `SKINS`)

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

use crate::settings::AppSettings;
use crate::skin_museum::MuseumSkinEntry;
use crate::updater::{UpdateReleaseInfo, CURRENT_VERSION};

/// Uniform width for every standard transient context menu.
pub const MENU_W_STD: u32 = 204;
/// Uniform width for rich interactive panels (`Connect & Jam`, `Add to Playlist` picker).
pub const MENU_W_PANEL: u32 = 244;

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

pub const EQ_PRESET_NAMES: [&str; 5] = ["Flat", "Warm", "Bass", "Vocal", "Rock"];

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
    pub display_scroll: usize,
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
            display_scroll: 0,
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

#[derive(Debug, Clone)]
pub enum ActivePopup {
    MainMenu,
    PlaySourceMenu,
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
    pub is_playing: bool,
    pub has_local_tracks: bool,
    pub has_now_playing_spotify: bool,
    pub now_playing_liked: bool,
    pub has_active_filter: bool,
    pub has_radio: bool,
    pub drill_playlist_editable: bool,
    pub options_tab: OptionsTab,
    pub jam_link_input: &'a str,
    pub jam_link_focused: bool,
    pub update_state: &'a UpdateUiState,
    pub output_devices: &'a [String],
    pub default_output_device: Option<&'a str>,
    pub active_output_device: Option<&'a str>,
    pub remote_volume_override: Option<(&'a str, u8)>,
}

/// Standard transient context-menu row (hover-only selection purity: `active: false`).
fn mrow(id: &str, label: impl Into<String>, right: impl Into<String>) -> DialogItem {
    DialogItem::MenuRow {
        id: id.to_string(),
        label: label.into(),
        right_label: right.into(),
        active: false,
        accent: false,
        right_actions: Vec::new(),
    }
}

/// Embedded Options list/toggle row (supports persistent `active` highlight inside `GEN.BMP` wells).
fn opt_row(id: &str, label: impl Into<String>, right: impl Into<String>, active: bool) -> DialogItem {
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

fn section_label(text: impl Into<String>) -> DialogItem {
    DialogItem::Label {
        text: text.into(),
        muted: true,
        accent: false,
    }
}

fn identity_header(text: impl Into<String>) -> DialogItem {
    DialogItem::Label {
        text: text.into(),
        muted: false,
        accent: true,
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

fn quality_tier_description(q: QualityTier) -> &'static str {
    match q {
        QualityTier::Highest => "24-bit Lossless FLAC (Soloist) or 320k Ogg",
        QualityTier::High => "High quality (320 kbps Ogg Vorbis)",
        QualityTier::Medium => "Normal quality (160 kbps Ogg Vorbis)",
        QualityTier::DataSaver => "Data Saver (96 kbps Ogg Vorbis)",
    }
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
    let body_chars = ((interior_w.saturating_sub(24)) / 6).max(20) as usize;
    let scroll_h = interior_h.saturating_sub(28).max(80);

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
            let mut body: Vec<DialogItem> = Vec::new();
            body.push(DialogItem::Header {
                text: format!("UI SCALE ({}%)", ctx.dock.scale_percent),
                right_button: Some(("scale:set:100".to_string(), "RESET".to_string())),
            });
            body.push(DialogItem::ButtonRow(vec![
                DialogButton::new("scale:set:100", "100%")
                    .with_active(ctx.dock.scale_percent == 100),
                DialogButton::new("scale:set:125", "125%")
                    .with_active(ctx.dock.scale_percent == 125),
                DialogButton::new("scale:set:150", "150%")
                    .with_active(ctx.dock.scale_percent == 150),
                DialogButton::new("scale:set:200", "200%")
                    .with_active(ctx.dock.scale_percent == 200),
            ]));
            body.push(DialogItem::ButtonRow(vec![
                DialogButton::new("scale:dec5", "-5%"),
                DialogButton::new("scale:dec1", "-1%"),
                DialogButton::new("scale:inc1", "+1%"),
                DialogButton::new("scale:inc5", "+5%"),
            ]));
            body.push(DialogItem::Divider);

            body.push(DialogItem::Header {
                text: "SCALING FILTER".to_string(),
                right_button: None,
            });
            body.push(DialogItem::ButtonRow(vec![
                DialogButton::new("opt:filter_smooth", "SMOOTH (LINEAR)")
                    .with_active(ctx.scale_quality == ScaleQuality::Smooth),
                DialogButton::new("opt:filter_crisp", "CRISP (NEAREST)")
                    .with_active(ctx.scale_quality == ScaleQuality::Crisp),
            ]));
            body.push(DialogItem::Divider);

            body.push(DialogItem::Header {
                text: "WINDOW DRAG & RESIZE".to_string(),
                right_button: None,
            });
            body.push(DialogItem::ButtonRow(vec![
                DialogButton::new("opt:drag_ghost", "GHOST OUTLINE")
                    .with_active(ctx.move_resize_mode == MoveResizeMode::Ghost),
                DialogButton::new("opt:drag_live", "FAST LIVE")
                    .with_active(ctx.move_resize_mode == MoveResizeMode::FastLive),
            ]));
            body.push(DialogItem::Divider);

            body.push(DialogItem::Header {
                text: "WINDOWS".to_string(),
                right_button: Some(("win:reset_layout".to_string(), "RESET".to_string())),
            });
            body.push(opt_row(
                "win:toggle_aot",
                check_label(ctx.settings.always_on_top, "Always on Top"),
                "Ctrl+A",
                ctx.settings.always_on_top,
            ));
            body.push(DialogItem::ButtonRow(vec![
                DialogButton::new("win:toggle_eq", "EQ").with_active(ctx.dock.eq.visible),
                DialogButton::new("win:toggle_pl", "PLAYLIST")
                    .with_active(ctx.dock.playlist.visible),
                DialogButton::new("win:toggle_lyrics", "LYRICS")
                    .with_active(ctx.dock.lyrics.visible),
            ]));
            body.push(DialogItem::Divider);

            body.push(DialogItem::Header {
                text: format!("ASTORIA v{CURRENT_VERSION}"),
                right_button: Some(("app:open_releases".to_string(), "RELEASES".to_string())),
            });
            match ctx.update_state {
                UpdateUiState::Idle => {
                    body.push(DialogItem::ButtonRow(vec![
                        DialogButton::new("app:check_updates", "CHECK UPDATES"),
                        DialogButton::new("app:reload_ui", "RELOAD UI"),
                    ]));
                }
                UpdateUiState::Checking => {
                    body.push(DialogItem::Label {
                        text: "Checking GitHub Releases...".to_string(),
                        muted: true,
                        accent: false,
                    });
                }
                UpdateUiState::UpToDate(ver) => {
                    body.push(DialogItem::Label {
                        text: format!("Up to date (v{ver})"),
                        muted: true,
                        accent: false,
                    });
                    body.push(DialogItem::ButtonRow(vec![
                        DialogButton::new("app:check_updates", "CHECK AGAIN"),
                        DialogButton::new("app:reload_ui", "RELOAD UI"),
                    ]));
                }
                UpdateUiState::Available(info) => {
                    body.push(DialogItem::Label {
                        text: format!("Update ready: v{} (SHA-256 verified)", info.version),
                        muted: false,
                        accent: true,
                    });
                    body.push(DialogItem::ButtonRow(vec![
                        DialogButton::new("app:apply_update", format!("UPDATE v{}", info.version))
                            .with_accent(true),
                        DialogButton::new("app:open_release_notes", "NOTES"),
                    ]));
                }
                UpdateUiState::Downloading(ver) => {
                    body.push(DialogItem::Label {
                        text: format!("Downloading & verifying v{ver}..."),
                        muted: false,
                        accent: true,
                    });
                }
                UpdateUiState::Error(err) => {
                    body.push(DialogItem::Label {
                        text: truncate_line(err, body_chars),
                        muted: true,
                        accent: false,
                    });
                    body.push(DialogItem::ButtonRow(vec![
                        DialogButton::new("app:check_updates", "RETRY"),
                        DialogButton::new("app:open_releases", "RELEASES"),
                    ]));
                }
            }

            items.push(DialogItem::ScrollRegion {
                id: "opt_display_scroll".to_string(),
                height: scroll_h,
                scroll_offset: state.display_scroll,
                rows: body,
            });
        }
        OptionsTab::Audio => {
            let mut body: Vec<DialogItem> = Vec::new();
            let q = ctx.settings.quality;

            body.push(DialogItem::Header {
                text: "STREAMING QUALITY".to_string(),
                right_button: None,
            });
            body.push(DialogItem::ButtonRow(vec![
                DialogButton::new("opt:qual_highest", "HIGHEST")
                    .with_active(q == QualityTier::Highest),
                DialogButton::new("opt:qual_high", "320K").with_active(q == QualityTier::High),
                DialogButton::new("opt:qual_med", "160K").with_active(q == QualityTier::Medium),
                DialogButton::new("opt:qual_low", "96K")
                    .with_active(q == QualityTier::DataSaver),
            ]));
            body.push(DialogItem::Label {
                text: truncate_line(quality_tier_description(q), body_chars),
                muted: true,
                accent: false,
            });
            body.push(DialogItem::Divider);

            body.push(DialogItem::Header {
                text: "AUDIO PROCESSING".to_string(),
                right_button: None,
            });
            body.push(opt_row(
                "opt:toggle_norm",
                check_label(ctx.settings.normalize, "Auto-Level (Normalize)"),
                "EQ AUTO",
                ctx.settings.normalize,
            ));
            body.push(opt_row(
                "opt:toggle_mono",
                check_label(ctx.settings.mono, "Mono Downmix"),
                "",
                ctx.settings.mono,
            ));
            body.push(opt_row(
                "eq:toggle_on",
                check_label(ctx.settings.eq_enabled, "10-Band Equalizer"),
                "EQ ON",
                ctx.settings.eq_enabled,
            ));
            body.push(DialogItem::Divider);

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
            body.push(opt_row(
                "audio:out_default",
                check_label(default_is_active, &default_lbl),
                if default_is_active { "ACTIVE" } else { "" },
                default_is_active,
            ));
            for (idx, dev_name) in ctx.output_devices.iter().enumerate() {
                let is_sel = ctx.active_output_device == Some(dev_name.as_str());
                body.push(opt_row(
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

            items.push(DialogItem::ScrollRegion {
                id: "opt_audio_scroll".to_string(),
                height: scroll_h,
                scroll_offset: state.audio_scroll,
                rows: body,
            });
        }
        OptionsTab::Spotify => {
            let sp = ctx.spotify;
            let mut body: Vec<DialogItem> = Vec::new();
            let is_connected = matches!(sp.auth, SpotifyAuthState::Connected { .. });

            body.push(DialogItem::Header {
                text: "SPOTIFY ACCOUNT".to_string(),
                right_button: is_connected
                    .then(|| ("sp:refresh_all".to_string(), "REFRESH".to_string())),
            });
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
                        text: truncate_line(&format!("@{username} ({mode})"), body_chars),
                        muted: false,
                        accent: true,
                    });
                    body.push(DialogItem::ButtonRow(vec![
                        DialogButton::new("sp:tab_devices", "CONNECT & JAM").with_accent(true),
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
            body.push(DialogItem::Divider);

            // Official Spotify Soloist Lossless Engine setup promoted directly under Account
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
            body.push(DialogItem::Divider);

            body.push(DialogItem::Header {
                text: "PLAYBACK DEFAULTS".to_string(),
                right_button: None,
            });
            body.push(opt_row(
                "sp:toggle_autoplay",
                check_label(sp.autoplay_enabled, "Autoplay Similar"),
                "",
                sp.autoplay_enabled,
            ));
            if is_connected {
                body.push(DialogItem::ButtonRow(vec![
                    DialogButton::new("sp:start_dj", "AI DJ (DJ X)").with_active(sp.is_dj_active),
                    DialogButton::new("sp:dj_next_vibe", "SWITCH VIBE"),
                ]));
            }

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
                    skin_rows.push(opt_row(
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
                        skin_rows.push(opt_row(
                            &format!("skin:idx:{idx}"),
                            check_label(
                                is_active,
                                &truncate_line(&skin_display_name(path), chars_cap.saturating_sub(4)),
                            ),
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
                            opt_row(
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
        ActivePopup::MainMenu => build_main_menu(ctx),
        ActivePopup::PlaySourceMenu => build_play_source_menu(ctx),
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

/// Flat, zero-submenu-maze Main Winamp menu (1-click access to every core surface).
fn build_main_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    DialogSpec::context_menu(MENU_W_STD).with_items(vec![
        mrow("play:open_files", "Open Audio Files...", "L"),
        mrow("sp:tab_devices", "Connect & Jam...", "Ctrl+Shift+D"),
        DialogItem::Divider,
        mrow("win:toggle_eq", check_label(ctx.dock.eq.visible, "Equalizer"), "Alt+G"),
        mrow(
            "win:toggle_pl",
            check_label(ctx.dock.playlist.visible, "Playlist"),
            "Alt+E",
        ),
        mrow(
            "win:toggle_lyrics",
            check_label(ctx.dock.lyrics.visible, "Synced Lyrics"),
            "Alt+L",
        ),
        mrow(
            "win:toggle_aot",
            check_label(ctx.settings.always_on_top, "Always on Top"),
            "Ctrl+A",
        ),
        mrow(
            "win:shade_main",
            check_label(ctx.dock.main.shaded, "WindowShade"),
            "",
        ),
        DialogItem::Divider,
        mrow("win:toggle_options", "Preferences...", "Ctrl+P"),
        mrow("win:open_options:skins", "Skins & Museum...", "Alt+S"),
        DialogItem::Divider,
        mrow("app:reload_ui", "Reload UI", "Ctrl+Shift+R"),
        mrow("app:quit", "Exit Astoria", "Alt+F4"),
    ])
}

/// Focused source picker anchored to right-clicking `[^]` Eject.
fn build_play_source_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    DialogSpec::context_menu(MENU_W_STD).with_items(vec![
        mrow("play:open_files", "Open Audio Files...", "L"),
        mrow("play:open_folder", "Open Music Folder...", ""),
        DialogItem::Divider,
        mrow("pl:tab:search", "Search Spotify...", "Ctrl+K"),
        mrow(
            "sp:start_dj",
            check_label(ctx.spotify.is_dj_active, "Spotify AI DJ (DJ X)"),
            "",
        ),
    ])
}

/// Shared 4-group Spotify Human-Memory Track Ladder used identically for both Playlist track rows
/// and the Main Now Playing ticker.
fn build_spotify_track_ladder(
    header_text: String,
    play_id: &str,
    play_label: &str,
    play_key: &str,
    queue_id: &str,
    add_pl_id: &str,
    like_id: &str,
    is_liked: bool,
    like_key: &str,
    remove_pl_id: Option<&str>,
    radio_id: &str,
    artist_id: Option<&str>,
    album_id: Option<&str>,
    lyrics_id: &str,
    copy_id: &str,
    ctx: &MenuBuildContext<'_>,
) -> DialogSpec {
    let mut items = vec![
        identity_header(truncate_line(&header_text, 31)),
        DialogItem::Divider,
        mrow(play_id, play_label, play_key),
        mrow(queue_id, "Add to Queue", ""),
        DialogItem::Divider,
        mrow(add_pl_id, "Add to Playlist", ">"),
        mrow(
            like_id,
            if is_liked {
                "Remove from Liked Songs"
            } else {
                "Save to Liked Songs"
            },
            like_key,
        ),
    ];
    if let Some(rem_id) = remove_pl_id {
        items.push(mrow(rem_id, "Remove from this Playlist", ""));
    }
    items.push(DialogItem::Divider);
    items.push(mrow(radio_id, "Go to Song Radio", ""));
    if let Some(aid) = artist_id {
        items.push(mrow(aid, "Go to Artist", ""));
    }
    if let Some(alid) = album_id {
        items.push(mrow(alid, "Go to Album", ""));
    }
    items.push(mrow(
        lyrics_id,
        check_label(ctx.dock.lyrics.visible, "Synced Lyrics"),
        "Alt+L",
    ));
    items.push(DialogItem::Divider);
    items.push(mrow(copy_id, "Copy Song Link", ""));
    DialogSpec::context_menu(MENU_W_STD).with_items(items)
}

fn build_now_playing_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    if let Some(ref np) = ctx.spotify.now_playing {
        let header = if np.artist.trim().is_empty() {
            np.title.clone()
        } else {
            format!("{} - {}", np.artist, np.title)
        };
        return build_spotify_track_ladder(
            header,
            "pb:play_pause",
            if ctx.is_playing { "Pause" } else { "Play" },
            "Space",
            "sp:add_now_queue",
            "sp:add_now_to_pl",
            "sp:toggle_like_now",
            ctx.now_playing_liked,
            "H",
            None,
            "sp:radio_now",
            (!np.artist.trim().is_empty()).then_some("sp:search_now_artist"),
            (!np.album.trim().is_empty()).then_some("sp:search_now_album"),
            "win:toggle_lyrics",
            "sp:copy_now_link",
            ctx,
        );
    }

    DialogSpec::context_menu(MENU_W_STD).with_items(vec![
        mrow(
            "pb:play_pause",
            if ctx.is_playing { "Pause" } else { "Play" },
            "Space",
        ),
        mrow("pb:stop", "Stop", "V"),
        DialogItem::Divider,
        mrow("play:open_files", "Open Audio Files...", "L"),
        mrow("pl:tab:search", "Search Spotify...", "Ctrl+K"),
        DialogItem::Divider,
        mrow("win:toggle_options", "Preferences...", "Ctrl+P"),
    ])
}

fn build_vis_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    DialogSpec::context_menu(MENU_W_STD).with_items(vec![
        mrow(
            "vis:spectrum",
            check_label(ctx.vis_mode == ClassicVisMode::Spectrum, "Spectrum Analyzer"),
            "",
        ),
        mrow(
            "vis:osc",
            check_label(ctx.vis_mode == ClassicVisMode::Oscilloscope, "Oscilloscope"),
            "",
        ),
        mrow(
            "vis:off",
            check_label(ctx.vis_mode == ClassicVisMode::Off, "Off (Save CPU)"),
            "",
        ),
        DialogItem::Divider,
        mrow("win:open_options:audio", "Preferences...", "Ctrl+P"),
    ])
}

fn build_clock_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    DialogSpec::context_menu(MENU_W_STD).with_items(vec![
        mrow(
            "clock:elapsed",
            check_label(!ctx.settings.time_remaining, "Time Elapsed"),
            "",
        ),
        mrow(
            "clock:remaining",
            check_label(ctx.settings.time_remaining, "Time Remaining"),
            "",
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
    DialogSpec::context_menu(MENU_W_STD).with_items(vec![
        mrow("pb:play", "Play", "X"),
        mrow("pb:pause", "Pause", "C"),
        mrow("pb:stop", "Stop", "V"),
        mrow("pb:prev", "Previous", "Z"),
        mrow("pb:next", "Next", "B"),
        DialogItem::Divider,
        section_label("SHUFFLE"),
        mrow("shuf:off", check_label(shuf_off, "Off"), ""),
        mrow("shuf:on", check_label(shuf_on, "Shuffle"), "S"),
        mrow("shuf:smart", check_label(shuf_smart, "Smart Shuffle"), ""),
        DialogItem::Divider,
        section_label("REPEAT"),
        mrow("rep:off", check_label(rep_off, "Off"), ""),
        mrow("rep:all", check_label(rep_all, "Repeat All"), "R"),
        mrow("rep:one", check_label(rep_one, "Repeat One"), ""),
        DialogItem::Divider,
        mrow(
            "sp:toggle_autoplay",
            check_label(ctx.spotify.autoplay_enabled, "Autoplay Similar"),
            "",
        ),
    ])
}

fn build_eq_menu(presets_only: bool, ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let mut items = Vec::new();
    if !presets_only {
        items.push(mrow(
            "eq:toggle_on",
            check_label(ctx.settings.eq_enabled, "10-Band Equalizer"),
            "",
        ));
        items.push(mrow(
            "opt:toggle_norm",
            check_label(ctx.settings.normalize, "Auto-Level (Normalize)"),
            "",
        ));
        items.push(DialogItem::Divider);
    }
    items.push(section_label("EQ PRESETS"));
    for (idx, name) in EQ_PRESET_NAMES.iter().enumerate() {
        let active = ctx.eq_preset_idx == idx;
        items.push(mrow(&format!("eq:preset:{idx}"), check_label(active, name), ""));
    }
    items.push(DialogItem::Divider);
    items.push(mrow("eq:reset_flat", "Reset Flat (0 dB)", ""));
    if presets_only {
        items.push(DialogItem::Divider);
        items.push(mrow(
            "eq:toggle_on",
            check_label(ctx.settings.eq_enabled, "10-Band Equalizer"),
            "",
        ));
        items.push(mrow(
            "opt:toggle_norm",
            check_label(ctx.settings.normalize, "Auto-Level (Normalize)"),
            "",
        ));
    } else {
        // Uniform Winamp Window Chrome Footer
        items.push(DialogItem::Divider);
        items.push(mrow(
            "win:shade_eq",
            check_label(ctx.dock.eq.shaded, "WindowShade"),
            "",
        ));
        items.push(mrow("win:open_options:audio", "Preferences...", "Ctrl+P"));
        items.push(mrow("win:toggle_eq", "Close Equalizer", "Alt+G"));
    }
    DialogSpec::context_menu(MENU_W_STD).with_items(items)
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
    let header = if track.artist.trim().is_empty() {
        track.title.clone()
    } else {
        format!("{} - {}", track.artist, track.title)
    };

    if adding_to_playlist {
        let mut pl_rows: Vec<DialogItem> = ctx
            .spotify
            .playlists
            .iter()
            .filter(|p| p.can_edit)
            .map(|p| {
                mrow(
                    &format!("trk:add_pl:{}", p.id),
                    truncate_line(&p.name, 30),
                    format!("{}", p.track_count),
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
            items.push(identity_header(truncate_line(&header, 37)));
            items.push(DialogItem::Divider);
            items.push(mrow(
                "trk:toggle_like",
                if is_liked {
                    "* Remove from Liked Songs"
                } else {
                    "  Save to Liked Songs"
                },
                "H",
            ));
            items.push(DialogItem::Divider);
            items.push(section_label("ADD TO PLAYLIST"));
        } else {
            items.push(accent_row("trk:back", "< Back", "ADD TO PLAYLIST"));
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
            items.push(mrow("trk:add_queue", "Add to Queue", ""));
            items.push(mrow("play:open_files", "Open Audio Files...", "L"));
        }
        return DialogSpec::context_menu(MENU_W_PANEL).with_items(items);
    }

    if is_spotify {
        let can_remove = playlist_id.is_some_and(|pid| {
            ctx.spotify
                .playlists
                .iter()
                .any(|p| p.id == pid && p.can_edit)
        });
        return build_spotify_track_ladder(
            header,
            "trk:play_now",
            "Play",
            "Enter",
            "trk:add_queue",
            "trk:sub_add_pl",
            "trk:toggle_like",
            is_liked,
            "",
            can_remove.then_some("trk:remove_pl"),
            "trk:song_radio",
            (!track.artist.trim().is_empty()).then_some("trk:search_artist"),
            (!track.album.trim().is_empty()).then_some("trk:search_album"),
            "trk:show_lyrics",
            "trk:copy_link",
            ctx,
        );
    }

    DialogSpec::context_menu(MENU_W_STD).with_items(vec![
        identity_header(truncate_line(&header, 31)),
        DialogItem::Divider,
        mrow("trk:play_now", "Play", "Enter"),
        mrow("trk:add_queue", "Add to Queue", ""),
    ])
}

fn build_playlist_item_menu(name: &str) -> DialogSpec {
    DialogSpec::context_menu(MENU_W_STD).with_items(vec![
        identity_header(truncate_line(name, 31)),
        DialogItem::Divider,
        mrow("plitem:play", "Play", ""),
        mrow("plitem:open", "Open", "Enter"),
        DialogItem::Divider,
        mrow("plitem:copy_link", "Copy Playlist Link", ""),
        mrow("sp:refresh_all", "Refresh Library", ""),
    ])
}

fn build_pl_empty_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let mut items = Vec::new();
    if ctx.active_tab == ClassicPlTab::Radio && !ctx.spotify.radio_chips.is_empty() {
        items.push(identity_header("RADIO STEERING"));
        let any_selected = ctx.spotify.radio_chips.iter().any(|c| c.selected);
        for (idx, chip) in ctx.spotify.radio_chips.iter().enumerate() {
            items.push(mrow(
                &format!("rad:sig:{idx}"),
                check_label(chip.selected, &truncate_line(&chip.label, 29)),
                "",
            ));
        }
        if any_selected && ctx.spotify.radio_has_reset {
            items.push(mrow("rad:reset", "Reset Radio Steering", ""));
        }
        items.push(DialogItem::Divider);
    }
    items.extend([
        mrow("pl:tab:search", "Search Spotify...", "Ctrl+K"),
        mrow("pl:focus_filter", "Filter Current List...", "Ctrl+F"),
        mrow("sp:refresh_all", "Refresh Library", ""),
        DialogItem::Divider,
        // Uniform Winamp Window Chrome Footer
        mrow("pl:reset_size", "Reset Size", ""),
        mrow(
            "win:shade_pl",
            check_label(ctx.dock.playlist.shaded, "WindowShade"),
            "",
        ),
        mrow("win:toggle_options", "Preferences...", "Ctrl+P"),
        mrow("win:toggle_pl", "Close Playlist", "Alt+E"),
    ]);
    DialogSpec::context_menu(MENU_W_STD).with_items(items)
}

fn build_lyrics_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    DialogSpec::context_menu(MENU_W_STD).with_items(vec![
        mrow("lyr:jump_current", "Jump to Current Line", ""),
        mrow("lyr:refresh", "Refresh Lyrics", ""),
        DialogItem::Divider,
        // Uniform Winamp Window Chrome Footer
        mrow("lyr:reset_size", "Reset Size", ""),
        mrow(
            "win:shade_lyrics",
            check_label(ctx.dock.lyrics.shaded, "WindowShade"),
            "",
        ),
        mrow("win:toggle_options", "Preferences...", "Ctrl+P"),
        mrow("win:toggle_lyrics", "Close Lyrics", "Alt+L"),
    ])
}

fn build_options_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let expanded = ctx.dock.options_width > 275;
    DialogSpec::context_menu(MENU_W_STD).with_items(vec![
        mrow(
            "optwin:tab:display",
            check_label(ctx.options_tab == OptionsTab::Display, "Display"),
            "",
        ),
        mrow(
            "optwin:tab:audio",
            check_label(ctx.options_tab == OptionsTab::Audio, "Audio"),
            "",
        ),
        mrow(
            "optwin:tab:spotify",
            check_label(ctx.options_tab == OptionsTab::Spotify, "Spotify & Soloist"),
            "",
        ),
        mrow(
            "optwin:tab:skins",
            check_label(ctx.options_tab == OptionsTab::Skins, "Skins & Museum"),
            "",
        ),
        DialogItem::Divider,
        // Uniform Winamp Window Chrome Footer
        mrow(
            "optwin:toggle_expand",
            if expanded {
                "Compact Width (275px)"
            } else {
                "Wide View (400px)"
            },
            "",
        ),
        mrow(
            "win:shade_options",
            check_label(ctx.dock.options.shaded, "WindowShade"),
            "",
        ),
        mrow("win:toggle_options", "Close Preferences", "Ctrl+P"),
    ])
}

/// Playlist `ADD` (`+`) button right-click menu (Save & Add domain only).
fn build_pl_add_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let mut items = Vec::new();
    if ctx.has_now_playing_spotify {
        items.push(mrow(
            "sp:toggle_like_now",
            if ctx.now_playing_liked {
                "Remove from Liked Songs"
            } else {
                "Save to Liked Songs"
            },
            "H",
        ));
        items.push(mrow("sp:add_now_to_pl", "Add to Playlist", ">"));
        items.push(mrow("sp:add_now_queue", "Add to Queue", ""));
        items.push(DialogItem::Divider);
    }
    items.push(mrow("play:open_files", "Open Audio Files...", "L"));
    items.push(mrow("play:open_folder", "Open Music Folder...", ""));
    DialogSpec::context_menu(MENU_W_STD).with_items(items)
}

/// Playlist `REM` (`-`) button menu (Remove & Clear domain only).
fn build_pl_rem_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let mut items = Vec::new();
    if ctx.has_now_playing_spotify && ctx.now_playing_liked {
        items.push(mrow("sp:toggle_like_now", "Remove from Liked Songs", "H"));
    }
    if ctx.has_now_playing_spotify && ctx.drill_playlist_editable {
        items.push(mrow("sp:remove_now_from_pl", "Remove from this Playlist", ""));
    }
    if ctx.has_active_filter {
        items.push(mrow("pl:clear_search", "Clear List Filter", ""));
    }
    if ctx.has_radio {
        items.push(mrow("pl:close_radio", "Close Radio Tab", ""));
    }
    if ctx.has_local_tracks {
        if !items.is_empty() {
            items.push(DialogItem::Divider);
        }
        items.push(mrow("pl:rem_current_local", "Remove Selected Local", ""));
        items.push(mrow("pl:clear_local", "Clear Local Queue", ""));
    }
    if items.is_empty() {
        items.push(mrow("pl:clear_search", "Clear List Filter", ""));
    }
    DialogSpec::context_menu(MENU_W_STD).with_items(items)
}

/// Playlist `SEL` button menu (Explore & Pivot domain only - zero Autoplay/DJ duplication).
fn build_pl_sel_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let mut items = Vec::new();
    if let Some(ref np) = ctx.spotify.now_playing {
        items.push(mrow("sp:radio_now", "Go to Song Radio", ""));
        if !np.artist.trim().is_empty() {
            items.push(mrow("sp:search_now_artist", "Go to Artist", ""));
        }
        if !np.album.trim().is_empty() {
            items.push(mrow("sp:search_now_album", "Go to Album", ""));
        }
        items.push(DialogItem::Divider);
    }
    items.push(mrow("pl:tab:search", "Search Spotify...", "Ctrl+K"));
    items.push(mrow("pl:focus_filter", "Filter Current List...", "Ctrl+F"));
    if ctx.has_local_tracks {
        items.push(DialogItem::Divider);
        items.push(mrow("pl:sort_local", "Sort Local Tracks A-Z", ""));
    }
    DialogSpec::context_menu(MENU_W_STD).with_items(items)
}

/// Playlist `MIS` button menu (Session & Share domain only).
fn build_pl_misc_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let mut items = vec![
        mrow("sp:tab_devices", "Connect & Jam...", "Ctrl+Shift+D"),
        mrow(
            "win:toggle_lyrics",
            check_label(ctx.dock.lyrics.visible, "Synced Lyrics"),
            "Alt+L",
        ),
    ];
    if ctx.has_now_playing_spotify {
        items.push(mrow("sp:copy_now_link", "Copy Song Link", ""));
    }
    items.push(DialogItem::Divider);
    items.push(mrow("sp:refresh_all", "Refresh Library", ""));
    DialogSpec::context_menu(MENU_W_STD).with_items(items)
}

/// Playlist `LIST OPTS` button menu (Playlist & App Options domain only).
fn build_pl_list_opts_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    DialogSpec::context_menu(MENU_W_STD).with_items(vec![
        accent_row("win:toggle_options", "Preferences...", "Ctrl+P"),
        mrow("win:open_options:skins", "Skins & Museum...", "Alt+S"),
        DialogItem::Divider,
        mrow("pl:reset_size", "Reset Size", ""),
        mrow(
            "win:shade_pl",
            check_label(ctx.dock.playlist.shaded, "WindowShade"),
            "",
        ),
        DialogItem::Divider,
        mrow("sub:root", "Main Menu", ">"),
    ])
}

/// Complete live Spotify Connect & Jam panel (`MENU_W_PANEL = 244px`).
fn build_devices_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let sp = ctx.spotify;
    let mut items = vec![identity_header("SPOTIFY CONNECT & JAM"), DialogItem::Divider];

    if !matches!(sp.auth, SpotifyAuthState::Connected { .. }) {
        items.push(accent_row("sp:sign_in", "Sign In to Spotify...", ""));
    } else {
        // Active device + audio output label + remote volume controls
        let active_dev = sp.devices.iter().find(|d| d.is_active);
        if let Some(dev) = active_dev {
            let disp = format_connect_device_name(dev, sp.soloist_is_active);
            let vol_suffix = effective_device_volume(dev, ctx.remote_volume_override)
                .map(|v| format!(" [{v}%]"))
                .unwrap_or_default();
            let cap = 31usize.saturating_sub(vol_suffix.len()).max(10);
            items.push(identity_header(format!(
                "Active: {}{}",
                truncate_line(&disp, cap),
                vol_suffix
            )));
            if is_external_connect_device(dev) {
                items.push(DialogItem::ButtonRow(vec![
                    DialogButton::new("dev:vol_down", "VOL -10%"),
                    DialogButton::new("dev:vol_up", "VOL +10%"),
                ]));
            }
        } else if sp.soloist_is_active {
            items.push(identity_header("Active: Astoria (Soloist)"));
        } else {
            items.push(section_label("Active: No active device"));
        }

        items.push(DialogItem::Divider);

        // Live Spotify Jam controls + inline join input
        if sp.jam_loading {
            items.push(identity_header("Syncing Spotify Jam..."));
        }
        if let Some(ref jam) = sp.jam {
            items.push(identity_header(truncate_line(&format_jam_status(jam), 38)));
            if jam.is_owner {
                let guests_can_ctrl = !jam.queue_only_mode;
                items.push(DialogItem::ButtonRow(vec![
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
                for member in &jam.members {
                    let mname = jam_member_display(member);
                    if member.is_owner {
                        items.push(DialogItem::Label {
                            text: format!("* {} [HOST]", truncate_line(mname, 28)),
                            muted: false,
                            accent: false,
                        });
                    } else {
                        items.push(DialogItem::MenuRow {
                            id: format!("jam:kick:{}", member.id),
                            label: format!("  {}", truncate_line(mname, 26)),
                            right_label: String::new(),
                            active: false,
                            accent: false,
                            right_actions: vec![(
                                format!("jam:kick:{}", member.id),
                                "KICK".to_string(),
                                false,
                            )],
                        });
                    }
                }
            } else {
                items.push(DialogItem::ButtonRow(vec![
                    DialogButton::new("jam:copy_link", "COPY LINK").with_accent(true),
                    DialogButton::new("jam:leave", "LEAVE JAM"),
                ]));
                for member in &jam.members {
                    let mname = jam_member_display(member);
                    items.push(DialogItem::Label {
                        text: format!(
                            "{} {} [{}]",
                            if member.is_owner { "*" } else { " " },
                            truncate_line(mname, 26),
                            if member.is_owner { "HOST" } else { "GUEST" }
                        ),
                        muted: !member.is_owner,
                        accent: false,
                    });
                }
            }
        } else {
            items.push(section_label("Spotify Jam - Listen with friends"));
            items.push(DialogItem::ButtonRow(vec![
                DialogButton::new("jam:start", "START A JAM").with_accent(true),
                DialogButton::new("jam:join_clipboard", "PASTE & JOIN"),
            ]));
            items.push(DialogItem::TextInput {
                id: "jam_link".to_string(),
                placeholder: "Paste Jam link or code...".to_string(),
                value: ctx.jam_link_input.to_string(),
                focused: ctx.jam_link_focused,
                masked: false,
                submit_id: "jam:join_input".to_string(),
                submit_label: "JOIN".to_string(),
            });
        }

        items.push(DialogItem::Divider);

        // Connect devices list
        items.push(section_label("CONNECT DEVICES"));
        if sp.devices.is_empty() {
            items.push(section_label("No active Connect devices found."));
        } else {
            for dev in &sp.devices {
                let disp = format_connect_device_name(dev, sp.soloist_is_active);
                items.push(mrow(
                    &format!("dev:pick:{}", dev.id),
                    check_label(dev.is_active, &truncate_line(&disp, 25)),
                    connect_device_tag(dev),
                ));
            }
        }
    }

    items.push(DialogItem::Divider);
    items.push(mrow("dev:refresh", "Refresh Devices & Jam", ""));
    items.push(mrow("win:open_options:audio", "Local Audio Output...", ""));
    items.push(mrow("win:open_options:spotify", "Soloist Lossless Setup...", ""));
    DialogSpec::context_menu(MENU_W_PANEL).with_items(items)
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
