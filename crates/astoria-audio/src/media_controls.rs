//! Cross-platform OS Media Controls (Windows SMTC, macOS Now Playing, Linux MPRIS2 via pure-Rust zbus).
//!
//! Gracefully degrades to a silent no-op when running headless (e.g. automated tests, CI without
//! D-Bus, or on Windows before a window handle is supplied).

use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
    SeekDirection,
};

use crate::PlayState;

/// Transport commands emitted by OS media keys, lock-screen controls, or MPRIS2 clients.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaCommand {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    Stop,
    SeekForward(Option<Duration>),
    SeekBackward(Option<Duration>),
    SetPosition(Duration),
    Raise,
    Quit,
}

/// Track metadata published to the OS Now Playing / SMTC / MPRIS2 overlay.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MediaTrackMeta {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover_url: Option<String>,
    pub duration_secs: Option<f64>,
}

/// Thin, panic-free cross-platform OS media controls handle.
pub struct OsMediaControls {
    inner: Option<MediaControls>,
    tx: Sender<MediaCommand>,
    rx: Receiver<MediaCommand>,
    last_meta: Option<MediaTrackMeta>,
    last_state: Option<PlayState>,
    last_pos_secs: Option<f64>,
    last_pos_push: Instant,
}

fn map_event(ev: MediaControlEvent) -> Option<MediaCommand> {
    match ev {
        MediaControlEvent::Play => Some(MediaCommand::Play),
        MediaControlEvent::Pause => Some(MediaCommand::Pause),
        MediaControlEvent::Toggle => Some(MediaCommand::Toggle),
        MediaControlEvent::Next => Some(MediaCommand::Next),
        MediaControlEvent::Previous => Some(MediaCommand::Previous),
        MediaControlEvent::Stop => Some(MediaCommand::Stop),
        MediaControlEvent::Seek(SeekDirection::Forward) => Some(MediaCommand::SeekForward(None)),
        MediaControlEvent::Seek(SeekDirection::Backward) => Some(MediaCommand::SeekBackward(None)),
        MediaControlEvent::SeekBy(SeekDirection::Forward, d) => {
            Some(MediaCommand::SeekForward(Some(d)))
        }
        MediaControlEvent::SeekBy(SeekDirection::Backward, d) => {
            Some(MediaCommand::SeekBackward(Some(d)))
        }
        MediaControlEvent::SetPosition(MediaPosition(d)) => Some(MediaCommand::SetPosition(d)),
        MediaControlEvent::Raise => Some(MediaCommand::Raise),
        MediaControlEvent::Quit => Some(MediaCommand::Quit),
        _ => None,
    }
}

fn try_create_backend(
    hwnd: Option<isize>,
    tx: Sender<MediaCommand>,
) -> Result<Option<MediaControls>, String> {
    #[cfg(target_os = "windows")]
    let raw_hwnd = match hwnd {
        Some(h) if h != 0 => Some(h as *mut std::ffi::c_void),
        // Windows SMTC requires an HWND; stay inactive until attach_hwnd() is called.
        _ => return Ok(None),
    };

    #[cfg(not(target_os = "windows"))]
    let raw_hwnd: Option<*mut std::ffi::c_void> = {
        let _ = hwnd;
        None
    };

    // On Linux/BSD, avoid spawning souvlaki's zbus worker thread when there is no D-Bus session
    // (for example in headless CI containers).
    #[cfg(all(
        unix,
        not(any(target_os = "macos", target_os = "ios", target_os = "android"))
    ))]
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        return Ok(None);
    }

    let config = PlatformConfig {
        dbus_name: "astoria",
        display_name: "Astoria",
        hwnd: raw_hwnd,
    };

    let mut controls =
        MediaControls::new(config).map_err(|e| format!("OS media controls init failed: {e}"))?;
    controls
        .attach(move |event| {
            if let Some(cmd) = map_event(event) {
                let _ = tx.send(cmd);
            }
        })
        .map_err(|e| format!("OS media controls attach failed: {e}"))?;

    Ok(Some(controls))
}

impl OsMediaControls {
    /// Creates OS media controls.
    ///
    /// On Windows, pass `Some(hwnd_isize)` from the active window handle, or `None` to start
    /// inactive and call [`Self::attach_hwnd`] once the window exists.
    /// Never panics if the OS backend is unavailable.
    pub fn new(hwnd: Option<isize>) -> Self {
        let (tx, rx) = mpsc::channel();
        let inner = try_create_backend(hwnd, tx.clone()).ok().flatten();
        Self {
            inner,
            tx,
            rx,
            last_meta: None,
            last_state: None,
            last_pos_secs: None,
            last_pos_push: Instant::now(),
        }
    }

    /// Creates an explicitly inactive no-op handle (useful for headless tests).
    pub fn disabled() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            inner: None,
            tx,
            rx,
            last_meta: None,
            last_state: None,
            last_pos_secs: None,
            last_pos_push: Instant::now(),
        }
    }

    /// Attaches a Windows `HWND` (as `isize` so it can be sent across async UI tasks) after startup.
    /// On macOS and Linux this is a no-op if already initialized.
    pub fn attach_hwnd(&mut self, hwnd: isize) -> Result<(), String> {
        if self.inner.is_some() {
            return Ok(());
        }
        if let Some(controls) = try_create_backend(Some(hwnd), self.tx.clone())? {
            self.inner = Some(controls);
            if let Some(meta) = self.last_meta.clone() {
                self.push_metadata_now(&meta);
            }
            if let Some(st) = self.last_state {
                self.push_playback_now(st, self.last_pos_secs);
            }
        }
        Ok(())
    }

    /// Returns `true` when connected to the active platform media-controls service.
    pub fn is_active(&self) -> bool {
        self.inner.is_some()
    }

    /// Drains all pending OS media key / overlay commands without blocking.
    pub fn poll_events(&self) -> Vec<MediaCommand> {
        let mut out = Vec::new();
        while let Ok(cmd) = self.rx.try_recv() {
            out.push(cmd);
        }
        out
    }

    /// Publishes track metadata to the OS overlay, skipping redundant IPC calls if unchanged.
    pub fn set_metadata(&mut self, meta: &MediaTrackMeta) {
        if self.last_meta.as_ref() == Some(meta) {
            return;
        }
        self.last_meta = Some(meta.clone());
        self.push_metadata_now(meta);
    }

    fn push_metadata_now(&mut self, meta: &MediaTrackMeta) {
        let Some(controls) = self.inner.as_mut() else {
            return;
        };
        let duration = meta
            .duration_secs
            .filter(|&d| d.is_finite() && d > 0.0)
            .map(Duration::from_secs_f64);
        let payload = MediaMetadata {
            title: (!meta.title.is_empty()).then_some(meta.title.as_str()),
            artist: (!meta.artist.is_empty()).then_some(meta.artist.as_str()),
            album: (!meta.album.is_empty()).then_some(meta.album.as_str()),
            cover_url: meta
                .cover_url
                .as_deref()
                .filter(|s| !s.trim().is_empty()),
            duration,
        };
        let _ = controls.set_metadata(payload);
    }

    /// Publishes playback state and optional position in seconds.
    /// Throttles repeated timeline-only updates while playing to keep OS IPC overhead near zero.
    pub fn set_playback(&mut self, state: PlayState, position_secs: Option<f64>) {
        let clean_pos = position_secs.filter(|p| p.is_finite() && *p >= 0.0);
        let state_changed = self.last_state != Some(state);
        let jumped = match (self.last_pos_secs, clean_pos) {
            (Some(prev), Some(curr)) => (curr - prev).abs() > 1.5,
            (None, Some(_)) => true,
            _ => false,
        };
        if !state_changed && !jumped && self.last_pos_push.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.last_state = Some(state);
        self.last_pos_secs = clean_pos;
        self.last_pos_push = Instant::now();
        self.push_playback_now(state, clean_pos);
    }

    fn push_playback_now(&mut self, state: PlayState, position_secs: Option<f64>) {
        let Some(controls) = self.inner.as_mut() else {
            return;
        };
        let progress = position_secs.map(|s| MediaPosition(Duration::from_secs_f64(s)));
        let pb = match state {
            PlayState::Playing => MediaPlayback::Playing { progress },
            PlayState::Paused => MediaPlayback::Paused { progress },
            PlayState::Stopped => MediaPlayback::Stopped,
        };
        let _ = controls.set_playback(pb);
    }

    /// Detaches from the OS media controls service immediately.
    pub fn detach(&mut self) {
        if let Some(mut controls) = self.inner.take() {
            let _ = controls.detach();
        }
    }
}
