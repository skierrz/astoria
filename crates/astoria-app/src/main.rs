#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
//! Astoria - Ultra-low-resource, pure-Rust Winamp Classic (`.wsz`) desktop music player
//! built on `astoria-engine` (zero Electron, zero iced, zero WebView).
//!
//! Features:
//! - Authentic Winamp 2.91 4-window magnetic docking (`Main`, `EQ`, `Playlist`, `Lyrics`)
//!   with per-window WindowShade, 25x29px tiled Playlist/Lyrics resizing, and `REGION.TXT` cutouts
//! - Real `.wsz`-sampled borderless Winamp context menus & Archive.org Skin Museum browser
//! - Hybrid Spotify Premium parity: native Rust `spclient`/Web API for library, search, Likes,
//!   playlists, Track Radio, AI DJ (`DJ X` + Connect vibe switch), and synced Lyrics, paired
//!   with Official Spotify Soloist for 24-bit/44.1 kHz Lossless FLAC playback + `librespot` fallback
//! - Native Windows `ITaskbarList3` hover toolbar, 2048-pt Winamp FFT + WASAPI Process Loopback,
//!   10-band biquad EQ, local FLAC/MP3/Vorbis/Opus/AAC/WAV/AIFF, and zero-gap GUI hot-swap

mod menus;
mod settings;
mod skin_museum;
mod win_taskbar;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use astoria_audio::{
    AudioEngine, EqSettings, MediaCommand, MediaTrackMeta, OsMediaControls, PlayState,
};
use astoria_engine::{
    run_native_app, DockLayout, EngineAction, EngineContext, EngineRenderSnapshot,
    HostWakeHandle, KeyCode, MoveResizeMode, NativeAppController, ScaleQuality, ScreenRect,
};
use astoria_providers::{
    is_supported_audio_path, is_wsz_path, scan_local_folder, track_from_local_path, ProviderId,
    QualityTier, Track, TrackSource,
};
use astoria_spotify::{
    active_lyric_line_index, SpotifyAuthState, SpotifyManager, SpotifySnapshot,
};
use astoria_wsz::{
    playlist_visible_rows_for, ClassicPlTab, ClassicPlayState, ClassicRenderState,
    ClassicRepeatMode, ClassicShuffleMode, ClassicTrackRow, ClassicVisMode, WszSkin,
    LYRICS_DEFAULT_HEIGHT, LYRICS_MAX_HEIGHT, LYRICS_MIN_HEIGHT, PL_MAX_HEIGHT, PL_MIN_HEIGHT,
};

use menus::{build_popup_spec, ActivePopup, MainSubmenu, MenuBuildContext};
use settings::{
    cache_skin_file, discover_cached_skins, AppSettings, ResizeDragMode, MAX_SCALE_PERCENT,
    MIN_SCALE_PERCENT,
};
use skin_museum::{default_base_skin_path, MuseumSkinEntry};
use win_taskbar::{WinTaskbarCommand, WinTaskbarState};

const EQ_PRESETS: [(&str, [f32; 10]); 5] = [
    ("FLAT", [0.0; 10]),
    ("WARM", [2.5, 2.0, 1.0, 0.0, -0.5, 0.0, 1.0, 2.0, 2.5, 1.5]),
    ("BASS", [6.0, 5.0, 3.0, 1.0, 0.0, 0.0, 0.5, 1.5, 2.0, 1.0]),
    ("VOCAL", [-2.0, -1.0, 0.0, 2.5, 4.0, 4.0, 2.0, 0.0, -1.0, -2.0]),
    ("ROCK", [4.0, 3.0, 1.0, -1.0, -1.5, 0.5, 2.5, 3.5, 4.0, 3.5]),
];

const AUDIO_PICKER_EXTS: &[&str] = &[
    "mp3", "flac", "wav", "ogg", "oga", "opus", "m4a", "aac", "aiff", "aif",
];

#[derive(Debug, Default)]
struct CliOptions {
    exit_after_ms: Option<u64>,
}

fn parse_cli_args() -> CliOptions {
    let mut opts = CliOptions::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if let Some(val) = arg.strip_prefix("--exit-after-ms=") {
            opts.exit_after_ms = val.parse::<u64>().ok();
        } else if arg == "--exit-after-ms" {
            if let Some(val) = args.next() {
                opts.exit_after_ms = val.parse::<u64>().ok();
            }
        }
    }
    opts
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
    MuseumSearchDone(Result<Vec<MuseumSkinEntry>, String>),
    MuseumDownloadDone(Result<PathBuf, String>),
    SmokeExit,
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
    local_index: Option<usize>,
    last_local_finished_seq: u64,
    last_sp_finished_seq: u64,

    // Playback position tracking for smooth Pause/Stop parity and synced lyrics
    paused_position_secs: Option<f64>,
    stopped_by_user: bool,
    last_spotify_pos_secs: f64,
    last_spotify_pos_sync: Instant,

    // Classic Playlist view state
    active_tab: ClassicPlTab,
    breadcrumb: Option<String>,
    drill_playlist_id: Option<String>,
    search_text: String,
    search_focused: bool,
    playlist_scroll: usize,
    pl_row_targets: Vec<PlRowTarget>,
    auto_loaded_liked: bool,
    auto_loaded_recent: bool,

    // Synced Lyrics state
    lyrics_scroll: usize,
    lyrics_manual_scroll_until: Option<Instant>,
    last_lyrics_track_uri: String,

    // Skin, EQ & visual state
    cached_skins: Vec<PathBuf>,
    active_skin_name: String,
    eq_preset_idx: usize,
    vis_mode: ClassicVisMode,
    status_flash: Option<(String, Instant)>,

    // Active real .wsz context menu or utility dialog
    active_popup: Option<ActivePopup>,
    popup_anchor: Option<ScreenRect>,

    // Cached snapshots
    sp_snap: SpotifySnapshot,
    last_taskbar_state: WinTaskbarState,
    last_media_meta_key: String,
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

        let spotify = SpotifyManager::start_with_config(
            audio.shared_bus(),
            settings.quality,
            settings.normalize,
            settings.volume,
        );
        spotify.set_autoplay(settings.autoplay);
        spotify.set_shuffle_mode(settings.shuffle, settings.smart_shuffle);
        spotify.set_repeat(settings.repeat, settings.repeat_track);

        let persist_enabled = cli.exit_after_ms.is_none();
        let media_controls = if cli.exit_after_ms.is_some() {
            OsMediaControls::disabled()
        } else {
            OsMediaControls::new(None)
        };

        let (bg_tx, bg_rx) = mpsc::channel();
        let sp_snap = spotify.snapshot();
        let cached_skins = discover_cached_skins();
        let now = Instant::now();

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
            local_index: None,
            last_local_finished_seq: 0,
            last_sp_finished_seq: 0,
            paused_position_secs: None,
            stopped_by_user: false,
            last_spotify_pos_secs: 0.0,
            last_spotify_pos_sync: now,
            active_tab: ClassicPlTab::Queue,
            breadcrumb: None,
            drill_playlist_id: None,
            search_text: String::new(),
            search_focused: false,
            playlist_scroll: 0,
            pl_row_targets: Vec::new(),
            auto_loaded_liked: false,
            auto_loaded_recent: false,
            lyrics_scroll: 0,
            lyrics_manual_scroll_until: None,
            last_lyrics_track_uri: String::new(),
            cached_skins,
            active_skin_name: initial_skin_name,
            eq_preset_idx: 0,
            vis_mode: ClassicVisMode::Spectrum,
            status_flash: None,
            active_popup: None,
            popup_anchor: None,
            sp_snap,
            last_taskbar_state: WinTaskbarState::default(),
            last_media_meta_key: String::new(),
            snapshot: EngineRenderSnapshot::default(),
            should_quit: false,
            keep_soloist_on_exit: false,
        };
        app.rebuild_render_snapshot(None, None);
        app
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

    fn open_popup(&mut self, popup: ActivePopup, anchor: Option<ScreenRect>, ctx: &mut EngineContext) {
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

    fn anchor_point(pos: (i32, i32)) -> ScreenRect {
        ScreenRect::new(pos.0, pos.1, 0, 0)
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
        let (title, artist, album, dur, state, pos) = match self.active_source {
            ActiveSource::Spotify => {
                if let Some(ref np) = self.sp_snap.now_playing {
                    let st = if self.stopped_by_user {
                        PlayState::Stopped
                    } else if self.paused_position_secs.is_some()
                        || self.sp_snap.play_state == PlayState::Paused
                    {
                        PlayState::Paused
                    } else {
                        self.sp_snap.play_state
                    };
                    (
                        np.title.clone(),
                        np.artist.clone(),
                        np.album.clone(),
                        np.duration_secs,
                        st,
                        self.current_spotify_position_secs(),
                    )
                } else {
                    return;
                }
            }
            ActiveSource::Local => {
                let Some(idx) = self.local_index else {
                    return;
                };
                let Some(trk) = self.local_tracks.get(idx) else {
                    return;
                };
                let asnap = self.audio.snapshot();
                (
                    trk.title.clone(),
                    trk.artist.clone(),
                    trk.album.clone(),
                    asnap.duration_secs,
                    asnap.state,
                    asnap.position_secs,
                )
            }
        };
        let meta_key = format!("{title}|{artist}|{album}|{}", dur.round() as u32);
        if meta_key != self.last_media_meta_key {
            self.last_media_meta_key = meta_key;
            self.media_controls.set_metadata(&MediaTrackMeta {
                title,
                artist,
                album,
                cover_url: None,
                duration_secs: if dur > 0.0 { Some(dur) } else { None },
            });
        }
        self.media_controls.set_playback(state, Some(pos));
    }

    fn play_local_index(&mut self, idx: usize) {
        if let Some(trk) = self.local_tracks.get(idx) {
            if let Some(path) = trk.source.local_path() {
                self.active_source = ActiveSource::Local;
                self.local_index = Some(idx);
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
                    if let Some(idx) = self.local_index.or_else(|| (!self.local_tracks.is_empty()).then_some(0)) {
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
        self.audio.set_volume(v);
        self.audio.set_external_vis_volume(v);
        self.spotify.set_volume(v);
        self.mark_settings_dirty();
    }

    fn cmd_cycle_shuffle(&mut self) {
        let (next_shuf, next_smart) = match (self.settings.shuffle, self.settings.smart_shuffle) {
            (false, _) => (true, false),
            (true, false) => (true, true),
            (true, true) => (false, false),
        };
        self.settings.shuffle = next_shuf;
        self.settings.smart_shuffle = next_smart;
        self.spotify.set_shuffle_mode(next_shuf, next_smart);
        self.mark_settings_dirty();
        self.flash(if next_smart {
            "SMART SHUFFLE"
        } else if next_shuf {
            "SHUFFLE: ON"
        } else {
            "SHUFFLE: OFF"
        });
    }

    fn cmd_cycle_repeat(&mut self) {
        let (next_all, next_one) = match (self.settings.repeat, self.settings.repeat_track) {
            (false, false) => (true, false),
            (true, false) => (false, true),
            _ => (false, false),
        };
        self.settings.repeat = next_all;
        self.settings.repeat_track = next_one;
        self.spotify.set_repeat(next_all, next_one);
        self.mark_settings_dirty();
        self.flash(if next_one {
            "REPEAT: ONE"
        } else if next_all {
            "REPEAT: ALL"
        } else {
            "REPEAT: OFF"
        });
    }

    fn cmd_toggle_like_now_playing(&mut self) {
        if let Some(uri) = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone()) {
            let was_liked = self.sp_snap.liked_uris.contains(&uri);
            self.spotify.toggle_saved_track(uri);
            self.flash(if was_liked {
                "REMOVED FROM LIKED SONGS"
            } else {
                "SAVED TO LIKED SONGS"
            });
        }
    }

    fn cmd_cycle_eq_preset(&mut self) {
        self.eq_preset_idx = (self.eq_preset_idx + 1) % EQ_PRESETS.len();
        let (name, bands) = EQ_PRESETS[self.eq_preset_idx];
        self.settings.eq_bands_db = bands;
        self.settings.eq_enabled = true;
        self.push_eq();
        self.mark_settings_dirty();
        self.flash(format!("EQ PRESET: {name}"));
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
        if let Some(ActivePopup::MuseumDialog {
            loading, status, ..
        }) = self.active_popup.as_mut()
        {
            *loading = true;
            *status = Some("Searching Archive.org...".to_string());
        }
        self.tokio_rt.spawn(async move {
            let res = skin_museum::search_museum(query).await;
            let _ = tx.send(BgEvent::MuseumSearchDone(res));
            wake.wake();
        });
    }

    fn spawn_museum_download(&mut self, identifier: String, title: String) {
        let tx = self.bg_tx.clone();
        let wake = self.wake.clone();
        if let Some(ActivePopup::MuseumDialog { status, .. }) = self.active_popup.as_mut() {
            *status = Some(format!("Downloading {title}..."));
        }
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
        let connected = matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. });
        if connected {
            match tab {
                ClassicPlTab::Queue => self.spotify.refresh_queue(),
                ClassicPlTab::Playlists => {
                    if self.sp_snap.playlists.is_empty() {
                        self.spotify.refresh_playlists();
                    }
                }
                ClassicPlTab::Liked => {
                    if !self.auto_loaded_liked || self.sp_snap.active_tracks.is_empty() {
                        self.auto_loaded_liked = true;
                        self.spotify.load_liked_songs();
                    } else {
                        self.spotify.load_liked_songs();
                    }
                }
                ClassicPlTab::Recent => {
                    self.auto_loaded_recent = true;
                    self.spotify.load_recently_played();
                }
                ClassicPlTab::Devices => self.spotify.load_devices(),
                ClassicPlTab::Dj => {}
            }
        }
    }

    fn submit_inline_search(&mut self) {
        let q = self.search_text.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.search_focused = false;
        self.playlist_scroll = 0;
        self.drill_playlist_id = None;
        self.breadcrumb = Some(format!("SEARCH: {q}"));
        if matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. }) {
            self.spotify.search(q);
        } else {
            self.flash("SIGN IN TO SPOTIFY TO SEARCH");
        }
    }

    fn build_playlist_rows(&mut self) -> Vec<ClassicTrackRow> {
        self.pl_row_targets.clear();
        let mut rows = Vec::new();
        let connected = matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. });
        let cur_sp_uri = self.sp_snap.now_playing.as_ref().map(|n| n.uri.as_str());

        if self.breadcrumb.is_some() {
            for trk in &self.sp_snap.active_tracks {
                let is_cur = cur_sp_uri.is_some() && trk.source.spotify_uri() == cur_sp_uri;
                let dur = trk.duration_secs.map(fmt_mmss).unwrap_or_default();
                let liked_mark = trk
                    .source
                    .spotify_uri()
                    .is_some_and(|u| self.sp_snap.liked_uris.contains(u));
                let label = if liked_mark {
                    format!("* {} - {}", trk.artist, trk.title)
                } else {
                    format!("{} - {}", trk.artist, trk.title)
                };
                rows.push(ClassicTrackRow {
                    label,
                    duration_text: dur,
                    is_current: is_cur,
                });
                self.pl_row_targets.push(PlRowTarget::SpotifyTrack {
                    track: trk.clone(),
                    playlist_id: self.drill_playlist_id.clone(),
                });
            }
            if rows.is_empty() {
                let msg = self
                    .sp_snap
                    .busy_message
                    .clone()
                    .unwrap_or_else(|| "NO TRACKS FOUND".to_string());
                rows.push(ClassicTrackRow {
                    label: msg,
                    duration_text: String::new(),
                    is_current: false,
                });
                self.pl_row_targets.push(PlRowTarget::InfoOnly);
            }
            return rows;
        }

        match self.active_tab {
            ClassicPlTab::Queue => {
                if self.active_source == ActiveSource::Local && !self.local_tracks.is_empty() {
                    for (i, trk) in self.local_tracks.iter().enumerate() {
                        rows.push(ClassicTrackRow {
                            label: format!("{} - {}", trk.artist, trk.title),
                            duration_text: trk.duration_secs.map(fmt_mmss).unwrap_or_default(),
                            is_current: self.local_index == Some(i),
                        });
                        self.pl_row_targets.push(PlRowTarget::LocalTrack(i));
                    }
                    return rows;
                }
                if !connected {
                    rows.push(ClassicTrackRow {
                        label: "SIGN IN TO SPOTIFY PREMIUM".to_string(),
                        duration_text: "CLICK".to_string(),
                        is_current: true,
                    });
                    self.pl_row_targets.push(PlRowTarget::SignInSpotify);
                    rows.push(ClassicTrackRow {
                        label: "SETUP OFFICIAL SOLOIST (LOSSLESS FLAC)".to_string(),
                        duration_text: "24-BIT".to_string(),
                        is_current: false,
                    });
                    self.pl_row_targets.push(PlRowTarget::OpenSoloistSetup);
                    rows.push(ClassicTrackRow {
                        label: "OPEN LOCAL AUDIO FILES (FLAC/MP3/WAV)".to_string(),
                        duration_text: "LOCAL".to_string(),
                        is_current: false,
                    });
                    self.pl_row_targets.push(PlRowTarget::OpenLocalFiles);
                    return rows;
                }
                if let Some(ref np) = self.sp_snap.now_playing {
                    let trk = Track {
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
                    };
                    let liked = self.sp_snap.liked_uris.contains(&np.uri);
                    rows.push(ClassicTrackRow {
                        label: format!(
                            "{}{} - {}",
                            if liked { "* " } else { "" },
                            np.artist,
                            np.title
                        ),
                        duration_text: fmt_mmss(np.duration_secs.round() as u32),
                        is_current: true,
                    });
                    self.pl_row_targets.push(PlRowTarget::SpotifyTrack {
                        track: trk,
                        playlist_id: None,
                    });
                }
                for trk in &self.sp_snap.queue_upcoming {
                    let liked = trk
                        .source
                        .spotify_uri()
                        .is_some_and(|u| self.sp_snap.liked_uris.contains(u));
                    rows.push(ClassicTrackRow {
                        label: format!(
                            "{}{} - {}",
                            if liked { "* " } else { "" },
                            trk.artist,
                            trk.title
                        ),
                        duration_text: trk.duration_secs.map(fmt_mmss).unwrap_or_default(),
                        is_current: false,
                    });
                    self.pl_row_targets.push(PlRowTarget::SpotifyTrack {
                        track: trk.clone(),
                        playlist_id: None,
                    });
                }
                if rows.is_empty() {
                    rows.push(ClassicTrackRow {
                        label: "QUEUE EMPTY - PICK A PLAYLIST OR SEARCH BELOW".to_string(),
                        duration_text: String::new(),
                        is_current: false,
                    });
                    self.pl_row_targets.push(PlRowTarget::InfoOnly);
                }
            }
            ClassicPlTab::Playlists => {
                if !connected {
                    rows.push(ClassicTrackRow {
                        label: "SIGN IN TO SPOTIFY TO VIEW PLAYLISTS".to_string(),
                        duration_text: "CLICK".to_string(),
                        is_current: true,
                    });
                    self.pl_row_targets.push(PlRowTarget::SignInSpotify);
                    return rows;
                }
                for pl in &self.sp_snap.playlists {
                    rows.push(ClassicTrackRow {
                        label: pl.name.clone(),
                        duration_text: format!("{} TRK", pl.track_count),
                        is_current: false,
                    });
                    self.pl_row_targets.push(PlRowTarget::SpotifyPlaylist {
                        id: pl.id.clone(),
                        name: pl.name.clone(),
                    });
                }
                if rows.is_empty() {
                    rows.push(ClassicTrackRow {
                        label: self
                            .sp_snap
                            .busy_message
                            .clone()
                            .unwrap_or_else(|| "LOADING PLAYLISTS...".to_string()),
                        duration_text: String::new(),
                        is_current: false,
                    });
                    self.pl_row_targets.push(PlRowTarget::InfoOnly);
                }
            }
            ClassicPlTab::Liked | ClassicPlTab::Recent => {
                if !connected {
                    rows.push(ClassicTrackRow {
                        label: "SIGN IN TO SPOTIFY FIRST".to_string(),
                        duration_text: "CLICK".to_string(),
                        is_current: true,
                    });
                    self.pl_row_targets.push(PlRowTarget::SignInSpotify);
                    return rows;
                }
                for trk in &self.sp_snap.active_tracks {
                    let is_cur = cur_sp_uri.is_some() && trk.source.spotify_uri() == cur_sp_uri;
                    let liked = trk
                        .source
                        .spotify_uri()
                        .is_some_and(|u| self.sp_snap.liked_uris.contains(u));
                    rows.push(ClassicTrackRow {
                        label: format!(
                            "{}{} - {}",
                            if liked { "* " } else { "" },
                            trk.artist,
                            trk.title
                        ),
                        duration_text: trk.duration_secs.map(fmt_mmss).unwrap_or_default(),
                        is_current: is_cur,
                    });
                    self.pl_row_targets.push(PlRowTarget::SpotifyTrack {
                        track: trk.clone(),
                        playlist_id: None,
                    });
                }
                if rows.is_empty() {
                    rows.push(ClassicTrackRow {
                        label: self
                            .sp_snap
                            .busy_message
                            .clone()
                            .unwrap_or_else(|| "LOADING TRACKS...".to_string()),
                        duration_text: String::new(),
                        is_current: false,
                    });
                    self.pl_row_targets.push(PlRowTarget::InfoOnly);
                }
            }
            ClassicPlTab::Dj => {
                if !connected {
                    rows.push(ClassicTrackRow {
                        label: "SIGN IN TO SPOTIFY FOR AI DJ (DJ X)".to_string(),
                        duration_text: "CLICK".to_string(),
                        is_current: true,
                    });
                    self.pl_row_targets.push(PlRowTarget::SignInSpotify);
                    return rows;
                }
                rows.push(ClassicTrackRow {
                    label: if self.sp_snap.is_dj_active {
                        "SPOTIFY AI DJ (DJ X) - ACTIVE"
                    } else {
                        "START SPOTIFY AI DJ (DJ X)"
                    }
                    .to_string(),
                    duration_text: "PLAY".to_string(),
                    is_current: self.sp_snap.is_dj_active,
                });
                self.pl_row_targets.push(PlRowTarget::StartDj);
                rows.push(ClassicTrackRow {
                    label: "SWITCH VIBE / NEXT DJ MIX".to_string(),
                    duration_text: "NEXT".to_string(),
                    is_current: false,
                });
                self.pl_row_targets.push(PlRowTarget::DjNextVibe);
                if let Some(ref np) = self.sp_snap.now_playing {
                    rows.push(ClassicTrackRow {
                        label: format!("NOW: {} - {}", np.artist, np.title),
                        duration_text: fmt_mmss(np.duration_secs.round() as u32),
                        is_current: false,
                    });
                    self.pl_row_targets.push(PlRowTarget::InfoOnly);
                }
            }
            ClassicPlTab::Devices => {
                if !connected {
                    rows.push(ClassicTrackRow {
                        label: "SIGN IN TO SPOTIFY FOR CONNECT DEVICES".to_string(),
                        duration_text: "CLICK".to_string(),
                        is_current: true,
                    });
                    self.pl_row_targets.push(PlRowTarget::SignInSpotify);
                    return rows;
                }
                rows.push(ClassicTrackRow {
                    label: "[REFRESH SPOTIFY CONNECT DEVICES]".to_string(),
                    duration_text: "SYNC".to_string(),
                    is_current: false,
                });
                self.pl_row_targets.push(PlRowTarget::RefreshDevices);
                for dev in &self.sp_snap.devices {
                    rows.push(ClassicTrackRow {
                        label: format!(
                            "{}{}",
                            if dev.is_active { "* " } else { "" },
                            dev.name
                        ),
                        duration_text: dev.device_type.to_ascii_uppercase(),
                        is_current: dev.is_active,
                    });
                    self.pl_row_targets.push(PlRowTarget::SpotifyDevice {
                        id: dev.id.clone(),
                        name: dev.name.clone(),
                    });
                }
            }
        }
        rows
    }

    fn rebuild_render_snapshot(
        &mut self,
        dock_opt: Option<&DockLayout>,
        ctx_meta: Option<(ScaleQuality, MoveResizeMode)>,
    ) {
        let asnap = self.audio.snapshot();
        let bus_vis = self.audio.shared_bus().vis_snapshot();
        let rows = self.build_playlist_rows();

        let (play_state, elapsed_secs, duration_secs, bitrate_kbps, sample_rate_khz, track_marquee, win_title, is_playing) =
            match self.active_source {
                ActiveSource::Spotify => {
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
                    let marquee = if let Some((ref msg, until)) = self.status_flash {
                        if Instant::now() < until {
                            msg.clone()
                        } else {
                            self.default_spotify_marquee()
                        }
                    } else {
                        self.default_spotify_marquee()
                    };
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
                    )
                }
                ActiveSource::Local => {
                    let ps = match asnap.state {
                        PlayState::Playing => ClassicPlayState::Playing,
                        PlayState::Paused => ClassicPlayState::Paused,
                        PlayState::Stopped => ClassicPlayState::Stopped,
                    };
                    let marquee = if let Some((ref msg, until)) = self.status_flash {
                        if Instant::now() < until {
                            msg.clone()
                        } else {
                            self.default_local_marquee()
                        }
                    } else {
                        self.default_local_marquee()
                    };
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
                    )
                }
            };

        let (bars, peaks, osc) = match self.active_source {
            ActiveSource::Spotify => (
                bus_vis.spectrum_bars,
                bus_vis.spectrum_peaks,
                bus_vis.oscilloscope,
            ),
            ActiveSource::Local => (asnap.spectrum_bars, asnap.spectrum_peaks, asnap.oscilloscope),
        };

        // Synced Lyrics presentation + automatic center-follow scroll
        let lyrics_visible = dock_opt.is_some_and(|d| d.lyrics.visible);
        let lyrics_h = dock_opt.map_or(LYRICS_DEFAULT_HEIGHT, |d| d.lyrics_height);
        let (lyrics_title, lyrics_lines, lyrics_active, lyrics_status) =
            if let Some(ref np) = self.sp_snap.now_playing {
                let title = format!("{} - {}", np.artist, np.title);
                if self.sp_snap.lyrics.loading {
                    (title, Vec::new(), None, Some("LOADING SYNCED LYRICS...".to_string()))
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
                    if lyrics_visible && !manual_active {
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

        let mut rs = ClassicRenderState::default();
        rs.play_state = play_state;
        rs.elapsed_secs = elapsed_secs;
        rs.duration_secs = duration_secs;
        rs.time_remaining = self.settings.time_remaining;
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
        rs.eq_auto = self.sp_snap.autoplay_enabled;
        rs.eq_preamp_db = self.settings.eq_preamp_db;
        rs.eq_bands_db = self.settings.eq_bands_db;
        rs.vis_mode = self.vis_mode;
        rs.playlist_rows = rows;
        rs.playlist_scroll = self.playlist_scroll;
        rs.pl_nav_enabled = true;
        rs.pl_active_tab = self.active_tab;
        rs.pl_breadcrumb = self.breadcrumb.clone();
        rs.pl_search_text = self.search_text.clone();
        rs.pl_search_focused = self.search_focused;
        rs.lyrics_title = lyrics_title;
        rs.lyrics_lines = lyrics_lines;
        rs.lyrics_active_line = lyrics_active;
        rs.lyrics_scroll = self.lyrics_scroll;
        rs.lyrics_status = lyrics_status;

        let active_popup_spec = if let (Some(popup), Some(dock), Some((sq, mm))) =
            (&self.active_popup, dock_opt, ctx_meta)
        {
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
                eq_preset_name: EQ_PRESETS[self.eq_preset_idx].0,
                has_local_tracks: !self.local_tracks.is_empty(),
                has_now_playing_spotify: self.sp_snap.now_playing.is_some(),
            };
            Some(build_popup_spec(popup, &mctx))
        } else {
            None
        };

        self.snapshot = EngineRenderSnapshot {
            render_state: rs,
            spectrum_bars: bars,
            spectrum_peaks: peaks,
            oscilloscope: osc,
            is_playing,
            window_title: win_title,
            active_popup: active_popup_spec,
            popup_anchor: self.popup_anchor,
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
        // Submenu navigation inside Main Winamp context menu
        match id {
            "sub:root" => {
                self.active_popup = Some(ActivePopup::MainMenu(MainSubmenu::Root));
                ctx.request_popup_repaint();
                return false;
            }
            "sub:play" => {
                self.active_popup = Some(ActivePopup::MainMenu(MainSubmenu::Play));
                ctx.request_popup_repaint();
                return false;
            }
            "sub:windows" => {
                self.active_popup = Some(ActivePopup::MainMenu(MainSubmenu::Windows));
                ctx.request_popup_repaint();
                return false;
            }
            "sub:spotify" => {
                self.active_popup = Some(ActivePopup::MainMenu(MainSubmenu::Spotify));
                ctx.request_popup_repaint();
                return false;
            }
            "sub:skins" => {
                self.cached_skins = discover_cached_skins();
                self.active_popup = Some(ActivePopup::MainMenu(MainSubmenu::Skins { scroll: 0 }));
                ctx.request_popup_repaint();
                return false;
            }
            "sub:scale" => {
                self.active_popup = Some(ActivePopup::MainMenu(MainSubmenu::Scale));
                ctx.request_popup_repaint();
                return false;
            }
            "sub:options" => {
                self.active_popup = Some(ActivePopup::MainMenu(MainSubmenu::Options));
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
            _ => {}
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
            return false;
        }
        if id == "win:toggle_pl" {
            let next = !ctx.dock_layout().playlist.visible;
            ctx.set_pl_visible(next);
            self.settings.classic_show_pl = next;
            self.mark_settings_dirty();
            self.close_popup(ctx);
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
            return false;
        }
        if id == "win:toggle_aot" {
            let next = !self.settings.always_on_top;
            self.settings.always_on_top = next;
            ctx.set_always_on_top(next);
            self.mark_settings_dirty();
            self.close_popup(ctx);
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
        if id == "win:reset_layout" {
            let cur = ctx.dock_layout();
            let fresh = DockLayout::default_stacked(
                cur.main.rect.x,
                cur.main.rect.y,
                cur.scale_percent,
                astoria_wsz::PL_HEIGHT,
                ctx.dpi_scale(),
            );
            ctx.set_dock_layout(fresh.clone());
            self.settings.dock_layout = Some(fresh);
            self.settings.pl_height = astoria_wsz::PL_HEIGHT;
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
        if id == "sp:radio_now" {
            if let Some(ref np) = self.sp_snap.now_playing {
                self.breadcrumb = Some(format!("RADIO: {}", np.title));
                self.drill_playlist_id = None;
                self.playlist_scroll = 0;
                self.spotify.start_track_radio(np.uri.clone(), np.title.clone());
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
            self.close_popup(ctx);
            return false;
        }
        if id == "sp:tab_devices" {
            self.select_pl_tab(ClassicPlTab::Devices);
            self.close_popup(ctx);
            return false;
        }
        if id == "sp:soloist_setup" {
            self.open_popup(
                ActivePopup::SoloistDialog {
                    api_key_input: String::new(),
                    input_focused: true,
                },
                None,
                ctx,
            );
            return false;
        }

        // Soloist setup dialog buttons
        if id == "solo:docs" {
            self.spotify.open_soloist_docs();
            return false;
        }
        if id == "solo:download" {
            self.spotify.download_soloist();
            ctx.request_popup_repaint();
            return false;
        }
        if id == "solo:browse" {
            if let Some(exe) = rfd::FileDialog::new().pick_file() {
                self.spotify.set_soloist_binary_path(exe);
                ctx.request_popup_repaint();
            }
            return false;
        }
        if id == "solo:start" {
            self.spotify.start_soloist();
            ctx.request_popup_repaint();
            return false;
        }
        if id == "solo:stop" {
            self.spotify.stop_soloist();
            ctx.request_popup_repaint();
            return false;
        }
        if id == "solo:clear_key" {
            self.spotify.clear_soloist_api_key();
            ctx.request_popup_repaint();
            return false;
        }
        if id == "solo:save_key" {
            if let Some(ActivePopup::SoloistDialog { api_key_input, .. }) =
                self.active_popup.as_mut()
            {
                let key = api_key_input.trim().to_string();
                if !key.is_empty() {
                    api_key_input.clear();
                    self.spotify.save_soloist_api_key(key);
                    self.flash("SOLOIST API KEY SAVED");
                    ctx.request_popup_repaint();
                }
            }
            return false;
        }

        // Skins actions
        if id == "skin:builtin" {
            let skin = WszSkin::default_clean_room();
            self.active_skin_name = skin.name.clone();
            self.settings.active_skin_path = None;
            self.settings.prefer_builtin_skin = true;
            self.mark_settings_dirty();
            ctx.set_skin(skin);
            self.close_popup(ctx);
            return false;
        }
        if let Some(idx_str) = id.strip_prefix("skin:idx:") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                if let Some(path) = self.cached_skins.get(idx).cloned() {
                    self.apply_skin_from_path(&path, ctx);
                }
            }
            self.close_popup(ctx);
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
            self.open_popup(
                ActivePopup::MuseumDialog {
                    query: String::new(),
                    input_focused: true,
                    scroll: 0,
                    loading: true,
                    status: Some("Loading popular Winamp skins...".to_string()),
                    results: Vec::new(),
                },
                None,
                ctx,
            );
            self.spawn_museum_search(String::new());
            return false;
        }
        if id == "mus:search" {
            let q = match &self.active_popup {
                Some(ActivePopup::MuseumDialog { query, .. }) => query.clone(),
                _ => return false,
            };
            self.spawn_museum_search(q);
            ctx.request_popup_repaint();
            return false;
        }
        if let Some(idx_str) = id.strip_prefix("mus:dl:") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                let target = match &self.active_popup {
                    Some(ActivePopup::MuseumDialog { results, .. }) => {
                        results.get(idx).map(|e| (e.identifier.clone(), e.title.clone()))
                    }
                    _ => None,
                };
                if let Some((ident, title)) = target {
                    self.spawn_museum_download(ident, title);
                    ctx.request_popup_repaint();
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
            return false;
        }

        // Display / Audio Options
        match id {
            "opt:filter_smooth" => {
                ctx.set_scale_quality(ScaleQuality::Smooth);
                self.settings.smooth_filter = true;
                self.mark_settings_dirty();
                self.close_popup(ctx);
                return false;
            }
            "opt:filter_crisp" => {
                ctx.set_scale_quality(ScaleQuality::Crisp);
                self.settings.smooth_filter = false;
                self.mark_settings_dirty();
                self.close_popup(ctx);
                return false;
            }
            "opt:drag_ghost" => {
                ctx.set_move_resize_mode(MoveResizeMode::Ghost);
                self.settings.resize_drag_mode = ResizeDragMode::GhostOutline;
                self.mark_settings_dirty();
                self.close_popup(ctx);
                return false;
            }
            "opt:drag_live" => {
                ctx.set_move_resize_mode(MoveResizeMode::FastLive);
                self.settings.resize_drag_mode = ResizeDragMode::LiveFastPreview;
                self.mark_settings_dirty();
                self.close_popup(ctx);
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
                return false;
            }
            "opt:toggle_norm" => {
                self.settings.normalize = !self.settings.normalize;
                self.audio.set_normalize(self.settings.normalize);
                self.spotify.set_normalize(self.settings.normalize);
                self.mark_settings_dirty();
                self.close_popup(ctx);
                return false;
            }
            "opt:toggle_mono" => {
                self.settings.mono = !self.settings.mono;
                self.audio.set_mono(self.settings.mono);
                self.mark_settings_dirty();
                self.close_popup(ctx);
                return false;
            }
            "opt:toggle_vis" => {
                self.vis_mode = match self.vis_mode {
                    ClassicVisMode::Spectrum => ClassicVisMode::Oscilloscope,
                    ClassicVisMode::Oscilloscope => ClassicVisMode::Spectrum,
                };
                self.close_popup(ctx);
                return false;
            }
            "opt:cycle_eq" => {
                self.cmd_cycle_eq_preset();
                self.close_popup(ctx);
                return false;
            }
            _ => {}
        }

        // Playlist bottom menu actions
        match id {
            "pl:focus_search" => {
                self.search_focused = true;
                self.close_popup(ctx);
                return false;
            }
            "pl:clear_search" => {
                self.search_text.clear();
                self.search_focused = false;
                if self.breadcrumb.as_deref().is_some_and(|b| b.starts_with("SEARCH:")) {
                    self.breadcrumb = None;
                }
                self.close_popup(ctx);
                return false;
            }
            "pl:rem_current_local" => {
                if let Some(idx) = self.local_index {
                    if idx < self.local_tracks.len() {
                        self.local_tracks.remove(idx);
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
                self.local_index = None;
                self.close_popup(ctx);
                return false;
            }
            "pl:sort_local" => {
                self.local_tracks.sort_by(|a, b| {
                    a.title
                        .to_ascii_lowercase()
                        .cmp(&b.title.to_ascii_lowercase())
                });
                self.close_popup(ctx);
                return false;
            }
            "pl:tab:queue" => {
                self.select_pl_tab(ClassicPlTab::Queue);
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
            "pl:tab:dj" => {
                self.select_pl_tab(ClassicPlTab::Dj);
                self.close_popup(ctx);
                return false;
            }
            "pl:tab:devices" => {
                self.select_pl_tab(ClassicPlTab::Devices);
                self.close_popup(ctx);
                return false;
            }
            _ => {}
        }

        // Right-click Track Context Menu actions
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
                        self.play_spotify_track(uri.to_string());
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
                        self.flash(format!("QUEUED: {}", track.title));
                    }
                    self.close_popup(ctx);
                }
                "trk:toggle_like" => {
                    if let Some(uri) = track.source.spotify_uri() {
                        let was_liked = self.sp_snap.liked_uris.contains(uri);
                        self.spotify.toggle_saved_track(uri.to_string());
                        self.flash(if was_liked {
                            format!("UNLIKED: {}", track.title)
                        } else {
                            format!("LIKED: {}", track.title)
                        });
                    }
                    self.close_popup(ctx);
                }
                "trk:remove_pl" => {
                    if let (Some(pid), Some(uri)) = (playlist_id, track.source.spotify_uri()) {
                        self.spotify.remove_track_from_playlist(pid, uri.to_string());
                        self.flash(format!("REMOVED: {}", track.title));
                    }
                    self.close_popup(ctx);
                }
                "trk:song_radio" => {
                    if let Some(uri) = track.source.spotify_uri() {
                        self.breadcrumb = Some(format!("RADIO: {}", track.title));
                        self.drill_playlist_id = None;
                        self.playlist_scroll = 0;
                        self.spotify
                            .start_track_radio(uri.to_string(), track.title.clone());
                    }
                    self.close_popup(ctx);
                }
                "trk:search_artist" => {
                    self.search_text = track.artist.clone();
                    self.submit_inline_search();
                    self.close_popup(ctx);
                }
                "trk:search_album" => {
                    self.search_text = format!("{} {}", track.artist, track.album);
                    self.submit_inline_search();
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
                            self.spotify
                                .add_track_to_playlist(pid.to_string(), uri.to_string());
                            self.flash(format!("ADDED TO PLAYLIST: {}", track.title));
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
                let pos = ctx.last_click_screen_pos();
                self.open_popup(
                    ActivePopup::MainMenu(MainSubmenu::Play),
                    Some(Self::anchor_point(pos)),
                    ctx,
                );
            }
            EngineAction::ToggleShuffle => self.cmd_cycle_shuffle(),
            EngineAction::ToggleRepeat => self.cmd_cycle_repeat(),
            EngineAction::ToggleVis => {
                self.vis_mode = match self.vis_mode {
                    ClassicVisMode::Spectrum => ClassicVisMode::Oscilloscope,
                    ClassicVisMode::Oscilloscope => ClassicVisMode::Spectrum,
                };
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
            }
            EngineAction::ClutterInfo => {
                // Clutterbar I toggles the 4th dockable Synced Lyrics window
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
                self.open_popup(
                    ActivePopup::MainMenu(MainSubmenu::Root),
                    Some(Self::anchor_point(pos)),
                    ctx,
                );
            }
            EngineAction::WindowRightClick { screen_pos, .. } => {
                self.open_popup(
                    ActivePopup::MainMenu(MainSubmenu::Root),
                    Some(Self::anchor_point(screen_pos)),
                    ctx,
                );
            }
            EngineAction::ToggleEq => {
                self.settings.classic_show_eq = ctx.dock_layout().eq.visible;
                self.mark_settings_dirty();
            }
            EngineAction::TogglePl => {
                self.settings.classic_show_pl = ctx.dock_layout().playlist.visible;
                self.mark_settings_dirty();
            }
            EngineAction::ToggleLyrics => {
                if ctx.dock_layout().lyrics.visible {
                    if let Some(uri) = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone()) {
                        self.last_lyrics_track_uri = uri.clone();
                        self.spotify.load_lyrics(uri);
                    }
                }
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
                self.mark_settings_dirty();
            }
            EngineAction::EqToggleOn => {
                self.settings.eq_enabled = !self.settings.eq_enabled;
                self.push_eq();
                self.mark_settings_dirty();
            }
            EngineAction::EqToggleAuto => {
                let next = !self.sp_snap.autoplay_enabled;
                self.settings.autoplay = next;
                self.spotify.set_autoplay(next);
                self.mark_settings_dirty();
                self.flash(if next {
                    "SPOTIFY AUTOPLAY: ON"
                } else {
                    "SPOTIFY AUTOPLAY: OFF"
                });
            }
            EngineAction::EqPresets => self.cmd_cycle_eq_preset(),
            EngineAction::EqPreamp(db) => {
                self.settings.eq_preamp_db = db.clamp(-12.0, 12.0);
                self.push_eq();
                self.mark_settings_dirty();
            }
            EngineAction::EqBand { band, db } if band < 10 => {
                self.settings.eq_bands_db[band] = db.clamp(-12.0, 12.0);
                self.push_eq();
                self.mark_settings_dirty();
            }
            EngineAction::EqBand { .. } => {}
            EngineAction::PlaylistRowClick(idx) => {
                if let Some(target) = self.pl_row_targets.get(idx).cloned() {
                    match target {
                        PlRowTarget::SpotifyTrack { track, .. } => {
                            if let Some(uri) = track.source.spotify_uri() {
                                self.play_spotify_track(uri.to_string());
                            }
                        }
                        PlRowTarget::LocalTrack(li) => self.play_local_index(li),
                        PlRowTarget::SpotifyPlaylist { id, name } => {
                            self.breadcrumb = Some(name.clone());
                            self.drill_playlist_id = Some(id.clone());
                            self.playlist_scroll = 0;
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
                            self.open_popup(
                                ActivePopup::SoloistDialog {
                                    api_key_input: String::new(),
                                    input_focused: true,
                                },
                                None,
                                ctx,
                            );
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
            }
            EngineAction::PlaylistRowRightClick { index, screen_pos } => {
                if let Some(target) = self.pl_row_targets.get(index).cloned() {
                    match target {
                        PlRowTarget::SpotifyTrack { track, playlist_id } => {
                            self.open_popup(
                                ActivePopup::TrackMenu {
                                    track,
                                    playlist_id,
                                    adding_to_playlist: false,
                                    pl_scroll: 0,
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
                                    },
                                    Some(Self::anchor_point(screen_pos)),
                                    ctx,
                                );
                            }
                        }
                        _ => {
                            self.open_popup(
                                ActivePopup::MainMenu(MainSubmenu::Root),
                                Some(Self::anchor_point(screen_pos)),
                                ctx,
                            );
                        }
                    }
                }
            }
            EngineAction::PlaylistScroll(delta) => {
                let vis = playlist_visible_rows_for(ctx.dock_layout().pl_height, true);
                let max_sc = self.pl_row_targets.len().saturating_sub(vis);
                let cur = self.playlist_scroll as i32;
                self.playlist_scroll = (cur + delta).clamp(0, max_sc as i32) as usize;
            }
            EngineAction::PlTabSelected(tab) => self.select_pl_tab(tab),
            EngineAction::PlBreadcrumbBack => {
                self.breadcrumb = None;
                self.drill_playlist_id = None;
                self.playlist_scroll = 0;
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
            }
            EngineAction::PlSearchChar(ch) => {
                if self.search_text.len() < 120 {
                    self.search_text.push(ch);
                }
            }
            EngineAction::PlSearchBackspace => {
                self.search_text.pop();
            }
            EngineAction::PlSearchPaste(text) => {
                for ch in text.chars() {
                    if !ch.is_control() && self.search_text.len() < 120 {
                        self.search_text.push(ch);
                    }
                }
            }
            EngineAction::PlSearchSubmitted => self.submit_inline_search(),
            EngineAction::PlAdd => {
                let pos = ctx.last_click_screen_pos();
                self.open_popup(ActivePopup::PlAddMenu, Some(Self::anchor_point(pos)), ctx);
            }
            EngineAction::PlRem => {
                let pos = ctx.last_click_screen_pos();
                self.open_popup(ActivePopup::PlRemMenu, Some(Self::anchor_point(pos)), ctx);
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
                    ActivePopup::MainMenu(MainSubmenu::Root),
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
                match self.active_popup.as_mut() {
                    Some(ActivePopup::SoloistDialog { input_focused, .. })
                        if id == "soloist_key" =>
                    {
                        *input_focused = true;
                    }
                    Some(ActivePopup::MuseumDialog { input_focused, .. })
                        if id == "museum_query" =>
                    {
                        *input_focused = true;
                    }
                    _ => {}
                }
                ctx.request_popup_repaint();
            }
            EngineAction::DialogInputChar { id, ch } => {
                match self.active_popup.as_mut() {
                    Some(ActivePopup::SoloistDialog { api_key_input, .. })
                        if id == "soloist_key" && api_key_input.len() < 256 =>
                    {
                        api_key_input.push(ch);
                    }
                    Some(ActivePopup::MuseumDialog { query, .. })
                        if id == "museum_query" && query.len() < 80 =>
                    {
                        query.push(ch);
                    }
                    _ => {}
                }
                ctx.request_popup_repaint();
            }
            EngineAction::DialogInputBackspace(id) => {
                match self.active_popup.as_mut() {
                    Some(ActivePopup::SoloistDialog { api_key_input, .. })
                        if id == "soloist_key" =>
                    {
                        api_key_input.pop();
                    }
                    Some(ActivePopup::MuseumDialog { query, .. }) if id == "museum_query" => {
                        query.pop();
                    }
                    _ => {}
                }
                ctx.request_popup_repaint();
            }
            EngineAction::DialogInputPaste { id, text } => {
                match self.active_popup.as_mut() {
                    Some(ActivePopup::SoloistDialog { api_key_input, .. })
                        if id == "soloist_key" =>
                    {
                        for ch in text.chars() {
                            if !ch.is_control() && api_key_input.len() < 256 {
                                api_key_input.push(ch);
                            }
                        }
                    }
                    Some(ActivePopup::MuseumDialog { query, .. }) if id == "museum_query" => {
                        for ch in text.chars() {
                            if !ch.is_control() && query.len() < 80 {
                                query.push(ch);
                            }
                        }
                    }
                    _ => {}
                }
                ctx.request_popup_repaint();
            }
            EngineAction::DialogInputSubmit { submit_id, .. } => {
                if self.handle_dialog_action(&submit_id, ctx) {
                    return true;
                }
            }
            EngineAction::DialogScroll { delta, .. } => {
                match self.active_popup.as_mut() {
                    Some(ActivePopup::MainMenu(MainSubmenu::Skins { scroll })) => {
                        let max_sc = self.cached_skins.len().saturating_sub(8);
                        *scroll = ((*scroll as i32) + delta).clamp(0, max_sc as i32) as usize;
                    }
                    Some(ActivePopup::TrackMenu {
                        adding_to_playlist: true,
                        pl_scroll,
                        ..
                    }) => {
                        let max_sc = self.sp_snap.playlists.len().saturating_sub(8);
                        *pl_scroll = ((*pl_scroll as i32) + delta).clamp(0, max_sc as i32) as usize;
                    }
                    Some(ActivePopup::MuseumDialog {
                        scroll, results, ..
                    }) => {
                        let max_sc = results.len().saturating_sub(8);
                        *scroll = ((*scroll as i32) + delta).clamp(0, max_sc as i32) as usize;
                    }
                    _ => {}
                }
                ctx.request_popup_repaint();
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
            EngineAction::AlwaysOnTopChanged(on_top) => {
                self.settings.always_on_top = on_top;
                self.mark_settings_dirty();
            }
            EngineAction::ScaleQualityChanged(q) => {
                self.settings.smooth_filter = q == ScaleQuality::Smooth;
                self.mark_settings_dirty();
            }
            EngineAction::MoveResizeModeChanged(m) => {
                self.settings.resize_drag_mode = match m {
                    MoveResizeMode::Ghost => ResizeDragMode::GhostOutline,
                    MoveResizeMode::FastLive => ResizeDragMode::LiveFastPreview,
                };
                self.mark_settings_dirty();
            }
            EngineAction::ModernModeChanged(_) => {}
            EngineAction::WindowCommand(_) | EngineAction::TaskbarCreated => {}
            EngineAction::KeyShortcut { key, modifiers } => {
                if modifiers.ctrl && modifiers.shift && key == KeyCode::Char('r') {
                    return self.trigger_hotswap_reload();
                }
                if modifiers.ctrl && !modifiers.alt && key == KeyCode::Char('f') {
                    self.search_focused = true;
                } else if modifiers.ctrl && !modifiers.alt && key == KeyCode::Char('a') {
                    let next = !self.settings.always_on_top;
                    self.settings.always_on_top = next;
                    ctx.set_always_on_top(next);
                    self.mark_settings_dirty();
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
                    self.open_popup(
                        ActivePopup::MuseumDialog {
                            query: String::new(),
                            input_focused: true,
                            scroll: 0,
                            loading: true,
                            status: Some("Loading popular Winamp skins...".to_string()),
                            results: Vec::new(),
                        },
                        None,
                        ctx,
                    );
                    self.spawn_museum_search(String::new());
                } else if !modifiers.ctrl && !modifiers.alt {
                    match key {
                        KeyCode::Space => self.cmd_pause(),
                        KeyCode::Char('/') => self.search_focused = true,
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
        // 1. Drain background events (Spotify snapshots, Windows taskbar clicks, Skin downloads, smoke exit)
        while let Ok(ev) = self.bg_rx.try_recv() {
            match ev {
                BgEvent::SpotifyUpdated => {
                    let prev_pos = self.sp_snap.position_secs;
                    let prev_state = self.sp_snap.play_state;
                    self.sp_snap = self.spotify.snapshot();

                    if (self.sp_snap.position_secs - prev_pos).abs() > 0.01
                        || self.sp_snap.play_state != prev_state
                    {
                        self.last_spotify_pos_secs = self.sp_snap.position_secs;
                        self.last_spotify_pos_sync = Instant::now();
                        if self.sp_snap.play_state == PlayState::Playing {
                            self.stopped_by_user = false;
                            self.paused_position_secs = None;
                        }
                    }

                    // Keep local shuffle/repeat state synchronized with remote Connect/Soloist updates
                    self.settings.shuffle = self.sp_snap.shuffle;
                    self.settings.smart_shuffle = self.sp_snap.smart_shuffle;
                    self.settings.repeat = self.sp_snap.repeat_context;
                    self.settings.repeat_track = self.sp_snap.repeat_track;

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
                    ctx.request_popup_repaint();
                }
                BgEvent::TaskbarCmd(cmd) => match cmd {
                    WinTaskbarCommand::ToggleLike => self.cmd_toggle_like_now_playing(),
                    WinTaskbarCommand::Prev => self.cmd_prev(),
                    WinTaskbarCommand::PlayPause => self.cmd_pause(),
                    WinTaskbarCommand::Next => self.cmd_next(),
                },
                BgEvent::DefaultSkinReady(path) => {
                    if !self.settings.prefer_builtin_skin && self.settings.active_skin_path.is_none()
                    {
                        self.apply_skin_from_path(&path, ctx);
                    }
                }
                BgEvent::MuseumSearchDone(res) => {
                    if let Some(ActivePopup::MuseumDialog {
                        loading,
                        status,
                        results,
                        scroll,
                        ..
                    }) = self.active_popup.as_mut()
                    {
                        *loading = false;
                        *scroll = 0;
                        match res {
                            Ok(list) => {
                                *status = Some(format!("Found {} skins (click to install)", list.len()));
                                *results = list;
                            }
                            Err(e) => {
                                *status = Some(e);
                            }
                        }
                        ctx.request_popup_repaint();
                    }
                }
                BgEvent::MuseumDownloadDone(res) => match res {
                    Ok(path) => {
                        self.apply_skin_from_path(&path, ctx);
                        self.close_popup(ctx);
                    }
                    Err(e) => {
                        if let Some(ActivePopup::MuseumDialog { status, .. }) =
                            self.active_popup.as_mut()
                        {
                            *status = Some(e);
                            ctx.request_popup_repaint();
                        }
                    }
                },
                BgEvent::SmokeExit => {
                    self.should_quit = true;
                    // Post clean process exit via controller after cleanup
                    win_taskbar::detach();
                    self.spotify.shutdown();
                    std::process::exit(0);
                }
            }
        }

        // 2. Drain OS media controls (`souvlaki`)
        for cmd in self.media_controls.poll_events() {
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

        // 3. Auto-advance local tracks on track finish
        let asnap = self.audio.snapshot();
        if self.active_source == ActiveSource::Local
            && asnap.track_finished_seq != self.last_local_finished_seq
        {
            self.last_local_finished_seq = asnap.track_finished_seq;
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
        if self.sp_snap.track_finished_seq != self.last_sp_finished_seq {
            self.last_sp_finished_seq = self.sp_snap.track_finished_seq;
        }

        self.flush_settings_if_needed(false);
        self.sync_loopback_vis();
        self.sync_win_taskbar();
        self.sync_os_media_controls();

        let dock_copy = ctx.dock_layout().clone();
        self.rebuild_render_snapshot(
            Some(&dock_copy),
            Some((ctx.scale_quality(), ctx.move_resize_mode())),
        );
    }

    fn snapshot(&mut self) -> &EngineRenderSnapshot {
        &self.snapshot
    }
}

impl Drop for AstoriaController {
    fn drop(&mut self) {
        self.flush_settings_if_needed(true);
        win_taskbar::detach();
        if self.keep_soloist_on_exit {
            self.spotify.shutdown_keep_soloist();
        } else {
            self.spotify.shutdown();
        }
    }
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

fn fmt_mmss(total_secs: u32) -> String {
    let m = total_secs / 60;
    let s = total_secs % 60;
    format!("{m:02}:{s:02}")
}

fn main() {
    settings::migrate_legacy_data_dirs();
    let cli = parse_cli_args();
    let settings = AppSettings::load();
    let (initial_skin, need_default_fetch) = load_initial_skin(&settings);
    let initial_skin_name = initial_skin.name.clone();
    let initial_dock = build_initial_dock(&settings);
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
    let _ = run_native_app(
        initial_skin,
        initial_dock,
        scale_quality,
        move_mode,
        false,
        controller,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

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

        let dir = std::env::temp_dir().join(format!("astoria_hotswap_test_{}", std::process::id()));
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
    fn builds_wsz_context_menus_without_titlebars_and_utility_dialogs_with_frames() {
        let settings = AppSettings::default();
        let dock = DockLayout::default();
        let spotify = SpotifySnapshot::default();
        let mctx = MenuBuildContext {
            settings: &settings,
            dock: &dock,
            spotify: &spotify,
            cached_skins: &[],
            active_skin_name: "Astoria Slate",
            scale_quality: ScaleQuality::Smooth,
            move_resize_mode: MoveResizeMode::Ghost,
            vis_mode: ClassicVisMode::Spectrum,
            active_tab: ClassicPlTab::Queue,
            eq_preset_name: "FLAT",
            has_local_tracks: false,
            has_now_playing_spotify: false,
        };

        let root = build_popup_spec(&ActivePopup::MainMenu(MainSubmenu::Root), &mctx);
        assert!(root.borderless_menu);
        assert!(root.transient);

        let soloist = build_popup_spec(
            &ActivePopup::SoloistDialog {
                api_key_input: String::new(),
                input_focused: true,
            },
            &mctx,
        );
        assert!(!soloist.borderless_menu);
        assert!(!soloist.transient);
    }
}
