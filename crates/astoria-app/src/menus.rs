//! Authentic `.wsz`-sampled Winamp context menus and minimal `.wsz`-framed utility dialogs.
//!
//! Uses `astoria_engine::DialogSpec::context_menu(...)` (zero titlebar, zero `[X]`, tight 1px
//! Winamp 3D bevel using `SkinUiPalette` colors) for every right-click menu and playlist button
//! popup, reserving framed dialogs strictly for Soloist API key setup and the Skin Museum.

#![forbid(unsafe_code)]

use std::path::PathBuf;

use astoria_engine::{
    DialogButton, DialogItem, DialogSpec, DockLayout, MoveResizeMode, ScaleQuality,
};
use astoria_providers::{QualityTier, Track};
use astoria_spotify::{SoloistStatus, SpotifyAuthState, SpotifySnapshot};
use astoria_wsz::{ClassicPlTab, ClassicVisMode};

use crate::settings::{AppSettings, SCALE_PRESETS};
use crate::skin_museum::MuseumSkinEntry;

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
    TrackMenu {
        track: Track,
        playlist_id: Option<String>,
        adding_to_playlist: bool,
        pl_scroll: usize,
    },
    PlAddMenu,
    PlRemMenu,
    PlSelMenu,
    PlMiscMenu,
    SoloistDialog {
        api_key_input: String,
        input_focused: bool,
    },
    MuseumDialog {
        query: String,
        input_focused: bool,
        scroll: usize,
        loading: bool,
        status: Option<String>,
        results: Vec<MuseumSkinEntry>,
    },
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
    pub eq_preset_name: &'a str,
    pub has_local_tracks: bool,
    pub has_now_playing_spotify: bool,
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

pub fn build_popup_spec(popup: &ActivePopup, ctx: &MenuBuildContext<'_>) -> DialogSpec {
    match popup {
        ActivePopup::MainMenu(sub) => build_main_menu(sub, ctx),
        ActivePopup::TrackMenu {
            track,
            playlist_id,
            adding_to_playlist,
            pl_scroll,
        } => build_track_menu(track, playlist_id.as_deref(), *adding_to_playlist, *pl_scroll, ctx),
        ActivePopup::PlAddMenu => build_pl_add_menu(ctx),
        ActivePopup::PlRemMenu => build_pl_rem_menu(ctx),
        ActivePopup::PlSelMenu => build_pl_sel_menu(ctx),
        ActivePopup::PlMiscMenu => build_pl_misc_menu(ctx),
        ActivePopup::SoloistDialog {
            api_key_input,
            input_focused,
        } => build_soloist_dialog(api_key_input, *input_focused, ctx),
        ActivePopup::MuseumDialog {
            query,
            input_focused,
            scroll,
            loading,
            status,
            results,
        } => build_museum_dialog(query, *input_focused, *scroll, *loading, status.as_deref(), results),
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
            DialogSpec::context_menu(164).with_items(vec![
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
                row("sp:start_dj", "Start Spotify AI DJ", "", ctx.spotify.is_dj_active),
                row("sp:dj_next_vibe", "Switch AI DJ Vibe", "", false),
            ];
            if ctx.has_now_playing_spotify {
                items.push(row("sp:radio_now", "Start Song Radio", "", false));
            }
            items.push(row("sp:refresh_all", "Refresh Library", "", false));
            DialogSpec::context_menu(176).with_items(items)
        }
        MainSubmenu::Windows => DialogSpec::context_menu(184).with_items(vec![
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
                "win:toggle_aot",
                check_label(ctx.settings.always_on_top, "Always on Top"),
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
                    items.push(row("sp:tab_devices", "Connect Devices", "", false));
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
            DialogSpec::context_menu(196).with_items(vec![
                accent_row("sub:root", "< Back", "OPTIONS"),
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
                    check_label(ctx.settings.normalize, "Volume Normalization"),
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
                row("app:reload_ui", "Reload UI (Keep Audio)", "C+S+R", false),
            ])
        }
    }
}

fn build_track_menu(
    track: &Track,
    playlist_id: Option<&str>,
    adding_to_playlist: bool,
    pl_scroll: usize,
    ctx: &MenuBuildContext<'_>,
) -> DialogSpec {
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
        let list_h = ((pl_rows.len().min(10)) as u32 * 14 + 4).max(36);
        return DialogSpec::context_menu(196).with_items(vec![
            accent_row("trk:back", "< Back", "ADD TO PL"),
            DialogItem::Divider,
            DialogItem::ScrollRegion {
                id: "add_pl_list".to_string(),
                height: list_h,
                scroll_offset: pl_scroll,
                rows: pl_rows,
            },
        ]);
    }

    let is_spotify = track.source.spotify_uri().is_some();
    let is_liked = track
        .source
        .spotify_uri()
        .is_some_and(|u| ctx.spotify.liked_uris.contains(u));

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
            false,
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

    DialogSpec::context_menu(184).with_items(items)
}

fn build_pl_add_menu(_ctx: &MenuBuildContext<'_>) -> DialogSpec {
    DialogSpec::context_menu(176).with_items(vec![
        row("play:open_files", "Add Local Audio Files...", "", false),
        row("play:open_folder", "Add Local Folder...", "", false),
        DialogItem::Divider,
        row("pl:focus_search", "Search Spotify Tracks", "Ctrl+F", false),
        row("sp:start_dj", "Start Spotify AI DJ", "", false),
        row("sp:refresh_all", "Refresh Library", "", false),
    ])
}

fn build_pl_rem_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let mut items = vec![row("pl:clear_search", "Clear Search Filter", "", false)];
    if ctx.has_local_tracks {
        items.push(DialogItem::Divider);
        items.push(row("pl:rem_current_local", "Remove Selected Local", "", false));
        items.push(row("pl:clear_local", "Clear Local Queue", "", false));
    }
    DialogSpec::context_menu(164).with_items(items)
}

fn build_pl_sel_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let mut items = vec![
        row(
            "pl:tab:queue",
            check_label(ctx.active_tab == ClassicPlTab::Queue, "Queue"),
            "",
            ctx.active_tab == ClassicPlTab::Queue,
        ),
        row(
            "pl:tab:playlists",
            check_label(ctx.active_tab == ClassicPlTab::Playlists, "Playlists"),
            "",
            ctx.active_tab == ClassicPlTab::Playlists,
        ),
        row(
            "pl:tab:liked",
            check_label(ctx.active_tab == ClassicPlTab::Liked, "Liked Songs"),
            "",
            ctx.active_tab == ClassicPlTab::Liked,
        ),
        row(
            "pl:tab:recent",
            check_label(ctx.active_tab == ClassicPlTab::Recent, "Recently Played"),
            "",
            ctx.active_tab == ClassicPlTab::Recent,
        ),
        row(
            "pl:tab:dj",
            check_label(ctx.active_tab == ClassicPlTab::Dj, "Spotify AI DJ"),
            "",
            ctx.active_tab == ClassicPlTab::Dj,
        ),
        row(
            "pl:tab:devices",
            check_label(ctx.active_tab == ClassicPlTab::Devices, "Connect Devices"),
            "",
            ctx.active_tab == ClassicPlTab::Devices,
        ),
    ];
    if ctx.has_local_tracks {
        items.push(DialogItem::Divider);
        items.push(row("pl:sort_local", "Sort Local Tracks A-Z", "", false));
    }
    DialogSpec::context_menu(164).with_items(items)
}

fn build_pl_misc_menu(ctx: &MenuBuildContext<'_>) -> DialogSpec {
    let mut items = vec![
        row(
            "win:toggle_lyrics",
            check_label(ctx.dock.lyrics.visible, "Synced Lyrics Window"),
            "Alt+L",
            false,
        ),
        row("sp:dj_next_vibe", "Switch AI DJ Vibe", "", false),
        row(
            "sp:toggle_autoplay",
            check_label(ctx.spotify.autoplay_enabled, "Spotify Autoplay"),
            "",
            false,
        ),
    ];
    if ctx.has_now_playing_spotify {
        items.push(DialogItem::Divider);
        items.push(row("sp:radio_now", "Start Song Radio", "", false));
        items.push(row("sp:copy_now_link", "Copy Now Playing Link", "", false));
    }
    DialogSpec::context_menu(176).with_items(items)
}

fn build_soloist_dialog(
    api_key_input: &str,
    input_focused: bool,
    ctx: &MenuBuildContext<'_>,
) -> DialogSpec {
    let sp = ctx.spotify;
    let status_line = match &sp.soloist_status {
        SoloistStatus::NotConfigured => "Not configured".to_string(),
        SoloistStatus::Stopped => "Stopped (click START)".to_string(),
        SoloistStatus::Downloading => "Downloading official Soloist...".to_string(),
        SoloistStatus::Starting => "Starting Soloist engine...".to_string(),
        SoloistStatus::NeedsPairing => {
            "Waiting for Spotify Soloist login/pairing...".to_string()
        }
        SoloistStatus::Ready => {
            format!("ACTIVE: {} {} kbps Lossless", sp.codec, sp.bitrate_kbps)
        }
        SoloistStatus::BuildExpired => {
            "Soloist build expired - click DOWNLOAD to update".to_string()
        }
        SoloistStatus::Error(e) => format!("Error: {}", truncate_line(e, 36)),
    };
    let bin_line = if sp.soloist_binary_installed {
        "Binary: Installed"
    } else {
        "Binary: Not installed"
    };
    let key_line = if sp.soloist_has_api_key {
        "API Key: Saved in local app data"
    } else {
        "API Key: Not set (paste below)"
    };

    let mut items = vec![
        DialogItem::Header {
            text: "OFFICIAL SPOTIFY SOLOIST (LOSSLESS)".to_string(),
            right_button: Some(("solo:docs".to_string(), "DOCS".to_string())),
        },
        DialogItem::Label {
            text: format!("{status_line}\n{bin_line} | {key_line}"),
            muted: false,
            accent: sp.soloist_is_active,
        },
    ];

    if sp.audio_key_blocked && !sp.soloist_is_active {
        items.push(DialogItem::Label {
            text: "Legacy librespot audio is DRM-blocked on this\naccount. Use Soloist below for lossless audio.".to_string(),
            muted: false,
            accent: true,
        });
    }

    items.push(DialogItem::Divider);
    items.push(DialogItem::ButtonRow(vec![
        DialogButton::new("solo:download", "DOWNLOAD").with_accent(!sp.soloist_binary_installed),
        DialogButton::new("solo:browse", "LOCATE EXE"),
        if sp.soloist_is_active {
            DialogButton::new("solo:stop", "STOP")
        } else {
            DialogButton::new("solo:start", "START").with_accent(sp.soloist_binary_installed && sp.soloist_has_api_key)
        },
    ]));
    items.push(DialogItem::Divider);
    items.push(DialogItem::Label {
        text: "Soloist API Key (click box, Ctrl+V, Save):".to_string(),
        muted: true,
        accent: false,
    });
    items.push(DialogItem::TextInput {
        id: "soloist_key".to_string(),
        placeholder: "Paste Spotify Soloist API key...".to_string(),
        value: api_key_input.to_string(),
        focused: input_focused,
        masked: true,
        submit_id: "solo:save_key".to_string(),
        submit_label: "SAVE".to_string(),
    });
    if sp.soloist_has_api_key {
        items.push(DialogItem::ButtonRow(vec![DialogButton::new(
            "solo:clear_key",
            "CLEAR SAVED KEY",
        )]));
    }

    DialogSpec::new("SOLOIST LOSSLESS SETUP", 275, 0, false).with_items(items)
}

fn build_museum_dialog(
    query: &str,
    input_focused: bool,
    scroll: usize,
    loading: bool,
    status: Option<&str>,
    results: &[MuseumSkinEntry],
) -> DialogSpec {
    let mut rows: Vec<DialogItem> = results
        .iter()
        .enumerate()
        .map(|(i, e)| {
            row(
                &format!("mus:dl:{i}"),
                truncate_line(&e.title, 30),
                format!("{}k", (e.downloads / 1000).max(1)),
                false,
            )
        })
        .collect();
    if rows.is_empty() {
        rows.push(DialogItem::Label {
            text: if loading {
                "Searching Archive.org Skin Museum...".to_string()
            } else {
                "Type a skin name and press Enter or GO.".to_string()
            },
            muted: true,
            accent: false,
        });
    }

    let mut items = vec![
        DialogItem::TextInput {
            id: "museum_query".to_string(),
            placeholder: "Search Winamp skins (e.g. Sony, Aqua)...".to_string(),
            value: query.to_string(),
            focused: input_focused,
            masked: false,
            submit_id: "mus:search".to_string(),
            submit_label: "GO".to_string(),
        },
    ];
    if let Some(msg) = status {
        items.push(DialogItem::Label {
            text: truncate_line(msg, 42),
            muted: false,
            accent: true,
        });
    }
    items.push(DialogItem::ScrollRegion {
        id: "museum_list".to_string(),
        height: 156,
        scroll_offset: scroll,
        rows,
    });

    DialogSpec::new("WINAMP SKIN MUSEUM", 275, 0, false).with_items(items)
}

fn truncate_line(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    for _ in 0..max_chars {
        match chars.next() {
            Some(c) => out.push(c),
            None => return out,
        }
    }
    if chars.next().is_some() && max_chars >= 2 {
        out.pop();
        out.pop();
        out.push_str("..");
    }
    out
}
