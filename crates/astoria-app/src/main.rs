#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
//! Astoria - Ultra-low-resource, pure-Rust Winamp Classic (`.wsz`) desktop music player
//! built on `astoria-engine` (zero Electron, zero iced, zero WebView).
//!
//! Features:
//! - Authentic Winamp 2.91 5-window magnetic docking (`Main`, `EQ`, `Playlist`, `Lyrics`,
//!   `Options`) with per-window WindowShade, 25x29px tiled resizing, `REGION.TXT` cutouts,
//!   and native Clutterbar `A` Always-on-Top pinning
//! - Context-aware `.wsz`-sampled borderless Winamp menus with native Windows click-swallow
//!   and embedded 4-tab `GEN.BMP` Options drawer (Display, Audio, Spotify/Soloist, Skins/Museum)
//! - Hybrid Spotify Premium parity: native Rust `spclient`/Web API for library, catalog search,
//!   live in-list filter, Likes, playlist context playback, dynamic Song Radio tab, AI DJ (`DJ X`
//!   + official Connect cluster vibe signals), and synced Lyrics, paired with Official Spotify
//!   Soloist for 24-bit/44.1 kHz Lossless FLAC playback + `librespot` fallback
//! - Native Windows `ITaskbarList3` hover toolbar, 2048-pt Winamp FFT + WASAPI Process Loopback,
//!   10-band biquad EQ, local FLAC/MP3/Vorbis/AAC/ALAC/WAV/AIFF, and zero-gap GUI hot-swap

mod menus;
mod settings;
mod skin_museum;
mod smtc_cover;
mod updater;
mod win_taskbar;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use astoria_audio::{
    AudioEngine, EqSettings, MediaCommand, MediaTrackMeta, OsMediaControls, PlayState,
};
use astoria_engine::{
    run_native_app_with_options, DockLayout, DockWindowId, EngineAction, EngineContext,
    EngineRenderSnapshot, HostWakeHandle, KeyCode, MoveResizeMode, NativeAppController,
    ScaleQuality, ScreenRect,
};
use astoria_providers::{
    is_supported_audio_path, is_wsz_path, scan_local_folder, track_from_local_path, ProviderId,
    QualityTier, Track, TrackSource, SUPPORTED_AUDIO_EXTS,
};
use astoria_spotify::{
    active_lyric_line_index, is_short_jam_url, parse_jam_invite_token, SpotifyAuthState,
    SpotifyManager, SpotifySnapshot,
};
use astoria_wsz::{
    playlist_visible_rows_for_state, ClassicHit, ClassicPlTab, ClassicPlayState, ClassicRadioChip,
    ClassicRenderState, ClassicRepeatMode, ClassicShuffleMode, ClassicTrackRow, ClassicVisMode,
    WszSkin, LYRICS_DEFAULT_HEIGHT, LYRICS_MAX_HEIGHT, LYRICS_MIN_HEIGHT, LYRICS_MIN_WIDTH,
    OPTIONS_MAX_HEIGHT, OPTIONS_MAX_WIDTH, OPTIONS_MIN_HEIGHT, OPTIONS_MIN_WIDTH, PL_HEIGHT,
    PL_MAX_HEIGHT, PL_MIN_HEIGHT, PL_MIN_WIDTH,
};

use menus::{
    build_options_window_spec, build_popup_spec, effective_device_volume,
    is_external_connect_device, jam_member_display, ActivePopup, MenuBuildContext,
    OptionsSkinSubtab, OptionsTab, OptionsWindowState, UpdateUiState,
};
use settings::{
    cache_skin_file, discover_cached_skins, AppSettings, ResizeDragMode, MAX_SCALE_PERCENT,
    MIN_SCALE_PERCENT,
};
use skin_museum::{default_base_skin_path, MuseumSkinEntry};
use updater::{AppliedUpdate, UpdateCheckOutcome, RELEASES_PAGE_URL};
use win_taskbar::{WinTaskbarCommand, WinTaskbarState};

const EQ_PRESETS: [(&str, [f32; 10]); 5] = [
    ("FLAT", [0.0; 10]),
    ("WARM", [2.5, 2.0, 1.0, 0.0, -0.5, 0.0, 1.0, 2.0, 2.5, 1.5]),
    ("BASS", [6.0, 5.0, 3.0, 1.0, 0.0, 0.0, 0.5, 1.5, 2.0, 1.0]),
    ("VOCAL", [-2.0, -1.0, 0.0, 2.5, 4.0, 4.0, 2.0, 0.0, -1.0, -2.0]),
    ("ROCK", [4.0, 3.0, 1.0, -1.0, -1.5, 0.5, 2.5, 3.5, 4.0, 3.5]),
];

const AUDIO_PICKER_EXTS: &[&str] = SUPPORTED_AUDIO_EXTS;

#[derive(Debug, Default)]
struct CliOptions {
    exit_after_ms: Option<u64>,
    skin_path: Option<PathBuf>,
    audio_paths: Vec<PathBuf>,
}

fn parse_cli_args_from<I>(args: I) -> CliOptions
where
    I: IntoIterator<Item = String>,
{
    let mut opts = CliOptions::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if let Some(val) = arg.strip_prefix("--exit-after-ms=") {
            opts.exit_after_ms = val.parse::<u64>().ok();
        } else if arg == "--exit-after-ms" {
            if let Some(val) = iter.next() {
                opts.exit_after_ms = val.parse::<u64>().ok();
            }
        } else if let Some(val) = arg.strip_prefix("--skin=") {
            if !val.is_empty() {
                opts.skin_path = Some(PathBuf::from(val));
            }
        } else if arg == "--skin" {
            if let Some(val) = iter.next() {
                opts.skin_path = Some(PathBuf::from(val));
            }
        } else if !arg.starts_with('-') {
            let p = PathBuf::from(&arg);
            if is_wsz_path(&p) {
                opts.skin_path = Some(p);
            } else if p.is_dir() || is_supported_audio_path(&p) {
                opts.audio_paths.push(p);
            }
        }
    }
    opts
}

fn parse_cli_args() -> CliOptions {
    parse_cli_args_from(std::env::args().skip(1))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveSource {
    Local,
    Spotify,
}

#[derive(Debug, Clone)]
enum PlRowTarget {
    SpotifyTrack {
        track: Track,
        playlist_id: Option<String>,
        context_uri: Option<String>,
        is_radio: bool,
    },
    LocalTrack(usize),
    SpotifyPlaylist {
        id: String,
        name: String,
    },
    StartDj,
    DjNextVibe,
    RefreshDevices,
    SpotifyDevice {
        id: String,
        name: String,
    },
    SignInSpotify,
    OpenSoloistSetup,
    OpenLocalFiles,
    InfoOnly,
}

enum BgEvent {
    SpotifyUpdated,
    TaskbarCmd(WinTaskbarCommand),
    DefaultSkinReady(PathBuf),
    LocalCoverReady {
        path: PathBuf,
        cover_url: Option<String>,
    },
    MuseumSearchDone(Result<Vec<MuseumSkinEntry>, String>),
    MuseumDownloadDone(Result<PathBuf, String>),
    UpdateCheckDone {
        silent: bool,
        result: Result<UpdateCheckOutcome, String>,
    },
    UpdateApplyDone(Result<AppliedUpdate, String>),
    SmokeExit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PlViewCacheKey {
    connected: bool,
    active_source: ActiveSource,
    active_tab: ClassicPlTab,
    breadcrumb: Option<String>,
    drill_playlist_id: Option<String>,
    filter_low: String,
    library_rev: u64,
    local_rev: u64,
    queue_sig: (u64, usize, usize, Option<String>),
}

#[derive(Debug, Default)]
struct PlViewCache {
    key: Option<PlViewCacheKey>,
    /// `None` = direct 1:1 indexing (zero extra allocation even for 1M+ tracks).
    /// `Some(indices)` = filtered row indices matching the active list filter.
    filtered_indices: Option<Vec<usize>>,
    total_rows: usize,
    total_secs: u32,
    is_placeholder: bool,
}

struct AstoriaController {
    audio: AudioEngine,
    spotify: SpotifyManager,
    media_controls: OsMediaControls,
    tokio_rt: Arc<tokio::runtime::Runtime>,
    bg_tx: Sender<BgEvent>,
    bg_rx: Receiver<BgEvent>,
    wake: HostWakeHandle,

    settings: AppSettings,
    persist_enabled: bool,
    settings_dirty_since: Option<Instant>,
    exit_after_ms: Option<u64>,
    need_default_skin_fetch: bool,

    active_source: ActiveSource,
    local_tracks: Vec<Track>,
    local_rev: u64,
    local_index: Option<usize>,
    last_local_finished_seq: u64,
    last_sp_finished_seq: u64,
    last_sp_feedback_seq: u64,
    last_sp_volume_seq: u64,
    last_local_volume_set_at: Option<Instant>,

    // Playback position tracking for smooth Pause/Stop parity and synced lyrics
    paused_position_secs: Option<f64>,
    stopped_by_user: bool,
    last_spotify_pos_secs: f64,
    last_spotify_pos_sync: Instant,

    // Classic Playlist view state
    active_tab: ClassicPlTab,
    breadcrumb: Option<String>,
    drill_playlist_id: Option<String>,
    global_search_text: String,
    list_filter_text: String,
    search_focused: bool,
    swallow_next_slash_char: bool,
    playlist_scroll: usize,
    playlist_selected: Option<usize>,
    pending_slam_to_current: bool,
    awaiting_queue_slam: bool,
    pending_autoplay_radio: bool,
    last_now_playing_uri: Option<String>,
    session_queue_prev: Vec<Track>,
    radio_chip_scroll: usize,
    pl_view_cache: PlViewCache,
    auto_loaded_liked: bool,
    auto_loaded_recent: bool,

    // Synced Lyrics state
    lyrics_scroll: usize,
    lyrics_manual_scroll_until: Option<Instant>,
    last_lyrics_track_uri: String,

    // 5th Dockable GEN.BMP Options drawer state
    options_state: OptionsWindowState,
    update_state: UpdateUiState,

    // Skin, EQ, local output & visual state
    cached_skins: Vec<PathBuf>,
    active_skin_name: String,
    output_devices: Vec<String>,
    default_output_device: Option<String>,
    active_output_device: Option<String>,
    pending_copy_jam_link: bool,
    remote_vol_override: Option<(String, u8, Instant)>,
    eq_preset_idx: usize,
    vis_mode: ClassicVisMode,
    status_flash: Option<(String, Instant)>,
    marquee_flash: Option<(String, Instant)>,

    // Active real .wsz context menu or utility dialog
    active_popup: Option<ActivePopup>,
    popup_anchor: Option<ScreenRect>,

    // Cached snapshots & SMTC state
    sp_snap: SpotifySnapshot,
    last_taskbar_state: WinTaskbarState,
    last_media_meta: Option<(String, String, String, u32, Option<String>)>,
    local_cover_path: Option<PathBuf>,
    local_cover_url: Option<String>,
    last_rendered_elapsed_secs: u32,
    last_rendered_local_state: PlayState,
    snapshot_dirty: bool,
    snapshot: EngineRenderSnapshot,
    should_quit: bool,
    keep_soloist_on_exit: bool,
}

impl AstoriaController {
    fn new(
        cli: CliOptions,
        settings: AppSettings,
        initial_skin_name: String,
        need_default_skin_fetch: bool,
    ) -> Self {
        let tokio_rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .max_blocking_threads(2)
                .thread_stack_size(512 * 1024)
                .thread_keep_alive(Duration::from_secs(5))
                .enable_all()
                .build()
                .expect("astoria background tokio runtime"),
        );

        let audio = AudioEngine::start();
        audio.set_volume(settings.volume);
        audio.set_balance(settings.balance);
        audio.set_mono(settings.mono);
        audio.set_normalize(settings.normalize);
        audio.set_eq(EqSettings {
            enabled: settings.eq_enabled,
            preamp_db: settings.eq_preamp_db,
            bands_db: settings.eq_bands_db,
        });
        if cli.exit_after_ms.is_none() {
            if let Some(ref dev) = settings.output_device {
                audio.set_output_device(Some(dev.clone()));
            }
        }
        let active_output_device = audio.active_output_device();

        let spotify = if cli.exit_after_ms.is_some() {
            SpotifyManager::start_with_config_offline(
                audio.shared_bus(),
                settings.quality,
                settings.normalize,
                settings.volume,
            )
        } else {
            SpotifyManager::start_with_config(
                audio.shared_bus(),
                settings.quality,
                settings.normalize,
                settings.volume,
            )
        };
        spotify.set_autoplay(settings.autoplay);

        let persist_enabled = cli.exit_after_ms.is_none();
        let keep_soloist_on_exit = cli.exit_after_ms.is_some();
        let media_controls = if cli.exit_after_ms.is_some() {
            OsMediaControls::disabled()
        } else {
            OsMediaControls::new(None)
        };

        let (bg_tx, bg_rx) = mpsc::channel();
        let sp_snap = spotify.snapshot();
        let cached_skins = discover_cached_skins();
        let now = Instant::now();
        let eq_preset_idx = detect_eq_preset_index(&settings.eq_bands_db);

        let mut app = Self {
            audio,
            spotify,
            media_controls,
            tokio_rt,
            bg_tx,
            bg_rx,
            wake: HostWakeHandle::noop(),
            settings,
            persist_enabled,
            settings_dirty_since: None,
            exit_after_ms: cli.exit_after_ms,
            need_default_skin_fetch,
            active_source: ActiveSource::Spotify,
            local_tracks: Vec::new(),
            local_rev: 0,
            local_index: None,
            last_local_finished_seq: 0,
            last_sp_finished_seq: 0,
            last_sp_feedback_seq: 0,
            last_sp_volume_seq: 0,
            last_local_volume_set_at: None,
            paused_position_secs: None,
            stopped_by_user: false,
            last_spotify_pos_secs: 0.0,
            last_spotify_pos_sync: now,
            active_tab: ClassicPlTab::Queue,
            breadcrumb: None,
            drill_playlist_id: None,
            global_search_text: String::new(),
            list_filter_text: String::new(),
            search_focused: false,
            swallow_next_slash_char: false,
            playlist_scroll: 0,
            playlist_selected: None,
            pending_slam_to_current: true,
            awaiting_queue_slam: false,
            pending_autoplay_radio: false,
            last_now_playing_uri: None,
            session_queue_prev: Vec::new(),
            radio_chip_scroll: 0,
            pl_view_cache: PlViewCache::default(),
            auto_loaded_liked: false,
            auto_loaded_recent: false,
            lyrics_scroll: 0,
            lyrics_manual_scroll_until: None,
            last_lyrics_track_uri: String::new(),
            options_state: OptionsWindowState::default(),
            update_state: UpdateUiState::Idle,
            cached_skins,
            active_skin_name: initial_skin_name,
            output_devices: Vec::new(),
            default_output_device: None,
            active_output_device,
            pending_copy_jam_link: false,
            remote_vol_override: None,
            eq_preset_idx,
            vis_mode: ClassicVisMode::Spectrum,
            status_flash: None,
            marquee_flash: None,
            active_popup: None,
            popup_anchor: None,
            sp_snap,
            last_taskbar_state: WinTaskbarState::default(),
            last_media_meta: None,
            local_cover_path: None,
            local_cover_url: None,
            last_rendered_elapsed_secs: 0,
            last_rendered_local_state: PlayState::Stopped,
            snapshot_dirty: true,
            snapshot: EngineRenderSnapshot::default(),
            should_quit: false,
            keep_soloist_on_exit,
        };
        if !cli.audio_paths.is_empty() {
            app.add_local_paths(cli.audio_paths, true);
        }
        app.rebuild_render_snapshot(None, None);
        app
    }

    fn spawn_update_check(&mut self, silent: bool) {
        if matches!(
            self.update_state,
            UpdateUiState::Checking | UpdateUiState::Downloading(_)
        ) {
            return;
        }
        if !silent {
            self.update_state = UpdateUiState::Checking;
        }
        let tx = self.bg_tx.clone();
        let wake = self.wake.clone();
        self.tokio_rt.spawn(async move {
            let result = updater::check_for_update().await;
            let _ = tx.send(BgEvent::UpdateCheckDone { silent, result });
            wake.wake();
        });
    }

    fn spawn_apply_update(&mut self) {
        let info = match &self.update_state {
            UpdateUiState::Available(info) => info.clone(),
            _ => return,
        };
        self.update_state = UpdateUiState::Downloading(info.version.clone());
        self.flash(format!("DOWNLOADING ASTORIA v{}...", info.version));
        let tx = self.bg_tx.clone();
        let wake = self.wake.clone();
        self.tokio_rt.spawn(async move {
            let result = updater::download_and_apply_update(&info).await;
            let _ = tx.send(BgEvent::UpdateApplyDone(result));
            wake.wake();
        });
    }

    fn is_global_search_bar(&self) -> bool {
        self.active_tab == ClassicPlTab::Search && self.breadcrumb.is_none()
    }

    fn has_radio_tab(&self) -> bool {
        !self.sp_snap.radio_tracks.is_empty() || self.sp_snap.radio_label.is_some()
    }

    fn mark_settings_dirty(&mut self) {
        if self.persist_enabled && self.settings_dirty_since.is_none() {
            self.settings_dirty_since = Some(Instant::now());
        }
    }

    fn flush_settings_if_needed(&mut self, force: bool) {
        if !self.persist_enabled {
            return;
        }
        let should_save = match self.settings_dirty_since {
            Some(since) => force || since.elapsed() >= Duration::from_millis(350),
            None => false,
        };
        if should_save {
            self.settings_dirty_since = None;
            let _ = self.settings.save();
        }
    }

    fn flash(&mut self, msg: impl Into<String>) {
        self.status_flash = Some((msg.into(), Instant::now() + Duration::from_secs(4)));
    }

    fn flash_marquee(&mut self, msg: impl Into<String>) {
        self.marquee_flash = Some((msg.into(), Instant::now() + Duration::from_millis(1500)));
    }

    fn active_main_marquee(&self, fallback: impl FnOnce(&Self) -> String) -> String {
        let now = Instant::now();
        if let Some((ref msg, until)) = self.marquee_flash {
            if now < until {
                return msg.clone();
            }
        }
        if let Some((ref msg, until)) = self.status_flash {
            if now < until {
                return msg.clone();
            }
        }
        fallback(self)
    }

    fn open_popup(
        &mut self,
        popup: ActivePopup,
        anchor: Option<ScreenRect>,
        ctx: &mut EngineContext,
    ) {
        self.active_popup = Some(popup);
        self.popup_anchor = anchor;
        ctx.request_popup_repaint();
    }

    fn close_popup(&mut self, ctx: &mut EngineContext) {
        if self.active_popup.is_some() {
            self.active_popup = None;
            self.popup_anchor = None;
            ctx.request_popup_repaint();
        }
    }

    fn refresh_output_devices(&mut self) {
        self.output_devices = self.audio.list_output_devices();
        self.default_output_device = self.audio.default_output_device_name();
        self.active_output_device = self.audio.active_output_device();
    }

    fn release_options_transient_buffers(&mut self) {
        if !self.options_state.museum_loading && !self.options_state.museum_results.is_empty() {
            self.options_state.museum_results.clear();
            self.options_state.museum_results.shrink_to_fit();
            self.options_state.museum_status = None;
            self.options_state.museum_scroll = 0;
        }
    }

    fn sync_options_tab_data(&mut self, tab: OptionsTab) {
        match tab {
            OptionsTab::Audio => self.refresh_output_devices(),
            OptionsTab::Spotify => {
                if matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. }) {
                    self.spotify.load_devices();
                }
            }
            OptionsTab::Skins => {
                self.cached_skins = discover_cached_skins();
            }
            OptionsTab::Display => {}
        }
    }

    fn adjust_remote_connect_volume(&mut self, delta: i16) {
        let Some(dev) = self
            .sp_snap
            .devices
            .iter()
            .find(|d| is_external_connect_device(d))
            .cloned()
        else {
            return;
        };
        let now = Instant::now();
        let ov = self
            .remote_vol_override
            .as_ref()
            .and_then(|(id, pct, until)| (now < *until).then_some((id.as_str(), *pct)));
        let cur = effective_device_volume(&dev, ov).unwrap_or(50) as i16;
        let next = (cur + delta).clamp(0, 100) as u8;
        self.remote_vol_override = Some((dev.id.clone(), next, now + Duration::from_secs(3)));
        self.spotify.set_device_volume(dev.id, next);
        self.flash(format!(
            "{} VOL: {}%",
            dev.name.to_ascii_uppercase(),
            next
        ));
    }

    fn open_options_on_tab(&mut self, tab: OptionsTab, ctx: &mut EngineContext) {
        if tab != OptionsTab::Skins {
            self.release_options_transient_buffers();
        }
        self.options_state.tab = tab;
        self.options_state.jam_link_focused = false;
        self.options_state.soloist_key_focused = false;
        self.options_state.museum_query_focused =
            tab == OptionsTab::Skins && self.options_state.skin_subtab == OptionsSkinSubtab::Museum;
        self.sync_options_tab_data(tab);
        ctx.set_options_visible(true);
        ctx.set_options_shaded(false);
        ctx.request_options_repaint();
    }

    fn anchor_point(pos: (i32, i32)) -> ScreenRect {
        ScreenRect::new(pos.0, pos.1, 0, 0)
    }

    fn now_playing_as_track(&self) -> Option<Track> {
        let np = self.sp_snap.now_playing.as_ref()?;
        Some(Track {
            id: np.uri.clone(),
            title: np.title.clone(),
            artist: np.artist.clone(),
            album: np.album.clone(),
            duration_secs: Some(np.duration_secs.round() as u32),
            provider: ProviderId::Spotify,
            source: TrackSource::RemoteUri {
                provider: ProviderId::Spotify,
                uri: np.uri.clone(),
            },
        })
    }

    fn apply_skin_from_path(&mut self, path: &Path, ctx: &mut EngineContext) {
        match WszSkin::from_path(path) {
            Ok(skin) => {
                let cached = cache_skin_file(path).unwrap_or_else(|_| path.to_path_buf());
                self.active_skin_name = skin.name.clone();
                self.settings.active_skin_path = Some(cached);
                self.settings.prefer_builtin_skin = false;
                self.cached_skins = discover_cached_skins();
                self.mark_settings_dirty();
                self.flash(format!("SKIN: {}", self.active_skin_name));
                ctx.set_skin(skin);
            }
            Err(e) => {
                self.flash(format!("SKIN ERROR: {e}"));
            }
        }
    }

    fn current_spotify_position_secs(&self) -> f64 {
        if self.stopped_by_user {
            return 0.0;
        }
        if let Some(p) = self.paused_position_secs {
            return p;
        }
        let base = self.last_spotify_pos_secs;
        let elapsed = if self.sp_snap.play_state == PlayState::Playing {
            self.last_spotify_pos_sync.elapsed().as_secs_f64()
        } else {
            0.0
        };
        let dur = self
            .sp_snap
            .now_playing
            .as_ref()
            .map_or(0.0, |np| np.duration_secs);
        let pos = base + elapsed;
        if dur > 0.0 {
            pos.min(dur)
        } else {
            pos
        }
    }

    fn current_win_taskbar_state(&self) -> WinTaskbarState {
        let is_playing = match self.active_source {
            ActiveSource::Spotify => {
                !self.stopped_by_user && self.sp_snap.play_state == PlayState::Playing
            }
            ActiveSource::Local => self.audio.snapshot().state == PlayState::Playing,
        };
        let sp_uri = self
            .sp_snap
            .now_playing
            .as_ref()
            .map(|n| n.uri.as_str())
            .filter(|u| !u.is_empty());
        let like_enabled = matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. })
            && sp_uri.is_some();
        let is_liked = sp_uri.is_some_and(|u| self.sp_snap.liked_uris.contains(u));
        WinTaskbarState {
            is_playing,
            is_liked,
            like_enabled,
        }
    }

    fn sync_win_taskbar(&mut self) {
        let st = self.current_win_taskbar_state();
        if st != self.last_taskbar_state {
            self.last_taskbar_state = st;
            win_taskbar::sync_state(st);
        }
    }

    fn sync_loopback_vis(&self) {
        let target_pid = if self.active_source == ActiveSource::Spotify
            && self.sp_snap.soloist_is_active
            && self.sp_snap.play_state == PlayState::Playing
            && !self.stopped_by_user
        {
            self.sp_snap.soloist_pid
        } else {
            None
        };
        if self.audio.external_vis_pid() != target_pid {
            self.audio.set_external_vis_pid(target_pid);
        }
        self.audio.set_external_vis_volume(self.settings.volume);
    }

    fn sync_os_media_controls(&mut self) {
        match self.active_source {
            ActiveSource::Spotify => {
                if self.local_cover_path.is_some() || self.local_cover_url.is_some() {
                    self.local_cover_path = None;
                    self.local_cover_url = None;
                }
                let Some(ref np) = self.sp_snap.now_playing else {
                    return;
                };
                let state = if self.stopped_by_user {
                    PlayState::Stopped
                } else if self.paused_position_secs.is_some()
                    || self.sp_snap.play_state == PlayState::Paused
                {
                    PlayState::Paused
                } else {
                    self.sp_snap.play_state
                };
                let dur = np.duration_secs;
                let dur_u32 = dur.round() as u32;
                let raw_cover = np.cover_url.as_deref();
                let meta_changed = match &self.last_media_meta {
                    Some((t, a, al, d, c)) => {
                        t != &np.title
                            || a != &np.artist
                            || al != &np.album
                            || *d != dur_u32
                            || c.as_deref() != raw_cover
                    }
                    None => true,
                };
                if meta_changed {
                    let cover_url = raw_cover.and_then(smtc_cover::normalize_remote_cover_url);
                    self.last_media_meta = Some((
                        np.title.clone(),
                        np.artist.clone(),
                        np.album.clone(),
                        dur_u32,
                        raw_cover.map(str::to_string),
                    ));
                    self.media_controls.set_metadata(&MediaTrackMeta {
                        title: np.title.clone(),
                        artist: np.artist.clone(),
                        album: np.album.clone(),
                        cover_url,
                        duration_secs: if dur > 0.0 { Some(dur) } else { None },
                    });
                }
                let pos = self.current_spotify_position_secs();
                self.media_controls.set_playback(state, Some(pos));
            }
            ActiveSource::Local => {
                let Some(idx) = self.local_index else {
                    return;
                };
                let Some(trk) = self.local_tracks.get(idx) else {
                    return;
                };
                if let Some(path) = trk.source.local_path() {
                    if self.local_cover_path.as_deref() != Some(path) {
                        let p = path.to_path_buf();
                        self.local_cover_path = Some(p.clone());
                        self.local_cover_url = None;
                        let tx = self.bg_tx.clone();
                        let wake = self.wake.clone();
                        self.tokio_rt.spawn_blocking(move || {
                            let cover_url = smtc_cover::extract_local_file_cover_url(&p);
                            let _ = tx.send(BgEvent::LocalCoverReady { path: p, cover_url });
                            wake.wake();
                        });
                    }
                }
                let asnap = self.audio.snapshot();
                let dur = asnap.duration_secs;
                let dur_u32 = dur.round() as u32;
                let cover_ref = self.local_cover_url.as_deref();
                let meta_changed = match &self.last_media_meta {
                    Some((t, a, al, d, c)) => {
                        t != &trk.title
                            || a != &trk.artist
                            || al != &trk.album
                            || *d != dur_u32
                            || c.as_deref() != cover_ref
                    }
                    None => true,
                };
                if meta_changed {
                    let cover_url = self.local_cover_url.clone();
                    self.last_media_meta = Some((
                        trk.title.clone(),
                        trk.artist.clone(),
                        trk.album.clone(),
                        dur_u32,
                        cover_url.clone(),
                    ));
                    self.media_controls.set_metadata(&MediaTrackMeta {
                        title: trk.title.clone(),
                        artist: trk.artist.clone(),
                        album: trk.album.clone(),
                        cover_url,
                        duration_secs: if dur > 0.0 { Some(dur) } else { None },
                    });
                }
                self.media_controls
                    .set_playback(asnap.state, Some(asnap.position_secs));
            }
        }
    }

    fn play_local_index(&mut self, idx: usize) {
        if let Some(trk) = self.local_tracks.get(idx) {
            if let Some(path) = trk.source.local_path() {
                self.active_source = ActiveSource::Local;
                self.local_index = Some(idx);
                self.playlist_selected = Some(idx);
                self.pending_slam_to_current = true;
                self.stopped_by_user = false;
                self.paused_position_secs = None;
                if self.sp_snap.play_state == PlayState::Playing {
                    self.spotify.pause();
                }
                self.audio.load_file(path.to_path_buf(), true);
            }
        }
    }

    fn add_local_paths(&mut self, paths: Vec<PathBuf>, auto_play: bool) {
        let mut added_first = None;
        for path in paths {
            if path.is_dir() {
                for trk in scan_local_folder(&path, 8) {
                    if added_first.is_none() {
                        added_first = Some(self.local_tracks.len());
                    }
                    self.local_tracks.push(trk);
                }
            } else if is_supported_audio_path(&path) {
                let trk = track_from_local_path(path);
                if added_first.is_none() {
                    added_first = Some(self.local_tracks.len());
                }
                self.local_tracks.push(trk);
            }
        }
        if auto_play {
            if let Some(idx) = added_first {
                self.play_local_index(idx);
            }
        }
        if added_first.is_some() {
            self.local_rev = self.local_rev.wrapping_add(1);
        }
    }

    fn play_spotify_track(&mut self, uri: String) {
        self.active_source = ActiveSource::Spotify;
        self.stopped_by_user = false;
        self.paused_position_secs = None;
        if self.audio.snapshot().state == PlayState::Playing {
            self.audio.stop();
        }
        self.spotify.play_uri(uri);
    }

    fn play_spotify_track_in_context(&mut self, context_uri: String, track_uri: String) {
        self.active_source = ActiveSource::Spotify;
        self.stopped_by_user = false;
        self.paused_position_secs = None;
        if self.audio.snapshot().state == PlayState::Playing {
            self.audio.stop();
        }
        self.spotify.play_track_in_context(context_uri, track_uri);
    }

    fn play_spotify_radio_from(&mut self, start_uri: String) {
        let uris: Vec<String> = self
            .sp_snap
            .radio_tracks
            .iter()
            .filter_map(|t| t.source.spotify_uri().map(str::to_string))
            .collect();
        if uris.is_empty() {
            self.play_spotify_track(start_uri);
            return;
        }
        self.active_source = ActiveSource::Spotify;
        self.stopped_by_user = false;
        self.paused_position_secs = None;
        if self.audio.snapshot().state == PlayState::Playing {
            self.audio.stop();
        }
        let ctx_uri = self
            .sp_snap
            .radio_playlist_uri
            .clone()
            .unwrap_or_else(|| {
                format!(
                    "spotify:station:track:{}",
                    start_uri.trim_start_matches("spotify:track:")
                )
            });
        self.spotify.play_track_list(ctx_uri, uris, start_uri);
    }

    fn start_song_radio_for(&mut self, uri: String, title: String, autoplay: bool) {
        self.active_tab = ClassicPlTab::Radio;
        self.breadcrumb = None;
        self.drill_playlist_id = None;
        self.list_filter_text.clear();
        self.playlist_scroll = 0;
        self.playlist_selected = None;
        self.radio_chip_scroll = 0;
        self.pending_slam_to_current = true;
        self.pending_autoplay_radio = autoplay;
        self.spotify.start_track_radio(uri, title);
    }

    fn activate_playlist_row(&mut self, idx: usize, ctx: &mut EngineContext) {
        let Some(target) = self.resolve_pl_row_target(idx) else {
            return;
        };
        self.playlist_selected = Some(idx);
        match target {
            PlRowTarget::SpotifyTrack {
                track,
                context_uri,
                is_radio,
                ..
            } => {
                if let Some(uri) = track.source.spotify_uri() {
                    if is_radio {
                        self.play_spotify_radio_from(uri.to_string());
                    } else if let Some(ctx_uri) = context_uri {
                        self.play_spotify_track_in_context(ctx_uri, uri.to_string());
                    } else {
                        self.play_spotify_track(uri.to_string());
                    }
                }
            }
            PlRowTarget::LocalTrack(li) => self.play_local_index(li),
            PlRowTarget::SpotifyPlaylist { id, name } => {
                self.breadcrumb = Some(name.clone());
                self.drill_playlist_id = Some(id.clone());
                self.list_filter_text.clear();
                self.playlist_scroll = 0;
                self.playlist_selected = None;
                self.pending_slam_to_current = true;
                self.spotify.load_playlist_tracks(id, name);
            }
            PlRowTarget::StartDj => {
                self.active_source = ActiveSource::Spotify;
                self.stopped_by_user = false;
                self.paused_position_secs = None;
                self.spotify.start_dj();
            }
            PlRowTarget::DjNextVibe => {
                self.active_source = ActiveSource::Spotify;
                self.stopped_by_user = false;
                self.paused_position_secs = None;
                self.spotify.dj_switch_vibe();
                self.flash("AI DJ: SWITCHING VIBE...");
            }
            PlRowTarget::RefreshDevices => {
                self.spotify.load_devices();
                self.flash("REFRESHING CONNECT DEVICES...");
            }
            PlRowTarget::SpotifyDevice { id, name } => {
                self.active_source = ActiveSource::Spotify;
                self.spotify.transfer_playback(id);
                self.flash(format!("TRANSFERRING TO {name}"));
            }
            PlRowTarget::SignInSpotify => self.spotify.sign_in_oauth(),
            PlRowTarget::OpenSoloistSetup => {
                self.open_options_on_tab(OptionsTab::Spotify, ctx);
            }
            PlRowTarget::OpenLocalFiles => {
                if let Some(files) = rfd::FileDialog::new()
                    .add_filter("Audio Files", AUDIO_PICKER_EXTS)
                    .pick_files()
                {
                    self.add_local_paths(files, true);
                }
            }
            PlRowTarget::InfoOnly => {}
        }
    }

    fn cmd_play(&mut self) {
        match self.active_source {
            ActiveSource::Spotify => {
                if self.stopped_by_user {
                    self.stopped_by_user = false;
                    self.paused_position_secs = None;
                    if let Some(uri) = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone()) {
                        self.spotify.play_uri(uri);
                    } else {
                        self.spotify.play();
                    }
                } else {
                    self.paused_position_secs = None;
                    self.spotify.play();
                }
            }
            ActiveSource::Local => {
                let asnap = self.audio.snapshot();
                if asnap.state == PlayState::Stopped {
                    if let Some(idx) = self
                        .local_index
                        .or_else(|| (!self.local_tracks.is_empty()).then_some(0))
                    {
                        self.play_local_index(idx);
                    }
                } else {
                    self.audio.play();
                }
            }
        }
    }

    fn cmd_pause(&mut self) {
        match self.active_source {
            ActiveSource::Spotify => {
                if self.sp_snap.play_state == PlayState::Playing && !self.stopped_by_user {
                    let cur_pos = self.current_spotify_position_secs();
                    self.paused_position_secs = Some(cur_pos);
                    self.spotify.pause();
                } else if !self.stopped_by_user {
                    self.paused_position_secs = None;
                    self.spotify.play();
                }
            }
            ActiveSource::Local => {
                let st = self.audio.snapshot().state;
                if st == PlayState::Playing {
                    self.audio.pause();
                } else if st == PlayState::Paused {
                    self.audio.play();
                }
            }
        }
    }

    fn cmd_stop(&mut self) {
        match self.active_source {
            ActiveSource::Spotify => {
                self.stopped_by_user = true;
                self.paused_position_secs = None;
                self.last_spotify_pos_secs = 0.0;
                self.spotify.stop();
            }
            ActiveSource::Local => {
                self.audio.stop();
            }
        }
    }

    fn cmd_next(&mut self) {
        match self.active_source {
            ActiveSource::Spotify => {
                self.stopped_by_user = false;
                self.paused_position_secs = None;
                self.pending_slam_to_current = true;
                self.spotify.next_connect();
            }
            ActiveSource::Local => {
                if self.local_tracks.is_empty() {
                    return;
                }
                let next_idx = match self.local_index {
                    Some(i) if i + 1 < self.local_tracks.len() => i + 1,
                    _ => 0,
                };
                self.play_local_index(next_idx);
            }
        }
    }

    fn cmd_prev(&mut self) {
        match self.active_source {
            ActiveSource::Spotify => {
                self.stopped_by_user = false;
                self.paused_position_secs = None;
                self.pending_slam_to_current = true;
                self.spotify.prev_connect();
            }
            ActiveSource::Local => {
                if self.local_tracks.is_empty() {
                    return;
                }
                let prev_idx = match self.local_index {
                    Some(i) if i > 0 => i - 1,
                    _ => self.local_tracks.len() - 1,
                };
                self.play_local_index(prev_idx);
            }
        }
    }

    fn cmd_seek_frac(&mut self, frac: f32) {
        let f = frac.clamp(0.0, 1.0) as f64;
        match self.active_source {
            ActiveSource::Spotify => {
                let dur = self
                    .sp_snap
                    .now_playing
                    .as_ref()
                    .map_or(0.0, |n| n.duration_secs);
                if dur > 0.0 {
                    let target = dur * f;
                    self.stopped_by_user = false;
                    self.last_spotify_pos_secs = target;
                    self.last_spotify_pos_sync = Instant::now();
                    if self.paused_position_secs.is_some() {
                        self.paused_position_secs = Some(target);
                    }
                    self.spotify.seek_secs(target);
                }
            }
            ActiveSource::Local => {
                let dur = self.audio.snapshot().duration_secs;
                if dur > 0.0 {
                    self.audio.seek(dur * f);
                }
            }
        }
    }

    fn cmd_set_volume(&mut self, vol: f32) {
        let v = vol.clamp(0.0, 1.0);
        self.settings.volume = v;
        self.last_local_volume_set_at = Some(Instant::now());
        self.audio.set_volume(v);
        self.audio.set_external_vis_volume(v);
        self.spotify.set_volume(v);
        self.flash_marquee(format!("VOLUME: {}%", (v * 100.0).round() as u8));
        self.mark_settings_dirty();
    }

    fn cmd_set_shuffle_mode(&mut self, shuffle: bool, smart: bool) {
        self.settings.shuffle = shuffle || smart;
        self.settings.smart_shuffle = smart;
        self.spotify.set_shuffle_mode(self.settings.shuffle, smart);
        self.mark_settings_dirty();
        self.flash(if smart {
            "SMART SHUFFLE"
        } else if self.settings.shuffle {
            "SHUFFLE: ON"
        } else {
            "SHUFFLE: OFF"
        });
    }

    fn cmd_cycle_shuffle(&mut self) {
        let (next_shuf, next_smart) = match (self.settings.shuffle, self.settings.smart_shuffle) {
            (false, _) => (true, false),
            (true, false) => (true, true),
            (true, true) => (false, false),
        };
        self.cmd_set_shuffle_mode(next_shuf, next_smart);
    }

    fn cmd_set_repeat_mode(&mut self, repeat_all: bool, repeat_one: bool) {
        self.settings.repeat = repeat_all && !repeat_one;
        self.settings.repeat_track = repeat_one;
        self.spotify.set_repeat(self.settings.repeat, repeat_one);
        self.mark_settings_dirty();
        self.flash(if repeat_one {
            "REPEAT: ONE"
        } else if self.settings.repeat {
            "REPEAT: ALL"
        } else {
            "REPEAT: OFF"
        });
    }

    fn cmd_cycle_repeat(&mut self) {
        let (next_all, next_one) = match (self.settings.repeat, self.settings.repeat_track) {
            (false, false) => (true, false),
            (true, false) => (false, true),
            _ => (false, false),
        };
        self.cmd_set_repeat_mode(next_all, next_one);
    }

    fn playlist_name_for_id(&self, pid: &str) -> String {
        self.sp_snap
            .playlists
            .iter()
            .find(|p| p.id == pid)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "PLAYLIST".to_string())
    }

    fn cmd_toggle_like_now_playing(&mut self) {
        if let Some(np) = self.sp_snap.now_playing.clone() {
            let was_liked = self.sp_snap.liked_uris.contains(&np.uri);
            self.spotify.toggle_saved_track(np.uri);
            self.flash(if was_liked {
                format!("- REMOVED FROM LIKED: {}", np.title)
            } else {
                format!("+ SAVED TO LIKED: {}", np.title)
            });
        }
    }

    fn cmd_apply_eq_preset(&mut self, idx: usize) {
        if let Some((name, bands)) = EQ_PRESETS.get(idx) {
            self.eq_preset_idx = idx;
            self.settings.eq_bands_db = *bands;
            if idx != 0 {
                self.settings.eq_enabled = true;
            }
            self.push_eq();
            self.mark_settings_dirty();
            self.flash(format!("EQ PRESET: {name}"));
        }
    }

    fn cmd_cycle_eq_preset(&mut self) {
        let next = (self.eq_preset_idx + 1) % EQ_PRESETS.len();
        self.cmd_apply_eq_preset(next);
    }

    fn push_eq(&self) {
        self.audio.set_eq(EqSettings {
            enabled: self.settings.eq_enabled,
            preamp_db: self.settings.eq_preamp_db,
            bands_db: self.settings.eq_bands_db,
        });
    }

    fn trigger_hotswap_reload(&mut self) -> bool {
        self.flush_settings_if_needed(true);
        let Some(exe) = resolve_hotswap_exe_path() else {
            self.flash("HOT-SWAP FAILED: EXE PATH NOT FOUND");
            return false;
        };
        match std::process::Command::new(&exe).spawn() {
            Ok(_) => {
                win_taskbar::detach();
                self.keep_soloist_on_exit = true;
                self.should_quit = true;
                true
            }
            Err(e) => {
                self.flash(format!("HOT-SWAP FAILED: {e}"));
                false
            }
        }
    }

    fn spawn_museum_search(&mut self, query: String) {
        let tx = self.bg_tx.clone();
        let wake = self.wake.clone();
        self.options_state.museum_loading = true;
        self.options_state.museum_status = Some("Searching Archive.org...".to_string());
        self.tokio_rt.spawn(async move {
            let res = skin_museum::search_museum(query).await;
            let _ = tx.send(BgEvent::MuseumSearchDone(res));
            wake.wake();
        });
    }

    fn spawn_museum_download(&mut self, identifier: String, title: String) {
        let tx = self.bg_tx.clone();
        let wake = self.wake.clone();
        self.options_state.museum_status = Some(format!("Downloading {title}..."));
        self.tokio_rt.spawn(async move {
            let res = skin_museum::download_museum_skin(identifier, title).await;
            let _ = tx.send(BgEvent::MuseumDownloadDone(res));
            wake.wake();
        });
    }

    fn select_pl_tab(&mut self, tab: ClassicPlTab) {
        self.active_tab = tab;
        self.breadcrumb = None;
        self.drill_playlist_id = None;
        self.playlist_scroll = 0;
        self.playlist_selected = None;
        self.pending_slam_to_current = matches!(
            tab,
            ClassicPlTab::Queue | ClassicPlTab::Liked | ClassicPlTab::Recent | ClassicPlTab::Radio
        );
        if tab == ClassicPlTab::Search {
            self.search_focused = true;
        }
        let connected = matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. });
        if connected {
            match tab {
                ClassicPlTab::Queue => self.spotify.refresh_queue(),
                ClassicPlTab::Search => {}
                ClassicPlTab::Playlists => {
                    if self.sp_snap.playlists.is_empty() {
                        self.spotify.refresh_playlists();
                    }
                }
                ClassicPlTab::Liked => {
                    if !self.auto_loaded_liked || self.sp_snap.liked_tracks.is_empty() {
                        self.auto_loaded_liked = true;
                        self.spotify.load_liked_songs();
                    }
                }
                ClassicPlTab::Recent => {
                    self.auto_loaded_recent = true;
                    self.spotify.load_recently_played();
                }
                ClassicPlTab::Radio => {}
                ClassicPlTab::Devices => self.spotify.load_devices(),
                ClassicPlTab::Dj => {}
            }
        }
    }

    fn submit_global_spotify_search(&mut self, query: String) {
        let q = query.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.global_search_text = q.clone();
        self.active_tab = ClassicPlTab::Search;
        self.breadcrumb = None;
        self.drill_playlist_id = None;
        self.search_focused = false;
        self.playlist_scroll = 0;
        self.playlist_selected = None;
        if matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. }) {
            self.spotify.search(q);
        } else {
            self.flash("SIGN IN TO SPOTIFY TO SEARCH");
        }
    }

    fn has_visible_radio_chips(&self) -> bool {
        self.breadcrumb.is_none()
            && self.active_tab == ClassicPlTab::Radio
            && !self.sp_snap.radio_chips.is_empty()
    }

    fn build_radio_chip_entries(&self) -> (Vec<ClassicRadioChip>, Vec<String>) {
        if self.sp_snap.radio_chips.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let mut chips = Vec::with_capacity(self.sp_snap.radio_chips.len() + 1);
        let mut signals = Vec::with_capacity(self.sp_snap.radio_chips.len() + 1);
        let mut any_selected = false;
        for c in &self.sp_snap.radio_chips {
            if c.selected {
                any_selected = true;
            }
            chips.push(ClassicRadioChip {
                label: c.label.clone(),
                selected: c.selected,
            });
            signals.push(c.signal_id.clone());
        }
        if any_selected && self.sp_snap.radio_has_reset {
            chips.push(ClassicRadioChip {
                label: "Reset".to_string(),
                selected: false,
            });
            signals.push("session-control-reset".to_string());
        }
        (chips, signals)
    }

    fn pl_active_filter_low(&self) -> String {
        if self.is_global_search_bar() {
            String::new()
        } else {
            self.list_filter_text.trim().to_ascii_lowercase()
        }
    }

    fn queue_prev_slice(&self) -> &[Track] {
        if !self.sp_snap.queue_previous.is_empty() {
            &self.sp_snap.queue_previous
        } else {
            &self.session_queue_prev
        }
    }

    fn queue_spotify_len(&self) -> usize {
        let prev = self.queue_prev_slice().len();
        let np = usize::from(self.sp_snap.now_playing.is_some());
        prev + np + self.sp_snap.queue_upcoming.len()
    }

    fn queue_spotify_track_at(&self, raw_idx: usize) -> Option<(Track, bool)> {
        let prev = self.queue_prev_slice();
        if raw_idx < prev.len() {
            return Some((prev[raw_idx].clone(), false));
        }
        let rem = raw_idx - prev.len();
        if let Some(np) = self.now_playing_as_track() {
            if rem == 0 {
                return Some((np, true));
            }
            return self
                .sp_snap
                .queue_upcoming
                .get(rem - 1)
                .cloned()
                .map(|t| (t, false));
        }
        self.sp_snap
            .queue_upcoming
            .get(rem)
            .cloned()
            .map(|t| (t, false))
    }

    fn track_matches_filter(trk: &Track, filter_low: &str) -> bool {
        if filter_low.is_empty() {
            return true;
        }
        if trk.title.to_ascii_lowercase().contains(filter_low)
            || trk.artist.to_ascii_lowercase().contains(filter_low)
            || trk.album.to_ascii_lowercase().contains(filter_low)
        {
            return true;
        }
        format!("{} - {}", trk.artist, trk.title)
            .to_ascii_lowercase()
            .contains(filter_low)
    }

    fn format_spotify_track_row(&self, trk: &Track, is_cur: bool) -> ClassicTrackRow {
        let liked_mark = trk
            .source
            .spotify_uri()
            .is_some_and(|u| self.sp_snap.liked_uris.contains(u));
        let label = if liked_mark {
            format!("* {} - {}", trk.artist, trk.title)
        } else {
            format!("{} - {}", trk.artist, trk.title)
        };
        ClassicTrackRow {
            label,
            duration_text: trk.duration_secs.map(fmt_mmss).unwrap_or_default(),
            is_current: is_cur,
        }
    }

    fn current_view_key(&self) -> PlViewCacheKey {
        let connected = matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. });
        let queue_sig = if self.breadcrumb.is_none() && self.active_tab == ClassicPlTab::Queue {
            (
                self.sp_snap.queue_rev,
                self.queue_prev_slice().len(),
                self.sp_snap.queue_upcoming.len(),
                self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone()),
            )
        } else {
            (0, 0, 0, None)
        };
        PlViewCacheKey {
            connected,
            active_source: self.active_source,
            active_tab: self.active_tab,
            breadcrumb: self.breadcrumb.clone(),
            drill_playlist_id: self.drill_playlist_id.clone(),
            filter_low: self.pl_active_filter_low(),
            library_rev: self.sp_snap.library_rev,
            local_rev: self.local_rev,
            queue_sig,
        }
    }

    /// Recomputes the lightweight Playlist view index (`total_rows`, `total_secs`, and optional
    /// filtered row indices) ONLY when the active tab, filter, or library revision changes.
    /// For unfiltered 100k - 1M+ track lists, `filtered_indices` stays `None` (0 extra allocation).
    fn ensure_pl_view_cache(&mut self) {
        let key = self.current_view_key();
        if self.pl_view_cache.key.as_ref() == Some(&key) {
            return;
        }
        let connected = key.connected;
        let filter_low = &key.filter_low;

        let index_tracks = |tracks: &[Track], filter_low: &str| -> (Option<Vec<usize>>, usize, u32, bool) {
            if filter_low.is_empty() {
                let total_secs = tracks
                    .iter()
                    .fold(0u32, |acc, t| acc.saturating_add(t.duration_secs.unwrap_or(0)));
                let empty = tracks.is_empty();
                (None, if empty { 1 } else { tracks.len() }, total_secs, empty)
            } else {
                let mut indices = Vec::new();
                let mut total_secs = 0u32;
                for (i, trk) in tracks.iter().enumerate() {
                    if Self::track_matches_filter(trk, filter_low) {
                        indices.push(i);
                        total_secs = total_secs.saturating_add(trk.duration_secs.unwrap_or(0));
                    }
                }
                let empty = indices.is_empty();
                let count = if empty { 1 } else { indices.len() };
                (Some(indices), count, total_secs, empty)
            }
        };

        let (filtered_indices, total_rows, total_secs, is_placeholder) =
            if self.breadcrumb.is_some() {
                index_tracks(&self.sp_snap.active_tracks, filter_low)
            } else {
                match self.active_tab {
                    ClassicPlTab::Queue => {
                        if self.active_source == ActiveSource::Local && !self.local_tracks.is_empty() {
                            index_tracks(&self.local_tracks, filter_low)
                        } else if !connected {
                            (None, 3, 0, false)
                        } else {
                            let qlen = self.queue_spotify_len();
                            if filter_low.is_empty() {
                                let mut total_secs = 0u32;
                                for i in 0..qlen {
                                    if let Some((trk, _)) = self.queue_spotify_track_at(i) {
                                        total_secs = total_secs
                                            .saturating_add(trk.duration_secs.unwrap_or(0));
                                    }
                                }
                                let empty = qlen == 0;
                                (None, if empty { 1 } else { qlen }, total_secs, empty)
                            } else {
                                let mut indices = Vec::new();
                                let mut total_secs = 0u32;
                                for i in 0..qlen {
                                    if let Some((trk, _)) = self.queue_spotify_track_at(i) {
                                        if Self::track_matches_filter(&trk, filter_low) {
                                            indices.push(i);
                                            total_secs = total_secs
                                                .saturating_add(trk.duration_secs.unwrap_or(0));
                                        }
                                    }
                                }
                                let empty = indices.is_empty();
                                let count = if empty { 1 } else { indices.len() };
                                (Some(indices), count, total_secs, empty)
                            }
                        }
                    }
                    ClassicPlTab::Search => {
                        if !connected {
                            (None, 1, 0, false)
                        } else {
                            index_tracks(&self.sp_snap.search_results, "")
                        }
                    }
                    ClassicPlTab::Playlists => {
                        if !connected {
                            (None, 1, 0, false)
                        } else if filter_low.is_empty() {
                            let empty = self.sp_snap.playlists.is_empty();
                            (None, if empty { 1 } else { self.sp_snap.playlists.len() }, 0, empty)
                        } else {
                            let indices: Vec<usize> = self
                                .sp_snap
                                .playlists
                                .iter()
                                .enumerate()
                                .filter(|(_, pl)| {
                                    pl.name.to_ascii_lowercase().contains(filter_low)
                                        || pl.owner.to_ascii_lowercase().contains(filter_low)
                                })
                                .map(|(i, _)| i)
                                .collect();
                            let empty = indices.is_empty();
                            let count = if empty { 1 } else { indices.len() };
                            (Some(indices), count, 0, empty)
                        }
                    }
                    ClassicPlTab::Liked => {
                        if !connected {
                            (None, 1, 0, false)
                        } else {
                            index_tracks(&self.sp_snap.liked_tracks, filter_low)
                        }
                    }
                    ClassicPlTab::Recent => {
                        if !connected {
                            (None, 1, 0, false)
                        } else {
                            index_tracks(&self.sp_snap.recent_tracks, filter_low)
                        }
                    }
                    ClassicPlTab::Radio => {
                        if !connected {
                            (None, 1, 0, false)
                        } else {
                            index_tracks(&self.sp_snap.radio_tracks, filter_low)
                        }
                    }
                    ClassicPlTab::Dj => {
                        if !connected {
                            (None, 1, 0, false)
                        } else {
                            let count = if self.sp_snap.now_playing.is_some() { 3 } else { 2 };
                            (None, count, 0, false)
                        }
                    }
                    ClassicPlTab::Devices => {
                        if !connected {
                            (None, 1, 0, false)
                        } else if filter_low.is_empty() {
                            (None, 1 + self.sp_snap.devices.len(), 0, false)
                        } else {
                            let mut indices = vec![0usize];
                            for (i, dev) in self.sp_snap.devices.iter().enumerate() {
                                if dev.name.to_ascii_lowercase().contains(filter_low) {
                                    indices.push(i + 1);
                                }
                            }
                            let count = indices.len();
                            (Some(indices), count, 0, false)
                        }
                    }
                }
            };

        self.pl_view_cache = PlViewCache {
            key: Some(key),
            filtered_indices,
            total_rows,
            total_secs,
            is_placeholder,
        };
    }

    #[inline]
    fn raw_index_for_logical(&self, logical_idx: usize) -> Option<usize> {
        if self.pl_view_cache.is_placeholder {
            return None;
        }
        match &self.pl_view_cache.filtered_indices {
            Some(indices) => indices.get(logical_idx).copied(),
            None => (logical_idx < self.pl_view_cache.total_rows).then_some(logical_idx),
        }
    }

    fn placeholder_row_message(&self) -> String {
        let filter = self.list_filter_text.trim();
        if self.breadcrumb.is_some() {
            if !filter.is_empty() {
                return format!("NO MATCHES FOR \"{filter}\"");
            }
            if self.sp_snap.active_playlist_loading && self.sp_snap.active_playlist_total_count > 0 {
                return format!(
                    "LOADING PLAYLIST ({} TRACKS)...",
                    self.sp_snap.active_playlist_total_count
                );
            }
            return self
                .sp_snap
                .busy_message
                .clone()
                .unwrap_or_else(|| "NO TRACKS FOUND".to_string());
        }
        match self.active_tab {
            ClassicPlTab::Queue => {
                if !filter.is_empty() {
                    format!("NO QUEUE MATCHES FOR \"{filter}\"")
                } else {
                    "QUEUE EMPTY - PICK A PLAYLIST OR USE SEARCH TAB".to_string()
                }
            }
            ClassicPlTab::Search => {
                if let Some(ref busy) = self.sp_snap.busy_message {
                    busy.clone()
                } else if !self.sp_snap.search_query.is_empty() {
                    format!("NO SPOTIFY RESULTS FOR \"{}\"", self.sp_snap.search_query)
                } else {
                    "TYPE BELOW + ENTER OR GO TO SEARCH SPOTIFY".to_string()
                }
            }
            ClassicPlTab::Playlists => {
                if !filter.is_empty() {
                    format!("NO PLAYLISTS MATCH \"{filter}\"")
                } else {
                    self.sp_snap
                        .busy_message
                        .clone()
                        .unwrap_or_else(|| "LOADING PLAYLISTS...".to_string())
                }
            }
            ClassicPlTab::Liked => {
                if !filter.is_empty() {
                    format!("NO LIKED MATCHES FOR \"{filter}\"")
                } else if self.sp_snap.liked_loading && self.sp_snap.liked_total_count > 0 {
                    format!("LOADING LIKED SONGS ({})...", self.sp_snap.liked_total_count)
                } else if self.sp_snap.liked_loading {
                    "LOADING LIKED SONGS...".to_string()
                } else {
                    self.sp_snap
                        .busy_message
                        .clone()
                        .unwrap_or_else(|| "NO LIKED SONGS FOUND".to_string())
                }
            }
            ClassicPlTab::Recent => {
                if !filter.is_empty() {
                    format!("NO RECENT MATCHES FOR \"{filter}\"")
                } else {
                    self.sp_snap
                        .busy_message
                        .clone()
                        .unwrap_or_else(|| "LOADING RECENTLY PLAYED...".to_string())
                }
            }
            ClassicPlTab::Radio => {
                if !filter.is_empty() {
                    format!("NO RADIO MATCHES FOR \"{filter}\"")
                } else {
                    self.sp_snap
                        .busy_message
                        .clone()
                        .or_else(|| self.sp_snap.radio_label.clone())
                        .unwrap_or_else(|| "LOADING SONG RADIO...".to_string())
                }
            }
            ClassicPlTab::Dj | ClassicPlTab::Devices => "READY".to_string(),
        }
    }

    /// Builds ONLY the visible window (`start..start+count`) in O(visible_rows) time so
    /// scrolling across 100k - 1M+ tracks stays locked at 60 fps with negligible CPU.
    fn build_pl_window_rows(&self, start: usize, count: usize) -> Vec<ClassicTrackRow> {
        let total = self.pl_view_cache.total_rows;
        if total == 0 || count == 0 || start >= total {
            return Vec::new();
        }
        if self.pl_view_cache.is_placeholder {
            if start == 0 {
                return vec![ClassicTrackRow {
                    label: self.placeholder_row_message(),
                    duration_text: String::new(),
                    is_current: false,
                }];
            }
            return Vec::new();
        }

        let connected = matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. });
        let cur_sp_uri = self.sp_snap.now_playing.as_ref().map(|n| n.uri.as_str());
        let end = (start + count).min(total);
        let mut out = Vec::with_capacity(end - start);

        for logical_idx in start..end {
            let Some(raw_idx) = self.raw_index_for_logical(logical_idx) else {
                break;
            };
            if self.breadcrumb.is_some() {
                if let Some(trk) = self.sp_snap.active_tracks.get(raw_idx) {
                    let is_cur = cur_sp_uri.is_some() && trk.source.spotify_uri() == cur_sp_uri;
                    out.push(self.format_spotify_track_row(trk, is_cur));
                }
                continue;
            }
            match self.active_tab {
                ClassicPlTab::Queue => {
                    if self.active_source == ActiveSource::Local && !self.local_tracks.is_empty() {
                        if let Some(trk) = self.local_tracks.get(raw_idx) {
                            out.push(ClassicTrackRow {
                                label: format!("{} - {}", trk.artist, trk.title),
                                duration_text: trk.duration_secs.map(fmt_mmss).unwrap_or_default(),
                                is_current: self.local_index == Some(raw_idx),
                            });
                        }
                    } else if !connected {
                        let (lbl, dur, cur) = match raw_idx {
                            0 => ("SIGN IN TO SPOTIFY PREMIUM", "CLICK", true),
                            1 => ("SETUP OFFICIAL SOLOIST (LOSSLESS FLAC)", "24-BIT", false),
                            _ => ("OPEN LOCAL AUDIO FILES (FLAC/MP3/WAV)", "LOCAL", false),
                        };
                        out.push(ClassicTrackRow {
                            label: lbl.to_string(),
                            duration_text: dur.to_string(),
                            is_current: cur,
                        });
                    } else if let Some((trk, is_cur)) = self.queue_spotify_track_at(raw_idx) {
                        out.push(self.format_spotify_track_row(&trk, is_cur));
                    }
                }
                ClassicPlTab::Search => {
                    if !connected {
                        out.push(ClassicTrackRow {
                            label: "SIGN IN TO SPOTIFY TO SEARCH CATALOG".to_string(),
                            duration_text: "CLICK".to_string(),
                            is_current: true,
                        });
                    } else if let Some(trk) = self.sp_snap.search_results.get(raw_idx) {
                        let is_cur = cur_sp_uri.is_some() && trk.source.spotify_uri() == cur_sp_uri;
                        out.push(self.format_spotify_track_row(trk, is_cur));
                    }
                }
                ClassicPlTab::Playlists => {
                    if !connected {
                        out.push(ClassicTrackRow {
                            label: "SIGN IN TO SPOTIFY TO VIEW PLAYLISTS".to_string(),
                            duration_text: "CLICK".to_string(),
                            is_current: true,
                        });
                    } else if let Some(pl) = self.sp_snap.playlists.get(raw_idx) {
                        out.push(ClassicTrackRow {
                            label: pl.name.clone(),
                            duration_text: format!("{} TRK", pl.track_count),
                            is_current: self
                                .sp_snap
                                .context_uri
                                .as_deref()
                                .is_some_and(|c| c.ends_with(&pl.id)),
                        });
                    }
                }
                ClassicPlTab::Liked => {
                    if !connected {
                        out.push(ClassicTrackRow {
                            label: "SIGN IN TO SPOTIFY FIRST".to_string(),
                            duration_text: "CLICK".to_string(),
                            is_current: true,
                        });
                    } else if let Some(trk) = self.sp_snap.liked_tracks.get(raw_idx) {
                        let is_cur = cur_sp_uri.is_some() && trk.source.spotify_uri() == cur_sp_uri;
                        out.push(self.format_spotify_track_row(trk, is_cur));
                    }
                }
                ClassicPlTab::Recent => {
                    if !connected {
                        out.push(ClassicTrackRow {
                            label: "SIGN IN TO SPOTIFY FIRST".to_string(),
                            duration_text: "CLICK".to_string(),
                            is_current: true,
                        });
                    } else if let Some(trk) = self.sp_snap.recent_tracks.get(raw_idx) {
                        let is_cur = cur_sp_uri.is_some() && trk.source.spotify_uri() == cur_sp_uri;
                        out.push(self.format_spotify_track_row(trk, is_cur));
                    }
                }
                ClassicPlTab::Radio => {
                    if !connected {
                        out.push(ClassicTrackRow {
                            label: "SIGN IN TO SPOTIFY FOR SONG RADIO".to_string(),
                            duration_text: "CLICK".to_string(),
                            is_current: true,
                        });
                    } else if let Some(trk) = self.sp_snap.radio_tracks.get(raw_idx) {
                        let is_cur = cur_sp_uri.is_some() && trk.source.spotify_uri() == cur_sp_uri;
                        out.push(self.format_spotify_track_row(trk, is_cur));
                    }
                }
                ClassicPlTab::Dj => {
                    if !connected {
                        out.push(ClassicTrackRow {
                            label: "SIGN IN TO SPOTIFY FOR AI DJ (DJ X)".to_string(),
                            duration_text: "CLICK".to_string(),
                            is_current: true,
                        });
                    } else {
                        match raw_idx {
                            0 => out.push(ClassicTrackRow {
                                label: if self.sp_snap.is_dj_active {
                                    "SPOTIFY AI DJ (DJ X) - ACTIVE"
                                } else {
                                    "START SPOTIFY AI DJ (DJ X)"
                                }
                                .to_string(),
                                duration_text: "PLAY".to_string(),
                                is_current: self.sp_snap.is_dj_active,
                            }),
                            1 => out.push(ClassicTrackRow {
                                label: "SWITCH VIBE / NEXT DJ MIX".to_string(),
                                duration_text: "NEXT".to_string(),
                                is_current: false,
                            }),
                            _ => {
                                if let Some(ref np) = self.sp_snap.now_playing {
                                    out.push(ClassicTrackRow {
                                        label: format!("NOW: {} - {}", np.artist, np.title),
                                        duration_text: fmt_mmss(np.duration_secs.round() as u32),
                                        is_current: false,
                                    });
                                }
                            }
                        }
                    }
                }
                ClassicPlTab::Devices => {
                    if !connected {
                        out.push(ClassicTrackRow {
                            label: "SIGN IN TO SPOTIFY FOR CONNECT DEVICES".to_string(),
                            duration_text: "CLICK".to_string(),
                            is_current: true,
                        });
                    } else if raw_idx == 0 {
                        out.push(ClassicTrackRow {
                            label: "[REFRESH SPOTIFY CONNECT DEVICES]".to_string(),
                            duration_text: "SYNC".to_string(),
                            is_current: false,
                        });
                    } else if let Some(dev) = self.sp_snap.devices.get(raw_idx - 1) {
                        out.push(ClassicTrackRow {
                            label: format!("{}{}", if dev.is_active { "* " } else { "" }, dev.name),
                            duration_text: dev.device_type.to_ascii_uppercase(),
                            is_current: dev.is_active,
                        });
                    }
                }
            }
        }
        out
    }

    /// Resolves a clicked/right-clicked logical playlist row in O(1) without materializing a
    /// full `Vec<PlRowTarget>` for 100k - 1M+ entries.
    fn resolve_pl_row_target(&self, logical_idx: usize) -> Option<PlRowTarget> {
        if self.pl_view_cache.is_placeholder {
            return (logical_idx == 0).then_some(PlRowTarget::InfoOnly);
        }
        let raw_idx = self.raw_index_for_logical(logical_idx)?;
        let connected = matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. });

        if self.breadcrumb.is_some() {
            let trk = self.sp_snap.active_tracks.get(raw_idx)?.clone();
            let ctx_uri = self
                .drill_playlist_id
                .as_ref()
                .map(|pid| format!("spotify:playlist:{pid}"));
            return Some(PlRowTarget::SpotifyTrack {
                track: trk,
                playlist_id: self.drill_playlist_id.clone(),
                context_uri: ctx_uri,
                is_radio: false,
            });
        }

        match self.active_tab {
            ClassicPlTab::Queue => {
                if self.active_source == ActiveSource::Local && !self.local_tracks.is_empty() {
                    (raw_idx < self.local_tracks.len()).then_some(PlRowTarget::LocalTrack(raw_idx))
                } else if !connected {
                    match raw_idx {
                        0 => Some(PlRowTarget::SignInSpotify),
                        1 => Some(PlRowTarget::OpenSoloistSetup),
                        2 => Some(PlRowTarget::OpenLocalFiles),
                        _ => None,
                    }
                } else {
                    let (track, _) = self.queue_spotify_track_at(raw_idx)?;
                    Some(PlRowTarget::SpotifyTrack {
                        track,
                        playlist_id: None,
                        context_uri: None,
                        is_radio: false,
                    })
                }
            }
            ClassicPlTab::Search => {
                if !connected {
                    return (raw_idx == 0).then_some(PlRowTarget::SignInSpotify);
                }
                let track = self.sp_snap.search_results.get(raw_idx)?.clone();
                Some(PlRowTarget::SpotifyTrack {
                    track,
                    playlist_id: None,
                    context_uri: None,
                    is_radio: false,
                })
            }
            ClassicPlTab::Playlists => {
                if !connected {
                    return (raw_idx == 0).then_some(PlRowTarget::SignInSpotify);
                }
                let pl = self.sp_snap.playlists.get(raw_idx)?;
                Some(PlRowTarget::SpotifyPlaylist {
                    id: pl.id.clone(),
                    name: pl.name.clone(),
                })
            }
            ClassicPlTab::Liked => {
                if !connected {
                    return (raw_idx == 0).then_some(PlRowTarget::SignInSpotify);
                }
                let track = self.sp_snap.liked_tracks.get(raw_idx)?.clone();
                let ctx_uri = self
                    .sp_snap
                    .owner_username
                    .as_ref()
                    .map(|u| format!("spotify:user:{u}:collection"));
                Some(PlRowTarget::SpotifyTrack {
                    track,
                    playlist_id: None,
                    context_uri: ctx_uri,
                    is_radio: false,
                })
            }
            ClassicPlTab::Recent => {
                if !connected {
                    return (raw_idx == 0).then_some(PlRowTarget::SignInSpotify);
                }
                let track = self.sp_snap.recent_tracks.get(raw_idx)?.clone();
                Some(PlRowTarget::SpotifyTrack {
                    track,
                    playlist_id: None,
                    context_uri: None,
                    is_radio: false,
                })
            }
            ClassicPlTab::Radio => {
                if !connected {
                    return (raw_idx == 0).then_some(PlRowTarget::SignInSpotify);
                }
                let track = self.sp_snap.radio_tracks.get(raw_idx)?.clone();
                Some(PlRowTarget::SpotifyTrack {
                    track,
                    playlist_id: None,
                    context_uri: self.sp_snap.radio_playlist_uri.clone(),
                    is_radio: true,
                })
            }
            ClassicPlTab::Dj => {
                if !connected {
                    return (raw_idx == 0).then_some(PlRowTarget::SignInSpotify);
                }
                match raw_idx {
                    0 => Some(PlRowTarget::StartDj),
                    1 => Some(PlRowTarget::DjNextVibe),
                    _ => Some(PlRowTarget::InfoOnly),
                }
            }
            ClassicPlTab::Devices => {
                if !connected {
                    return (raw_idx == 0).then_some(PlRowTarget::SignInSpotify);
                }
                if raw_idx == 0 {
                    Some(PlRowTarget::RefreshDevices)
                } else {
                    let dev = self.sp_snap.devices.get(raw_idx - 1)?;
                    Some(PlRowTarget::SpotifyDevice {
                        id: dev.id.clone(),
                        name: dev.name.clone(),
                    })
                }
            }
        }
    }

    /// Locates the currently playing track inside the unfiltered view (called only on track/tab
    /// changes when `pending_slam_to_current` is armed, never per frame).
    fn find_current_pl_row(&self) -> Option<usize> {
        if self.pl_view_cache.is_placeholder || self.pl_view_cache.filtered_indices.is_some() {
            return None;
        }
        let connected = matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. });
        let cur_sp_uri = self.sp_snap.now_playing.as_ref().map(|n| n.uri.as_str());

        if self.breadcrumb.is_some() {
            let cur = cur_sp_uri?;
            return self
                .sp_snap
                .active_tracks
                .iter()
                .position(|t| t.source.spotify_uri() == Some(cur));
        }

        match self.active_tab {
            ClassicPlTab::Queue => {
                if self.active_source == ActiveSource::Local && !self.local_tracks.is_empty() {
                    self.local_index
                } else if connected && self.sp_snap.now_playing.is_some() {
                    Some(self.queue_prev_slice().len())
                } else {
                    None
                }
            }
            ClassicPlTab::Liked if connected => {
                let cur = cur_sp_uri?;
                self.sp_snap
                    .liked_tracks
                    .iter()
                    .position(|t| t.source.spotify_uri() == Some(cur))
            }
            ClassicPlTab::Recent if connected => {
                let cur = cur_sp_uri?;
                self.sp_snap
                    .recent_tracks
                    .iter()
                    .position(|t| t.source.spotify_uri() == Some(cur))
            }
            ClassicPlTab::Radio if connected => {
                let cur = cur_sp_uri?;
                self.sp_snap
                    .radio_tracks
                    .iter()
                    .position(|t| t.source.spotify_uri() == Some(cur))
            }
            ClassicPlTab::Search if connected => {
                let cur = cur_sp_uri?;
                self.sp_snap
                    .search_results
                    .iter()
                    .position(|t| t.source.spotify_uri() == Some(cur))
            }
            ClassicPlTab::Playlists if connected => {
                let ctx = self.sp_snap.context_uri.as_deref()?;
                self.sp_snap
                    .playlists
                    .iter()
                    .position(|p| ctx.ends_with(&p.id))
            }
            _ => None,
        }
    }

    fn rebuild_render_snapshot(
        &mut self,
        dock_opt: Option<&DockLayout>,
        ctx_meta: Option<(ScaleQuality, MoveResizeMode)>,
    ) {
        self.ensure_pl_view_cache();

        let (radio_chips, _) = self.build_radio_chip_entries();
        let has_radio_chips = self.breadcrumb.is_none()
            && self.active_tab == ClassicPlTab::Radio
            && !radio_chips.is_empty();
        if !radio_chips.is_empty() {
            self.radio_chip_scroll = self
                .radio_chip_scroll
                .min(radio_chips.len().saturating_sub(1));
        } else {
            self.radio_chip_scroll = 0;
        }

        let total_rows = self.pl_view_cache.total_rows;
        if let Some(sel) = self.playlist_selected {
            if sel >= total_rows {
                self.playlist_selected = None;
            }
        }
        let pl_h = dock_opt.map_or(self.settings.pl_height, |d| d.pl_height);
        let vis_rows = playlist_visible_rows_for_state(pl_h, true, has_radio_chips);
        let max_pl_scroll = total_rows.saturating_sub(vis_rows);
        if self.playlist_scroll > max_pl_scroll {
            self.playlist_scroll = max_pl_scroll;
        }
        if self.pending_slam_to_current && self.pl_active_filter_low().is_empty() {
            if !self.pl_view_cache.is_placeholder {
                if let Some(cur_idx) = self.find_current_pl_row() {
                    self.playlist_selected = Some(cur_idx);
                    self.playlist_scroll = minimal_scroll_into_view(
                        self.playlist_scroll,
                        cur_idx,
                        vis_rows,
                        max_pl_scroll,
                    );
                    self.pending_slam_to_current = false;
                } else {
                    // Keep slam armed while huge Liked/Playlist lists are still streaming waves.
                    let still_streaming = (self.breadcrumb.is_some()
                        && self.sp_snap.active_playlist_loading)
                        || (self.breadcrumb.is_none()
                            && self.active_tab == ClassicPlTab::Liked
                            && self.sp_snap.liked_loading);
                    if !still_streaming && total_rows > 0 {
                        self.pending_slam_to_current = false;
                    }
                }
            }
        }
        let window_rows = self.build_pl_window_rows(self.playlist_scroll, vis_rows);

        let (
            play_state,
            elapsed_secs,
            duration_secs,
            bitrate_kbps,
            sample_rate_khz,
            track_marquee,
            win_title,
            is_playing,
            bars,
            peaks,
            osc,
        ) = match self.active_source {
            ActiveSource::Spotify => {
                let bus_vis = self.audio.shared_bus().vis_snapshot();
                let ps = if self.stopped_by_user {
                    ClassicPlayState::Stopped
                } else if self.paused_position_secs.is_some()
                    || self.sp_snap.play_state == PlayState::Paused
                {
                    ClassicPlayState::Paused
                } else if self.sp_snap.play_state == PlayState::Playing {
                    ClassicPlayState::Playing
                } else {
                    ClassicPlayState::Stopped
                };
                let pos = self.current_spotify_position_secs().round() as u32;
                let dur = self
                    .sp_snap
                    .now_playing
                    .as_ref()
                    .map_or(0, |n| n.duration_secs.round() as u32);
                let marquee = self.active_main_marquee(Self::default_spotify_marquee);
                let title = if let Some(ref np) = self.sp_snap.now_playing {
                    format!("{} - {} - Astoria", np.artist, np.title)
                } else {
                    "Astoria".to_string()
                };
                (
                    ps,
                    pos,
                    dur,
                    self.sp_snap.bitrate_kbps,
                    44u32,
                    marquee,
                    title,
                    ps == ClassicPlayState::Playing,
                    bus_vis.spectrum_bars,
                    bus_vis.spectrum_peaks,
                    bus_vis.oscilloscope,
                )
            }
            ActiveSource::Local => {
                let asnap = self.audio.snapshot();
                let ps = match asnap.state {
                    PlayState::Playing => ClassicPlayState::Playing,
                    PlayState::Paused => ClassicPlayState::Paused,
                    PlayState::Stopped => ClassicPlayState::Stopped,
                };
                let marquee = self.active_main_marquee(Self::default_local_marquee);
                let title = self
                    .local_index
                    .and_then(|i| self.local_tracks.get(i))
                    .map(|t| format!("{} - {} - Astoria", t.artist, t.title))
                    .unwrap_or_else(|| "Astoria".to_string());
                (
                    ps,
                    asnap.position_secs.round() as u32,
                    asnap.duration_secs.round() as u32,
                    asnap.bitrate_kbps,
                    (asnap.sample_rate_hz / 1000).max(1),
                    marquee,
                    title,
                    ps == ClassicPlayState::Playing,
                    asnap.spectrum_bars,
                    asnap.spectrum_peaks,
                    asnap.oscilloscope,
                )
            }
        };

        // Synced Lyrics presentation + automatic center-follow scroll (skip cloning when hidden)
        let lyrics_visible = dock_opt.is_some_and(|d| d.lyrics.visible);
        let lyrics_h = dock_opt.map_or(LYRICS_DEFAULT_HEIGHT, |d| d.lyrics_height);
        let (lyrics_title, lyrics_lines, lyrics_active, lyrics_status) = if !lyrics_visible {
            (String::new(), Vec::new(), None, None)
        } else if let Some(ref np) = self.sp_snap.now_playing {
            let title = format!("{} - {}", np.artist, np.title);
            if self.sp_snap.lyrics.loading {
                (
                    title,
                    Vec::new(),
                    None,
                    Some("LOADING SYNCED LYRICS...".to_string()),
                )
            } else if !self.sp_snap.lyrics.lines.is_empty() {
                let pos_ms = (self.current_spotify_position_secs() * 1000.0).round() as u64;
                let active = active_lyric_line_index(
                    &self.sp_snap.lyrics.lines,
                    self.sp_snap.lyrics.synced,
                    pos_ms,
                );
                let lines: Vec<String> = self
                    .sp_snap
                    .lyrics
                    .lines
                    .iter()
                    .map(|l| l.words.clone())
                    .collect();
                let vis_lines = ((lyrics_h.saturating_sub(50)) / 11).max(1) as usize;
                let manual_active = self
                    .lyrics_manual_scroll_until
                    .is_some_and(|until| Instant::now() < until);
                if !manual_active {
                    if let Some(act) = active {
                        let target = act.saturating_sub(vis_lines / 3);
                        let max_sc = lines.len().saturating_sub(vis_lines);
                        self.lyrics_scroll = target.min(max_sc);
                    }
                }
                (title, lines, active, None)
            } else {
                (
                    title,
                    Vec::new(),
                    None,
                    self.sp_snap
                        .lyrics
                        .error
                        .clone()
                        .or_else(|| Some("NO SYNCED LYRICS AVAILABLE".to_string())),
                )
            }
        } else {
            (
                String::new(),
                Vec::new(),
                None,
                Some("PLAY A SPOTIFY TRACK FOR SYNCED LYRICS".to_string()),
            )
        };

        let active_bar_text = if self.is_global_search_bar() {
            self.global_search_text.clone()
        } else {
            self.list_filter_text.clone()
        };

        let mut rs = ClassicRenderState::default();
        rs.play_state = play_state;
        rs.elapsed_secs = elapsed_secs;
        rs.duration_secs = duration_secs;
        rs.time_remaining = self.settings.time_remaining;
        rs.always_on_top = self.settings.always_on_top;
        rs.track_marquee = track_marquee;
        rs.bitrate_kbps = bitrate_kbps;
        rs.sample_rate_khz = sample_rate_khz;
        rs.stereo = !self.settings.mono;
        rs.volume = self.settings.volume;
        rs.balance = self.settings.balance;
        rs.shuffle = if self.settings.smart_shuffle {
            ClassicShuffleMode::Smart
        } else if self.settings.shuffle {
            ClassicShuffleMode::On
        } else {
            ClassicShuffleMode::Off
        };
        rs.repeat = if self.settings.repeat_track {
            ClassicRepeatMode::One
        } else if self.settings.repeat {
            ClassicRepeatMode::All
        } else {
            ClassicRepeatMode::Off
        };
        rs.eq_enabled = self.settings.eq_enabled;
        rs.eq_auto = self.settings.normalize;
        rs.eq_preamp_db = self.settings.eq_preamp_db;
        rs.eq_bands_db = self.settings.eq_bands_db;
        rs.vis_mode = self.vis_mode;
        rs.playlist_rows = window_rows;
        rs.playlist_total_rows = total_rows;
        rs.playlist_window_start = self.playlist_scroll;
        rs.playlist_total_secs = Some(self.pl_view_cache.total_secs);
        rs.playlist_scroll = self.playlist_scroll;
        rs.playlist_selected = self.playlist_selected;
        rs.pl_nav_enabled = true;
        rs.pl_has_radio = self.has_radio_tab();
        rs.pl_active_tab = self.active_tab;
        rs.pl_breadcrumb = self.breadcrumb.clone();
        rs.pl_radio_chips = radio_chips;
        rs.pl_radio_chip_scroll = self.radio_chip_scroll;
        let active_flash = self
            .status_flash
            .as_ref()
            .and_then(|(msg, until)| (Instant::now() < *until).then(|| msg.clone()))
            .or_else(|| {
                if self.breadcrumb.is_some()
                    && self.sp_snap.active_playlist_loading
                    && self.sp_snap.active_playlist_total_count > self.sp_snap.active_tracks.len()
                {
                    Some(format!(
                        "LOADING: {} / {} TRACKS...",
                        self.sp_snap.active_tracks.len(),
                        self.sp_snap.active_playlist_total_count
                    ))
                } else if self.breadcrumb.is_none()
                    && self.active_tab == ClassicPlTab::Liked
                    && self.sp_snap.liked_loading
                    && self.sp_snap.liked_total_count > self.sp_snap.liked_tracks.len()
                {
                    Some(format!(
                        "LIKED: {} / {} LOADING...",
                        self.sp_snap.liked_tracks.len(),
                        self.sp_snap.liked_total_count
                    ))
                } else {
                    None
                }
            });
        let now_playing_liked = self
            .sp_snap
            .now_playing
            .as_ref()
            .is_some_and(|n| self.sp_snap.liked_uris.contains(&n.uri));

        rs.pl_search_text = active_bar_text;
        rs.pl_search_focused = self.search_focused;
        rs.pl_status_flash = active_flash;
        rs.now_playing_liked = now_playing_liked;
        rs.pl_jam_active = self.sp_snap.jam.is_some();
        rs.pl_external_device_active = self
            .sp_snap
            .devices
            .iter()
            .any(is_external_connect_device);
        rs.lyrics_title = lyrics_title;
        rs.lyrics_lines = lyrics_lines;
        rs.lyrics_active_line = lyrics_active;
        rs.lyrics_scroll = self.lyrics_scroll;
        rs.lyrics_status = lyrics_status;

        let drill_playlist_editable = self.drill_playlist_id.as_deref().is_some_and(|pid| {
            self.sp_snap
                .playlists
                .iter()
                .any(|p| p.id == pid && p.can_edit)
        });

        if self
            .remote_vol_override
            .as_ref()
            .is_some_and(|(_, _, until)| Instant::now() >= *until)
        {
            self.remote_vol_override = None;
        }
        let remote_volume_override = self
            .remote_vol_override
            .as_ref()
            .map(|(id, pct, _)| (id.as_str(), *pct));

        let (active_popup_spec, options_content_spec) =
            if let (Some(dock), Some((sq, mm))) = (dock_opt, ctx_meta) {
                let mctx = MenuBuildContext {
                    settings: &self.settings,
                    dock,
                    spotify: &self.sp_snap,
                    cached_skins: &self.cached_skins,
                    active_skin_name: &self.active_skin_name,
                    scale_quality: sq,
                    move_resize_mode: mm,
                    vis_mode: self.vis_mode,
                    active_tab: self.active_tab,
                    eq_preset_idx: self.eq_preset_idx,
                    is_playing,
                    has_local_tracks: !self.local_tracks.is_empty(),
                    has_now_playing_spotify: self.sp_snap.now_playing.is_some(),
                    now_playing_liked,
                    has_active_filter: !self.list_filter_text.trim().is_empty()
                        || !self.global_search_text.trim().is_empty(),
                    has_radio: self.has_radio_tab(),
                    drill_playlist_editable,
                    options_tab: self.options_state.tab,
                    jam_link_input: &self.options_state.jam_link_input,
                    jam_link_focused: self.options_state.jam_link_focused,
                    update_state: &self.update_state,
                    output_devices: &self.output_devices,
                    default_output_device: self.default_output_device.as_deref(),
                    active_output_device: self.active_output_device.as_deref(),
                    remote_volume_override,
                };
                let pop = self
                    .active_popup
                    .as_ref()
                    .map(|p| build_popup_spec(p, &mctx));
                let opt = if dock.options.visible {
                    Some(build_options_window_spec(&self.options_state, &mctx))
                } else {
                    None
                };
                (pop, opt)
            } else {
                (None, None)
            };

        self.last_rendered_elapsed_secs = elapsed_secs;
        self.snapshot_dirty = dock_opt.is_none();
        self.snapshot = EngineRenderSnapshot {
            render_state: rs,
            spectrum_bars: bars,
            spectrum_peaks: peaks,
            oscilloscope: osc,
            is_playing,
            window_title: win_title,
            active_popup: active_popup_spec,
            popup_anchor: self.popup_anchor,
            options_content: options_content_spec,
            dock_dirty_sync: false,
            sync_dock_layout: None,
        };
    }

    fn default_spotify_marquee(&self) -> String {
        if let Some(ref np) = self.sp_snap.now_playing {
            let quality = if self.sp_snap.soloist_is_active {
                " [FLAC]"
            } else {
                ""
            };
            format!("{} - {}{}", np.artist, np.title, quality)
        } else if let Some(ref busy) = self.sp_snap.busy_message {
            busy.clone()
        } else {
            match &self.sp_snap.auth {
                SpotifyAuthState::Connected { username } => {
                    format!("ASTORIA - SPOTIFY CONNECTED (@{username})")
                }
                SpotifyAuthState::WaitingForBrowser => {
                    "ASTORIA - COMPLETE SPOTIFY SIGN-IN IN BROWSER".to_string()
                }
                SpotifyAuthState::Connecting => "ASTORIA - CONNECTING TO SPOTIFY...".to_string(),
                _ => "ASTORIA - RIGHT-CLICK OR USE PLAYLIST FOR SPOTIFY".to_string(),
            }
        }
    }

    fn default_local_marquee(&self) -> String {
        if let Some(trk) = self.local_index.and_then(|i| self.local_tracks.get(i)) {
            format!("{} - {}", trk.artist, trk.title)
        } else {
            "ASTORIA - DROP AUDIO OR .WSZ SKIN".to_string()
        }
    }

    fn handle_dialog_action(&mut self, id: &str, ctx: &mut EngineContext) -> bool {
        // 5th Dockable GEN.BMP Options window tab & layout navigation
        match id {
            "optwin:tab:display" => {
                self.open_options_on_tab(OptionsTab::Display, ctx);
                self.close_popup(ctx);
                return false;
            }
            "optwin:tab:audio" => {
                self.open_options_on_tab(OptionsTab::Audio, ctx);
                self.close_popup(ctx);
                return false;
            }
            "optwin:tab:spotify" => {
                self.open_options_on_tab(OptionsTab::Spotify, ctx);
                self.close_popup(ctx);
                return false;
            }
            "optwin:tab:skins" => {
                self.open_options_on_tab(OptionsTab::Skins, ctx);
                self.close_popup(ctx);
                return false;
            }
            "optwin:skins:local" => {
                self.options_state.tab = OptionsTab::Skins;
                self.options_state.skin_subtab = OptionsSkinSubtab::Local;
                self.options_state.museum_query_focused = false;
                self.release_options_transient_buffers();
                self.cached_skins = discover_cached_skins();
                ctx.request_options_repaint();
                return false;
            }
            "optwin:skins:museum" => {
                self.options_state.tab = OptionsTab::Skins;
                self.options_state.skin_subtab = OptionsSkinSubtab::Museum;
                self.options_state.museum_query_focused = true;
                if self.options_state.museum_results.is_empty() && !self.options_state.museum_loading
                {
                    let q = self.options_state.museum_query.clone();
                    self.spawn_museum_search(q);
                }
                ctx.request_options_repaint();
                return false;
            }
            "optwin:toggle_expand" => {
                ctx.toggle_options_expanded();
                self.close_popup(ctx);
                return false;
            }
            "win:open_options:display" => {
                self.open_options_on_tab(OptionsTab::Display, ctx);
                self.close_popup(ctx);
                return false;
            }
            "win:open_options:audio" => {
                self.open_options_on_tab(OptionsTab::Audio, ctx);
                self.close_popup(ctx);
                return false;
            }
            "win:open_options:spotify" => {
                self.open_options_on_tab(OptionsTab::Spotify, ctx);
                self.close_popup(ctx);
                return false;
            }
            "win:open_options:skins" => {
                self.open_options_on_tab(OptionsTab::Skins, ctx);
                self.close_popup(ctx);
                return false;
            }
            _ => {}
        }

        // Root Main Winamp menu shortcut (from LIST OPTS) and app-level actions
        match id {
            "sub:root" => {
                self.active_popup = Some(ActivePopup::MainMenu);
                ctx.request_popup_repaint();
                return false;
            }
            "app:quit" => {
                self.flush_settings_if_needed(true);
                self.should_quit = true;
                return true;
            }
            "app:reload_ui" => {
                return self.trigger_hotswap_reload();
            }
            "app:check_updates" => {
                self.spawn_update_check(false);
                self.close_popup(ctx);
                ctx.request_options_repaint();
                return false;
            }
            "app:apply_update" => {
                self.spawn_apply_update();
                self.close_popup(ctx);
                ctx.request_options_repaint();
                return false;
            }
            "app:open_releases" => {
                let _ = open::that(RELEASES_PAGE_URL);
                self.close_popup(ctx);
                return false;
            }
            "app:open_release_notes" => {
                let url = match &self.update_state {
                    UpdateUiState::Available(info) => info.html_url.as_str(),
                    _ => RELEASES_PAGE_URL,
                };
                let _ = open::that(url);
                self.close_popup(ctx);
                return false;
            }
            _ => {}
        }

        // Playback / Transport / Vis / Clock / EQ menu actions
        match id {
            "pb:play_pause" => {
                self.cmd_pause();
                self.close_popup(ctx);
                return false;
            }
            "pb:play" => {
                self.cmd_play();
                self.close_popup(ctx);
                return false;
            }
            "pb:pause" => {
                self.cmd_pause();
                self.close_popup(ctx);
                return false;
            }
            "pb:stop" => {
                self.cmd_stop();
                self.close_popup(ctx);
                return false;
            }
            "pb:prev" => {
                self.cmd_prev();
                self.close_popup(ctx);
                return false;
            }
            "pb:next" => {
                self.cmd_next();
                self.close_popup(ctx);
                return false;
            }
            "shuf:off" => {
                self.cmd_set_shuffle_mode(false, false);
                self.close_popup(ctx);
                return false;
            }
            "shuf:on" => {
                self.cmd_set_shuffle_mode(true, false);
                self.close_popup(ctx);
                return false;
            }
            "shuf:smart" => {
                self.cmd_set_shuffle_mode(true, true);
                self.close_popup(ctx);
                return false;
            }
            "rep:off" => {
                self.cmd_set_repeat_mode(false, false);
                self.close_popup(ctx);
                return false;
            }
            "rep:all" => {
                self.cmd_set_repeat_mode(true, false);
                self.close_popup(ctx);
                return false;
            }
            "rep:one" => {
                self.cmd_set_repeat_mode(false, true);
                self.close_popup(ctx);
                return false;
            }
            "vis:spectrum" => {
                self.vis_mode = ClassicVisMode::Spectrum;
                self.close_popup(ctx);
                ctx.request_options_repaint();
                return false;
            }
            "vis:osc" => {
                self.vis_mode = ClassicVisMode::Oscilloscope;
                self.close_popup(ctx);
                ctx.request_options_repaint();
                return false;
            }
            "vis:off" => {
                self.vis_mode = ClassicVisMode::Off;
                self.close_popup(ctx);
                ctx.request_options_repaint();
                return false;
            }
            "clock:elapsed" => {
                self.settings.time_remaining = false;
                self.mark_settings_dirty();
                self.close_popup(ctx);
                return false;
            }
            "clock:remaining" => {
                self.settings.time_remaining = true;
                self.mark_settings_dirty();
                self.close_popup(ctx);
                return false;
            }
            "eq:toggle_on" => {
                self.settings.eq_enabled = !self.settings.eq_enabled;
                self.push_eq();
                self.mark_settings_dirty();
                self.close_popup(ctx);
                ctx.request_options_repaint();
                return false;
            }
            "eq:reset_flat" => {
                self.settings.eq_preamp_db = 0.0;
                self.cmd_apply_eq_preset(0);
                self.close_popup(ctx);
                ctx.request_options_repaint();
                return false;
            }
            _ => {}
        }
        if let Some(idx_str) = id.strip_prefix("eq:preset:") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                self.cmd_apply_eq_preset(idx);
                self.close_popup(ctx);
                ctx.request_options_repaint();
            }
            return false;
        }

        // Play / local files actions
        if id == "play:open_files" {
            self.close_popup(ctx);
            if let Some(files) = rfd::FileDialog::new()
                .add_filter("Audio Files", AUDIO_PICKER_EXTS)
                .pick_files()
            {
                self.add_local_paths(files, true);
            }
            return false;
        }
        if id == "play:open_folder" {
            self.close_popup(ctx);
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                self.add_local_paths(vec![dir], true);
            }
            return false;
        }

        // Windows & Layout actions
        if id == "win:toggle_eq" {
            let next = !ctx.dock_layout().eq.visible;
            ctx.set_eq_visible(next);
            self.settings.classic_show_eq = next;
            self.mark_settings_dirty();
            self.close_popup(ctx);
            ctx.request_options_repaint();
            return false;
        }
        if id == "win:toggle_pl" {
            let next = !ctx.dock_layout().playlist.visible;
            ctx.set_pl_visible(next);
            self.settings.classic_show_pl = next;
            self.mark_settings_dirty();
            self.close_popup(ctx);
            ctx.request_options_repaint();
            return false;
        }
        if id == "win:toggle_lyrics" {
            let next = !ctx.dock_layout().lyrics.visible;
            ctx.set_lyrics_visible(next);
            if next {
                if let Some(uri) = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone()) {
                    self.last_lyrics_track_uri = uri.clone();
                    self.spotify.load_lyrics(uri);
                }
            }
            self.close_popup(ctx);
            ctx.request_options_repaint();
            return false;
        }
        if id == "win:toggle_options" {
            let next = !ctx.dock_layout().options.visible;
            if next {
                self.sync_options_tab_data(self.options_state.tab);
            } else {
                self.release_options_transient_buffers();
            }
            ctx.set_options_visible(next);
            self.close_popup(ctx);
            return false;
        }
        if id == "win:toggle_aot" {
            let next = !self.settings.always_on_top;
            self.settings.always_on_top = next;
            ctx.set_always_on_top(next);
            self.mark_settings_dirty();
            self.flash(if next {
                "ALWAYS ON TOP: ON"
            } else {
                "ALWAYS ON TOP: OFF"
            });
            self.close_popup(ctx);
            ctx.request_options_repaint();
            return false;
        }
        if id == "win:shade_main" {
            ctx.set_shade_mode(!ctx.dock_layout().main.shaded);
            self.close_popup(ctx);
            return false;
        }
        if id == "win:shade_eq" {
            ctx.set_eq_shaded(!ctx.dock_layout().eq.shaded);
            self.close_popup(ctx);
            return false;
        }
        if id == "win:shade_pl" {
            ctx.set_pl_shaded(!ctx.dock_layout().playlist.shaded);
            self.close_popup(ctx);
            return false;
        }
        if id == "win:shade_lyrics" {
            ctx.set_lyrics_shaded(!ctx.dock_layout().lyrics.shaded);
            self.close_popup(ctx);
            return false;
        }
        if id == "win:shade_options" {
            ctx.set_options_shaded(!ctx.dock_layout().options.shaded);
            self.close_popup(ctx);
            return false;
        }
        if id == "win:reset_layout" {
            let cur = ctx.dock_layout();
            let fresh = DockLayout::default_stacked(
                cur.main.rect.x,
                cur.main.rect.y,
                cur.scale_percent,
                PL_HEIGHT,
                ctx.dpi_scale(),
            );
            ctx.set_dock_layout(fresh.clone());
            self.settings.dock_layout = Some(fresh);
            self.settings.pl_height = PL_HEIGHT;
            self.mark_settings_dirty();
            self.close_popup(ctx);
            return false;
        }

        // Lyrics window menu actions
        if id == "lyr:jump_current" {
            self.lyrics_manual_scroll_until = None;
            self.close_popup(ctx);
            return false;
        }
        if id == "lyr:refresh" {
            if let Some(uri) = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone()) {
                self.last_lyrics_track_uri.clear();
                self.spotify.load_lyrics(uri);
                self.flash("REFRESHING SYNCED LYRICS...");
            }
            self.close_popup(ctx);
            return false;
        }
        if id == "lyr:reset_size" {
            let mut next = ctx.dock_layout().clone();
            next.apply_lyrics_size(LYRICS_MIN_WIDTH, LYRICS_DEFAULT_HEIGHT, ctx.dpi_scale());
            ctx.set_dock_layout(next);
            self.mark_settings_dirty();
            self.close_popup(ctx);
            return false;
        }

        // Spotify actions
        if id == "sp:sign_in" {
            self.spotify.sign_in_oauth();
            self.close_popup(ctx);
            return false;
        }
        if id == "sp:cancel_auth" {
            self.spotify.cancel_sign_in();
            self.close_popup(ctx);
            return false;
        }
        if id == "sp:sign_out" {
            self.spotify.sign_out();
            self.close_popup(ctx);
            return false;
        }
        if id == "sp:start_dj" {
            self.active_source = ActiveSource::Spotify;
            self.stopped_by_user = false;
            self.paused_position_secs = None;
            self.spotify.start_dj();
            self.close_popup(ctx);
            return false;
        }
        if id == "sp:dj_next_vibe" {
            self.active_source = ActiveSource::Spotify;
            self.stopped_by_user = false;
            self.paused_position_secs = None;
            self.spotify.dj_switch_vibe();
            self.flash("AI DJ: SWITCHING VIBE...");
            self.close_popup(ctx);
            return false;
        }
        if id == "sp:toggle_like_now" {
            self.cmd_toggle_like_now_playing();
            self.close_popup(ctx);
            return false;
        }
        if id == "sp:add_now_to_pl" {
            if let Some(track) = self.now_playing_as_track() {
                let anchor = self.popup_anchor.or_else(|| Some(Self::anchor_point(ctx.last_click_screen_pos())));
                self.open_popup(
                    ActivePopup::TrackMenu {
                        track,
                        playlist_id: None,
                        adding_to_playlist: true,
                        pl_scroll: 0,
                        from_plus_button: true,
                    },
                    anchor,
                    ctx,
                );
            }
            return false;
        }
        if id == "sp:add_now_queue" {
            if let Some(ref np) = self.sp_snap.now_playing {
                self.spotify.add_to_queue(np.uri.clone());
                self.flash(format!("QUEUED: {}", np.title));
            }
            self.close_popup(ctx);
            return false;
        }
        if id == "sp:remove_now_from_pl" {
            if let (Some(pid), Some(np)) =
                (self.drill_playlist_id.clone(), self.sp_snap.now_playing.clone())
            {
                let pl_name = self.playlist_name_for_id(&pid);
                self.spotify.remove_track_from_playlist(pid, np.uri);
                self.flash(format!("- REMOVED FROM \"{pl_name}\": {}", np.title));
            }
            self.close_popup(ctx);
            return false;
        }
        if id == "sp:radio_now" {
            if let Some(ref np) = self.sp_snap.now_playing {
                let uri = np.uri.clone();
                let title = np.title.clone();
                self.start_song_radio_for(uri, title, true);
            }
            self.close_popup(ctx);
            return false;
        }
        if id == "sp:search_now_artist" {
            if let Some(artist) = self.sp_snap.now_playing.as_ref().map(|n| n.artist.clone()) {
                self.submit_global_spotify_search(artist);
            }
            self.close_popup(ctx);
            return false;
        }
        if id == "sp:search_now_album" {
            if let Some(q) = self
                .sp_snap
                .now_playing
                .as_ref()
                .map(|n| format!("{} {}", n.artist, n.album))
            {
                self.submit_global_spotify_search(q);
            }
            self.close_popup(ctx);
            return false;
        }
        if id == "sp:copy_now_link" {
            if let Some(ref np) = self.sp_snap.now_playing {
                if let Some(url) = spotify_track_web_url(&np.uri) {
                    ctx.set_clipboard_text(&url);
                    self.flash("COPIED SPOTIFY LINK");
                }
            }
            self.close_popup(ctx);
            return false;
        }
        if id == "sp:refresh_all" {
            self.spotify.refresh_playlists();
            self.spotify.load_liked_songs();
            self.spotify.refresh_queue();
            self.spotify.load_devices();
            self.flash("REFRESHING SPOTIFY...");
            self.close_popup(ctx);
            return false;
        }
        if id == "sp:toggle_autoplay" {
            let next = !self.sp_snap.autoplay_enabled;
            self.settings.autoplay = next;
            self.spotify.set_autoplay(next);
            self.mark_settings_dirty();
            self.flash(if next {
                "SPOTIFY AUTOPLAY: ON"
            } else {
                "SPOTIFY AUTOPLAY: OFF"
            });
            self.close_popup(ctx);
            ctx.request_options_repaint();
            return false;
        }
        if id == "sp:tab_devices" {
            self.spotify.load_devices();
            let anchor = self
                .popup_anchor
                .or_else(|| Some(Self::anchor_point(ctx.last_click_screen_pos())));
            self.open_popup(ActivePopup::DevicesMenu, anchor, ctx);
            return false;
        }
        if id == "dev:refresh" {
            self.spotify.load_devices();
            self.flash("REFRESHING DEVICES & JAM...");
            ctx.request_popup_repaint();
            ctx.request_options_repaint();
            return false;
        }
        if id == "dev:vol_down" {
            self.adjust_remote_connect_volume(-10);
            ctx.request_popup_repaint();
            ctx.request_options_repaint();
            return false;
        }
        if id == "dev:vol_up" {
            self.adjust_remote_connect_volume(10);
            ctx.request_popup_repaint();
            ctx.request_options_repaint();
            return false;
        }
        if let Some(dev_id) = id.strip_prefix("dev:pick:") {
            let dev_name = self
                .sp_snap
                .devices
                .iter()
                .find(|d| d.id == dev_id)
                .map(|d| d.name.clone())
                .unwrap_or_else(|| "CONNECT DEVICE".to_string());
            self.remote_vol_override = None;
            self.active_source = ActiveSource::Spotify;
            self.spotify.transfer_playback(dev_id.to_string());
            self.flash(format!("TRANSFERRING TO {dev_name}"));
            self.close_popup(ctx);
            ctx.request_options_repaint();
            return false;
        }

        // Spotify Jam actions
        if id == "jam:refresh" {
            self.spotify.refresh_jam();
            self.flash("REFRESHING SPOTIFY JAM...");
            ctx.request_popup_repaint();
            ctx.request_options_repaint();
            return false;
        }
        if id == "jam:start" {
            self.pending_copy_jam_link = true;
            self.spotify.start_jam();
            self.flash("STARTING SPOTIFY JAM...");
            ctx.request_popup_repaint();
            ctx.request_options_repaint();
            return false;
        }
        if id == "jam:copy_link" {
            if let Some(ref jam) = self.sp_snap.jam {
                if !jam.share_url.is_empty() {
                    ctx.set_clipboard_text(&jam.share_url);
                    self.flash("COPIED JAM INVITE LINK");
                }
            }
            self.close_popup(ctx);
            return false;
        }
        if id == "jam:join_clipboard" {
            let clip = ctx.get_clipboard_text().unwrap_or_default();
            let trimmed = clip.trim();
            if !trimmed.is_empty()
                && (parse_jam_invite_token(trimmed).is_some() || is_short_jam_url(trimmed))
            {
                self.spotify.join_jam_url(trimmed.to_string());
                self.flash("JOINING SPOTIFY JAM...");
            } else {
                self.flash("CLIPBOARD HAS NO SPOTIFY JAM LINK");
            }
            self.close_popup(ctx);
            ctx.request_options_repaint();
            return false;
        }
        if id == "jam:join_input" {
            let raw = self.options_state.jam_link_input.trim().to_string();
            if !raw.is_empty() {
                if parse_jam_invite_token(&raw).is_some() || is_short_jam_url(&raw) {
                    self.options_state.jam_link_input.clear();
                    self.options_state.jam_link_focused = false;
                    self.spotify.join_jam_url(raw);
                    self.flash("JOINING SPOTIFY JAM...");
                } else {
                    self.flash("INVALID SPOTIFY JAM LINK OR CODE");
                }
            }
            ctx.request_popup_repaint();
            ctx.request_options_repaint();
            return false;
        }
        if id == "jam:toggle_guest_ctrl" {
            if let Some(ref jam) = self.sp_snap.jam {
                let next_allow = jam.queue_only_mode;
                self.spotify.set_jam_guest_control(next_allow);
                self.flash(if next_allow {
                    "JAM: GUESTS CAN CONTROL"
                } else {
                    "JAM: GUESTS QUEUE ONLY"
                });
            }
            ctx.request_popup_repaint();
            ctx.request_options_repaint();
            return false;
        }
        if let Some(member_id) = id.strip_prefix("jam:kick:") {
            if let Some(ref jam) = self.sp_snap.jam {
                let mname = jam
                    .members
                    .iter()
                    .find(|m| m.id == member_id)
                    .map(jam_member_display)
                    .unwrap_or("LISTENER")
                    .to_string();
                self.spotify
                    .kick_jam_member(jam.session_id.clone(), member_id.to_string());
                self.flash(format!("KICKING {} FROM JAM...", mname.to_ascii_uppercase()));
            }
            ctx.request_popup_repaint();
            ctx.request_options_repaint();
            return false;
        }
        if id == "jam:end" {
            if let Some(ref jam) = self.sp_snap.jam {
                self.spotify.end_jam(jam.session_id.clone());
                self.flash("ENDING SPOTIFY JAM...");
            }
            self.close_popup(ctx);
            ctx.request_options_repaint();
            return false;
        }
        if id == "jam:leave" {
            if let Some(ref jam) = self.sp_snap.jam {
                self.spotify.leave_jam(jam.session_id.clone());
                self.flash("LEAVING SPOTIFY JAM...");
            }
            self.close_popup(ctx);
            ctx.request_options_repaint();
            return false;
        }

        // Local Audio Output device selection (local files & librespot)
        if id == "audio:refresh_outputs" {
            self.refresh_output_devices();
            self.flash("LOCAL AUDIO OUTPUTS REFRESHED");
            ctx.request_options_repaint();
            return false;
        }
        if id == "audio:out_default" {
            self.settings.output_device = None;
            self.audio.set_output_device(None);
            self.active_output_device = self.audio.active_output_device();
            self.mark_settings_dirty();
            self.flash("LOCAL AUDIO: SYSTEM DEFAULT");
            ctx.request_options_repaint();
            return false;
        }
        if let Some(idx_str) = id.strip_prefix("audio:out:") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                if let Some(name) = self.output_devices.get(idx).cloned() {
                    self.settings.output_device = Some(name.clone());
                    self.audio.set_output_device(Some(name.clone()));
                    self.active_output_device = self.audio.active_output_device();
                    self.mark_settings_dirty();
                    self.flash(format!("LOCAL AUDIO: {}", name.to_ascii_uppercase()));
                    ctx.request_options_repaint();
                }
            }
            return false;
        }
        if id == "rad:reset" {
            self.spotify
                .apply_radio_signal("session-control-reset".to_string());
            self.flash("RADIO: RESETTING...");
            self.close_popup(ctx);
            return false;
        }
        if let Some(idx_str) = id.strip_prefix("rad:sig:") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                if let Some(chip) = self.sp_snap.radio_chips.get(idx).cloned() {
                    self.spotify.apply_radio_signal(chip.signal_id);
                    self.flash(format!("RADIO: {}...", chip.label.to_ascii_uppercase()));
                }
            }
            self.close_popup(ctx);
            return false;
        }
        if id == "sp:soloist_setup" {
            self.open_options_on_tab(OptionsTab::Spotify, ctx);
            self.close_popup(ctx);
            return false;
        }

        // Soloist setup buttons (inside Options -> SPOTIFY tab OR SoloistDialog)
        if id == "solo:docs" {
            self.spotify.open_soloist_docs();
            return false;
        }
        if id == "solo:download" {
            self.spotify.download_soloist();
            ctx.request_popup_repaint();
            ctx.request_options_repaint();
            return false;
        }
        if id == "solo:browse" {
            if let Some(exe) = rfd::FileDialog::new().pick_file() {
                self.spotify.set_soloist_binary_path(exe);
                ctx.request_popup_repaint();
                ctx.request_options_repaint();
            }
            return false;
        }
        if id == "solo:start" {
            self.spotify.start_soloist();
            ctx.request_popup_repaint();
            ctx.request_options_repaint();
            return false;
        }
        if id == "solo:stop" {
            self.spotify.stop_soloist();
            ctx.request_popup_repaint();
            ctx.request_options_repaint();
            return false;
        }
        if id == "solo:clear_key" {
            self.spotify.clear_soloist_api_key();
            ctx.request_popup_repaint();
            ctx.request_options_repaint();
            return false;
        }
        if id == "solo:save_key" {
            let key = self.options_state.soloist_key_input.trim().to_string();
            if !key.is_empty() {
                self.options_state.soloist_key_input.clear();
                self.spotify.save_soloist_api_key(key);
                self.flash("SOLOIST API KEY SAVED");
                ctx.request_options_repaint();
            }
            return false;
        }

        // Skins actions (both Skins submenu and Options -> SKINS tab)
        if id == "skin:builtin" {
            let skin = WszSkin::default_clean_room();
            self.active_skin_name = skin.name.clone();
            self.settings.active_skin_path = None;
            self.settings.prefer_builtin_skin = true;
            self.mark_settings_dirty();
            ctx.set_skin(skin);
            self.close_popup(ctx);
            ctx.request_options_repaint();
            return false;
        }
        if let Some(idx_str) = id.strip_prefix("skin:idx:") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                if let Some(path) = self.cached_skins.get(idx).cloned() {
                    self.apply_skin_from_path(&path, ctx);
                }
            }
            self.close_popup(ctx);
            ctx.request_options_repaint();
            return false;
        }
        if id == "skin:load_file" {
            self.close_popup(ctx);
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Winamp Classic Skin (.wsz)", &["wsz", "zip"])
                .pick_file()
            {
                self.apply_skin_from_path(&path, ctx);
            }
            return false;
        }
        if id == "skin:museum" {
            self.options_state.skin_subtab = OptionsSkinSubtab::Museum;
            self.open_options_on_tab(OptionsTab::Skins, ctx);
            self.close_popup(ctx);
            if self.options_state.museum_results.is_empty() && !self.options_state.museum_loading {
                let q = self.options_state.museum_query.clone();
                self.spawn_museum_search(q);
            }
            return false;
        }
        if id == "mus:search" {
            let q = self.options_state.museum_query.clone();
            self.spawn_museum_search(q);
            ctx.request_options_repaint();
            return false;
        }
        if let Some(idx_str) = id.strip_prefix("mus:dl:") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                let target = self
                    .options_state
                    .museum_results
                    .get(idx)
                    .map(|e| (e.identifier.clone(), e.title.clone()));
                if let Some((ident, title)) = target {
                    self.spawn_museum_download(ident, title);
                    ctx.request_options_repaint();
                }
            }
            return false;
        }

        // Scale actions
        if let Some(pct_str) = id.strip_prefix("scale:set:") {
            if let Ok(pct) = pct_str.parse::<u16>() {
                ctx.set_scale_percent(pct);
                self.settings.scale_percent = pct.clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT);
                self.mark_settings_dirty();
            }
            self.close_popup(ctx);
            ctx.request_options_repaint();
            return false;
        }
        if matches!(id, "scale:dec5" | "scale:dec1" | "scale:inc1" | "scale:inc5") {
            let cur = ctx.dock_layout().scale_percent as i32;
            let delta = match id {
                "scale:dec5" => -5,
                "scale:dec1" => -1,
                "scale:inc1" => 1,
                _ => 5,
            };
            let next = (cur + delta).clamp(MIN_SCALE_PERCENT as i32, MAX_SCALE_PERCENT as i32) as u16;
            ctx.set_scale_percent(next);
            self.settings.scale_percent = next;
            self.mark_settings_dirty();
            ctx.request_popup_repaint();
            ctx.request_options_repaint();
            return false;
        }

        // Display / Audio Options
        match id {
            "opt:filter_smooth" => {
                ctx.set_scale_quality(ScaleQuality::Smooth);
                self.settings.smooth_filter = true;
                self.mark_settings_dirty();
                self.close_popup(ctx);
                ctx.request_options_repaint();
                return false;
            }
            "opt:filter_crisp" => {
                ctx.set_scale_quality(ScaleQuality::Crisp);
                self.settings.smooth_filter = false;
                self.mark_settings_dirty();
                self.close_popup(ctx);
                ctx.request_options_repaint();
                return false;
            }
            "opt:drag_ghost" => {
                ctx.set_move_resize_mode(MoveResizeMode::Ghost);
                self.settings.resize_drag_mode = ResizeDragMode::GhostOutline;
                self.mark_settings_dirty();
                self.close_popup(ctx);
                ctx.request_options_repaint();
                return false;
            }
            "opt:drag_live" => {
                ctx.set_move_resize_mode(MoveResizeMode::FastLive);
                self.settings.resize_drag_mode = ResizeDragMode::LiveFastPreview;
                self.mark_settings_dirty();
                self.close_popup(ctx);
                ctx.request_options_repaint();
                return false;
            }
            "opt:qual_highest" | "opt:qual_high" | "opt:qual_med" | "opt:qual_low" => {
                let q = match id {
                    "opt:qual_highest" => QualityTier::Highest,
                    "opt:qual_high" => QualityTier::High,
                    "opt:qual_med" => QualityTier::Medium,
                    _ => QualityTier::DataSaver,
                };
                self.settings.quality = q;
                self.spotify.set_quality(q);
                self.mark_settings_dirty();
                self.close_popup(ctx);
                ctx.request_options_repaint();
                return false;
            }
            "opt:toggle_norm" => {
                self.settings.normalize = !self.settings.normalize;
                self.audio.set_normalize(self.settings.normalize);
                self.spotify.set_normalize(self.settings.normalize);
                self.mark_settings_dirty();
                self.flash(if self.settings.normalize {
                    "AUTO-LEVEL (NORMALIZE): ON"
                } else {
                    "AUTO-LEVEL (NORMALIZE): OFF"
                });
                self.close_popup(ctx);
                ctx.request_options_repaint();
                return false;
            }
            "opt:toggle_mono" => {
                self.settings.mono = !self.settings.mono;
                self.audio.set_mono(self.settings.mono);
                self.mark_settings_dirty();
                self.close_popup(ctx);
                ctx.request_options_repaint();
                return false;
            }
            "opt:toggle_vis" => {
                self.vis_mode = match self.vis_mode {
                    ClassicVisMode::Spectrum => ClassicVisMode::Oscilloscope,
                    ClassicVisMode::Oscilloscope => ClassicVisMode::Off,
                    ClassicVisMode::Off => ClassicVisMode::Spectrum,
                };
                self.close_popup(ctx);
                ctx.request_options_repaint();
                return false;
            }
            "opt:cycle_eq" => {
                self.cmd_cycle_eq_preset();
                self.close_popup(ctx);
                ctx.request_options_repaint();
                return false;
            }
            _ => {}
        }

        // Playlist bottom menu & playlist-item context actions
        match id {
            "pl:focus_filter" | "pl:focus_search" => {
                self.search_focused = true;
                self.close_popup(ctx);
                return false;
            }
            "pl:clear_search" => {
                self.list_filter_text.clear();
                self.global_search_text.clear();
                self.search_focused = false;
                self.playlist_scroll = 0;
                self.close_popup(ctx);
                return false;
            }
            "pl:close_radio" => {
                self.spotify.clear_radio();
                if self.active_tab == ClassicPlTab::Radio {
                    self.select_pl_tab(ClassicPlTab::Queue);
                }
                self.close_popup(ctx);
                return false;
            }
            "pl:reset_size" => {
                let mut next = ctx.dock_layout().clone();
                next.apply_pl_size(PL_MIN_WIDTH, PL_HEIGHT, ctx.dpi_scale());
                ctx.set_dock_layout(next);
                self.settings.pl_height = PL_HEIGHT;
                self.mark_settings_dirty();
                self.close_popup(ctx);
                return false;
            }
            "pl:rem_current_local" => {
                if let Some(idx) = self.local_index {
                    if idx < self.local_tracks.len() {
                        self.local_tracks.remove(idx);
                        self.local_rev = self.local_rev.wrapping_add(1);
                        if self.local_tracks.is_empty() {
                            self.local_index = None;
                        } else {
                            self.local_index = Some(idx.min(self.local_tracks.len() - 1));
                        }
                    }
                }
                self.close_popup(ctx);
                return false;
            }
            "pl:clear_local" => {
                self.local_tracks.clear();
                self.local_tracks.shrink_to_fit();
                self.local_index = None;
                self.local_rev = self.local_rev.wrapping_add(1);
                self.close_popup(ctx);
                return false;
            }
            "pl:sort_local" => {
                self.local_tracks.sort_by(|a, b| {
                    a.title
                        .to_ascii_lowercase()
                        .cmp(&b.title.to_ascii_lowercase())
                });
                self.local_rev = self.local_rev.wrapping_add(1);
                self.close_popup(ctx);
                return false;
            }
            "pl:tab:queue" => {
                self.select_pl_tab(ClassicPlTab::Queue);
                self.close_popup(ctx);
                return false;
            }
            "pl:tab:search" => {
                self.select_pl_tab(ClassicPlTab::Search);
                self.close_popup(ctx);
                return false;
            }
            "pl:tab:playlists" => {
                self.select_pl_tab(ClassicPlTab::Playlists);
                self.close_popup(ctx);
                return false;
            }
            "pl:tab:liked" => {
                self.select_pl_tab(ClassicPlTab::Liked);
                self.close_popup(ctx);
                return false;
            }
            "pl:tab:recent" => {
                self.select_pl_tab(ClassicPlTab::Recent);
                self.close_popup(ctx);
                return false;
            }
            "pl:tab:radio" => {
                if self.has_radio_tab() {
                    self.select_pl_tab(ClassicPlTab::Radio);
                }
                self.close_popup(ctx);
                return false;
            }
            "pl:tab:dj" => {
                self.select_pl_tab(ClassicPlTab::Dj);
                self.close_popup(ctx);
                return false;
            }
            "pl:tab:devices" => {
                self.spotify.load_devices();
                let anchor = self
                    .popup_anchor
                    .or_else(|| Some(Self::anchor_point(ctx.last_click_screen_pos())));
                self.open_popup(ActivePopup::DevicesMenu, anchor, ctx);
                return false;
            }
            _ => {}
        }

        // Right-click Playlist row (`LISTS` tab) menu actions
        if id.starts_with("plitem:") {
            let Some(ActivePopup::PlaylistItemMenu { id: pl_id, name }) = self.active_popup.clone()
            else {
                return false;
            };
            match id {
                "plitem:play" => {
                    self.active_source = ActiveSource::Spotify;
                    self.stopped_by_user = false;
                    self.paused_position_secs = None;
                    self.spotify.play_context_uri(format!("spotify:playlist:{pl_id}"));
                    self.flash(format!("PLAYING: {name}"));
                    self.close_popup(ctx);
                }
                "plitem:open" => {
                    self.breadcrumb = Some(name.clone());
                    self.drill_playlist_id = Some(pl_id.clone());
                    self.list_filter_text.clear();
                    self.playlist_scroll = 0;
                    self.playlist_selected = None;
                    self.pending_slam_to_current = true;
                    self.spotify.load_playlist_tracks(pl_id, name);
                    self.close_popup(ctx);
                }
                "plitem:copy_link" => {
                    ctx.set_clipboard_text(&format!("https://open.spotify.com/playlist/{pl_id}"));
                    self.flash("COPIED PLAYLIST LINK");
                    self.close_popup(ctx);
                }
                _ => {}
            }
            return false;
        }

        // Right-click Track Context Menu (and `[+]` Add-to-Playlist picker) actions
        if id.starts_with("trk:") {
            let Some(ActivePopup::TrackMenu {
                track,
                playlist_id,
                ..
            }) = self.active_popup.clone()
            else {
                return false;
            };
            match id {
                "trk:back" => {
                    if let Some(ActivePopup::TrackMenu {
                        adding_to_playlist, ..
                    }) = self.active_popup.as_mut()
                    {
                        *adding_to_playlist = false;
                    }
                    ctx.request_popup_repaint();
                }
                "trk:sub_add_pl" => {
                    if let Some(ActivePopup::TrackMenu {
                        adding_to_playlist,
                        pl_scroll,
                        ..
                    }) = self.active_popup.as_mut()
                    {
                        *adding_to_playlist = true;
                        *pl_scroll = 0;
                    }
                    ctx.request_popup_repaint();
                }
                "trk:play_now" => {
                    if let Some(uri) = track.source.spotify_uri() {
                        if let Some(ref pid) = playlist_id {
                            self.play_spotify_track_in_context(
                                format!("spotify:playlist:{pid}"),
                                uri.to_string(),
                            );
                        } else if self.active_tab == ClassicPlTab::Liked && self.breadcrumb.is_none()
                        {
                            if let Some(user) = self.sp_snap.owner_username.clone() {
                                self.play_spotify_track_in_context(
                                    format!("spotify:user:{user}:collection"),
                                    uri.to_string(),
                                );
                            } else {
                                self.play_spotify_track(uri.to_string());
                            }
                        } else if self.active_tab == ClassicPlTab::Radio && self.breadcrumb.is_none()
                        {
                            self.play_spotify_radio_from(uri.to_string());
                        } else {
                            self.play_spotify_track(uri.to_string());
                        }
                    } else if let Some(path) = track.source.local_path() {
                        if let Some(idx) = self
                            .local_tracks
                            .iter()
                            .position(|t| t.source.local_path() == Some(path))
                        {
                            self.play_local_index(idx);
                        }
                    }
                    self.close_popup(ctx);
                }
                "trk:add_queue" => {
                    if let Some(uri) = track.source.spotify_uri() {
                        self.spotify.add_to_queue(uri.to_string());
                        self.flash(format!("+ QUEUED: {}", track.title));
                    }
                    self.close_popup(ctx);
                }
                "trk:toggle_like" => {
                    if let Some(uri) = track.source.spotify_uri() {
                        let was_liked = self.sp_snap.liked_uris.contains(uri);
                        self.spotify.toggle_saved_track(uri.to_string());
                        self.flash(if was_liked {
                            format!("- REMOVED FROM LIKED: {}", track.title)
                        } else {
                            format!("+ SAVED TO LIKED: {}", track.title)
                        });
                    }
                    self.close_popup(ctx);
                }
                "trk:remove_pl" => {
                    if let (Some(pid), Some(uri)) = (playlist_id, track.source.spotify_uri()) {
                        let pl_name = self.playlist_name_for_id(&pid);
                        self.spotify.remove_track_from_playlist(pid, uri.to_string());
                        self.flash(format!("- REMOVED FROM \"{pl_name}\": {}", track.title));
                    }
                    self.close_popup(ctx);
                }
                "trk:song_radio" => {
                    if let Some(uri) = track.source.spotify_uri() {
                        self.start_song_radio_for(uri.to_string(), track.title.clone(), false);
                    }
                    self.close_popup(ctx);
                }
                "trk:search_artist" => {
                    self.submit_global_spotify_search(track.artist.clone());
                    self.close_popup(ctx);
                }
                "trk:search_album" => {
                    self.submit_global_spotify_search(format!("{} {}", track.artist, track.album));
                    self.close_popup(ctx);
                }
                "trk:show_lyrics" => {
                    if let Some(uri) = track.source.spotify_uri() {
                        ctx.set_lyrics_visible(true);
                        self.last_lyrics_track_uri = uri.to_string();
                        self.spotify.load_lyrics(uri.to_string());
                    }
                    self.close_popup(ctx);
                }
                "trk:copy_link" => {
                    if let Some(uri) = track.source.spotify_uri() {
                        if let Some(url) = spotify_track_web_url(uri) {
                            ctx.set_clipboard_text(&url);
                            self.flash("COPIED SPOTIFY LINK");
                        }
                    }
                    self.close_popup(ctx);
                }
                other => {
                    if let Some(pid) = other.strip_prefix("trk:add_pl:") {
                        if let Some(uri) = track.source.spotify_uri() {
                            let pl_name = self.playlist_name_for_id(pid);
                            self.spotify
                                .add_track_to_playlist(pid.to_string(), uri.to_string());
                            self.flash(format!("+ ADDED TO \"{pl_name}\": {}", track.title));
                        }
                        self.close_popup(ctx);
                    }
                }
            }
        }
        false
    }
}

impl NativeAppController for AstoriaController {
    fn on_ready(&mut self, main_hwnd: u64, wake: HostWakeHandle) {
        self.wake = wake.clone();
        if self.snapshot_dirty {
            wake.wake();
        }
        if self.exit_after_ms.is_none() && main_hwnd != 0 {
            win_taskbar::attach(main_hwnd, self.current_win_taskbar_state());
            let _ = self.media_controls.attach_hwnd(main_hwnd as isize);
        }

        let mut sp_rx = self.spotify.subscribe_updates();
        let mut tb_rx = win_taskbar::take_receiver();
        let tx_bridge = self.bg_tx.clone();
        let wake_bridge = wake.clone();
        self.tokio_rt.spawn(async move {
            loop {
                tokio::select! {
                    res = sp_rx.changed() => {
                        if res.is_err() {
                            break;
                        }
                        let _ = tx_bridge.send(BgEvent::SpotifyUpdated);
                        wake_bridge.wake();
                    }
                    res = async {
                        match tb_rx.as_mut() {
                            Some(rx) => rx.recv().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        match res {
                            Some(cmd) => {
                                let _ = tx_bridge.send(BgEvent::TaskbarCmd(cmd));
                                wake_bridge.wake();
                            }
                            None => tb_rx = None,
                        }
                    }
                }
            }
        });

        if self.need_default_skin_fetch {
            let tx_skin = self.bg_tx.clone();
            let wake_skin = wake.clone();
            self.tokio_rt.spawn(async move {
                if let Ok(path) = skin_museum::fetch_default_base_skin().await {
                    let _ = tx_skin.send(BgEvent::DefaultSkinReady(path));
                    wake_skin.wake();
                }
            });
        }

        if let Some(ms) = self.exit_after_ms {
            let tx_exit = self.bg_tx.clone();
            let wake_exit = wake;
            self.tokio_rt.spawn(async move {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                let _ = tx_exit.send(BgEvent::SmokeExit);
                wake_exit.wake();
            });
        } else {
            // Defer silent startup update check so cold boot avoids eager rustls/native-cert allocation.
            let tx_upd = self.bg_tx.clone();
            let wake_upd = wake;
            self.tokio_rt.spawn(async move {
                tokio::time::sleep(Duration::from_secs(10)).await;
                let result = updater::check_for_update().await;
                let _ = tx_upd.send(BgEvent::UpdateCheckDone {
                    silent: true,
                    result,
                });
                wake_upd.wake();
            });
        }
    }

    fn on_action(&mut self, action: EngineAction, ctx: &mut EngineContext) -> bool {
        match action {
            EngineAction::Quit => {
                self.flush_settings_if_needed(true);
                win_taskbar::detach();
                self.should_quit = true;
                return true;
            }
            EngineAction::HotSwapReload => {
                return self.trigger_hotswap_reload();
            }
            EngineAction::Prev => self.cmd_prev(),
            EngineAction::Play => self.cmd_play(),
            EngineAction::Pause => self.cmd_pause(),
            EngineAction::Stop => self.cmd_stop(),
            EngineAction::Next => self.cmd_next(),
            EngineAction::Eject => {
                if let Some(files) = rfd::FileDialog::new()
                    .add_filter("Audio Files", AUDIO_PICKER_EXTS)
                    .pick_files()
                {
                    self.add_local_paths(files, true);
                }
            }
            EngineAction::ToggleShuffle => self.cmd_cycle_shuffle(),
            EngineAction::ToggleRepeat => self.cmd_cycle_repeat(),
            EngineAction::ToggleVis => {
                self.vis_mode = match self.vis_mode {
                    ClassicVisMode::Spectrum => ClassicVisMode::Oscilloscope,
                    ClassicVisMode::Oscilloscope => ClassicVisMode::Off,
                    ClassicVisMode::Off => ClassicVisMode::Spectrum,
                };
                ctx.request_options_repaint();
            }
            EngineAction::ToggleTimeMode => {
                self.settings.time_remaining = !self.settings.time_remaining;
                self.mark_settings_dirty();
            }
            EngineAction::SetMono(mono) => {
                self.settings.mono = mono;
                self.audio.set_mono(mono);
                self.mark_settings_dirty();
                self.flash(if mono { "MONO DOWNMIX" } else { "STEREO" });
                ctx.request_options_repaint();
            }
            EngineAction::ClutterOptions => {
                let next = !ctx.dock_layout().options.visible;
                if next {
                    self.sync_options_tab_data(self.options_state.tab);
                } else {
                    self.release_options_transient_buffers();
                }
                ctx.set_options_visible(next);
            }
            EngineAction::ClutterAlwaysOnTop => {
                self.settings.always_on_top = ctx.always_on_top();
                self.mark_settings_dirty();
                self.flash(if self.settings.always_on_top {
                    "ALWAYS ON TOP: ON"
                } else {
                    "ALWAYS ON TOP: OFF"
                });
                ctx.request_options_repaint();
            }
            EngineAction::ClutterInfo => {
                let next = !ctx.dock_layout().lyrics.visible;
                ctx.set_lyrics_visible(next);
                if next {
                    if let Some(uri) = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone()) {
                        self.last_lyrics_track_uri = uri.clone();
                        self.spotify.load_lyrics(uri);
                    }
                }
            }
            EngineAction::ClutterDoubleSize => {}
            EngineAction::MainMenu => {
                let pos = ctx.last_click_screen_pos();
                self.open_popup(ActivePopup::MainMenu, Some(Self::anchor_point(pos)), ctx);
            }
            EngineAction::WindowRightClick {
                window,
                local_pos,
                hit,
                screen_pos,
            } => {
                let popup = match window {
                    DockWindowId::Main => match hit {
                        Some(ClassicHit::ToggleVis) => ActivePopup::VisMenu,
                        Some(ClassicHit::ToggleTimeMode) => ActivePopup::ClockMenu,
                        Some(ClassicHit::Eject) => ActivePopup::PlaySourceMenu,
                        Some(
                            ClassicHit::Prev
                            | ClassicHit::Play
                            | ClassicHit::Pause
                            | ClassicHit::Stop
                            | ClassicHit::Next
                            | ClassicHit::Shuffle
                            | ClassicHit::Repeat,
                        ) => ActivePopup::TransportMenu,
                        _ => {
                            let (lx, ly) = local_pos;
                            let shaded = ctx.dock_layout().main.shaded;
                            let in_marquee = if shaded {
                                (75.0..=195.0).contains(&lx) && (0.0..=14.0).contains(&ly)
                            } else {
                                (111.0..=265.0).contains(&lx) && (22.0..=38.0).contains(&ly)
                            };
                            if in_marquee {
                                ActivePopup::NowPlayingMenu
                            } else {
                                ActivePopup::MainMenu
                            }
                        }
                    },
                    DockWindowId::Eq => ActivePopup::EqMenu { presets_only: false },
                    DockWindowId::Playlist => match hit {
                        Some(ClassicHit::PlAdd) => ActivePopup::PlAddMenu,
                        Some(ClassicHit::PlRem) => ActivePopup::PlRemMenu,
                        Some(ClassicHit::PlSel) => ActivePopup::PlSelMenu,
                        Some(ClassicHit::PlMisc) => ActivePopup::PlMiscMenu,
                        Some(ClassicHit::PlListOpts) => ActivePopup::PlListOptsMenu,
                        _ => ActivePopup::PlEmptyMenu,
                    },
                    DockWindowId::Lyrics => ActivePopup::LyricsMenu,
                    DockWindowId::Options => ActivePopup::OptionsMenu,
                };
                self.open_popup(popup, Some(Self::anchor_point(screen_pos)), ctx);
            }
            EngineAction::ToggleEq => {
                self.settings.classic_show_eq = ctx.dock_layout().eq.visible;
                self.mark_settings_dirty();
                ctx.request_options_repaint();
            }
            EngineAction::TogglePl => {
                self.settings.classic_show_pl = ctx.dock_layout().playlist.visible;
                self.mark_settings_dirty();
                ctx.request_options_repaint();
            }
            EngineAction::ToggleLyrics => {
                if ctx.dock_layout().lyrics.visible {
                    if let Some(uri) = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone()) {
                        self.last_lyrics_track_uri = uri.clone();
                        self.spotify.load_lyrics(uri);
                    }
                }
                ctx.request_options_repaint();
            }
            EngineAction::ToggleOptions
            | EngineAction::ToggleOptionsExpand
            | EngineAction::ToggleOptionsShade => {
                if !ctx.dock_layout().options.visible {
                    self.release_options_transient_buffers();
                }
                ctx.request_options_repaint();
            }
            EngineAction::CloseOptions => {
                self.release_options_transient_buffers();
                ctx.request_options_repaint();
            }
            EngineAction::ToggleShade
            | EngineAction::ToggleEqShade
            | EngineAction::TogglePlShade
            | EngineAction::ToggleLyricsShade
            | EngineAction::CloseLyrics
            | EngineAction::MinimizeWindow => {}
            EngineAction::Seek(frac) => self.cmd_seek_frac(frac),
            EngineAction::Volume(vol) => self.cmd_set_volume(vol),
            EngineAction::Balance(bal) => {
                let b = bal.clamp(-1.0, 1.0);
                self.settings.balance = b;
                self.audio.set_balance(b);
                let label = if b.abs() < 0.005 {
                    "BALANCE: CENTER".to_string()
                } else if b < 0.0 {
                    format!("BALANCE: {}% LEFT", ((-b) * 100.0).round() as u8)
                } else {
                    format!("BALANCE: {}% RIGHT", (b * 100.0).round() as u8)
                };
                self.flash_marquee(label);
                self.mark_settings_dirty();
            }
            EngineAction::EqToggleOn => {
                self.settings.eq_enabled = !self.settings.eq_enabled;
                self.push_eq();
                self.mark_settings_dirty();
                ctx.request_options_repaint();
            }
            EngineAction::EqToggleAuto => {
                // Audio-domain specific: EQ [AUTO] toggles Auto-Level (Volume Normalization).
                let next = !self.settings.normalize;
                self.settings.normalize = next;
                self.audio.set_normalize(next);
                self.spotify.set_normalize(next);
                self.mark_settings_dirty();
                self.flash(if next {
                    "AUTO-LEVEL (NORMALIZE): ON"
                } else {
                    "AUTO-LEVEL (NORMALIZE): OFF"
                });
                ctx.request_options_repaint();
            }
            EngineAction::EqPresets => {
                let pos = ctx.last_click_screen_pos();
                self.open_popup(
                    ActivePopup::EqMenu { presets_only: true },
                    Some(Self::anchor_point(pos)),
                    ctx,
                );
            }
            EngineAction::EqPreamp(db) => {
                self.settings.eq_preamp_db = db.clamp(-12.0, 12.0);
                self.push_eq();
                self.mark_settings_dirty();
            }
            EngineAction::EqBand { band, db } if band < 10 => {
                self.settings.eq_bands_db[band] = db.clamp(-12.0, 12.0);
                self.eq_preset_idx = detect_eq_preset_index(&self.settings.eq_bands_db);
                self.push_eq();
                self.mark_settings_dirty();
            }
            EngineAction::EqBand { .. } => {}
            EngineAction::PlaylistRowClick(idx) => {
                // Single-click selects track rows (Winamp & Spotify Desktop parity);
                // double-click (or Enter) plays the track. Playlists & action rows activate directly.
                if let Some(target) = self.resolve_pl_row_target(idx) {
                    match target {
                        PlRowTarget::SpotifyTrack { .. } | PlRowTarget::LocalTrack(_) => {
                            self.playlist_selected = Some(idx);
                            self.awaiting_queue_slam = false;
                        }
                        PlRowTarget::InfoOnly => {}
                        _ => self.activate_playlist_row(idx, ctx),
                    }
                }
            }
            EngineAction::PlaylistRowDoubleClick(idx) => {
                self.activate_playlist_row(idx, ctx);
            }
            EngineAction::PlaylistRowRightClick { index, screen_pos } => {
                self.playlist_selected = Some(index);
                if let Some(target) = self.resolve_pl_row_target(index) {
                    match target {
                        PlRowTarget::SpotifyTrack {
                            track, playlist_id, ..
                        } => {
                            self.open_popup(
                                ActivePopup::TrackMenu {
                                    track,
                                    playlist_id,
                                    adding_to_playlist: false,
                                    pl_scroll: 0,
                                    from_plus_button: false,
                                },
                                Some(Self::anchor_point(screen_pos)),
                                ctx,
                            );
                        }
                        PlRowTarget::LocalTrack(li) => {
                            if let Some(track) = self.local_tracks.get(li).cloned() {
                                self.open_popup(
                                    ActivePopup::TrackMenu {
                                        track,
                                        playlist_id: None,
                                        adding_to_playlist: false,
                                        pl_scroll: 0,
                                        from_plus_button: false,
                                    },
                                    Some(Self::anchor_point(screen_pos)),
                                    ctx,
                                );
                            }
                        }
                        PlRowTarget::SpotifyPlaylist { id, name } => {
                            self.open_popup(
                                ActivePopup::PlaylistItemMenu { id, name },
                                Some(Self::anchor_point(screen_pos)),
                                ctx,
                            );
                        }
                        _ => {
                            self.open_popup(
                                ActivePopup::PlEmptyMenu,
                                Some(Self::anchor_point(screen_pos)),
                                ctx,
                            );
                        }
                    }
                }
            }
            EngineAction::PlaylistScroll(delta) => {
                self.ensure_pl_view_cache();
                let vis = playlist_visible_rows_for_state(
                    ctx.dock_layout().pl_height,
                    true,
                    self.has_visible_radio_chips(),
                );
                let max_sc = self.pl_view_cache.total_rows.saturating_sub(vis);
                let cur = self.playlist_scroll as i64;
                self.playlist_scroll = (cur + delta as i64).clamp(0, max_sc as i64) as usize;
            }
            EngineAction::PlaylistScrollToRatio(ratio) => {
                self.ensure_pl_view_cache();
                let vis = playlist_visible_rows_for_state(
                    ctx.dock_layout().pl_height,
                    true,
                    self.has_visible_radio_chips(),
                );
                let max_sc = self.pl_view_cache.total_rows.saturating_sub(vis);
                self.playlist_scroll =
                    ((ratio.clamp(0.0, 1.0) as f64 * max_sc as f64).round() as usize).min(max_sc);
            }
            EngineAction::PlRadioChipClick(idx) => {
                let (chips, signals) = self.build_radio_chip_entries();
                if let (Some(chip), Some(sig_id)) = (chips.get(idx), signals.get(idx)) {
                    self.spotify.apply_radio_signal(sig_id.clone());
                    if sig_id == "session-control-reset" || chip.selected {
                        self.flash("RADIO: RESETTING...");
                    } else {
                        self.flash(format!("RADIO: {}...", chip.label.to_ascii_uppercase()));
                    }
                }
            }
            EngineAction::PlRadioChipScroll(delta) => {
                let (chips, _) = self.build_radio_chip_entries();
                let max_sc = chips.len().saturating_sub(1) as i32;
                let cur = self.radio_chip_scroll as i32;
                self.radio_chip_scroll = (cur + delta).clamp(0, max_sc) as usize;
            }
            EngineAction::PlTabSelected(tab) => self.select_pl_tab(tab),
            EngineAction::PlBreadcrumbBack => {
                self.breadcrumb = None;
                self.drill_playlist_id = None;
                self.list_filter_text.clear();
                self.playlist_scroll = 0;
                self.playlist_selected = None;
            }
            EngineAction::PlBreadcrumbPlayAll => {
                if let Some(ref pid) = self.drill_playlist_id {
                    self.active_source = ActiveSource::Spotify;
                    self.stopped_by_user = false;
                    self.paused_position_secs = None;
                    self.spotify.play_context_uri(format!("spotify:playlist:{pid}"));
                } else if let Some(first_uri) = self
                    .sp_snap
                    .active_tracks
                    .first()
                    .and_then(|t| t.source.spotify_uri())
                    .map(str::to_string)
                {
                    self.play_spotify_track(first_uri);
                }
            }
            EngineAction::PlSearchFocusChanged(focused) => {
                self.search_focused = focused;
                if !focused {
                    self.swallow_next_slash_char = false;
                }
            }
            EngineAction::PlSearchChar(ch) => {
                if self.swallow_next_slash_char {
                    self.swallow_next_slash_char = false;
                    if ch == '/' {
                        // Ignore the WM_CHAR paired with the '/' shortcut KeyDown.
                        let dock_copy = ctx.dock_layout().clone();
                        self.rebuild_render_snapshot(
                            Some(&dock_copy),
                            Some((ctx.scale_quality(), ctx.move_resize_mode())),
                        );
                        return self.should_quit;
                    }
                }
                if self.is_global_search_bar() {
                    if self.global_search_text.len() < 120 {
                        self.global_search_text.push(ch);
                    }
                } else if self.list_filter_text.len() < 120 {
                    self.list_filter_text.push(ch);
                    self.playlist_scroll = 0;
                    self.playlist_selected = None;
                }
            }
            EngineAction::PlSearchBackspace => {
                if self.is_global_search_bar() {
                    self.global_search_text.pop();
                } else {
                    self.list_filter_text.pop();
                    self.playlist_scroll = 0;
                    self.playlist_selected = None;
                }
            }
            EngineAction::PlSearchPaste(text) => {
                let target = if self.is_global_search_bar() {
                    &mut self.global_search_text
                } else {
                    self.playlist_scroll = 0;
                    self.playlist_selected = None;
                    &mut self.list_filter_text
                };
                for ch in text.chars() {
                    if !ch.is_control() && target.len() < 120 {
                        target.push(ch);
                    }
                }
            }
            EngineAction::PlSearchSubmitted => {
                if self.is_global_search_bar() {
                    let q = self.global_search_text.clone();
                    self.submit_global_spotify_search(q);
                } else {
                    // Enter in live list filter unfocuses and highlights the top match
                    self.search_focused = false;
                    self.ensure_pl_view_cache();
                    if self.pl_view_cache.total_rows > 0 && !self.pl_view_cache.is_placeholder {
                        self.playlist_selected = Some(0);
                    }
                }
            }
            EngineAction::PlSearchClear => {
                self.list_filter_text.clear();
                self.playlist_scroll = 0;
                self.playlist_selected = None;
                self.search_focused = false;
            }
            EngineAction::PlQuickLyrics => {
                let next = !ctx.dock_layout().lyrics.visible;
                ctx.set_lyrics_visible(next);
                if next {
                    if let Some(uri) = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone()) {
                        self.last_lyrics_track_uri = uri.clone();
                        self.spotify.load_lyrics(uri);
                    }
                }
                ctx.request_options_repaint();
            }
            EngineAction::PlQuickConnect => {
                let pos = ctx.last_click_screen_pos();
                self.spotify.load_devices();
                self.open_popup(
                    ActivePopup::DevicesMenu,
                    Some(Self::anchor_point(pos)),
                    ctx,
                );
            }
            EngineAction::PlAdd => {
                // Spotify Desktop `(+)` ergonomics:
                // - If Spotify now-playing is NOT liked: 1-click immediately Likes it.
                // - If ALREADY liked: open quick Add-to-Playlist + Like toggle picker at cursor.
                // - Otherwise: open PlAddMenu (local files / search).
                let pos = ctx.last_click_screen_pos();
                if let Some(track) = self.now_playing_as_track() {
                    let is_liked = track
                        .source
                        .spotify_uri()
                        .is_some_and(|u| self.sp_snap.liked_uris.contains(u));
                    if !is_liked {
                        if let Some(uri) = track.source.spotify_uri() {
                            self.spotify.toggle_saved_track(uri.to_string());
                            self.flash(format!("+ SAVED TO LIKED: {}", track.title));
                        }
                    } else {
                        self.open_popup(
                            ActivePopup::TrackMenu {
                                track,
                                playlist_id: None,
                                adding_to_playlist: true,
                                pl_scroll: 0,
                                from_plus_button: true,
                            },
                            Some(Self::anchor_point(pos)),
                            ctx,
                        );
                    }
                } else {
                    self.open_popup(ActivePopup::PlAddMenu, Some(Self::anchor_point(pos)), ctx);
                }
            }
            EngineAction::PlRem => {
                // Symmetric 1-click Unlike on `[-]` when Now Playing is in Liked Songs;
                // right-clicking `[-]` (or left-clicking when not liked) opens PlRemMenu.
                let pos = ctx.last_click_screen_pos();
                if let Some(np) = self.sp_snap.now_playing.clone() {
                    if self.sp_snap.liked_uris.contains(&np.uri) {
                        self.spotify.toggle_saved_track(np.uri);
                        self.flash(format!("- REMOVED FROM LIKED: {}", np.title));
                    } else {
                        self.open_popup(ActivePopup::PlRemMenu, Some(Self::anchor_point(pos)), ctx);
                    }
                } else {
                    self.open_popup(ActivePopup::PlRemMenu, Some(Self::anchor_point(pos)), ctx);
                }
            }
            EngineAction::PlSel => {
                let pos = ctx.last_click_screen_pos();
                self.open_popup(ActivePopup::PlSelMenu, Some(Self::anchor_point(pos)), ctx);
            }
            EngineAction::PlMisc => {
                let pos = ctx.last_click_screen_pos();
                self.open_popup(ActivePopup::PlMiscMenu, Some(Self::anchor_point(pos)), ctx);
            }
            EngineAction::PlListOpts => {
                let pos = ctx.last_click_screen_pos();
                self.open_popup(
                    ActivePopup::PlListOptsMenu,
                    Some(Self::anchor_point(pos)),
                    ctx,
                );
            }
            EngineAction::LyricsScroll(delta) => {
                let lh = ctx.dock_layout().lyrics_height;
                let vis = ((lh.saturating_sub(50)) / 11).max(1) as usize;
                let max_sc = self.sp_snap.lyrics.lines.len().saturating_sub(vis);
                let cur = self.lyrics_scroll as i32;
                self.lyrics_scroll = (cur + delta).clamp(0, max_sc as i32) as usize;
                self.lyrics_manual_scroll_until = Some(Instant::now() + Duration::from_secs(6));
            }
            EngineAction::LyricsLineClick(idx) => {
                if self.sp_snap.lyrics.synced {
                    if let Some(line) = self.sp_snap.lyrics.lines.get(idx) {
                        let secs = line.start_time_ms as f64 / 1000.0;
                        self.stopped_by_user = false;
                        self.last_spotify_pos_secs = secs;
                        self.last_spotify_pos_sync = Instant::now();
                        self.spotify.seek_secs(secs);
                    }
                }
            }
            EngineAction::DialogAction(id) => {
                if self.handle_dialog_action(&id, ctx) {
                    return true;
                }
            }
            EngineAction::DialogRightClickRow { .. } => {}
            EngineAction::DialogInputFocus(id) => {
                if id == "soloist_key" {
                    self.options_state.soloist_key_focused = true;
                    self.options_state.jam_link_focused = false;
                    self.options_state.museum_query_focused = false;
                } else if id == "jam_link" {
                    self.options_state.jam_link_focused = true;
                    self.options_state.soloist_key_focused = false;
                    self.options_state.museum_query_focused = false;
                } else if id == "museum_query" {
                    self.options_state.museum_query_focused = true;
                    self.options_state.soloist_key_focused = false;
                    self.options_state.jam_link_focused = false;
                }
                if id == "jam_link" {
                    ctx.request_popup_repaint();
                }
                ctx.request_options_repaint();
            }
            EngineAction::DialogInputChar { id, ch } => {
                if id == "soloist_key" && self.options_state.soloist_key_input.len() < 256 {
                    self.options_state.soloist_key_input.push(ch);
                } else if id == "jam_link" && self.options_state.jam_link_input.len() < 256 {
                    self.options_state.jam_link_input.push(ch);
                    ctx.request_popup_repaint();
                } else if id == "museum_query" && self.options_state.museum_query.len() < 80 {
                    self.options_state.museum_query.push(ch);
                }
                ctx.request_options_repaint();
            }
            EngineAction::DialogInputBackspace(id) => {
                if id == "soloist_key" {
                    self.options_state.soloist_key_input.pop();
                } else if id == "jam_link" {
                    self.options_state.jam_link_input.pop();
                    ctx.request_popup_repaint();
                } else if id == "museum_query" {
                    self.options_state.museum_query.pop();
                }
                ctx.request_options_repaint();
            }
            EngineAction::DialogInputPaste { id, text } => {
                if id == "soloist_key" {
                    for ch in text.chars() {
                        if !ch.is_control() && self.options_state.soloist_key_input.len() < 256 {
                            self.options_state.soloist_key_input.push(ch);
                        }
                    }
                } else if id == "jam_link" {
                    for ch in text.chars() {
                        if !ch.is_control() && self.options_state.jam_link_input.len() < 256 {
                            self.options_state.jam_link_input.push(ch);
                        }
                    }
                    ctx.request_popup_repaint();
                } else if id == "museum_query" {
                    for ch in text.chars() {
                        if !ch.is_control() && self.options_state.museum_query.len() < 80 {
                            self.options_state.museum_query.push(ch);
                        }
                    }
                }
                ctx.request_options_repaint();
            }
            EngineAction::DialogInputSubmit { submit_id, .. } => {
                if self.handle_dialog_action(&submit_id, ctx) {
                    return true;
                }
            }
            EngineAction::DialogScroll { id, delta } => {
                if id.as_deref() == Some("opt_display_scroll") {
                    self.options_state.display_scroll =
                        ((self.options_state.display_scroll as i32) + delta).clamp(0, 18) as usize;
                    ctx.request_options_repaint();
                } else if id.as_deref() == Some("opt_audio_scroll") {
                    let max_sc = 18usize.saturating_add(self.output_devices.len());
                    self.options_state.audio_scroll =
                        ((self.options_state.audio_scroll as i32) + delta)
                            .clamp(0, max_sc as i32) as usize;
                    ctx.request_options_repaint();
                } else if id.as_deref() == Some("opt_spotify_scroll") {
                    self.options_state.spotify_scroll =
                        ((self.options_state.spotify_scroll as i32) + delta).clamp(0, 18) as usize;
                    ctx.request_options_repaint();
                } else if id.as_deref() == Some("opt_skins_list") {
                    let max_sc = (self.cached_skins.len() + 1).saturating_sub(4);
                    self.options_state.local_skins_scroll =
                        ((self.options_state.local_skins_scroll as i32) + delta)
                            .clamp(0, max_sc as i32) as usize;
                    ctx.request_options_repaint();
                } else if id.as_deref() == Some("opt_museum_list") {
                    let max_sc = self.options_state.museum_results.len().saturating_sub(4);
                    self.options_state.museum_scroll =
                        ((self.options_state.museum_scroll as i32) + delta)
                            .clamp(0, max_sc as i32) as usize;
                    ctx.request_options_repaint();
                } else {
                    if let Some(ActivePopup::TrackMenu {
                        adding_to_playlist: true,
                        pl_scroll,
                        ..
                    }) = self.active_popup.as_mut()
                    {
                        let max_sc = self.sp_snap.playlists.len().saturating_sub(8);
                        *pl_scroll =
                            ((*pl_scroll as i32) + delta).clamp(0, max_sc as i32) as usize;
                    }
                    ctx.request_popup_repaint();
                }
            }
            EngineAction::DialogDismissed => self.close_popup(ctx),
            EngineAction::FilesDropped { paths, .. } => {
                let mut audio_paths = Vec::new();
                for path in paths {
                    if is_wsz_path(&path) {
                        self.apply_skin_from_path(&path, ctx);
                    } else {
                        audio_paths.push(path);
                    }
                }
                if !audio_paths.is_empty() {
                    self.add_local_paths(audio_paths, true);
                }
            }
            EngineAction::DockLayoutChanged(layout) => {
                self.settings.pl_height = layout.pl_height;
                self.settings.scale_percent = layout.scale_percent;
                self.settings.classic_show_eq = layout.eq.visible;
                self.settings.classic_show_pl = layout.playlist.visible;
                self.settings.dock_layout = Some(layout);
                self.mark_settings_dirty();
            }
            EngineAction::ScaleChanged(scale) => {
                self.settings.scale_percent = scale;
                self.mark_settings_dirty();
                ctx.request_options_repaint();
            }
            EngineAction::PlHeightChanged(h) => {
                self.settings.pl_height = h;
                self.mark_settings_dirty();
            }
            EngineAction::PlSizeChanged { height, .. } => {
                self.settings.pl_height = height;
                self.mark_settings_dirty();
            }
            EngineAction::LyricsSizeChanged { .. } => {
                self.mark_settings_dirty();
            }
            EngineAction::OptionsSizeChanged { .. } => {
                self.mark_settings_dirty();
                ctx.request_options_repaint();
            }
            EngineAction::AlwaysOnTopChanged(on_top) => {
                self.settings.always_on_top = on_top;
                self.mark_settings_dirty();
                ctx.request_options_repaint();
            }
            EngineAction::ScaleQualityChanged(q) => {
                self.settings.smooth_filter = q == ScaleQuality::Smooth;
                self.mark_settings_dirty();
                ctx.request_options_repaint();
            }
            EngineAction::MoveResizeModeChanged(m) => {
                self.settings.resize_drag_mode = match m {
                    MoveResizeMode::Ghost => ResizeDragMode::GhostOutline,
                    MoveResizeMode::FastLive => ResizeDragMode::LiveFastPreview,
                };
                self.mark_settings_dirty();
                ctx.request_options_repaint();
            }
            EngineAction::ModernModeChanged(_) => {}
            EngineAction::WindowCommand(_) | EngineAction::TaskbarCreated => {}
            EngineAction::KeyShortcut { key, modifiers } => {
                if modifiers.ctrl && modifiers.shift && !modifiers.alt && key == KeyCode::Char('r') {
                    return self.trigger_hotswap_reload();
                }
                if modifiers.ctrl && modifiers.shift && !modifiers.alt && key == KeyCode::Char('d') {
                    self.spotify.load_devices();
                    let main_rect = ctx.window_rect(DockWindowId::Main);
                    let anchor = ScreenRect::new(main_rect.x + 12, main_rect.y + 18, 0, 0);
                    self.open_popup(ActivePopup::DevicesMenu, Some(anchor), ctx);
                } else if modifiers.ctrl && !modifiers.alt && key == KeyCode::Char('p') {
                    let next = !ctx.dock_layout().options.visible;
                    if next {
                        self.sync_options_tab_data(self.options_state.tab);
                    } else {
                        self.release_options_transient_buffers();
                    }
                    ctx.set_options_visible(next);
                } else if modifiers.ctrl && !modifiers.alt && key == KeyCode::Char('k') {
                    self.select_pl_tab(ClassicPlTab::Search);
                } else if modifiers.ctrl && !modifiers.alt && key == KeyCode::Char('f') {
                    self.search_focused = true;
                } else if modifiers.ctrl && !modifiers.alt && key == KeyCode::Char('a') {
                    let next = !self.settings.always_on_top;
                    self.settings.always_on_top = next;
                    ctx.set_always_on_top(next);
                    self.mark_settings_dirty();
                    self.flash(if next {
                        "ALWAYS ON TOP: ON"
                    } else {
                        "ALWAYS ON TOP: OFF"
                    });
                } else if modifiers.alt && key == KeyCode::Char('g') {
                    let next = !ctx.dock_layout().eq.visible;
                    ctx.set_eq_visible(next);
                    self.settings.classic_show_eq = next;
                    self.mark_settings_dirty();
                } else if modifiers.alt && key == KeyCode::Char('e') {
                    let next = !ctx.dock_layout().playlist.visible;
                    ctx.set_pl_visible(next);
                    self.settings.classic_show_pl = next;
                    self.mark_settings_dirty();
                } else if modifiers.alt && key == KeyCode::Char('l') {
                    let next = !ctx.dock_layout().lyrics.visible;
                    ctx.set_lyrics_visible(next);
                    if next {
                        if let Some(uri) = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone())
                        {
                            self.last_lyrics_track_uri = uri.clone();
                            self.spotify.load_lyrics(uri);
                        }
                    }
                } else if modifiers.alt && key == KeyCode::Char('s') {
                    self.options_state.skin_subtab = OptionsSkinSubtab::Museum;
                    self.open_options_on_tab(OptionsTab::Skins, ctx);
                    if self.options_state.museum_results.is_empty()
                        && !self.options_state.museum_loading
                    {
                        let q = self.options_state.museum_query.clone();
                        self.spawn_museum_search(q);
                    }
                } else if !modifiers.ctrl && !modifiers.alt {
                    match key {
                        KeyCode::Enter => {
                            if let Some(sel) = self.playlist_selected {
                                self.activate_playlist_row(sel, ctx);
                            }
                        }
                        KeyCode::Space => self.cmd_pause(),
                        KeyCode::Char('h') => self.cmd_toggle_like_now_playing(),
                        KeyCode::Char('/') => {
                            if !self.search_focused {
                                self.search_focused = true;
                                self.swallow_next_slash_char = true;
                            }
                        }
                        KeyCode::Char('z') => self.cmd_prev(),
                        KeyCode::Char('x') => self.cmd_play(),
                        KeyCode::Char('c') => self.cmd_pause(),
                        KeyCode::Char('v') => self.cmd_stop(),
                        KeyCode::Char('b') => self.cmd_next(),
                        KeyCode::Char('s') => self.cmd_cycle_shuffle(),
                        KeyCode::Char('r') => self.cmd_cycle_repeat(),
                        KeyCode::Char('l') => {
                            if let Some(files) = rfd::FileDialog::new()
                                .add_filter("Audio Files", AUDIO_PICKER_EXTS)
                                .pick_files()
                            {
                                self.add_local_paths(files, true);
                            }
                        }
                        KeyCode::Up => self.cmd_set_volume(self.settings.volume + 0.05),
                        KeyCode::Down => self.cmd_set_volume(self.settings.volume - 0.05),
                        KeyCode::PageDown => {
                            self.ensure_pl_view_cache();
                            let vis = playlist_visible_rows_for_state(
                                ctx.dock_layout().pl_height,
                                true,
                                self.has_visible_radio_chips(),
                            );
                            let max_sc = self.pl_view_cache.total_rows.saturating_sub(vis);
                            let step = vis.saturating_sub(1).max(1);
                            self.playlist_scroll =
                                self.playlist_scroll.saturating_add(step).min(max_sc);
                        }
                        KeyCode::PageUp => {
                            let vis = playlist_visible_rows_for_state(
                                ctx.dock_layout().pl_height,
                                true,
                                self.has_visible_radio_chips(),
                            );
                            let step = vis.saturating_sub(1).max(1);
                            self.playlist_scroll = self.playlist_scroll.saturating_sub(step);
                        }
                        KeyCode::Home => {
                            self.playlist_scroll = 0;
                        }
                        KeyCode::End => {
                            self.ensure_pl_view_cache();
                            let vis = playlist_visible_rows_for_state(
                                ctx.dock_layout().pl_height,
                                true,
                                self.has_visible_radio_chips(),
                            );
                            self.playlist_scroll =
                                self.pl_view_cache.total_rows.saturating_sub(vis);
                        }
                        _ => {}
                    }
                }
            }
        }

        self.sync_loopback_vis();
        self.sync_win_taskbar();
        self.sync_os_media_controls();
        let dock_copy = ctx.dock_layout().clone();
        self.rebuild_render_snapshot(
            Some(&dock_copy),
            Some((ctx.scale_quality(), ctx.move_resize_mode())),
        );
        self.should_quit
    }

    fn poll_tick(&mut self, _dt_ms: u32, ctx: &mut EngineContext) {
        let mut need_rebuild = self.snapshot_dirty;

        // 1. Drain background events (Spotify snapshots, Windows taskbar clicks, Skin downloads, cover art, smoke exit)
        while let Ok(ev) = self.bg_rx.try_recv() {
            need_rebuild = true;
            match ev {
                BgEvent::SpotifyUpdated => {
                    let prev_pos = self.sp_snap.position_secs;
                    let prev_state = self.sp_snap.play_state;
                    let prev_np_track = self.now_playing_as_track();
                    let prev_np_uri = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone());
                    let prev_radio_len = self.sp_snap.radio_tracks.len();
                    let prev_queue_rev = self.sp_snap.queue_rev;
                    let prev_queue_prev_len = self.queue_prev_slice().len();

                    self.sp_snap = self.spotify.snapshot();

                    // Maintain local session previous-track history fallback when Soloist
                    // queue_previous is unavailable, and slam scroll on track changes (Shuffle/Next/Prev).
                    let new_uri = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone());
                    if new_uri != self.last_now_playing_uri {
                        if let (Some(prev_trk), Some(ref cur_u)) = (prev_np_track, &new_uri) {
                            if self
                                .session_queue_prev
                                .last()
                                .is_some_and(|t| t.id == *cur_u)
                            {
                                // Stepped backwards in queue history
                                self.session_queue_prev.pop();
                            } else if prev_trk.id != *cur_u {
                                self.session_queue_prev.push(prev_trk);
                                if self.session_queue_prev.len() > 50 {
                                    self.session_queue_prev.remove(0);
                                }
                            }
                        }
                        self.last_now_playing_uri = new_uri.clone();
                        self.last_spotify_pos_secs = self.sp_snap.position_secs;
                        self.last_spotify_pos_sync = Instant::now();
                        if self.sp_snap.play_state == PlayState::Playing {
                            self.stopped_by_user = false;
                            self.paused_position_secs = None;
                        }
                        self.pending_slam_to_current = true;
                        self.awaiting_queue_slam = true;
                    }

                    // Re-slam Queue highlight once Soloist's post-TrackChanged GetQueue arrives
                    if self.sp_snap.queue_rev != prev_queue_rev {
                        if self.awaiting_queue_slam
                            || (self.active_tab == ClassicPlTab::Queue
                                && self.breadcrumb.is_none()
                                && (self.playlist_selected.is_none()
                                    || self.playlist_selected == Some(prev_queue_prev_len)))
                        {
                            self.pending_slam_to_current = true;
                            self.awaiting_queue_slam = false;
                        }
                    }

                    // Auto-start Radio playback when initiated from "Start Song Radio"
                    if self.pending_autoplay_radio
                        && prev_radio_len == 0
                        && !self.sp_snap.radio_tracks.is_empty()
                    {
                        self.pending_autoplay_radio = false;
                        if let Some(first_uri) = self
                            .sp_snap
                            .radio_tracks
                            .first()
                            .and_then(|t| t.source.spotify_uri())
                            .map(str::to_string)
                        {
                            self.play_spotify_radio_from(first_uri);
                        }
                    }

                    if (self.sp_snap.position_secs - prev_pos).abs() > 0.01
                        || self.sp_snap.play_state != prev_state
                    {
                        self.last_spotify_pos_secs = self.sp_snap.position_secs;
                        self.last_spotify_pos_sync = Instant::now();
                    }
                    if self.sp_snap.play_state == PlayState::Playing
                        && (self.sp_snap.position_secs > 0.25
                            || self.sp_snap.play_state != prev_state
                            || new_uri != prev_np_uri)
                    {
                        self.stopped_by_user = false;
                        self.paused_position_secs = None;
                    }

                    // Keep local shuffle/repeat state synchronized with remote Connect/Soloist updates
                    self.settings.shuffle = self.sp_snap.shuffle;
                    self.settings.smart_shuffle = self.sp_snap.smart_shuffle;
                    self.settings.repeat = self.sp_snap.repeat_context;
                    self.settings.repeat_track = self.sp_snap.repeat_track;

                    // Keep local volume slider honest with remote Connect or hot-swap Soloist volume
                    if self.sp_snap.volume_seq != self.last_sp_volume_seq {
                        self.last_sp_volume_seq = self.sp_snap.volume_seq;
                        let recent_local_drag = self
                            .last_local_volume_set_at
                            .is_some_and(|t| t.elapsed() < Duration::from_millis(400));
                        if !recent_local_drag {
                            if let Some(vp) = self.sp_snap.volume_pct {
                                let next_vol = (vp.min(100) as f32) / 100.0;
                                if (next_vol - self.settings.volume).abs() >= 0.005 {
                                    self.settings.volume = next_vol;
                                    self.audio.set_volume(next_vol);
                                    self.audio.set_external_vis_volume(next_vol);
                                    self.mark_settings_dirty();
                                }
                            }
                        }
                    }

                    // Surface verified server-confirmed Spotify mutation feedback (Likes/Playlists/Jam)
                    if self.sp_snap.action_feedback_seq != self.last_sp_feedback_seq {
                        self.last_sp_feedback_seq = self.sp_snap.action_feedback_seq;
                        if let Some(msg) = self.sp_snap.action_feedback.clone() {
                            self.flash(msg);
                        }
                    }

                    // Auto-copy Jam invite link to clipboard when Start a Jam completes
                    if self.pending_copy_jam_link {
                        if let Some(ref jam) = self.sp_snap.jam {
                            self.pending_copy_jam_link = false;
                            if !jam.share_url.is_empty() {
                                ctx.set_clipboard_text(&jam.share_url);
                                self.flash("JAM STARTED - INVITE LINK COPIED");
                            }
                        } else if !self.sp_snap.jam_loading {
                            self.pending_copy_jam_link = false;
                        }
                    }

                    // Auto-load synced lyrics whenever Lyrics window is open and track URI changed
                    if ctx.dock_layout().lyrics.visible {
                        if let Some(uri) = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone())
                        {
                            if uri != self.last_lyrics_track_uri {
                                self.last_lyrics_track_uri = uri.clone();
                                self.lyrics_scroll = 0;
                                self.lyrics_manual_scroll_until = None;
                                self.spotify.load_lyrics(uri);
                            }
                        }
                    }
                    if self.active_popup.is_some() {
                        ctx.request_popup_repaint();
                    }
                    if ctx.dock_layout().options.visible {
                        ctx.request_options_repaint();
                    }
                }
                BgEvent::TaskbarCmd(cmd) => match cmd {
                    WinTaskbarCommand::ToggleLike => self.cmd_toggle_like_now_playing(),
                    WinTaskbarCommand::Prev => self.cmd_prev(),
                    WinTaskbarCommand::PlayPause => self.cmd_pause(),
                    WinTaskbarCommand::Next => self.cmd_next(),
                },
                BgEvent::DefaultSkinReady(path) => {
                    if !self.settings.prefer_builtin_skin
                        && self.settings.active_skin_path.is_none()
                    {
                        self.apply_skin_from_path(&path, ctx);
                    }
                }
                BgEvent::LocalCoverReady { path, cover_url } => {
                    if self.active_source == ActiveSource::Local
                        && self.local_cover_path.as_deref() == Some(path.as_path())
                    {
                        self.local_cover_url = cover_url;
                    }
                }
                BgEvent::MuseumSearchDone(res) => {
                    self.options_state.museum_loading = false;
                    self.options_state.museum_scroll = 0;
                    match res {
                        Ok(list) => {
                            self.options_state.museum_status =
                                Some(format!("Found {} skins (click to install)", list.len()));
                            self.options_state.museum_results = list;
                        }
                        Err(e) => {
                            self.options_state.museum_status = Some(e);
                        }
                    }
                    ctx.request_options_repaint();
                }
                BgEvent::MuseumDownloadDone(res) => match res {
                    Ok(path) => {
                        self.options_state.museum_status = Some("Skin installed!".to_string());
                        self.apply_skin_from_path(&path, ctx);
                        self.close_popup(ctx);
                        ctx.request_options_repaint();
                    }
                    Err(e) => {
                        self.options_state.museum_status = Some(e);
                        ctx.request_options_repaint();
                    }
                },
                BgEvent::UpdateCheckDone { silent, result } => {
                    match result {
                        Ok(UpdateCheckOutcome::UpToDate { current, .. }) => {
                            if !silent {
                                self.update_state = UpdateUiState::UpToDate(current.clone());
                                self.flash(format!("ASTORIA v{current} IS UP TO DATE"));
                            }
                        }
                        Ok(UpdateCheckOutcome::Available(info)) => {
                            let ver = info.version.clone();
                            self.update_state = UpdateUiState::Available(info);
                            self.flash(format!("UPDATE READY: ASTORIA v{ver} (CTRL+P TO UPDATE)"));
                        }
                        Err(e) => {
                            if !silent {
                                self.update_state = UpdateUiState::Error(e);
                            }
                        }
                    }
                    ctx.request_popup_repaint();
                    ctx.request_options_repaint();
                }
                BgEvent::UpdateApplyDone(result) => match result {
                    Ok(AppliedUpdate::SwappedPortable | AppliedUpdate::LaunchedInstaller) => {
                        self.keep_soloist_on_exit = true;
                        self.flush_settings_if_needed(true);
                        win_taskbar::detach();
                        smtc_cover::cleanup_local_cover_temp_files();
                        self.spotify.shutdown_keep_soloist();
                        std::process::exit(0);
                    }
                    Err(e) => {
                        self.flash(format!("! UPDATE FAILED: {e}"));
                        self.update_state = UpdateUiState::Error(e);
                        ctx.request_options_repaint();
                    }
                },
                BgEvent::SmokeExit => {
                    self.should_quit = true;
                    win_taskbar::detach();
                    self.spotify.shutdown_keep_soloist();
                    std::process::exit(0);
                }
            }
        }

        // 2. Drain OS media controls (`souvlaki`)
        for cmd in self.media_controls.poll_events() {
            need_rebuild = true;
            match cmd {
                MediaCommand::Play => self.cmd_play(),
                MediaCommand::Pause => self.cmd_pause(),
                MediaCommand::Toggle => self.cmd_pause(),
                MediaCommand::Stop => self.cmd_stop(),
                MediaCommand::Next => self.cmd_next(),
                MediaCommand::Previous => self.cmd_prev(),
                MediaCommand::SetPosition(dur) => {
                    let secs = dur.as_secs_f64();
                    match self.active_source {
                        ActiveSource::Spotify => {
                            self.last_spotify_pos_secs = secs;
                            self.last_spotify_pos_sync = Instant::now();
                            self.spotify.seek_secs(secs);
                        }
                        ActiveSource::Local => self.audio.seek(secs),
                    }
                }
                MediaCommand::SeekForward(d) => {
                    let step = d.map_or(5.0, |x| x.as_secs_f64());
                    let target = self.current_spotify_position_secs() + step;
                    if self.active_source == ActiveSource::Spotify {
                        self.spotify.seek_secs(target);
                    } else {
                        self.audio.seek(self.audio.snapshot().position_secs + step);
                    }
                }
                MediaCommand::SeekBackward(d) => {
                    let step = d.map_or(5.0, |x| x.as_secs_f64());
                    if self.active_source == ActiveSource::Spotify {
                        self.spotify
                            .seek_secs((self.current_spotify_position_secs() - step).max(0.0));
                    } else {
                        self.audio
                            .seek((self.audio.snapshot().position_secs - step).max(0.0));
                    }
                }
                MediaCommand::Raise | MediaCommand::Quit => {}
            }
        }

        // 3. Auto-advance local tracks on track finish (skip audio.snapshot() while Spotify is active)
        let local_asnap = if self.active_source == ActiveSource::Local {
            let asnap = self.audio.snapshot();
            if asnap.track_finished_seq != self.last_local_finished_seq {
                self.last_local_finished_seq = asnap.track_finished_seq;
                need_rebuild = true;
                if self.settings.repeat_track {
                    if let Some(idx) = self.local_index {
                        self.play_local_index(idx);
                    }
                } else if let Some(idx) = self.local_index {
                    if idx + 1 < self.local_tracks.len() {
                        self.play_local_index(idx + 1);
                    } else if self.settings.repeat && !self.local_tracks.is_empty() {
                        self.play_local_index(0);
                    }
                }
            }
            if asnap.state != self.last_rendered_local_state
                || asnap.position_secs.round() as u32 != self.last_rendered_elapsed_secs
            {
                self.last_rendered_local_state = asnap.state;
                need_rebuild = true;
            }
            Some(asnap)
        } else {
            None
        };
        if self.sp_snap.track_finished_seq != self.last_sp_finished_seq {
            self.last_sp_finished_seq = self.sp_snap.track_finished_seq;
            need_rebuild = true;
        }

        // Check timed UI state rollovers (elapsed second, flash expiry, synced lyric line change)
        let now = Instant::now();
        if self.status_flash.as_ref().is_some_and(|(_, until)| now >= *until) {
            self.status_flash = None;
            need_rebuild = true;
        }
        if self.marquee_flash.as_ref().is_some_and(|(_, until)| now >= *until) {
            self.marquee_flash = None;
            need_rebuild = true;
        }
        if self
            .remote_vol_override
            .as_ref()
            .is_some_and(|(_, _, until)| now >= *until)
        {
            self.remote_vol_override = None;
            need_rebuild = true;
        }
        if self.active_source == ActiveSource::Spotify {
            let cur_sec = self.current_spotify_position_secs().round() as u32;
            if cur_sec != self.last_rendered_elapsed_secs {
                need_rebuild = true;
            }
            if ctx.dock_layout().lyrics.visible {
                if self
                    .lyrics_manual_scroll_until
                    .is_some_and(|until| now >= until)
                {
                    self.lyrics_manual_scroll_until = None;
                    need_rebuild = true;
                }
                if !need_rebuild
                    && self.sp_snap.lyrics.synced
                    && !self.sp_snap.lyrics.lines.is_empty()
                {
                    let pos_ms = (self.current_spotify_position_secs() * 1000.0).round() as u64;
                    let active =
                        active_lyric_line_index(&self.sp_snap.lyrics.lines, true, pos_ms);
                    if active != self.snapshot.render_state.lyrics_active_line {
                        need_rebuild = true;
                    }
                }
            }
        }

        self.flush_settings_if_needed(false);
        self.sync_loopback_vis();
        self.sync_win_taskbar();
        self.sync_os_media_controls();

        if need_rebuild {
            let dock_copy = ctx.dock_layout().clone();
            self.rebuild_render_snapshot(
                Some(&dock_copy),
                Some((ctx.scale_quality(), ctx.move_resize_mode())),
            );
        } else if let Some(asnap) = local_asnap {
            self.snapshot.spectrum_bars = asnap.spectrum_bars;
            self.snapshot.spectrum_peaks = asnap.spectrum_peaks;
            self.snapshot.oscilloscope = asnap.oscilloscope;
        } else {
            let bus_vis = self.audio.shared_bus().vis_snapshot();
            self.snapshot.spectrum_bars = bus_vis.spectrum_bars;
            self.snapshot.spectrum_peaks = bus_vis.spectrum_peaks;
            self.snapshot.oscilloscope = bus_vis.oscilloscope;
        }
    }

    fn snapshot(&mut self) -> &EngineRenderSnapshot {
        &self.snapshot
    }
}

impl Drop for AstoriaController {
    fn drop(&mut self) {
        self.flush_settings_if_needed(true);
        win_taskbar::detach();
        smtc_cover::cleanup_local_cover_temp_files();
        if self.keep_soloist_on_exit {
            self.spotify.shutdown_keep_soloist();
        } else {
            self.spotify.shutdown();
        }
    }
}

fn detect_eq_preset_index(bands: &[f32; 10]) -> usize {
    for (idx, (_, preset)) in EQ_PRESETS.iter().enumerate() {
        if bands
            .iter()
            .zip(preset.iter())
            .all(|(a, b)| (a - b).abs() < 0.05)
        {
            return idx;
        }
    }
    0
}

fn load_initial_skin(settings: &AppSettings) -> (WszSkin, bool) {
    if settings.prefer_builtin_skin {
        return (WszSkin::default_clean_room(), false);
    }
    if let Some(ref p) = settings.active_skin_path {
        if let Ok(skin) = WszSkin::from_path(p) {
            return (skin, false);
        }
    }
    let base = default_base_skin_path();
    if let Ok(skin) = WszSkin::from_path(&base) {
        return (skin, false);
    }
    (WszSkin::default_clean_room(), true)
}

fn build_initial_dock(settings: &AppSettings) -> DockLayout {
    if let Some(mut saved) = settings.dock_layout.clone() {
        saved.scale_percent = settings
            .scale_percent
            .clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT);
        saved.pl_height = saved.pl_height.clamp(PL_MIN_HEIGHT, PL_MAX_HEIGHT);
        saved.lyrics_height = saved
            .lyrics_height
            .clamp(LYRICS_MIN_HEIGHT, LYRICS_MAX_HEIGHT);
        saved.options_width = saved
            .options_width
            .clamp(OPTIONS_MIN_WIDTH, OPTIONS_MAX_WIDTH);
        saved.options_height = saved
            .options_height
            .clamp(OPTIONS_MIN_HEIGHT, OPTIONS_MAX_HEIGHT);
        saved.main.visible = true;
        return saved;
    }
    let mut dock = DockLayout::default_stacked(
        120,
        80,
        settings.scale_percent,
        settings.pl_height,
        1.0,
    );
    dock.eq.visible = settings.classic_show_eq;
    dock.playlist.visible = settings.classic_show_pl;
    dock.lyrics.visible = false;
    dock.options.visible = false;
    dock
}

fn resolve_hotswap_exe_path_from(current_exe: &Path) -> PathBuf {
    if let Some(dir) = current_exe.parent() {
        let is_exe = current_exe
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
        let preferred = if cfg!(target_os = "windows") || is_exe {
            dir.join("astoria.exe")
        } else {
            dir.join("astoria")
        };
        if preferred.is_file() {
            return preferred;
        }
    }
    current_exe.to_path_buf()
}

fn resolve_hotswap_exe_path() -> Option<PathBuf> {
    let current = std::env::current_exe().ok()?;
    Some(resolve_hotswap_exe_path_from(&current))
}

fn spotify_track_web_url(uri: &str) -> Option<String> {
    let trimmed = uri.trim();
    let id = trimmed.strip_prefix("spotify:track:")?;
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    Some(format!("https://open.spotify.com/track/{id}"))
}

/// Minimal viewport-tracking scroll ("scroll-into-view" / edge-follow reveal):
/// - If `target_idx` is already inside `[scroll, scroll + vis_rows)`, keeps `scroll` unchanged so
///   the page never jumps while the selector moves through visible rows.
/// - If `target_idx` moves past the bottom edge (`>= scroll + vis_rows`), scrolls just enough so
///   `target_idx` lands as the last visible entry at the bottom of the viewport.
/// - If `target_idx` moves above the top edge (`< scroll`), scrolls just enough so `target_idx`
///   lands as the first visible entry at the top of the viewport.
fn minimal_scroll_into_view(
    scroll: usize,
    target_idx: usize,
    vis_rows: usize,
    max_scroll: usize,
) -> usize {
    if vis_rows == 0 {
        return 0;
    }
    let clamped = scroll.min(max_scroll);
    if target_idx < clamped {
        target_idx.min(max_scroll)
    } else if target_idx >= clamped.saturating_add(vis_rows) {
        target_idx
            .saturating_add(1)
            .saturating_sub(vis_rows)
            .min(max_scroll)
    } else {
        clamped
    }
}

fn fmt_mmss(total_secs: u32) -> String {
    let m = total_secs / 60;
    let s = total_secs % 60;
    format!("{m:02}:{s:02}")
}

fn main() {
    updater::cleanup_previous_update_binary();
    settings::migrate_legacy_data_dirs();
    let cli = parse_cli_args();
    let settings = AppSettings::load();
    let (initial_skin, need_default_fetch) = if let Some(ref skin_path) = cli.skin_path {
        if let Ok(skin) = WszSkin::from_path(skin_path) {
            (skin, false)
        } else {
            load_initial_skin(&settings)
        }
    } else {
        load_initial_skin(&settings)
    };
    let initial_skin_name = initial_skin.name.clone();
    let initial_dock = build_initial_dock(&settings);
    let initial_always_on_top = settings.always_on_top;
    let scale_quality = if settings.smooth_filter {
        ScaleQuality::Smooth
    } else {
        ScaleQuality::Crisp
    };
    let move_mode = match settings.resize_drag_mode {
        ResizeDragMode::GhostOutline => MoveResizeMode::Ghost,
        ResizeDragMode::LiveFastPreview => MoveResizeMode::FastLive,
    };

    let controller = AstoriaController::new(cli, settings, initial_skin_name, need_default_fetch);
    let _ = run_native_app_with_options(
        initial_skin,
        initial_dock,
        scale_quality,
        move_mode,
        false,
        initial_always_on_top,
        controller,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_menu_ctx<'a>(
        settings: &'a AppSettings,
        dock: &'a DockLayout,
        spotify: &'a SpotifySnapshot,
        update_state: &'a UpdateUiState,
    ) -> MenuBuildContext<'a> {
        MenuBuildContext {
            settings,
            dock,
            spotify,
            cached_skins: &[],
            active_skin_name: "Astoria Slate",
            scale_quality: ScaleQuality::Smooth,
            move_resize_mode: MoveResizeMode::Ghost,
            vis_mode: ClassicVisMode::Spectrum,
            active_tab: ClassicPlTab::Queue,
            eq_preset_idx: 0,
            is_playing: false,
            has_local_tracks: false,
            has_now_playing_spotify: false,
            now_playing_liked: false,
            has_active_filter: false,
            has_radio: false,
            drill_playlist_editable: false,
            options_tab: OptionsTab::Display,
            jam_link_input: "",
            jam_link_focused: false,
            update_state,
            output_devices: &[],
            default_output_device: None,
            active_output_device: None,
            remote_volume_override: None,
        }
    }

    #[test]
    fn resolves_hotswap_exe_and_spotify_web_urls() {
        assert_eq!(
            spotify_track_web_url("spotify:track:4uLU6hMCjMI75M1A2tKUQC").as_deref(),
            Some("https://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQC")
        );
        assert_eq!(spotify_track_web_url("spotify:album:1234"), None);
        assert_eq!(spotify_track_web_url("spotify:track:bad/id"), None);
        assert_eq!(fmt_mmss(0), "00:00");
        assert_eq!(fmt_mmss(185), "03:05");

        // Minimal scroll-into-view (edge-follow reveal):
        // 1. Inside viewport [0..9): page never moves as selector walks down 0..=8.
        for idx in 0..9 {
            assert_eq!(minimal_scroll_into_view(0, idx, 9, 91), 0);
        }
        // 2. Stepping past bottom edge (idx=9) makes idx=9 the last visible entry (scroll=1 -> 1..10).
        assert_eq!(minimal_scroll_into_view(0, 9, 9, 91), 1);
        assert_eq!(minimal_scroll_into_view(1, 10, 9, 91), 2);
        // 3. Large downward jump (e.g. shuffle to idx=50) lands idx=50 as last visible entry (scroll=42).
        assert_eq!(minimal_scroll_into_view(0, 50, 9, 91), 42);
        // 4. Moving above top edge brings target to top visible row.
        assert_eq!(minimal_scroll_into_view(42, 41, 9, 91), 41);
        assert_eq!(minimal_scroll_into_view(42, 3, 9, 91), 3);
        // 5. Clamps safely at max_scroll and vis_rows == 0.
        assert_eq!(minimal_scroll_into_view(0, 99, 9, 91), 91);
        assert_eq!(minimal_scroll_into_view(10, 5, 0, 91), 0);

        let dir =
            std::env::temp_dir().join(format!("astoria_hotswap_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let main_exe = dir.join("astoria.exe");
        let prev_exe = dir.join("astoria.prev.exe");
        std::fs::write(&main_exe, b"bin").expect("write main");
        std::fs::write(&prev_exe, b"old").expect("write prev");
        assert_eq!(resolve_hotswap_exe_path_from(&prev_exe), main_exe);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn builds_context_aware_menus_and_4_tab_options_drawer() {
        let settings = AppSettings::default();
        let dock = DockLayout::default();
        let spotify = SpotifySnapshot::default();
        let update_state = UpdateUiState::Idle;
        let mctx = test_menu_ctx(&settings, &dock, &spotify, &update_state);

        let root = build_popup_spec(&ActivePopup::MainMenu, &mctx);
        assert!(root.borderless_menu && root.transient);
        assert_eq!(root.width, menus::MENU_W_STD);
        // Flat MainMenu: zero nested submenu arrows and hover-only selection purity.
        for it in &root.items {
            if let astoria_engine::DialogItem::MenuRow { active, right_label, .. } = it {
                assert!(!active, "transient context menu rows must use hover-only highlight");
                assert!(!right_label.ends_with('>'), "MainMenu must stay flat without submenus");
            }
        }

        let play_src = build_popup_spec(&ActivePopup::PlaySourceMenu, &mctx);
        assert_eq!(play_src.width, menus::MENU_W_STD);

        let vis = build_popup_spec(&ActivePopup::VisMenu, &mctx);
        assert!(vis.borderless_menu && vis.transient && vis.width == menus::MENU_W_STD);

        let eq = build_popup_spec(&ActivePopup::EqMenu { presets_only: false }, &mctx);
        assert!(eq.borderless_menu && eq.transient && eq.width == menus::MENU_W_STD);

        let pl_empty = build_popup_spec(&ActivePopup::PlEmptyMenu, &mctx);
        assert!(pl_empty.borderless_menu && pl_empty.transient && pl_empty.width == menus::MENU_W_STD);

        let lyr = build_popup_spec(&ActivePopup::LyricsMenu, &mctx);
        assert!(lyr.borderless_menu && lyr.transient && lyr.width == menus::MENU_W_STD);

        let devices_menu = build_popup_spec(&ActivePopup::DevicesMenu, &mctx);
        assert!(devices_menu.borderless_menu && devices_menu.transient && devices_menu.width == menus::MENU_W_PANEL);

        // Verify Spotify Human-Memory Track Ladder matches identically across TrackMenu & NowPlayingMenu
        // with zero fake shortcut labels (no L on Like, no R on Radio, no Q on Queue).
        let mut sp_trk = SpotifySnapshot::default();
        sp_trk.now_playing = Some(astoria_spotify::SpotifyNowPlaying {
            uri: "spotify:track:abc".to_string(),
            title: "Sunrise".to_string(),
            artist: "Higgo".to_string(),
            album: "Horizon".to_string(),
            duration_secs: 176.0,
            cover_url: None,
        });
        let mut trk_ctx = test_menu_ctx(&settings, &dock, &sp_trk, &update_state);
        trk_ctx.has_now_playing_spotify = true;
        let np_menu = build_popup_spec(&ActivePopup::NowPlayingMenu, &trk_ctx);
        let row_track = Track {
            id: "spotify:track:abc".to_string(),
            provider: ProviderId::Spotify,
            title: "Sunrise".to_string(),
            artist: "Higgo".to_string(),
            album: "Horizon".to_string(),
            duration_secs: Some(176),
            source: TrackSource::RemoteUri {
                provider: ProviderId::Spotify,
                uri: "spotify:track:abc".to_string(),
            },
        };
        let trk_menu = build_popup_spec(
            &ActivePopup::TrackMenu {
                track: row_track,
                playlist_id: None,
                adding_to_playlist: false,
                pl_scroll: 0,
                from_plus_button: false,
            },
            &trk_ctx,
        );
        assert_eq!(np_menu.width, menus::MENU_W_STD);
        assert_eq!(trk_menu.width, menus::MENU_W_STD);
        let extract_labels = |spec: &astoria_engine::DialogSpec| -> Vec<String> {
            spec.items
                .iter()
                .filter_map(|it| match it {
                    astoria_engine::DialogItem::MenuRow { label, .. } => Some(label.clone()),
                    _ => None,
                })
                .collect()
        };
        let np_labels = extract_labels(&np_menu);
        let trk_labels = extract_labels(&trk_menu);
        assert_eq!(np_labels, trk_labels, "NowPlayingMenu and TrackMenu must follow identical Spotify ladder");
        for it in &trk_menu.items {
            if let astoria_engine::DialogItem::MenuRow { id, right_label, active, .. } = it {
                assert!(!active);
                if id == "trk:toggle_like" || id == "trk:song_radio" || id == "trk:add_queue" {
                    assert!(right_label.is_empty(), "must not display fake hotkey {right_label:?} on {id}");
                }
            }
        }

        // DISPLAY tab wraps content inside opt_display_scroll so nothing clips at 275x174.
        let disp_spec = build_options_window_spec(&OptionsWindowState::default(), &mctx);
        assert!(disp_spec.items.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::ScrollRegion { id, .. } if id == "opt_display_scroll"
        )));

        let mut sp_radio = SpotifySnapshot::default();
        sp_radio.radio_has_reset = true;
        sp_radio.radio_chips = vec![
            astoria_spotify::SpotifyRadioChip {
                signal_id: "session_control_display$x$unpersonalized_fresh".to_string(),
                label: "Make it non-personalized".to_string(),
                selected: false,
            },
            astoria_spotify::SpotifyRadioChip {
                signal_id: "session_control_display$x$more_discovery".to_string(),
                label: "More discovery tracks".to_string(),
                selected: true,
            },
        ];
        let mut radio_ctx = test_menu_ctx(&settings, &dock, &sp_radio, &update_state);
        radio_ctx.active_tab = ClassicPlTab::Radio;
        radio_ctx.has_radio = true;
        let radio_menu = build_popup_spec(&ActivePopup::PlEmptyMenu, &radio_ctx);
        assert!(radio_menu.items.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::MenuRow { id, .. } if id == "rad:sig:0"
        )));
        assert!(radio_menu.items.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::MenuRow { id, .. } if id == "rad:reset"
        )));

        let mut opt_state = OptionsWindowState::default();
        for tab in [
            OptionsTab::Display,
            OptionsTab::Audio,
            OptionsTab::Spotify,
            OptionsTab::Skins,
        ] {
            opt_state.tab = tab;
            let spec = build_options_window_spec(&opt_state, &mctx);
            assert!(!spec.transient);
            assert!(!spec.items.is_empty());
        }
    }

    #[test]
    fn parses_cli_skin_audio_and_smoke_flags() {
        let cli = parse_cli_args_from(vec![
            "--exit-after-ms=1200".to_string(),
            "--skin".to_string(),
            "retro.wsz".to_string(),
            "track01.flac".to_string(),
            "track02.mp3".to_string(),
        ]);
        assert_eq!(cli.exit_after_ms, Some(1200));
        assert_eq!(cli.skin_path, Some(PathBuf::from("retro.wsz")));
        assert_eq!(
            cli.audio_paths,
            vec![PathBuf::from("track01.flac"), PathBuf::from("track02.mp3")]
        );

        let pos = parse_cli_args_from(vec!["custom.wsz".to_string(), "song.ogg".to_string()]);
        assert_eq!(pos.skin_path, Some(PathBuf::from("custom.wsz")));
        assert_eq!(pos.audio_paths, vec![PathBuf::from("song.ogg")]);
    }

    fn sample_device(
        id: &str,
        name: &str,
        device_type: &str,
        is_active: bool,
        volume_percent: Option<u32>,
        audio_output_name: Option<&str>,
        is_social_connect: bool,
    ) -> astoria_spotify::SpotifyDevice {
        astoria_spotify::SpotifyDevice {
            id: id.to_string(),
            name: name.to_string(),
            device_type: device_type.to_string(),
            is_active,
            volume_percent,
            audio_output_name: audio_output_name.map(str::to_string),
            is_social_connect,
            brand: None,
            model: None,
        }
    }

    fn collect_items_flat<'a>(
        items: &'a [astoria_engine::DialogItem],
        out: &mut Vec<&'a astoria_engine::DialogItem>,
    ) {
        for it in items {
            out.push(it);
            if let astoria_engine::DialogItem::ScrollRegion { rows, .. } = it {
                collect_items_flat(rows, out);
            }
        }
    }

    #[test]
    fn connect_device_formatting_and_tags_cover_all_types() {
        let pc = sample_device(
            "d1",
            "Wired Connection",
            "Computer",
            true,
            Some(65),
            Some("Wired Connection"),
            false,
        );
        let desk = sample_device(
            "d2",
            "Workstation",
            "Computer",
            true,
            Some(80),
            Some("Wired Connection"),
            false,
        );
        let astoria = sample_device("d3", "Astoria", "Speaker", true, Some(100), None, false);
        let phone = sample_device("d4", "Pixel", "Smartphone", false, Some(50), None, false);
        let tv = sample_device("d5", "Living Room", "TV", false, Some(40), None, false);
        let jam_dev = sample_device("d6", "Friend Speaker", "Speaker", false, None, None, true);

        assert_eq!(menus::connect_device_tag(&pc), "[PC]");
        assert_eq!(menus::connect_device_tag(&astoria), "[SPEAKER]");
        assert_eq!(menus::connect_device_tag(&phone), "[PHONE]");
        assert_eq!(menus::connect_device_tag(&tv), "[TV]");
        assert_eq!(menus::connect_device_tag(&jam_dev), "[JAM]");

        assert_eq!(menus::format_connect_device_name(&pc, false), "Wired Connection");
        assert_eq!(
            menus::format_connect_device_name(&desk, false),
            "Workstation (Wired Connection)"
        );
        assert_eq!(
            menus::format_connect_device_name(&astoria, true),
            "Astoria (Soloist)"
        );
        assert!(menus::is_external_connect_device(&pc));
        assert!(!menus::is_external_connect_device(&astoria));
    }

    #[test]
    fn connect_jam_popup_and_options_tabs_render_full_controls() {
        let mut settings = AppSettings::default();
        settings.output_device = Some("Missing DAC".to_string());
        let dock = DockLayout::default();
        let update_state = UpdateUiState::Idle;

        let mut sp = SpotifySnapshot::default();
        sp.auth = SpotifyAuthState::Connected {
            username: "listener".to_string(),
        };
        sp.soloist_is_active = true;
        sp.devices = vec![
            sample_device(
                "ext-pc",
                "Wired Connection",
                "Computer",
                true,
                Some(65),
                Some("Wired Connection"),
                false,
            ),
            sample_device("astoria-1", "Astoria", "Speaker", false, Some(80), None, false),
            sample_device("phone-1", "My Phone", "Smartphone", false, Some(50), None, false),
            sample_device("tv-1", "Living TV", "TV", false, Some(30), None, false),
            sample_device("jam-1", "Party Box", "Speaker", false, Some(75), None, true),
        ];

        // 1. Entry points expose Connect & Jam... cleanly from flat MainMenu and MIS
        let mctx = test_menu_ctx(&settings, &dock, &sp, &update_state);
        let main_menu = build_popup_spec(&ActivePopup::MainMenu, &mctx);
        assert!(main_menu.items.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::MenuRow { id, label, right_label, .. }
                if id == "sp:tab_devices" && label == "Connect & Jam..." && right_label == "Ctrl+Shift+D"
        )));
        let misc_menu = build_popup_spec(&ActivePopup::PlMiscMenu, &mctx);
        assert!(misc_menu.items.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::MenuRow { id, label, right_label, .. }
                if id == "sp:tab_devices" && label == "Connect & Jam..." && right_label == "Ctrl+Shift+D"
        )));

        // 2. Connect & Jam popup when NOT in a Jam + external active device + inline Jam TextInput
        let dev_popup = build_popup_spec(&ActivePopup::DevicesMenu, &mctx);
        assert!(dev_popup.items.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::Label { text, .. }
                if text.contains("Active: Wired Connection") && text.contains("[65%]")
        )));
        assert!(dev_popup.items.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::ButtonRow(btns)
                if btns.iter().any(|b| b.id == "dev:vol_down")
                    && btns.iter().any(|b| b.id == "dev:vol_up")
        )));
        assert!(dev_popup.items.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::ButtonRow(btns)
                if btns.iter().any(|b| b.id == "jam:start")
                    && btns.iter().any(|b| b.id == "jam:join_clipboard")
        )));
        assert!(dev_popup.items.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::TextInput {
                id,
                submit_id,
                submit_label,
                ..
            } if id == "jam_link" && submit_id == "jam:join_input" && submit_label == "JOIN"
        )));
        assert!(dev_popup.items.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::MenuRow { id, right_label, .. }
                if id == "dev:pick:jam-1" && right_label == "[JAM]"
        )));
        assert!(dev_popup.items.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::MenuRow { id, .. } if id == "dev:refresh"
        )));

        // 3. Connect & Jam popup when IN a Jam as Host
        sp.jam = Some(astoria_spotify::SpotifyJamSession {
            session_id: "sess-1".to_string(),
            join_token: "tok123".to_string(),
            share_url: "https://open.spotify.com/socialsession/tok123".to_string(),
            session_uri: None,
            owner_id: "host-id".to_string(),
            host_device_id: Some("astoria-1".to_string()),
            is_owner: true,
            queue_only_mode: false,
            members: vec![
                astoria_spotify::SpotifyJamMember {
                    id: "host-id".to_string(),
                    username: "host".to_string(),
                    display_name: "Host User".to_string(),
                    image_url: None,
                    is_owner: true,
                },
                astoria_spotify::SpotifyJamMember {
                    id: "guest-1".to_string(),
                    username: "guest".to_string(),
                    display_name: "Alex".to_string(),
                    image_url: None,
                    is_owner: false,
                },
            ],
        });
        let host_ctx = test_menu_ctx(&settings, &dock, &sp, &update_state);
        let host_popup = build_popup_spec(&ActivePopup::DevicesMenu, &host_ctx);
        assert!(host_popup.items.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::Label { text, .. }
                if text == "Jam Active (2 listeners) [Host]"
        )));
        assert!(host_popup.items.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::ButtonRow(btns)
                if btns.iter().any(|b| b.id == "jam:copy_link")
                    && btns.iter().any(|b| b.id == "jam:toggle_guest_ctrl")
                    && btns.iter().any(|b| b.id == "jam:end")
        )));
        assert!(host_popup.items.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::MenuRow { id, right_actions, .. }
                if id == "jam:kick:guest-1"
                    && right_actions.iter().any(|(aid, lbl, _)| aid == "jam:kick:guest-1" && lbl == "KICK")
        )));
        assert!(!host_popup.items.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::ButtonRow(btns) if btns.iter().any(|b| b.id == "jam:leave")
        )));

        // 4. Options -> SPOTIFY promotes Soloist Lossless setup directly under Account (no Connect/Jam wall)
        let mut opt_state = OptionsWindowState::default();
        opt_state.tab = OptionsTab::Spotify;
        let sp_opt_spec = build_options_window_spec(&opt_state, &host_ctx);
        let mut flat = Vec::new();
        collect_items_flat(&sp_opt_spec.items, &mut flat);
        assert!(flat.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::Header { text, .. } if text == "SOLOIST LOSSLESS ENGINE"
        )));
        assert!(flat.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::TextInput { id, submit_id, .. }
                if id == "soloist_key" && submit_id == "solo:save_key"
        )));

        // 5. Connect & Jam popup when IN a Jam as Guest (no Host-only controls)
        if let Some(ref mut j) = sp.jam {
            j.is_owner = false;
        }
        let guest_ctx = test_menu_ctx(&settings, &dock, &sp, &update_state);
        let guest_popup = build_popup_spec(&ActivePopup::DevicesMenu, &guest_ctx);
        assert!(guest_popup.items.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::Label { text, .. }
                if text == "Jam Active (2 listeners) [Guest]"
        )));
        assert!(guest_popup.items.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::ButtonRow(btns)
                if btns.iter().any(|b| b.id == "jam:copy_link")
                    && btns.iter().any(|b| b.id == "jam:leave")
        )));
        assert!(!guest_popup.items.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::MenuRow { id, .. } if id.starts_with("jam:kick:")
        )));
        assert!(!guest_popup.items.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::ButtonRow(btns)
                if btns.iter().any(|b| b.id == "jam:end" || b.id == "jam:toggle_guest_ctrl")
        )));

        // 6. Options -> AUDIO local output picker + candid Soloist default-output note
        let outputs = vec![
            "Speakers (Realtek)".to_string(),
            "Headphones (USB)".to_string(),
        ];
        let mut audio_ctx = test_menu_ctx(&settings, &dock, &sp, &update_state);
        audio_ctx.output_devices = &outputs;
        audio_ctx.default_output_device = Some("Speakers (Realtek)");
        audio_ctx.active_output_device = Some("Headphones (USB)");
        opt_state.tab = OptionsTab::Audio;
        let audio_spec = build_options_window_spec(&opt_state, &audio_ctx);
        let mut audio_flat = Vec::new();
        collect_items_flat(&audio_spec.items, &mut audio_flat);
        assert!(audio_flat.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::Header { text, .. } if text == "LOCAL AUDIO OUTPUT"
        )));
        assert!(audio_flat.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::Label { text, .. }
                if text.contains("Soloist uses Windows default output")
        )));
        assert!(audio_flat.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::MenuRow { id, active, .. }
                if id == "audio:out:1" && *active
        )));
        assert!(audio_flat.iter().any(|it| matches!(
            it,
            astoria_engine::DialogItem::Label { text, .. }
                if text.contains("Missing DAC") && text.contains("offline")
        )));
    }
}
