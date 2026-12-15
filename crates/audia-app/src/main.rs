//! Audia - Lightweight, frameless, cross-platform desktop audio player in pure Rust.
//!
//! Features:
//! - Borderless, non-resizable 2x Winamp scale (550 logical px wide, OS desktop DPI scaled)
//! - Bespoke Modernized Winamp unified shell + live toggle to Classic Winamp (`.wsz`) mode
//! - Native Spotify Premium OAuth PKCE sign-in, 320/160/96 kbps Vorbis playback, Library,
//!   Search, Track Radio, and Spotify Connect receiver ("Audia")
//! - Real local audio playback (FLAC, MP3, Vorbis, AAC/M4A, ALAC, WAV, AIFF)
//! - Shared 10-band biquad EQ and live 512-pt FFT spectrum/oscilloscope across all sources

mod theme;
mod widgets;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use audia_audio::{AudioEngine, AudioSnapshot, EqSettings, PlayState, EQ_BAND_LABELS};
use audia_providers::{
    is_supported_audio_path, is_wsz_path, scan_local_folder, track_from_local_path, ProviderId,
    QualityTier, Track, TrackSource,
};
use audia_spotify::{SpotifyAuthState, SpotifyManager, SpotifySnapshot};
use audia_wsz::{
    ClassicHit, ClassicPlayState, ClassicRenderState, ClassicTrackRow, ClassicVisMode, WszSkin,
    WINAMP_WIDTH,
};
use iced::keyboard::{self, Key};
use iced::widget::{
    button, canvas, column, container, mouse_area, row, scrollable, slider, space, text,
    text_input, vertical_slider,
};
use iced::{window, Alignment, Element, Event, Length, Size, Subscription, Task, Theme};

use theme::{
    chassis_style, hw_slider_style, keycap_style, lcd_well_style, panel_style, row_style,
    search_input_style, tab_style, AMBER, MINT, PEAK_RED, TEXT_MUTED, TEXT_PRIMARY,
};
use widgets::{visualizer_canvas, ClassicViewport};

const CLASSIC_SCALE: u32 = 2;
const APP_WIDTH: f32 = (WINAMP_WIDTH * CLASSIC_SCALE) as f32; // 550 logical px (2x Winamp)
const CLASSIC_DOCK_H: f32 = 26.0;
const MODERN_FULL_H: f32 = 540.0;
const MODERN_COMPACT_H: f32 = 196.0;
const MODERN_SHADE_H: f32 = 44.0;

const EQ_PRESETS: [(&str, [f32; 10]); 5] = [
    ("FLAT", [0.0; 10]),
    ("WARM", [2.5, 2.0, 1.0, 0.0, -0.5, 0.0, 1.0, 2.0, 2.5, 1.5]),
    ("BASS", [6.0, 5.0, 3.0, 1.0, 0.0, 0.0, 0.5, 1.5, 2.0, 1.0]),
    ("VOCAL", [-2.0, -1.0, 0.0, 2.5, 4.0, 4.0, 2.0, 0.0, -1.0, -2.0]),
    ("ROCK", [4.0, 3.0, 1.0, -1.0, -1.5, 0.5, 2.5, 3.5, 4.0, 3.5]),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UiMode {
    Modernized,
    Classic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawerTab {
    Queue,
    Spotify,
    Eq,
    Skins,
    Sources,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveBackend {
    Local,
    Spotify,
}

#[derive(Debug, Clone)]
pub enum Message {
    Tick,
    DragWindow,
    MinimizeWindow,
    CloseWindow,
    ToggleMode,
    ToggleShade,
    ToggleQualityMenu,
    SelectQuality(QualityTier),
    SelectDrawerTab(DrawerTab),
    ToggleDrawer,
    ToggleVisMode,
    ToggleSmoothFilter,
    PlayPause,
    Stop,
    PrevTrack,
    NextTrack,
    SelectTrack(usize),
    Seek(f64),
    SetVolume(f32),
    SetBalance(f32),
    ToggleShuffle,
    ToggleRepeat,
    ToggleEqEnabled,
    SetPreamp(f32),
    SetEqBand(usize, f32),
    ApplyEqPreset(usize),
    OpenAudioFiles,
    OpenAudioFolder,
    ClearQueue,
    OpenWszSkinDialog,
    SelectBuiltInSkin,
    SelectLoadedSkin(usize),
    ToggleClassicEq,
    ToggleClassicPl,
    ClassicHit(ClassicHit),
    // Spotify messages
    SpotifySignIn,
    SpotifySignOut,
    SpotifySearchInput(String),
    SpotifySearchSubmit,
    SpotifyLoadLiked,
    SpotifyLoadRecent,
    SpotifyRefreshPlaylists,
    SpotifyOpenPlaylist(usize),
    SpotifyPlayTrackFromList(usize),
    SpotifyQueueAllActive,
    SpotifyStartRadio,
    AppEvent(Event),
}

struct LoadedSkin {
    skin: Arc<WszSkin>,
    path: Option<PathBuf>,
}

struct AudiaApp {
    audio: AudioEngine,
    local_snap: AudioSnapshot,
    last_local_finished_seq: u64,

    spotify: SpotifyManager,
    sp_snap: SpotifySnapshot,
    last_sp_finished_seq: u64,
    sp_search_query: String,

    active_backend: ActiveBackend,

    ui_mode: UiMode,
    shade_mode: bool,
    drawer_open: bool,
    drawer_tab: DrawerTab,
    quality_menu_open: bool,
    smooth_filter: bool,

    quality: QualityTier,
    volume: f32,
    balance: f32,
    shuffle: bool,
    repeat: bool,
    eq: EqSettings,
    vis_mode: ClassicVisMode,

    queue: Vec<Track>,
    current_idx: Option<usize>,
    status_line: String,
    marquee_tick: usize,
    last_classic_clock_sec: u32,
    last_classic_marquee_step: usize,

    skins: Vec<LoadedSkin>,
    active_skin_idx: usize,
    classic_show_eq: bool,
    classic_show_pl: bool,
    classic_frame: iced::widget::image::Handle,
    classic_state_cache: ClassicRenderState,
}

fn parse_cli_args() -> (Option<u64>, Option<PathBuf>, Vec<PathBuf>, bool) {
    let mut exit_after_ms = None;
    let mut skin_path = None;
    let mut audio_files = Vec::new();
    let mut start_classic = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--exit-after-ms" => {
                if let Some(v) = args.next() {
                    exit_after_ms = v.parse::<u64>().ok();
                }
            }
            "--skin" => {
                if let Some(v) = args.next() {
                    skin_path = Some(PathBuf::from(v));
                }
            }
            "--classic" => {
                start_classic = true;
            }
            other => {
                let p = PathBuf::from(other);
                if is_wsz_path(&p) {
                    skin_path = Some(p);
                } else if is_supported_audio_path(&p) {
                    audio_files.push(p);
                }
            }
        }
    }
    (exit_after_ms, skin_path, audio_files, start_classic)
}

impl AudiaApp {
    fn boot() -> (Self, Task<Message>) {
        let (_exit_ms, cli_skin, cli_audio, start_classic) = parse_cli_args();

        let audio = AudioEngine::start();
        let spotify = SpotifyManager::start(audio.shared_bus());

        let default_skin = Arc::new(WszSkin::default_clean_room());
        let mut skins = vec![LoadedSkin {
            skin: default_skin,
            path: None,
        }];
        let mut active_skin_idx = 0;
        let mut ui_mode = if start_classic {
            UiMode::Classic
        } else {
            UiMode::Modernized
        };
        let mut status_line =
            "Ready. Sign into Spotify or drop local audio / .wsz skins here.".to_string();

        if let Some(sp) = cli_skin {
            match WszSkin::from_path(&sp) {
                Ok(s) => {
                    status_line = format!("Loaded skin: {}", s.name);
                    skins.push(LoadedSkin {
                        skin: Arc::new(s),
                        path: Some(sp),
                    });
                    active_skin_idx = skins.len() - 1;
                    ui_mode = UiMode::Classic;
                }
                Err(e) => {
                    status_line = format!("Skin load error: {e}");
                }
            }
        }

        let mut app = Self {
            audio,
            local_snap: AudioSnapshot::default(),
            last_local_finished_seq: 0,
            spotify,
            sp_snap: SpotifySnapshot::default(),
            last_sp_finished_seq: 0,
            sp_search_query: String::new(),
            active_backend: ActiveBackend::Local,
            ui_mode,
            shade_mode: false,
            drawer_open: true,
            drawer_tab: DrawerTab::Spotify,
            quality_menu_open: false,
            smooth_filter: false,
            quality: QualityTier::Highest,
            volume: 0.80,
            balance: 0.0,
            shuffle: false,
            repeat: false,
            eq: EqSettings::default(),
            vis_mode: ClassicVisMode::Spectrum,
            queue: Vec::new(),
            current_idx: None,
            status_line,
            marquee_tick: 0,
            last_classic_clock_sec: u32::MAX,
            last_classic_marquee_step: usize::MAX,
            skins,
            active_skin_idx,
            classic_show_eq: true,
            classic_show_pl: true,
            classic_frame: iced::widget::image::Handle::from_rgba(1, 1, vec![0, 0, 0, 255]),
            classic_state_cache: ClassicRenderState::default(),
        };

        if !cli_audio.is_empty() {
            for p in cli_audio {
                app.queue.push(track_from_local_path(p));
            }
            app.drawer_tab = DrawerTab::Queue;
            app.play_track_at(0, true);
        }

        app.rebuild_classic_static_frame();
        let target = app.desired_window_size();
        let resize_task = window::latest().and_then(move |id| window::resize(id, target));
        (app, resize_task)
    }

    fn desired_window_size(&self) -> Size {
        match self.ui_mode {
            UiMode::Modernized => {
                let h = if self.shade_mode {
                    MODERN_SHADE_H
                } else if !self.drawer_open {
                    MODERN_COMPACT_H + if self.quality_menu_open { 38.0 } else { 0.0 }
                } else {
                    MODERN_FULL_H + if self.quality_menu_open { 38.0 } else { 0.0 }
                };
                Size::new(APP_WIDTH, h)
            }
            UiMode::Classic => {
                let lh = self.active_skin().logical_height(&self.classic_state_cache);
                let h = (lh * CLASSIC_SCALE) as f32 + CLASSIC_DOCK_H;
                Size::new(APP_WIDTH, h)
            }
        }
    }

    fn sync_window_size(&self) -> Task<Message> {
        let target = self.desired_window_size();
        window::latest().and_then(move |id| window::resize(id, target))
    }

    fn active_skin(&self) -> &Arc<WszSkin> {
        &self.skins[self.active_skin_idx].skin
    }

    fn current_play_state(&self) -> PlayState {
        match self.active_backend {
            ActiveBackend::Local => self.local_snap.state,
            ActiveBackend::Spotify => self.sp_snap.play_state,
        }
    }

    fn current_elapsed_secs(&self) -> f64 {
        match self.active_backend {
            ActiveBackend::Local => self.local_snap.position_secs.max(0.0),
            ActiveBackend::Spotify => self.sp_snap.position_secs.max(0.0),
        }
    }

    fn current_duration_secs(&self) -> f64 {
        match self.active_backend {
            ActiveBackend::Local => self.local_snap.duration_secs.max(0.0),
            ActiveBackend::Spotify => self
                .sp_snap
                .now_playing
                .as_ref()
                .map(|n| n.duration_secs)
                .unwrap_or(0.0),
        }
    }

    fn current_telemetry(&self) -> (String, u32, f32, u16) {
        match self.active_backend {
            ActiveBackend::Local => (
                self.local_snap.codec.clone(),
                self.local_snap.bitrate_kbps,
                self.local_snap.sample_rate_hz as f32 / 1000.0,
                self.local_snap.channels,
            ),
            ActiveBackend::Spotify => (
                "VORBIS".to_string(),
                self.sp_snap.bitrate_kbps,
                44.1,
                2,
            ),
        }
    }

    fn current_vis(&self) -> ([f32; 19], [f32; 19], [f32; 76]) {
        match self.active_backend {
            ActiveBackend::Local => (
                self.local_snap.spectrum_bars,
                self.local_snap.spectrum_peaks,
                self.local_snap.oscilloscope,
            ),
            ActiveBackend::Spotify => {
                let v = self.audio.shared_bus().vis_snapshot();
                (v.spectrum_bars, v.spectrum_peaks, v.oscilloscope)
            }
        }
    }

    fn current_display_meta(&self) -> (String, String, String) {
        if self.active_backend == ActiveBackend::Spotify {
            if let Some(ref np) = self.sp_snap.now_playing {
                let sub = if np.artist.is_empty() {
                    format!("{}  |  SPOTIFY", np.album)
                } else {
                    format!("{}  |  {}  |  SPOTIFY", np.artist, np.album)
                };
                let marquee = if np.artist.is_empty() {
                    np.title.to_ascii_uppercase()
                } else {
                    format!("{} - {}", np.artist, np.title).to_ascii_uppercase()
                };
                return (np.title.clone(), sub, marquee);
            }
        }
        if let Some(t) = self.current_idx.and_then(|i| self.queue.get(i)) {
            let sub = if t.artist.is_empty() {
                format!("{}  |  {}", t.album, t.provider.short_tag())
            } else {
                format!("{}  |  {}  |  {}", t.artist, t.album, t.provider.short_tag())
            };
            return (t.title.clone(), sub, t.display_line().to_ascii_uppercase());
        }
        (
            "No track loaded".to_string(),
            "Sign into Spotify or drop local audio / .wsz skins here".to_string(),
            "AUDIA - SIGN INTO SPOTIFY OR DROP AUDIO / .WSZ".to_string(),
        )
    }

    fn play_track_at(&mut self, idx: usize, autoplay: bool) {
        let Some(track) = self.queue.get(idx).cloned() else {
            return;
        };
        self.current_idx = Some(idx);
        let label = track.display_line();
        match track.source {
            TrackSource::LocalPath(path) => {
                self.spotify.pause();
                self.active_backend = ActiveBackend::Local;
                self.status_line = format!("Playing: {label}");
                self.audio.load_file(path, autoplay);
                self.local_snap = self.audio.snapshot();
                if autoplay {
                    self.local_snap.state = PlayState::Playing;
                }
            }
            TrackSource::RemoteUri {
                provider: ProviderId::Spotify,
                uri,
            } => {
                self.audio.stop();
                self.active_backend = ActiveBackend::Spotify;
                self.status_line = format!("Spotify: {label}");
                self.spotify.play_uri(uri);
            }
            TrackSource::RemoteUri { provider, .. } => {
                self.status_line = format!("{} streaming is queued next.", provider.display_name());
            }
        }
        self.rebuild_classic_static_frame();
    }

    fn load_wsz_path(&mut self, path: PathBuf) {
        match WszSkin::from_path(&path) {
            Ok(skin) => {
                let warn_count = skin.warnings.len();
                let name = skin.name.clone();
                let skin = Arc::new(skin);
                if let Some(pos) = self
                    .skins
                    .iter()
                    .position(|s| s.path.as_ref() == Some(&path))
                {
                    self.skins[pos].skin = skin;
                    self.active_skin_idx = pos;
                } else {
                    self.skins.push(LoadedSkin {
                        skin,
                        path: Some(path),
                    });
                    self.active_skin_idx = self.skins.len() - 1;
                }
                self.ui_mode = UiMode::Classic;
                self.status_line = if warn_count == 0 {
                    format!("Loaded .wsz skin: {name}")
                } else {
                    format!("Loaded .wsz skin: {name} ({warn_count} minor fallback)")
                };
                self.rebuild_classic_static_frame();
            }
            Err(e) => {
                self.status_line = format!("Failed to load .wsz skin: {e}");
            }
        }
    }

    fn build_classic_state(&self) -> ClassicRenderState {
        let (_, _, marquee) = self.current_display_meta();
        let (_, bitrate_kbps, khz, channels) = self.current_telemetry();

        let rows: Vec<ClassicTrackRow> = self
            .queue
            .iter()
            .enumerate()
            .map(|(i, t)| ClassicTrackRow {
                label: t.display_line().to_ascii_uppercase(),
                duration_text: t
                    .duration_secs
                    .map(fmt_mmss)
                    .unwrap_or_else(|| "--:--".to_string()),
                is_current: self.current_idx == Some(i),
            })
            .collect();

        ClassicRenderState {
            play_state: match self.current_play_state() {
                PlayState::Playing => ClassicPlayState::Playing,
                PlayState::Paused => ClassicPlayState::Paused,
                PlayState::Stopped => ClassicPlayState::Stopped,
            },
            elapsed_secs: self.current_elapsed_secs() as u32,
            duration_secs: self.current_duration_secs() as u32,
            track_marquee: marquee,
            marquee_offset: self.marquee_tick / 8,
            bitrate_kbps,
            sample_rate_khz: khz.round() as u32,
            stereo: channels >= 2,
            volume: self.volume,
            balance: self.balance,
            shuffle: self.shuffle,
            repeat: self.repeat,
            show_eq: self.classic_show_eq,
            show_pl: self.classic_show_pl,
            shade_mode: self.shade_mode,
            eq_enabled: self.eq.enabled,
            eq_preamp_db: self.eq.preamp_db,
            eq_bands_db: self.eq.bands_db,
            vis_mode: self.vis_mode,
            spectrum_bars: [0.0; 19],
            spectrum_peaks: [0.0; 19],
            oscilloscope: [0.0; 76],
            playlist_rows: rows,
            playlist_scroll: 0,
        }
    }

    fn rebuild_classic_static_frame(&mut self) {
        let st = self.build_classic_state();
        self.last_classic_clock_sec = st.elapsed_secs;
        self.last_classic_marquee_step = st.marquee_offset;
        let img = self.active_skin().render_static_composite(&st);
        self.classic_frame =
            iced::widget::image::Handle::from_rgba(img.width, img.height, img.pixels);
        self.classic_state_cache = st;
    }

    fn advance_next(&mut self) {
        if self.queue.is_empty() {
            if self.active_backend == ActiveBackend::Spotify {
                self.spotify.next_connect();
            }
            return;
        }
        let next = match self.current_idx {
            Some(i) if i + 1 < self.queue.len() => i + 1,
            Some(_) if self.repeat => 0,
            None => 0,
            _ => return,
        };
        self.play_track_at(next, true);
    }

    fn advance_prev(&mut self) {
        if self.current_elapsed_secs() > 3.0 {
            match self.active_backend {
                ActiveBackend::Local => self.audio.seek(0.0),
                ActiveBackend::Spotify => self.spotify.seek_secs(0.0),
            }
            return;
        }
        if self.queue.is_empty() {
            if self.active_backend == ActiveBackend::Spotify {
                self.spotify.prev_connect();
            }
            return;
        }
        let prev = match self.current_idx {
            Some(i) if i > 0 => i - 1,
            Some(_) => self.queue.len() - 1,
            None => 0,
        };
        self.play_track_at(prev, true);
    }

    fn update(&mut self, msg: Message) -> Task<Message> {
        match msg {
            Message::DragWindow => return window::latest().and_then(window::drag),
            Message::MinimizeWindow => {
                return window::latest().and_then(|id| window::minimize(id, true));
            }
            Message::CloseWindow => return window::latest().and_then(window::close),
            Message::Tick => {
                self.local_snap = self.audio.snapshot();
                let prev_sp_uri = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone());
                self.sp_snap = self.spotify.snapshot();

                // Auto-switch active backend if user starts playing via Spotify Connect (phone/Jam/DJ)
                if self.sp_snap.play_state == PlayState::Playing
                    && self.active_backend != ActiveBackend::Spotify
                {
                    self.audio.stop();
                    self.active_backend = ActiveBackend::Spotify;
                    self.rebuild_classic_static_frame();
                }

                // Sync volume if Spotify Connect phone changed it
                if let Ok(dsp) = self.audio.shared_bus().dsp.lock() {
                    if (dsp.volume - self.volume).abs() > 0.015 {
                        self.volume = dsp.volume;
                    }
                }

                if self.current_play_state() == PlayState::Playing {
                    self.marquee_tick = self.marquee_tick.wrapping_add(1);
                }

                if let Some(err) = self.local_snap.last_error.clone() {
                    self.status_line = format!("Audio error: {err}");
                } else if let Some(msg) = self.sp_snap.busy_message.clone() {
                    self.status_line = msg;
                }

                if self.local_snap.track_finished_seq != self.last_local_finished_seq {
                    self.last_local_finished_seq = self.local_snap.track_finished_seq;
                    if self.active_backend == ActiveBackend::Local {
                        self.advance_next();
                    }
                }

                if self.sp_snap.track_finished_seq != self.last_sp_finished_seq {
                    self.last_sp_finished_seq = self.sp_snap.track_finished_seq;
                    if self.active_backend == ActiveBackend::Spotify && !self.queue.is_empty() {
                        self.advance_next();
                    }
                }

                // Only rebuild the static Classic RGBA image when clock second, marquee step, or track changes!
                if self.ui_mode == UiMode::Classic {
                    let cur_sec = self.current_elapsed_secs() as u32;
                    let cur_marquee = self.marquee_tick / 8;
                    let new_sp_uri = self.sp_snap.now_playing.as_ref().map(|n| n.uri.clone());
                    if cur_sec != self.last_classic_clock_sec
                        || cur_marquee != self.last_classic_marquee_step
                        || prev_sp_uri != new_sp_uri
                    {
                        self.rebuild_classic_static_frame();
                    }
                }
            }
            Message::ToggleMode => {
                self.ui_mode = match self.ui_mode {
                    UiMode::Modernized => UiMode::Classic,
                    UiMode::Classic => UiMode::Modernized,
                };
                self.quality_menu_open = false;
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
                return self.sync_window_size();
            }
            Message::ToggleShade => {
                self.shade_mode = !self.shade_mode;
                self.quality_menu_open = false;
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
                return self.sync_window_size();
            }
            Message::ToggleQualityMenu => {
                self.quality_menu_open = !self.quality_menu_open;
                return self.sync_window_size();
            }
            Message::SelectQuality(q) => {
                self.quality = q;
                self.quality_menu_open = false;
                self.spotify.set_quality(q);
                self.status_line = format!("Playback quality set to {}", q.label());
                return self.sync_window_size();
            }
            Message::SelectDrawerTab(tab) => {
                if self.drawer_open && self.drawer_tab == tab {
                    self.drawer_open = false;
                } else {
                    self.drawer_open = true;
                    self.drawer_tab = tab;
                }
                return self.sync_window_size();
            }
            Message::ToggleDrawer => {
                self.drawer_open = !self.drawer_open;
                return self.sync_window_size();
            }
            Message::ToggleVisMode => {
                self.vis_mode = match self.vis_mode {
                    ClassicVisMode::Spectrum => ClassicVisMode::Oscilloscope,
                    ClassicVisMode::Oscilloscope => ClassicVisMode::Spectrum,
                };
                if self.ui_mode == UiMode::Classic {
                    self.classic_state_cache.vis_mode = self.vis_mode;
                }
            }
            Message::ToggleSmoothFilter => {
                self.smooth_filter = !self.smooth_filter;
                self.status_line = if self.smooth_filter {
                    "Classic filter: Smooth (Linear)".to_string()
                } else {
                    "Classic filter: Crisp 2x (Original Winamp Nearest)".to_string()
                };
            }
            Message::PlayPause => match self.active_backend {
                ActiveBackend::Local => match self.local_snap.state {
                    PlayState::Playing => {
                        self.audio.pause();
                        self.local_snap.state = PlayState::Paused;
                        self.rebuild_classic_static_frame();
                    }
                    PlayState::Paused => {
                        self.audio.play();
                        self.local_snap.state = PlayState::Playing;
                        self.rebuild_classic_static_frame();
                    }
                    PlayState::Stopped => {
                        if let Some(i) = self.current_idx {
                            self.play_track_at(i, true);
                        } else if !self.queue.is_empty() {
                            self.play_track_at(0, true);
                        }
                    }
                },
                ActiveBackend::Spotify => match self.sp_snap.play_state {
                    PlayState::Playing => {
                        self.spotify.pause();
                        self.sp_snap.play_state = PlayState::Paused;
                        self.rebuild_classic_static_frame();
                    }
                    PlayState::Paused => {
                        self.spotify.play();
                        self.sp_snap.play_state = PlayState::Playing;
                        self.rebuild_classic_static_frame();
                    }
                    PlayState::Stopped => {
                        if let Some(i) = self.current_idx {
                            self.play_track_at(i, true);
                        } else if !self.queue.is_empty() {
                            self.play_track_at(0, true);
                        }
                    }
                },
            },
            Message::Stop => {
                self.audio.stop();
                self.spotify.stop();
                self.local_snap.state = PlayState::Stopped;
                self.local_snap.position_secs = 0.0;
                self.sp_snap.play_state = PlayState::Stopped;
                self.sp_snap.position_secs = 0.0;
                self.rebuild_classic_static_frame();
            }
            Message::PrevTrack => self.advance_prev(),
            Message::NextTrack => self.advance_next(),
            Message::SelectTrack(idx) => self.play_track_at(idx, true),
            Message::Seek(secs) => {
                match self.active_backend {
                    ActiveBackend::Local => {
                        self.audio.seek(secs);
                        self.local_snap.position_secs = secs;
                    }
                    ActiveBackend::Spotify => {
                        self.spotify.seek_secs(secs);
                        self.sp_snap.position_secs = secs;
                    }
                }
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::SetVolume(v) => {
                self.volume = v.clamp(0.0, 1.0);
                self.audio.set_volume(self.volume);
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::SetBalance(b) => {
                self.balance = b.clamp(-1.0, 1.0);
                self.audio.set_balance(self.balance);
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::ToggleShuffle => {
                self.shuffle = !self.shuffle;
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::ToggleRepeat => {
                self.repeat = !self.repeat;
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::ToggleEqEnabled => {
                self.eq.enabled = !self.eq.enabled;
                self.audio.set_eq(self.eq);
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::SetPreamp(db) => {
                self.eq.preamp_db = db.clamp(-12.0, 12.0);
                self.audio.set_eq(self.eq);
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::SetEqBand(band, db) => {
                if band < 10 {
                    self.eq.bands_db[band] = db.clamp(-12.0, 12.0);
                    self.audio.set_eq(self.eq);
                    if self.ui_mode == UiMode::Classic {
                        self.rebuild_classic_static_frame();
                    }
                }
            }
            Message::ApplyEqPreset(idx) => {
                if let Some((name, bands)) = EQ_PRESETS.get(idx) {
                    self.eq.bands_db = *bands;
                    self.eq.enabled = true;
                    self.audio.set_eq(self.eq);
                    self.status_line = format!("EQ preset applied: {name}");
                    if self.ui_mode == UiMode::Classic {
                        self.rebuild_classic_static_frame();
                    }
                }
            }
            Message::OpenAudioFiles => {
                if let Some(files) = rfd::FileDialog::new()
                    .set_title("Add Audio Files to Queue")
                    .add_filter(
                        "Audio Files",
                        &["flac", "mp3", "ogg", "wav", "m4a", "aac", "alac", "aiff"],
                    )
                    .pick_files()
                {
                    let was_empty = self.queue.is_empty();
                    let start_idx = self.queue.len();
                    let mut added = 0usize;
                    for p in files {
                        if is_supported_audio_path(&p) {
                            self.queue.push(track_from_local_path(p));
                            added += 1;
                        }
                    }
                    if added > 0 {
                        self.status_line = format!("Added {added} track(s) to queue");
                        if was_empty {
                            self.play_track_at(start_idx, true);
                        } else if self.ui_mode == UiMode::Classic {
                            self.rebuild_classic_static_frame();
                        }
                    }
                }
            }
            Message::OpenAudioFolder => {
                if let Some(folder) = rfd::FileDialog::new()
                    .set_title("Add Local Music Folder")
                    .pick_folder()
                {
                    let found = scan_local_folder(&folder, 4);
                    let count = found.len();
                    let was_empty = self.queue.is_empty();
                    let start_idx = self.queue.len();
                    self.queue.extend(found);
                    if count > 0 {
                        self.status_line = format!("Loaded {count} local track(s)");
                        if was_empty {
                            self.play_track_at(start_idx, true);
                        } else if self.ui_mode == UiMode::Classic {
                            self.rebuild_classic_static_frame();
                        }
                    } else {
                        self.status_line = "No supported audio files found in folder.".to_string();
                    }
                }
            }
            Message::ClearQueue => {
                self.audio.stop();
                self.spotify.stop();
                self.queue.clear();
                self.current_idx = None;
                self.local_snap.state = PlayState::Stopped;
                self.sp_snap.play_state = PlayState::Stopped;
                self.status_line = "Queue cleared.".to_string();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::OpenWszSkinDialog => {
                if let Some(file) = rfd::FileDialog::new()
                    .set_title("Load Winamp Classic Skin (.wsz)")
                    .add_filter("Winamp Classic Skin", &["wsz", "zip"])
                    .pick_file()
                {
                    self.load_wsz_path(file);
                    return self.sync_window_size();
                }
            }
            Message::SelectBuiltInSkin => {
                self.active_skin_idx = 0;
                self.status_line = format!("Active skin: {}", self.active_skin().name);
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_static_frame();
                }
            }
            Message::SelectLoadedSkin(idx) => {
                if idx < self.skins.len() {
                    self.active_skin_idx = idx;
                    self.status_line = format!("Active skin: {}", self.active_skin().name);
                    self.ui_mode = UiMode::Classic;
                    self.rebuild_classic_static_frame();
                    return self.sync_window_size();
                }
            }
            Message::ToggleClassicEq => {
                self.classic_show_eq = !self.classic_show_eq;
                self.rebuild_classic_static_frame();
                return self.sync_window_size();
            }
            Message::ToggleClassicPl => {
                self.classic_show_pl = !self.classic_show_pl;
                self.rebuild_classic_static_frame();
                return self.sync_window_size();
            }
            Message::ClassicHit(hit) => match hit {
                ClassicHit::DragWindow => return self.update(Message::DragWindow),
                ClassicHit::MinimizeWindow => return self.update(Message::MinimizeWindow),
                ClassicHit::CloseWindow => return self.update(Message::CloseWindow),
                ClassicHit::Prev => self.advance_prev(),
                ClassicHit::Play => {
                    if self.current_play_state() != PlayState::Playing {
                        return self.update(Message::PlayPause);
                    }
                }
                ClassicHit::Pause => {
                    if matches!(
                        self.current_play_state(),
                        PlayState::Playing | PlayState::Paused
                    ) {
                        return self.update(Message::PlayPause);
                    }
                }
                ClassicHit::Stop => return self.update(Message::Stop),
                ClassicHit::Next => self.advance_next(),
                ClassicHit::Eject => return self.update(Message::OpenAudioFiles),
                ClassicHit::Shuffle => return self.update(Message::ToggleShuffle),
                ClassicHit::Repeat => return self.update(Message::ToggleRepeat),
                ClassicHit::ToggleEq => return self.update(Message::ToggleClassicEq),
                ClassicHit::TogglePl => return self.update(Message::ToggleClassicPl),
                ClassicHit::ToggleVis => return self.update(Message::ToggleVisMode),
                ClassicHit::ToggleShade => return self.update(Message::ToggleShade),
                ClassicHit::Seek(frac) => {
                    let target = frac as f64 * self.current_duration_secs();
                    return self.update(Message::Seek(target));
                }
                ClassicHit::Volume(v) => return self.update(Message::SetVolume(v)),
                ClassicHit::Balance(b) => return self.update(Message::SetBalance(b)),
                ClassicHit::EqToggleOn => return self.update(Message::ToggleEqEnabled),
                ClassicHit::EqPreamp(db) => return self.update(Message::SetPreamp(db)),
                ClassicHit::EqBand(band, db) => return self.update(Message::SetEqBand(band, db)),
                ClassicHit::PlaylistRow(idx) => return self.update(Message::SelectTrack(idx)),
            },
            // Spotify actions
            Message::SpotifySignIn => {
                self.spotify.sign_in_oauth();
                self.status_line = "Opening browser for Spotify OAuth sign-in...".to_string();
            }
            Message::SpotifySignOut => {
                self.spotify.sign_out();
                self.status_line = "Signed out of Spotify.".to_string();
            }
            Message::SpotifySearchInput(q) => {
                self.sp_search_query = q;
            }
            Message::SpotifySearchSubmit => {
                let q = self.sp_search_query.clone();
                self.spotify.search(q);
            }
            Message::SpotifyLoadLiked => {
                self.spotify.load_liked_songs();
            }
            Message::SpotifyLoadRecent => {
                self.spotify.load_recently_played();
            }
            Message::SpotifyRefreshPlaylists => {
                self.spotify.refresh_playlists();
            }
            Message::SpotifyOpenPlaylist(idx) => {
                if let Some(pl) = self.sp_snap.playlists.get(idx) {
                    self.spotify.load_playlist_tracks(pl.id.clone(), pl.name.clone());
                }
            }
            Message::SpotifyPlayTrackFromList(idx) => {
                let tracks = self.sp_snap.active_tracks.clone();
                if idx < tracks.len() {
                    self.queue = tracks;
                    self.play_track_at(idx, true);
                }
            }
            Message::SpotifyQueueAllActive => {
                let tracks = self.sp_snap.active_tracks.clone();
                if !tracks.is_empty() {
                    self.queue = tracks;
                    self.play_track_at(0, true);
                }
            }
            Message::SpotifyStartRadio => {
                let seed = self
                    .sp_snap
                    .now_playing
                    .as_ref()
                    .map(|n| (n.uri.clone(), n.title.clone()))
                    .or_else(|| {
                        self.current_idx
                            .and_then(|i| self.queue.get(i))
                            .and_then(|t| match &t.source {
                                TrackSource::RemoteUri {
                                    provider: ProviderId::Spotify,
                                    uri,
                                } => Some((uri.clone(), t.title.clone())),
                                _ => None,
                            })
                    });
                if let Some((uri, title)) = seed {
                    self.spotify.start_track_radio(uri, title);
                } else {
                    self.status_line = "Play a Spotify track first to start Track Radio.".to_string();
                }
            }
            Message::AppEvent(ev) => match ev {
                Event::Window(window::Event::FileDropped(path)) => {
                    if is_wsz_path(&path) {
                        self.load_wsz_path(path);
                        return self.sync_window_size();
                    } else if is_supported_audio_path(&path) {
                        let idx = self.queue.len();
                        self.queue.push(track_from_local_path(path));
                        self.play_track_at(idx, true);
                    } else if path.is_dir() {
                        let found = scan_local_folder(&path, 4);
                        if !found.is_empty() {
                            let start = self.queue.len();
                            self.queue.extend(found);
                            if self.current_idx.is_none() {
                                self.play_track_at(start, true);
                            } else if self.ui_mode == UiMode::Classic {
                                self.rebuild_classic_static_frame();
                            }
                        }
                    }
                }
                Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                    if (modifiers.control() || modifiers.command()) && modifiers.shift() {
                        if let Key::Character(ref c) = key {
                            if c.eq_ignore_ascii_case("c") {
                                return self.update(Message::ToggleMode);
                            }
                        }
                    }
                }
                _ => {}
            },
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        let events = iced::event::listen().map(Message::AppEvent);
        let playing = self.current_play_state() == PlayState::Playing;
        let sp_busy = matches!(
            self.sp_snap.auth,
            SpotifyAuthState::WaitingForBrowser | SpotifyAuthState::Connecting
        ) || self.sp_snap.busy_message.is_some();
        let sp_connected = matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. });

        if playing {
            // 30fps live spectrum + clock ticks while actively playing
            let ticks = iced::time::every(Duration::from_millis(33)).map(|_| Message::Tick);
            Subscription::batch([events, ticks])
        } else if sp_busy {
            let ticks = iced::time::every(Duration::from_millis(150)).map(|_| Message::Tick);
            Subscription::batch([events, ticks])
        } else if sp_connected {
            // Low-rate 2Hz poll only when Spotify Connect is connected so phone-initiated Connect/Jam starts immediately
            let ticks = iced::time::every(Duration::from_millis(500)).map(|_| Message::Tick);
            Subscription::batch([events, ticks])
        } else {
            events
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let content: Element<'_, Message> = match self.ui_mode {
            UiMode::Modernized => self.view_modernized(),
            UiMode::Classic => self.view_classic(),
        };

        container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(chassis_style)
            .into()
    }

    fn view_modernized(&self) -> Element<'_, Message> {
        let (track_title, track_sub, _) = self.current_display_meta();
        let (codec, bitrate, khz, channels) = self.current_telemetry();
        let (bars, peaks, osc) = self.current_vis();
        let elapsed = self.current_elapsed_secs();
        let duration = self.current_duration_secs();
        let playing = self.current_play_state() == PlayState::Playing;
        let play_lbl = if playing { "||" } else { ">" };

        if self.shade_mode {
            let drag_info = mouse_area(
                column![
                    text(track_title).size(11).color(TEXT_PRIMARY),
                    text(format!(
                        "{} / {}  |  {} {}k",
                        fmt_mmss(elapsed as u32),
                        fmt_mmss(duration as u32),
                        codec,
                        bitrate
                    ))
                    .size(10)
                    .color(AMBER),
                ]
                .width(Length::Fill),
            )
            .on_press(Message::DragWindow);

            return container(
                row![
                    button(text(play_lbl).size(11))
                        .padding([4, 9])
                        .style(keycap_style(playing))
                        .on_press(Message::PlayPause),
                    drag_info,
                    visualizer_canvas(bars, peaks, osc, self.vis_mode, 84.0, 24.0),
                    button(text(".WSZ").size(10))
                        .padding([4, 7])
                        .style(keycap_style(false))
                        .on_press(Message::ToggleMode),
                    button(text("^").size(10))
                        .padding([4, 7])
                        .style(keycap_style(true))
                        .on_press(Message::ToggleShade),
                    button(text("X").size(10))
                        .padding([4, 7])
                        .style(keycap_style(false))
                        .on_press(Message::CloseWindow),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([6, 8])
            .width(Length::Fill)
            .height(Length::Fill)
            .style(panel_style)
            .into();
        }

        // Frameless draggable top faceplate header (zero native OS bar)
        let sp_badge = match &self.sp_snap.auth {
            SpotifyAuthState::Connected { username } => {
                text(format!("SP:{username}")).size(10).color(MINT)
            }
            SpotifyAuthState::WaitingForBrowser | SpotifyAuthState::Connecting => {
                text("SP:AUTH...").size(10).color(AMBER)
            }
            _ => text("UNIFIED 2X").size(10).color(TEXT_MUTED),
        };

        let drag_strip = mouse_area(
            row![
                text("AUDIA").size(12).color(AMBER),
                text("|").size(11).color(TEXT_MUTED),
                sp_badge,
                space::horizontal(),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .on_press(Message::DragWindow);

        let top_bar = row![
            drag_strip,
            button(text(format!("Q:{}", self.quality.short_label())).size(10))
                .padding([3, 7])
                .style(keycap_style(self.quality_menu_open))
                .on_press(Message::ToggleQualityMenu),
            button(text("CLASSIC .WSZ").size(10))
                .padding([3, 7])
                .style(keycap_style(false))
                .on_press(Message::ToggleMode),
            button(text("_").size(10))
                .padding([3, 6])
                .style(keycap_style(false))
                .on_press(Message::MinimizeWindow),
            button(text("^").size(10))
                .padding([3, 6])
                .style(keycap_style(false))
                .on_press(Message::ToggleShade),
            button(text("X").size(10))
                .padding([3, 6])
                .style(keycap_style(false))
                .on_press(Message::CloseWindow),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        // Recessed Instrument LCD Well (Left)
        let state_tag = match self.current_play_state() {
            PlayState::Playing => "PLAY",
            PlayState::Paused => "PAUS",
            PlayState::Stopped => "STOP",
        };
        let lcd_well = container(
            column![
                row![
                    text(state_tag).size(10).color(MINT),
                    space::horizontal(),
                    text(fmt_mmss(elapsed as u32)).size(19).color(AMBER),
                ]
                .align_y(Alignment::Center),
                visualizer_canvas(bars, peaks, osc, self.vis_mode, 174.0, 42.0),
            ]
            .spacing(4),
        )
        .padding(6)
        .width(188)
        .style(lcd_well_style);

        // Right Telemetry + Transport Controls
        let telemetry_line = row![
            container(
                text(format!(
                    "{} {}K {:.1}K {}",
                    codec,
                    bitrate,
                    khz,
                    if channels >= 2 { "ST" } else { "MO" }
                ))
                .size(10)
                .color(MINT)
            )
            .padding([2, 6])
            .style(lcd_well_style),
            space::horizontal(),
            text(format!(
                "{} / {}",
                fmt_mmss(elapsed as u32),
                fmt_mmss(duration as u32)
            ))
            .size(10)
            .color(TEXT_MUTED),
        ]
        .align_y(Alignment::Center);

        let seek_max = duration.max(1.0);
        let seek_slider = slider(0.0..=seek_max, elapsed.min(seek_max), Message::Seek)
            .step(0.5)
            .style(hw_slider_style)
            .width(Length::Fill);

        let transport_row = row![
            button(text("|<").size(10))
                .padding([4, 7])
                .style(keycap_style(false))
                .on_press(Message::PrevTrack),
            button(text(play_lbl).size(10))
                .padding([4, 11])
                .style(keycap_style(playing))
                .on_press(Message::PlayPause),
            button(text("[]").size(10))
                .padding([4, 7])
                .style(keycap_style(false))
                .on_press(Message::Stop),
            button(text(">|").size(10))
                .padding([4, 7])
                .style(keycap_style(false))
                .on_press(Message::NextTrack),
            button(text("SHF").size(9))
                .padding([4, 5])
                .style(keycap_style(self.shuffle))
                .on_press(Message::ToggleShuffle),
            button(text("RPT").size(9))
                .padding([4, 5])
                .style(keycap_style(self.repeat))
                .on_press(Message::ToggleRepeat),
            space::horizontal(),
            text("VOL").size(9).color(TEXT_MUTED),
            slider(0.0..=1.0, self.volume, Message::SetVolume)
                .step(0.01_f32)
                .style(hw_slider_style)
                .width(66),
        ]
        .spacing(3)
        .align_y(Alignment::Center);

        let right_deck = column![
            text(track_title).size(13).color(TEXT_PRIMARY),
            text(track_sub).size(10).color(TEXT_MUTED),
            telemetry_line,
            seek_slider,
            transport_row,
        ]
        .spacing(4)
        .width(Length::Fill);

        let deck_panel = container(
            row![lcd_well, right_deck]
                .spacing(9)
                .align_y(Alignment::Center),
        )
        .padding(8)
        .style(panel_style);

        let mut root_col = column![top_bar, deck_panel].spacing(6).padding(8);

        if self.quality_menu_open {
            let mut q_row = row![text("QUALITY:").size(10).color(TEXT_MUTED)]
                .spacing(5)
                .align_y(Alignment::Center);
            for tier in QualityTier::ALL {
                q_row = q_row.push(
                    button(text(tier.label()).size(10))
                        .padding([3, 7])
                        .style(keycap_style(self.quality == tier))
                        .on_press(Message::SelectQuality(tier)),
                );
            }
            root_col = root_col.push(container(q_row).padding([5, 8]).style(panel_style));
        }

        let tab_bar = row![
            button(text("SPOTIFY").size(10))
                .padding([4, 9])
                .style(tab_style(self.drawer_open && self.drawer_tab == DrawerTab::Spotify))
                .on_press(Message::SelectDrawerTab(DrawerTab::Spotify)),
            button(text(format!("QUEUE ({})", self.queue.len())).size(10))
                .padding([4, 9])
                .style(tab_style(self.drawer_open && self.drawer_tab == DrawerTab::Queue))
                .on_press(Message::SelectDrawerTab(DrawerTab::Queue)),
            button(text(if self.eq.enabled { "EQ [ON]" } else { "EQ" }).size(10))
                .padding([4, 9])
                .style(tab_style(self.drawer_open && self.drawer_tab == DrawerTab::Eq))
                .on_press(Message::SelectDrawerTab(DrawerTab::Eq)),
            button(text("SKINS").size(10))
                .padding([4, 9])
                .style(tab_style(self.drawer_open && self.drawer_tab == DrawerTab::Skins))
                .on_press(Message::SelectDrawerTab(DrawerTab::Skins)),
            button(text("SOURCES").size(10))
                .padding([4, 9])
                .style(tab_style(self.drawer_open && self.drawer_tab == DrawerTab::Sources))
                .on_press(Message::SelectDrawerTab(DrawerTab::Sources)),
            space::horizontal(),
            button(text(if self.drawer_open { "COMPACT" } else { "DRAWER" }).size(9))
                .padding([4, 7])
                .style(keycap_style(false))
                .on_press(Message::ToggleDrawer),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        root_col = root_col.push(tab_bar);

        if self.drawer_open {
            let drawer_body: Element<'_, Message> = match self.drawer_tab {
                DrawerTab::Spotify => self.view_spotify_drawer(),
                DrawerTab::Queue => self.view_queue_drawer(),
                DrawerTab::Eq => self.view_eq_drawer(),
                DrawerTab::Skins => self.view_skins_drawer(),
                DrawerTab::Sources => self.view_sources_drawer(),
            };
            root_col = root_col.push(
                container(drawer_body)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(7)
                    .style(panel_style),
            );
        }

        root_col = root_col.push(
            row![
                text(&self.status_line).size(10).color(TEXT_MUTED),
                space::horizontal(),
                text("Cmd/Ctrl+Shift+C: .wsz").size(9).color(TEXT_MUTED),
            ]
            .align_y(Alignment::Center),
        );

        root_col.into()
    }

    fn view_spotify_drawer(&self) -> Element<'_, Message> {
        match &self.sp_snap.auth {
            SpotifyAuthState::SignedOut | SpotifyAuthState::Error(_) => {
                let err_line: Element<'_, Message> =
                    if let SpotifyAuthState::Error(e) = &self.sp_snap.auth {
                        text(e).size(11).color(PEAK_RED).into()
                    } else {
                        text("Sign in via Spotify OAuth PKCE (opens your browser, caches session locally).")
                            .size(11)
                            .color(TEXT_MUTED)
                            .into()
                    };

                column![
                    text("SPOTIFY PREMIUM - NATIVE 320 KBPS VORBIS + CONNECT")
                        .size(11)
                        .color(AMBER),
                    err_line,
                    text("Plays through Audia's 10-band EQ and live FFT spectrum. Also registers 'Audia' as a Spotify Connect speaker for phone control and Spotify Jams.")
                        .size(11)
                        .color(TEXT_MUTED),
                    row![
                        button(text("SIGN IN WITH SPOTIFY").size(12))
                            .padding([7, 14])
                            .style(keycap_style(true))
                            .on_press(Message::SpotifySignIn),
                    ]
                    .padding([6, 0]),
                ]
                .spacing(8)
                .into()
            }
            SpotifyAuthState::WaitingForBrowser | SpotifyAuthState::Connecting => column![
                text("CONNECTING TO SPOTIFY...").size(12).color(AMBER),
                text(
                    self.sp_snap
                        .busy_message
                        .as_deref()
                        .unwrap_or("Finish signing in inside your browser window.")
                )
                .size(11)
                .color(TEXT_MUTED),
            ]
            .spacing(8)
            .into(),
            SpotifyAuthState::Connected { username } => {
                let header = row![
                    text(format!("{username}  |  Connect: Audia  |  {}k Vorbis", self.sp_snap.bitrate_kbps))
                        .size(10)
                        .color(MINT),
                    space::horizontal(),
                    button(text("RADIO").size(10))
                        .padding([3, 7])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifyStartRadio),
                    button(text("LIKED").size(10))
                        .padding([3, 7])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifyLoadLiked),
                    button(text("RECENT").size(10))
                        .padding([3, 7])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifyLoadRecent),
                    button(text("OUT").size(10))
                        .padding([3, 7])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifySignOut),
                ]
                .spacing(4)
                .align_y(Alignment::Center);

                let search_row = row![
                    text_input("Search Spotify tracks...", &self.sp_search_query)
                        .on_input(Message::SpotifySearchInput)
                        .on_submit(Message::SpotifySearchSubmit)
                        .padding([5, 8])
                        .size(11)
                        .style(search_input_style)
                        .width(Length::Fill),
                    button(text("SEARCH").size(10))
                        .padding([5, 9])
                        .style(keycap_style(false))
                        .on_press(Message::SpotifySearchSubmit),
                ]
                .spacing(5)
                .align_y(Alignment::Center);

                // Split view: Left = Playlists, Right = Active Track List
                let mut pl_col = column![
                    row![
                        text("PLAYLISTS").size(10).color(AMBER),
                        space::horizontal(),
                        button(text("SYNC").size(9))
                            .padding([2, 5])
                            .style(keycap_style(false))
                            .on_press(Message::SpotifyRefreshPlaylists),
                    ]
                    .align_y(Alignment::Center)
                ]
                .spacing(3);

                for (i, pl) in self.sp_snap.playlists.iter().enumerate() {
                    pl_col = pl_col.push(
                        button(
                            row![
                                text(&pl.name).size(11).width(Length::Fill),
                                text(format!("{}", pl.track_count))
                                    .size(9)
                                    .color(TEXT_MUTED),
                            ]
                            .spacing(4)
                            .align_y(Alignment::Center),
                        )
                        .width(Length::Fill)
                        .padding([4, 6])
                        .style(row_style(false, i % 2 == 1))
                        .on_press(Message::SpotifyOpenPlaylist(i)),
                    );
                }

                let mut tr_col = column![
                    row![
                        text(&self.sp_snap.active_tracks_label)
                            .size(10)
                            .color(AMBER)
                            .width(Length::Fill),
                        button(text("PLAY ALL").size(9))
                            .padding([2, 6])
                            .style(keycap_style(false))
                            .on_press(Message::SpotifyQueueAllActive),
                    ]
                    .align_y(Alignment::Center)
                ]
                .spacing(2);

                if self.sp_snap.active_tracks.is_empty() {
                    tr_col = tr_col.push(
                        text("Select a playlist, click LIKED / RECENT, or search above.")
                            .size(11)
                            .color(TEXT_MUTED),
                    );
                } else {
                    for (i, tr) in self.sp_snap.active_tracks.iter().enumerate() {
                        let dur = tr
                            .duration_secs
                            .map(fmt_mmss)
                            .unwrap_or_else(|| "--:--".to_string());
                        tr_col = tr_col.push(
                            button(
                                row![
                                    text(tr.display_line()).size(11).width(Length::Fill),
                                    text(dur).size(10).color(TEXT_MUTED),
                                ]
                                .spacing(4)
                                .align_y(Alignment::Center),
                            )
                            .width(Length::Fill)
                            .padding([4, 6])
                            .style(row_style(false, i % 2 == 1))
                            .on_press(Message::SpotifyPlayTrackFromList(i)),
                        );
                    }
                }

                let split = row![
                    container(scrollable(pl_col).height(Length::Fill))
                        .width(178)
                        .height(Length::Fill)
                        .padding(4)
                        .style(lcd_well_style),
                    container(scrollable(tr_col).height(Length::Fill))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .padding(4)
                        .style(lcd_well_style),
                ]
                .spacing(6)
                .height(Length::Fill);

                column![header, search_row, split]
                    .spacing(6)
                    .height(Length::Fill)
                    .into()
            }
        }
    }

    fn view_queue_drawer(&self) -> Element<'_, Message> {
        let actions = row![
            button(text("+ ADD FILES").size(10))
                .padding([4, 8])
                .style(keycap_style(false))
                .on_press(Message::OpenAudioFiles),
            button(text("+ ADD FOLDER").size(10))
                .padding([4, 8])
                .style(keycap_style(false))
                .on_press(Message::OpenAudioFolder),
            space::horizontal(),
            button(text("CLEAR").size(10))
                .padding([4, 8])
                .style(keycap_style(false))
                .on_press(Message::ClearQueue),
        ]
        .spacing(6);

        let list: Element<'_, Message> = if self.queue.is_empty() {
            container(
                text("Queue is empty. Play from Spotify or add local files / drop them onto Audia.")
                    .size(11)
                    .color(TEXT_MUTED),
            )
            .padding(14)
            .width(Length::Fill)
            .into()
        } else {
            let mut rows = column![].spacing(1);
            for (idx, tr) in self.queue.iter().enumerate() {
                let is_cur = self.current_idx == Some(idx);
                let marker = if is_cur { ">" } else { " " };
                let dur = tr
                    .duration_secs
                    .map(fmt_mmss)
                    .unwrap_or_else(|| tr.provider.short_tag().to_string());
                let r = button(
                    row![
                        text(format!("{marker} {:>2}.", idx + 1))
                            .size(10)
                            .color(if is_cur { AMBER } else { TEXT_MUTED })
                            .width(32),
                        text(tr.display_line()).size(11).width(Length::Fill),
                        text(dur)
                            .size(10)
                            .color(if is_cur { AMBER } else { TEXT_MUTED }),
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([4, 7])
                .style(row_style(is_cur, idx % 2 == 1))
                .on_press(Message::SelectTrack(idx));
                rows = rows.push(r);
            }
            scrollable(rows).height(Length::Fill).into()
        };

        column![actions, list].spacing(6).height(Length::Fill).into()
    }

    fn view_eq_drawer(&self) -> Element<'_, Message> {
        let mut preset_row = row![
            button(text(if self.eq.enabled { "EQ: ON" } else { "EQ: OFF" }).size(10))
                .padding([4, 9])
                .style(keycap_style(self.eq.enabled))
                .on_press(Message::ToggleEqEnabled),
            space::horizontal(),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        for (i, (name, _)) in EQ_PRESETS.iter().enumerate() {
            preset_row = preset_row.push(
                button(text(*name).size(10))
                    .padding([3, 7])
                    .style(keycap_style(false))
                    .on_press(Message::ApplyEqPreset(i)),
            );
        }

        let mut sliders = row![
            column![
                text(format!("{:+.0}", self.eq.preamp_db))
                    .size(10)
                    .color(AMBER),
                vertical_slider(-12.0..=12.0, self.eq.preamp_db, Message::SetPreamp)
                    .step(0.5)
                    .height(140),
                text("PRE").size(10).color(TEXT_MUTED),
            ]
            .spacing(4)
            .align_x(Alignment::Center)
            .width(Length::Fill),
        ]
        .spacing(2)
        .align_y(Alignment::Center);

        for i in 0..10 {
            let db = self.eq.bands_db[i];
            sliders = sliders.push(
                column![
                    text(format!("{:+.0}", db)).size(10).color(MINT),
                    vertical_slider(-12.0..=12.0, db, move |v| Message::SetEqBand(i, v))
                        .step(0.5)
                        .height(140),
                    text(EQ_BAND_LABELS[i]).size(10).color(TEXT_MUTED),
                ]
                .spacing(4)
                .align_x(Alignment::Center)
                .width(Length::Fill),
            );
        }

        let bal_row = row![
            text("BALANCE").size(10).color(TEXT_MUTED),
            slider(-1.0..=1.0, self.balance, Message::SetBalance)
                .step(0.05_f32)
                .style(hw_slider_style)
                .width(140),
            text(if self.balance.abs() < 0.04 {
                "CENTER".to_string()
            } else if self.balance < 0.0 {
                format!("L {:.0}%", self.balance.abs() * 100.0)
            } else {
                format!("R {:.0}%", self.balance * 100.0)
            })
            .size(10)
            .color(TEXT_PRIMARY),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        column![preset_row, sliders, bal_row].spacing(10).into()
    }

    fn view_skins_drawer(&self) -> Element<'_, Message> {
        let top = row![
            button(text("LOAD .WSZ SKIN...").size(10))
                .padding([4, 9])
                .style(keycap_style(false))
                .on_press(Message::OpenWszSkinDialog),
            button(
                text(if self.smooth_filter {
                    "UPSCALE: SMOOTH"
                } else {
                    "UPSCALE: CRISP 2X"
                })
                .size(10)
            )
            .padding([4, 9])
            .style(keycap_style(false))
            .on_press(Message::ToggleSmoothFilter),
            space::horizontal(),
            button(text("ENTER CLASSIC").size(10))
                .padding([4, 9])
                .style(keycap_style(true))
                .on_press(Message::ToggleMode),
        ]
        .spacing(5);

        let mut list = column![].spacing(4);
        for (idx, item) in self.skins.iter().enumerate() {
            let active = idx == self.active_skin_idx;
            let warn_note = if item.skin.warnings.is_empty() {
                "clean".to_string()
            } else {
                format!("{} fallback(s)", item.skin.warnings.len())
            };
            list = list.push(
                button(
                    row![
                        text(&item.skin.name).size(11).width(Length::Fill),
                        text(warn_note).size(10).color(TEXT_MUTED),
                    ]
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([5, 8])
                .style(row_style(active, idx % 2 == 1))
                .on_press(Message::SelectLoadedSkin(idx)),
            );
        }

        let hint = text("Original Winamp 2.x used crisp nearest-neighbor 2x pixel doubling (default). Drop any .wsz file onto Audia to load it immediately.")
            .size(10)
            .color(TEXT_MUTED);

        column![top, scrollable(list).height(Length::Fill), hint]
            .spacing(8)
            .height(Length::Fill)
            .into()
    }

    fn view_sources_drawer(&self) -> Element<'_, Message> {
        let sp_state = match &self.sp_snap.auth {
            SpotifyAuthState::Connected { username } => format!("CONNECTED ({username})"),
            SpotifyAuthState::WaitingForBrowser | SpotifyAuthState::Connecting => {
                "CONNECTING".to_string()
            }
            _ => "READY (SIGN IN)".to_string(),
        };

        let rows: Vec<(&str, String, &str, bool)> = vec![
            (
                ProviderId::Local.display_name(),
                "ACTIVE".to_string(),
                "FLAC, MP3, Ogg Vorbis, AAC/M4A, ALAC, WAV, AIFF (up to 24-bit/192 kHz)",
                true,
            ),
            (
                "Spotify Premium",
                sp_state,
                "OAuth PKCE, 320k/160k/96k Vorbis, Playlists, Liked Songs, Search, Radio, Connect",
                matches!(self.sp_snap.auth, SpotifyAuthState::Connected { .. }),
            ),
            (
                "YouTube & YouTube Music",
                "NEXT".to_string(),
                "Unified Google OAuth, regular YouTube mixes, YTM library, audio-only streams",
                false,
            ),
            (
                ProviderId::Tidal.display_name(),
                "FUTURE".to_string(),
                "Hi-res lossless FLAC streaming provider slot",
                false,
            ),
            (
                ProviderId::AppleMusic.display_name(),
                "FUTURE".to_string(),
                "Apple Music streaming provider slot",
                false,
            ),
            (
                ProviderId::AmazonMusic.display_name(),
                "FUTURE".to_string(),
                "Amazon Music streaming provider slot",
                false,
            ),
        ];

        let mut col = column![].spacing(4);
        for (name, state_lbl, detail, active) in rows {
            col = col.push(
                container(
                    column![
                        row![
                            text(name).size(11).color(TEXT_PRIMARY),
                            space::horizontal(),
                            text(state_lbl)
                                .size(10)
                                .color(if active { MINT } else { AMBER }),
                        ],
                        text(detail).size(10).color(TEXT_MUTED),
                    ]
                    .spacing(2),
                )
                .width(Length::Fill)
                .padding([5, 8])
                .style(lcd_well_style),
            );
        }
        scrollable(col).height(Length::Fill).into()
    }

    fn view_classic(&self) -> Element<'_, Message> {
        let logical_h = self.active_skin().logical_height(&self.classic_state_cache);
        let disp_w = APP_WIDTH;
        let disp_h = (logical_h * CLASSIC_SCALE) as f32;
        let (bars, peaks, osc) = self.current_vis();

        // Real .wsz TITLEBAR.BMP sits flush at (0, 0) - zero extra bar on top!
        let viewport = canvas(ClassicViewport {
            handle: self.classic_frame.clone(),
            skin: Arc::clone(self.active_skin()),
            state: self.classic_state_cache.clone(),
            scale: CLASSIC_SCALE,
            smooth_filter: self.smooth_filter,
            bars,
            peaks,
            osc,
        })
        .width(disp_w)
        .height(disp_h);

        // Razor-thin 26px machined micro-dock flush at the bottom for 1-click mode/skin/Spotify switches
        let micro_dock = container(
            row![
                button(text("MODERN").size(9))
                    .padding([2, 7])
                    .style(keycap_style(true))
                    .on_press(Message::ToggleMode),
                button(text("LOAD .WSZ").size(9))
                    .padding([2, 7])
                    .style(keycap_style(false))
                    .on_press(Message::OpenWszSkinDialog),
                button(text("BUILT-IN").size(9))
                    .padding([2, 7])
                    .style(keycap_style(self.active_skin_idx == 0))
                    .on_press(Message::SelectBuiltInSkin),
                button(
                    text(if self.smooth_filter {
                        "SMOOTH"
                    } else {
                        "CRISP 2X"
                    })
                    .size(9)
                )
                .padding([2, 7])
                .style(keycap_style(false))
                .on_press(Message::ToggleSmoothFilter),
                space::horizontal(),
                text(&self.active_skin().name).size(9).color(TEXT_MUTED),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .height(CLASSIC_DOCK_H)
        .padding([3, 6])
        .style(panel_style);

        column![viewport, micro_dock].spacing(0).into()
    }
}

fn fmt_mmss(total_secs: u32) -> String {
    let m = total_secs / 60;
    let s = total_secs % 60;
    format!("{m:02}:{s:02}")
}

fn main() -> iced::Result {
    let (exit_after_ms, _, _, _) = parse_cli_args();
    if let Some(ms) = exit_after_ms {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            std::process::exit(0);
        });
    }

    iced::application(AudiaApp::boot, AudiaApp::update, AudiaApp::view)
        .title("Audia")
        .theme(Theme::Dark)
        .decorations(false)
        .resizable(false)
        .window_size(Size::new(APP_WIDTH, MODERN_FULL_H))
        .subscription(AudiaApp::subscription)
        .run()
}
