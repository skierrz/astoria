//! Audia - Lightweight cross-platform audio player with a bespoke Modernized Winamp
//! unified shell and a live-toggleable Classic Winamp (`.wsz`) skin engine.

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
use audia_wsz::{
    ClassicHit, ClassicPlayState, ClassicRenderState, ClassicTrackRow, ClassicVisMode, WszSkin,
    WINAMP_WIDTH,
};
use iced::keyboard::{self, Key};
use iced::widget::{
    button, canvas, column, container, row, scrollable, slider, space, text, vertical_slider,
};
use iced::{Alignment, Element, Event, Length, Size, Subscription, Task, Theme};

use theme::{
    chassis_style, hw_slider_style, keycap_style, lcd_well_style, panel_style, row_style,
    tab_style, AMBER, MINT, TEXT_MUTED, TEXT_PRIMARY,
};
use widgets::{visualizer_canvas, ClassicViewport};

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
    Eq,
    Skins,
    Sources,
}

#[derive(Debug, Clone)]
pub enum Message {
    Tick,
    ToggleMode,
    ToggleShade,
    ToggleQualityMenu,
    SelectQuality(QualityTier),
    SelectDrawerTab(DrawerTab),
    ToggleDrawer,
    ToggleVisMode,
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
    ToggleClassicScale,
    ToggleClassicEq,
    ToggleClassicPl,
    ClassicHit(ClassicHit),
    AppEvent(Event),
}

struct LoadedSkin {
    skin: Arc<WszSkin>,
    path: Option<PathBuf>,
}

struct AudiaApp {
    audio: AudioEngine,
    snap: AudioSnapshot,
    last_finished_seq: u64,

    ui_mode: UiMode,
    shade_mode: bool,
    drawer_open: bool,
    drawer_tab: DrawerTab,
    quality_menu_open: bool,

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

    // Classic Winamp skin engine state
    skins: Vec<LoadedSkin>,
    active_skin_idx: usize,
    classic_scale: u32,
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
            "Ready. Drop audio files or any Winamp .wsz skin onto the window.".to_string();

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
            snap: AudioSnapshot::default(),
            last_finished_seq: 0,
            ui_mode,
            shade_mode: false,
            drawer_open: true,
            drawer_tab: DrawerTab::Queue,
            quality_menu_open: false,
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
            skins,
            active_skin_idx,
            classic_scale: 2,
            classic_show_eq: true,
            classic_show_pl: true,
            classic_frame: iced::widget::image::Handle::from_rgba(1, 1, vec![0, 0, 0, 255]),
            classic_state_cache: ClassicRenderState::default(),
        };

        if !cli_audio.is_empty() {
            for p in cli_audio {
                app.queue.push(track_from_local_path(p));
            }
            app.play_track_at(0, true);
        }

        app.rebuild_classic_frame();
        (app, Task::none())
    }

    fn active_skin(&self) -> &Arc<WszSkin> {
        &self.skins[self.active_skin_idx].skin
    }

    fn current_track(&self) -> Option<&Track> {
        self.current_idx.and_then(|i| self.queue.get(i))
    }

    fn play_track_at(&mut self, idx: usize, autoplay: bool) {
        let Some(track) = self.queue.get(idx).cloned() else {
            return;
        };
        self.current_idx = Some(idx);
        match track.source {
            TrackSource::LocalPath(ref path) => {
                self.status_line = format!("Playing: {}", track.display_line());
                self.audio.load_file(path.clone(), autoplay);
                self.snap = self.audio.snapshot();
                if autoplay {
                    self.snap.state = PlayState::Playing;
                }
            }
            TrackSource::RemoteUri { provider, .. } => {
                self.status_line = format!(
                    "{} streaming playback will connect in the upcoming provider milestone.",
                    provider.display_name()
                );
            }
        }
        self.rebuild_classic_frame();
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
                    format!("Loaded .wsz skin: {name} ({warn_count} minor asset fallback)")
                };
                self.rebuild_classic_frame();
            }
            Err(e) => {
                self.status_line = format!("Failed to load .wsz skin: {e}");
            }
        }
    }

    fn build_classic_state(&self) -> ClassicRenderState {
        let track_marquee = self
            .current_track()
            .map(|t| t.display_line().to_ascii_uppercase())
            .unwrap_or_else(|| "AUDIA - DROP AUDIO OR LOAD .WSZ SKIN".to_string());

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
            play_state: match self.snap.state {
                PlayState::Playing => ClassicPlayState::Playing,
                PlayState::Paused => ClassicPlayState::Paused,
                PlayState::Stopped => ClassicPlayState::Stopped,
            },
            elapsed_secs: self.snap.position_secs.max(0.0) as u32,
            duration_secs: self.snap.duration_secs.max(0.0) as u32,
            track_marquee,
            marquee_offset: self.marquee_tick / 5,
            bitrate_kbps: self.snap.bitrate_kbps,
            sample_rate_khz: self.snap.sample_rate_hz / 1000,
            stereo: self.snap.channels >= 2,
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
            spectrum_bars: self.snap.spectrum_bars,
            spectrum_peaks: self.snap.spectrum_peaks,
            oscilloscope: self.snap.oscilloscope,
            playlist_rows: rows,
            playlist_scroll: 0,
        }
    }

    fn rebuild_classic_frame(&mut self) {
        let st = self.build_classic_state();
        let img = self.active_skin().render_composite(&st);
        self.classic_frame =
            iced::widget::image::Handle::from_rgba(img.width, img.height, img.pixels);
        self.classic_state_cache = st;
    }

    fn advance_next(&mut self) {
        if self.queue.is_empty() {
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
        if self.queue.is_empty() {
            return;
        }
        if self.snap.position_secs > 3.0 {
            self.audio.seek(0.0);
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
            Message::Tick => {
                self.snap = self.audio.snapshot();
                if self.snap.state == PlayState::Playing {
                    self.marquee_tick = self.marquee_tick.wrapping_add(1);
                }
                if let Some(err) = self.snap.last_error.clone() {
                    self.status_line = format!("Audio error: {err}");
                }
                if self.snap.track_finished_seq != self.last_finished_seq {
                    self.last_finished_seq = self.snap.track_finished_seq;
                    self.advance_next();
                }
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_frame();
                }
            }
            Message::ToggleMode => {
                self.ui_mode = match self.ui_mode {
                    UiMode::Modernized => UiMode::Classic,
                    UiMode::Classic => UiMode::Modernized,
                };
                self.quality_menu_open = false;
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_frame();
                }
            }
            Message::ToggleShade => {
                self.shade_mode = !self.shade_mode;
                self.quality_menu_open = false;
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_frame();
                }
            }
            Message::ToggleQualityMenu => {
                self.quality_menu_open = !self.quality_menu_open;
            }
            Message::SelectQuality(q) => {
                self.quality = q;
                self.quality_menu_open = false;
                self.status_line = format!("Playback quality set to {}", q.label());
            }
            Message::SelectDrawerTab(tab) => {
                if self.drawer_open && self.drawer_tab == tab {
                    self.drawer_open = false;
                } else {
                    self.drawer_open = true;
                    self.drawer_tab = tab;
                }
            }
            Message::ToggleDrawer => {
                self.drawer_open = !self.drawer_open;
            }
            Message::ToggleVisMode => {
                self.vis_mode = match self.vis_mode {
                    ClassicVisMode::Spectrum => ClassicVisMode::Oscilloscope,
                    ClassicVisMode::Oscilloscope => ClassicVisMode::Spectrum,
                };
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_frame();
                }
            }
            Message::PlayPause => match self.snap.state {
                PlayState::Playing => {
                    self.audio.pause();
                    self.snap.state = PlayState::Paused;
                    if self.ui_mode == UiMode::Classic {
                        self.rebuild_classic_frame();
                    }
                }
                PlayState::Paused => {
                    self.audio.play();
                    self.snap.state = PlayState::Playing;
                    if self.ui_mode == UiMode::Classic {
                        self.rebuild_classic_frame();
                    }
                }
                PlayState::Stopped => {
                    if let Some(i) = self.current_idx {
                        self.play_track_at(i, true);
                    } else if !self.queue.is_empty() {
                        self.play_track_at(0, true);
                    }
                }
            },
            Message::Stop => {
                self.audio.stop();
                self.snap.state = PlayState::Stopped;
                self.snap.position_secs = 0.0;
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_frame();
                }
            }
            Message::PrevTrack => self.advance_prev(),
            Message::NextTrack => self.advance_next(),
            Message::SelectTrack(idx) => self.play_track_at(idx, true),
            Message::Seek(secs) => {
                self.audio.seek(secs);
                self.snap.position_secs = secs;
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_frame();
                }
            }
            Message::SetVolume(v) => {
                self.volume = v.clamp(0.0, 1.0);
                self.audio.set_volume(self.volume);
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_frame();
                }
            }
            Message::SetBalance(b) => {
                self.balance = b.clamp(-1.0, 1.0);
                self.audio.set_balance(self.balance);
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_frame();
                }
            }
            Message::ToggleShuffle => {
                self.shuffle = !self.shuffle;
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_frame();
                }
            }
            Message::ToggleRepeat => {
                self.repeat = !self.repeat;
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_frame();
                }
            }
            Message::ToggleEqEnabled => {
                self.eq.enabled = !self.eq.enabled;
                self.audio.set_eq(self.eq);
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_frame();
                }
            }
            Message::SetPreamp(db) => {
                self.eq.preamp_db = db.clamp(-12.0, 12.0);
                self.audio.set_eq(self.eq);
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_frame();
                }
            }
            Message::SetEqBand(band, db) => {
                if band < 10 {
                    self.eq.bands_db[band] = db.clamp(-12.0, 12.0);
                    self.audio.set_eq(self.eq);
                    if self.ui_mode == UiMode::Classic {
                        self.rebuild_classic_frame();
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
                        self.rebuild_classic_frame();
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
                            self.rebuild_classic_frame();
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
                            self.rebuild_classic_frame();
                        }
                    } else {
                        self.status_line = "No supported audio files found in folder.".to_string();
                    }
                }
            }
            Message::ClearQueue => {
                self.audio.stop();
                self.queue.clear();
                self.current_idx = None;
                self.snap.state = PlayState::Stopped;
                self.snap.position_secs = 0.0;
                self.status_line = "Queue cleared.".to_string();
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_frame();
                }
            }
            Message::OpenWszSkinDialog => {
                if let Some(file) = rfd::FileDialog::new()
                    .set_title("Load Winamp Classic Skin (.wsz)")
                    .add_filter("Winamp Classic Skin", &["wsz", "zip"])
                    .pick_file()
                {
                    self.load_wsz_path(file);
                }
            }
            Message::SelectBuiltInSkin => {
                self.active_skin_idx = 0;
                self.status_line = format!("Active skin: {}", self.active_skin().name);
                if self.ui_mode == UiMode::Classic {
                    self.rebuild_classic_frame();
                }
            }
            Message::SelectLoadedSkin(idx) => {
                if idx < self.skins.len() {
                    self.active_skin_idx = idx;
                    self.status_line = format!("Active skin: {}", self.active_skin().name);
                    self.ui_mode = UiMode::Classic;
                    self.rebuild_classic_frame();
                }
            }
            Message::ToggleClassicScale => {
                self.classic_scale = if self.classic_scale == 2 { 1 } else { 2 };
            }
            Message::ToggleClassicEq => {
                self.classic_show_eq = !self.classic_show_eq;
                self.rebuild_classic_frame();
            }
            Message::ToggleClassicPl => {
                self.classic_show_pl = !self.classic_show_pl;
                self.rebuild_classic_frame();
            }
            Message::ClassicHit(hit) => match hit {
                ClassicHit::Prev => self.advance_prev(),
                ClassicHit::Play => {
                    if self.snap.state != PlayState::Playing {
                        return self.update(Message::PlayPause);
                    }
                }
                ClassicHit::Pause => {
                    if self.snap.state == PlayState::Playing || self.snap.state == PlayState::Paused {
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
                    let target = frac as f64 * self.snap.duration_secs;
                    return self.update(Message::Seek(target));
                }
                ClassicHit::Volume(v) => return self.update(Message::SetVolume(v)),
                ClassicHit::Balance(b) => return self.update(Message::SetBalance(b)),
                ClassicHit::EqToggleOn => return self.update(Message::ToggleEqEnabled),
                ClassicHit::EqPreamp(db) => return self.update(Message::SetPreamp(db)),
                ClassicHit::EqBand(band, db) => return self.update(Message::SetEqBand(band, db)),
                ClassicHit::PlaylistRow(idx) => return self.update(Message::SelectTrack(idx)),
            },
            Message::AppEvent(ev) => match ev {
                Event::Window(iced::window::Event::FileDropped(path)) => {
                    if is_wsz_path(&path) {
                        self.load_wsz_path(path);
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
                                self.rebuild_classic_frame();
                            }
                        }
                    }
                }
                Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                    if modifiers.control() && modifiers.shift() {
                        if let Key::Character(ref c) = key {
                            if c.eq_ignore_ascii_case("c") {
                                return self.update(Message::ToggleMode);
                            }
                        }
                    }
                    if modifiers.control() && !modifiers.shift() {
                        if let Key::Character(ref c) = key {
                            if c.eq_ignore_ascii_case("d") && self.ui_mode == UiMode::Classic {
                                return self.update(Message::ToggleClassicScale);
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
        if self.snap.state == PlayState::Playing {
            let ticks = iced::time::every(Duration::from_millis(33)).map(|_| Message::Tick);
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
        let track_title = self
            .current_track()
            .map(|t| t.title.clone())
            .unwrap_or_else(|| "No track loaded".to_string());
        let track_sub = self
            .current_track()
            .map(|t| {
                if t.artist.is_empty() {
                    format!("{}  |  {}", t.album, t.provider.short_tag())
                } else {
                    format!("{}  |  {}  |  {}", t.artist, t.album, t.provider.short_tag())
                }
            })
            .unwrap_or_else(|| "Drop audio files or .wsz skins anywhere in this window".to_string());

        let elapsed = self.snap.position_secs.max(0.0);
        let duration = self.snap.duration_secs.max(0.0);
        let play_lbl = if self.snap.state == PlayState::Playing {
            "||"
        } else {
            ">"
        };

        // Top Instrument Strip
        let top_bar = row![
            text("AUDIA").size(13).color(AMBER),
            text("UNIFIED DECK").size(11).color(TEXT_MUTED),
            space::horizontal(),
            button(text(format!("QUAL: {}", self.quality.short_label())).size(11))
                .padding([3, 8])
                .style(keycap_style(self.quality_menu_open))
                .on_press(Message::ToggleQualityMenu),
            button(text(if self.shade_mode { "EXPAND" } else { "SHADE" }).size(11))
                .padding([3, 8])
                .style(keycap_style(self.shade_mode))
                .on_press(Message::ToggleShade),
            button(text("CLASSIC .WSZ").size(11))
                .padding([3, 8])
                .style(keycap_style(false))
                .on_press(Message::ToggleMode),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        if self.shade_mode {
            let shade_bar = container(
                row![
                    button(text(play_lbl).size(12))
                        .padding([4, 10])
                        .style(keycap_style(self.snap.state == PlayState::Playing))
                        .on_press(Message::PlayPause),
                    column![
                        text(track_title).size(12).color(TEXT_PRIMARY),
                        text(format!(
                            "{} / {}  |  {} {} kbps",
                            fmt_mmss(elapsed as u32),
                            fmt_mmss(duration as u32),
                            self.snap.codec,
                            self.snap.bitrate_kbps
                        ))
                        .size(10)
                        .color(AMBER),
                    ]
                    .width(Length::Fill),
                    visualizer_canvas(
                        self.snap.spectrum_bars,
                        self.snap.spectrum_peaks,
                        self.snap.oscilloscope,
                        self.vis_mode,
                        88.0,
                        24.0,
                    ),
                    button(text("EXPAND").size(11))
                        .padding([4, 8])
                        .style(keycap_style(false))
                        .on_press(Message::ToggleShade),
                    button(text(".WSZ").size(11))
                        .padding([4, 8])
                        .style(keycap_style(false))
                        .on_press(Message::ToggleMode),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding([6, 10])
            .style(panel_style);

            return column![shade_bar].padding(8).into();
        }

        // Recessed Instrument LCD Well (Left)
        let state_tag = match self.snap.state {
            PlayState::Playing => "PLAY",
            PlayState::Paused => "PAUS",
            PlayState::Stopped => "STOP",
        };
        let lcd_well = container(
            column![
                row![
                    text(state_tag).size(10).color(MINT),
                    space::horizontal(),
                    text(fmt_mmss(elapsed as u32)).size(20).color(AMBER),
                ]
                .align_y(Alignment::Center),
                visualizer_canvas(
                    self.snap.spectrum_bars,
                    self.snap.spectrum_peaks,
                    self.snap.oscilloscope,
                    self.vis_mode,
                    196.0,
                    44.0,
                ),
            ]
            .spacing(5),
        )
        .padding(7)
        .width(212)
        .style(lcd_well_style);

        // Right Telemetry + Transport Controls
        let telemetry_line = row![
            container(
                text(format!(
                    "{}  |  {} KBPS  |  {:.1} KHZ  |  {}",
                    self.snap.codec,
                    self.snap.bitrate_kbps,
                    self.snap.sample_rate_hz as f32 / 1000.0,
                    if self.snap.channels >= 2 { "STEREO" } else { "MONO" }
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
            .size(11)
            .color(TEXT_MUTED),
        ]
        .align_y(Alignment::Center);

        let seek_max = duration.max(1.0);
        let seek_slider = slider(0.0..=seek_max, elapsed.min(seek_max), Message::Seek)
            .step(0.5)
            .style(hw_slider_style)
            .width(Length::Fill);

        let transport_row = row![
            button(text("|<").size(11))
                .padding([4, 8])
                .style(keycap_style(false))
                .on_press(Message::PrevTrack),
            button(text(play_lbl).size(11))
                .padding([4, 12])
                .style(keycap_style(self.snap.state == PlayState::Playing))
                .on_press(Message::PlayPause),
            button(text("[]").size(11))
                .padding([4, 8])
                .style(keycap_style(false))
                .on_press(Message::Stop),
            button(text(">|").size(11))
                .padding([4, 8])
                .style(keycap_style(false))
                .on_press(Message::NextTrack),
            button(text("SHF").size(10))
                .padding([4, 6])
                .style(keycap_style(self.shuffle))
                .on_press(Message::ToggleShuffle),
            button(text("RPT").size(10))
                .padding([4, 6])
                .style(keycap_style(self.repeat))
                .on_press(Message::ToggleRepeat),
            space::horizontal(),
            text("VOL").size(10).color(TEXT_MUTED),
            slider(0.0..=1.0, self.volume, Message::SetVolume)
                .step(0.01_f32)
                .style(hw_slider_style)
                .width(78),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let right_deck = column![
            text(track_title).size(14).color(TEXT_PRIMARY),
            text(track_sub).size(11).color(TEXT_MUTED),
            telemetry_line,
            seek_slider,
            transport_row,
        ]
        .spacing(5)
        .width(Length::Fill);

        let deck_panel = container(
            row![lcd_well, right_deck]
                .spacing(10)
                .align_y(Alignment::Center),
        )
        .padding(10)
        .style(panel_style);

        // Optional inline Quality selector bar (opens cleanly right below the deck)
        let mut root_col = column![top_bar, deck_panel].spacing(6).padding(10);

        if self.quality_menu_open {
            let mut q_row = row![text("STREAM QUALITY:").size(11).color(TEXT_MUTED)]
                .spacing(6)
                .align_y(Alignment::Center);
            for tier in QualityTier::ALL {
                q_row = q_row.push(
                    button(text(tier.label()).size(11))
                        .padding([3, 8])
                        .style(keycap_style(self.quality == tier))
                        .on_press(Message::SelectQuality(tier)),
                );
            }
            root_col = root_col.push(container(q_row).padding([6, 10]).style(panel_style));
        }

        // Collapsible Lower Workspace Tabs
        let tab_bar = row![
            button(text(format!("QUEUE ({})", self.queue.len())).size(11))
                .padding([4, 10])
                .style(tab_style(self.drawer_open && self.drawer_tab == DrawerTab::Queue))
                .on_press(Message::SelectDrawerTab(DrawerTab::Queue)),
            button(text(if self.eq.enabled { "EQ [ON]" } else { "EQ [OFF]" }).size(11))
                .padding([4, 10])
                .style(tab_style(self.drawer_open && self.drawer_tab == DrawerTab::Eq))
                .on_press(Message::SelectDrawerTab(DrawerTab::Eq)),
            button(text("SKINS (.WSZ)").size(11))
                .padding([4, 10])
                .style(tab_style(self.drawer_open && self.drawer_tab == DrawerTab::Skins))
                .on_press(Message::SelectDrawerTab(DrawerTab::Skins)),
            button(text("SOURCES").size(11))
                .padding([4, 10])
                .style(tab_style(self.drawer_open && self.drawer_tab == DrawerTab::Sources))
                .on_press(Message::SelectDrawerTab(DrawerTab::Sources)),
            space::horizontal(),
            button(text(if self.drawer_open { "HIDE" } else { "SHOW" }).size(10))
                .padding([4, 8])
                .style(keycap_style(false))
                .on_press(Message::ToggleDrawer),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        root_col = root_col.push(tab_bar);

        if self.drawer_open {
            let drawer_body: Element<'_, Message> = match self.drawer_tab {
                DrawerTab::Queue => self.view_queue_drawer(),
                DrawerTab::Eq => self.view_eq_drawer(),
                DrawerTab::Skins => self.view_skins_drawer(),
                DrawerTab::Sources => self.view_sources_drawer(),
            };
            root_col = root_col.push(
                container(drawer_body)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(8)
                    .style(panel_style),
            );
        }

        // Bottom hairline status bar
        root_col = root_col.push(
            row![
                text(&self.status_line).size(10).color(TEXT_MUTED),
                space::horizontal(),
                text("Ctrl+Shift+C: Classic .wsz").size(10).color(TEXT_MUTED),
            ]
            .align_y(Alignment::Center),
        );

        root_col.into()
    }

    fn view_queue_drawer(&self) -> Element<'_, Message> {
        let actions = row![
            button(text("+ ADD FILES").size(11))
                .padding([4, 8])
                .style(keycap_style(false))
                .on_press(Message::OpenAudioFiles),
            button(text("+ ADD FOLDER").size(11))
                .padding([4, 8])
                .style(keycap_style(false))
                .on_press(Message::OpenAudioFolder),
            space::horizontal(),
            button(text("CLEAR").size(11))
                .padding([4, 8])
                .style(keycap_style(false))
                .on_press(Message::ClearQueue),
        ]
        .spacing(6);

        let list: Element<'_, Message> = if self.queue.is_empty() {
            container(
                text("Queue is empty. Click + ADD FILES / + ADD FOLDER or drag local audio files here.")
                    .size(12)
                    .color(TEXT_MUTED),
            )
            .padding(16)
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
                            .size(11)
                            .color(if is_cur { AMBER } else { TEXT_MUTED })
                            .width(34),
                        text(tr.display_line()).size(12).width(Length::Fill),
                        text(dur)
                            .size(11)
                            .color(if is_cur { AMBER } else { TEXT_MUTED }),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([5, 8])
                .style(row_style(is_cur, idx % 2 == 1))
                .on_press(Message::SelectTrack(idx));
                rows = rows.push(r);
            }
            scrollable(rows).height(Length::Fill).into()
        };

        column![actions, list].spacing(8).height(Length::Fill).into()
    }

    fn view_eq_drawer(&self) -> Element<'_, Message> {
        let mut preset_row = row![
            button(text(if self.eq.enabled { "EQ: ON" } else { "EQ: OFF" }).size(11))
                .padding([4, 10])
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
                    .height(120),
                text("PRE").size(10).color(TEXT_MUTED),
            ]
            .spacing(4)
            .align_x(Alignment::Center)
            .width(Length::Fill),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        for i in 0..10 {
            let db = self.eq.bands_db[i];
            sliders = sliders.push(
                column![
                    text(format!("{:+.0}", db)).size(10).color(MINT),
                    vertical_slider(-12.0..=12.0, db, move |v| Message::SetEqBand(i, v))
                        .step(0.5)
                        .height(120),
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
            button(text("LOAD .WSZ SKIN...").size(11))
                .padding([5, 10])
                .style(keycap_style(false))
                .on_press(Message::OpenWszSkinDialog),
            button(text(format!("CLASSIC SCALE: {}x", self.classic_scale)).size(11))
                .padding([5, 10])
                .style(keycap_style(false))
                .on_press(Message::ToggleClassicScale),
            space::horizontal(),
            button(text("SWITCH TO CLASSIC MODE").size(11))
                .padding([5, 10])
                .style(keycap_style(true))
                .on_press(Message::ToggleMode),
        ]
        .spacing(6);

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
                        text(&item.skin.name).size(12).width(Length::Fill),
                        text(warn_note).size(10).color(TEXT_MUTED),
                    ]
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([6, 10])
                .style(row_style(active, idx % 2 == 1))
                .on_press(Message::SelectLoadedSkin(idx)),
            );
        }

        let hint = text("Drop any Winamp 2.x Classic .wsz archive onto this window to load it immediately without interrupting playback.")
            .size(11)
            .color(TEXT_MUTED);

        column![top, scrollable(list).height(Length::Fill), hint]
            .spacing(8)
            .height(Length::Fill)
            .into()
    }

    fn view_sources_drawer(&self) -> Element<'_, Message> {
        let rows: [(&str, &str, &str); 6] = [
            (
                ProviderId::Local.display_name(),
                "ACTIVE",
                "FLAC, MP3, Ogg Vorbis, AAC/M4A, ALAC, WAV, AIFF (up to 24-bit/192 kHz)",
            ),
            (
                "YouTube & YouTube Music",
                "PLANNED",
                "Unified OAuth, regular YouTube mixes, YTM library, audio-only streams",
            ),
            (
                "Spotify Premium",
                "PLANNED",
                "OAuth + native 320k Vorbis, library, search, radio, autoplay, Connect",
            ),
            (
                ProviderId::Tidal.display_name(),
                "FUTURE",
                "Hi-res FLAC streaming provider slot",
            ),
            (
                ProviderId::AppleMusic.display_name(),
                "FUTURE",
                "Apple Music streaming provider slot",
            ),
            (
                ProviderId::AmazonMusic.display_name(),
                "FUTURE",
                "Amazon Music streaming provider slot",
            ),
        ];

        let mut col = column![].spacing(4);
        for (name, state_lbl, detail) in rows {
            let active = state_lbl == "ACTIVE";
            col = col.push(
                container(
                    column![
                        row![
                            text(name).size(12).color(TEXT_PRIMARY),
                            space::horizontal(),
                            text(state_lbl)
                                .size(10)
                                .color(if active { MINT } else { AMBER }),
                        ],
                        text(detail).size(11).color(TEXT_MUTED),
                    ]
                    .spacing(2),
                )
                .width(Length::Fill)
                .padding([6, 10])
                .style(lcd_well_style),
            );
        }
        scrollable(col).height(Length::Fill).into()
    }

    fn view_classic(&self) -> Element<'_, Message> {
        let scale = self.classic_scale.max(1);
        let logical_h = self.active_skin().logical_height(&self.classic_state_cache);
        let disp_w = (WINAMP_WIDTH * scale) as f32;
        let disp_h = (logical_h * scale) as f32;

        let toolbar = row![
            button(text("MODERNIZED").size(11))
                .padding([3, 8])
                .style(keycap_style(true))
                .on_press(Message::ToggleMode),
            button(text("LOAD .WSZ...").size(11))
                .padding([3, 8])
                .style(keycap_style(false))
                .on_press(Message::OpenWszSkinDialog),
            button(text("BUILT-IN").size(11))
                .padding([3, 8])
                .style(keycap_style(self.active_skin_idx == 0))
                .on_press(Message::SelectBuiltInSkin),
            button(text(format!("{}x", scale)).size(11))
                .padding([3, 8])
                .style(keycap_style(false))
                .on_press(Message::ToggleClassicScale),
            button(text("+ AUDIO").size(11))
                .padding([3, 8])
                .style(keycap_style(false))
                .on_press(Message::OpenAudioFiles),
            space::horizontal(),
            text(&self.active_skin().name).size(11).color(TEXT_MUTED),
        ]
        .spacing(5)
        .align_y(Alignment::Center);

        let viewport = canvas(ClassicViewport {
            handle: self.classic_frame.clone(),
            skin: Arc::clone(self.active_skin()),
            state: self.classic_state_cache.clone(),
            scale,
        })
        .width(disp_w)
        .height(disp_h);

        let centered = container(viewport)
            .width(Length::Fill)
            .align_x(Alignment::Center);

        column![
            toolbar,
            scrollable(centered).height(Length::Fill),
            text(&self.status_line).size(10).color(TEXT_MUTED),
        ]
        .spacing(8)
        .padding(8)
        .into()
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
        .window_size(Size::new(620.0, 500.0))
        .subscription(AudiaApp::subscription)
        .run()
}
