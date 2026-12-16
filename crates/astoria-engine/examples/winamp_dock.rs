//! Standalone native 3-window Winamp Classic / Modernized runner for `astoria-engine`.
//!
//! Usage:
//!   winamp_dock [--skin <path.wsz>] [--scale <50..300>] [--modern] [--fast-live] [--exit-after-ms <ms>]

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use astoria_engine::{
    load_default_or_path_skin, ControlFlow, MoveResizeMode, NativeWinampSession, PlatformHost,
    SessionConfig, Win32Host, MAX_SCALE_PERCENT, MIN_SCALE_PERCENT,
};
use astoria_wsz::ClassicPlayState;

struct CliOptions {
    skin_path: Option<PathBuf>,
    scale_percent: u16,
    modern_mode: bool,
    fast_live: bool,
    exit_after_ms: Option<u64>,
}

fn parse_args() -> CliOptions {
    let mut opts = CliOptions {
        skin_path: None,
        scale_percent: 100,
        modern_mode: false,
        fast_live: false,
        exit_after_ms: None,
    };

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--skin" => {
                if let Some(val) = args.next() {
                    opts.skin_path = Some(PathBuf::from(val));
                }
            }
            "--scale" => {
                if let Some(val) = args.next() {
                    if let Ok(parsed) = val.parse::<u16>() {
                        opts.scale_percent = parsed.clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT);
                    }
                }
            }
            "--modern" => {
                opts.modern_mode = true;
            }
            "--fast-live" => {
                opts.fast_live = true;
            }
            "--exit-after-ms" => {
                if let Some(val) = args.next() {
                    if let Ok(ms) = val.parse::<u64>() {
                        opts.exit_after_ms = Some(ms);
                    }
                }
            }
            _ => {}
        }
    }

    opts
}

fn main() {
    let opts = parse_args();
    let skin = load_default_or_path_skin(opts.skin_path.as_deref());

    let mut config = SessionConfig::default();
    config.scale_percent = opts.scale_percent;
    config.modern_mode = opts.modern_mode;
    config.move_resize_mode = if opts.fast_live {
        MoveResizeMode::FastLive
    } else {
        MoveResizeMode::Ghost
    };

    let mut session = NativeWinampSession::new(skin, config);
    session.render_state.play_state = ClassicPlayState::Playing;

    let mut host = Win32Host::new();
    if let Err(err) = session.mount(&mut host) {
        eprintln!("winamp_dock failed to mount native windows: {err}");
        std::process::exit(1);
    }

    let deadline = opts
        .exit_after_ms
        .map(|ms| Instant::now() + Duration::from_millis(ms));
    if let Some(dl) = deadline {
        let rem = dl
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 16) as u32;
        host.set_tick_interval_ms(rem);
    }

    let res = host.run_event_loop(|h, ev| {
        let flow = session.handle_event(h, ev);
        if flow == ControlFlow::Exit {
            return ControlFlow::Exit;
        }
        if let Some(dl) = deadline {
            if Instant::now() >= dl {
                return ControlFlow::Exit;
            }
        }
        ControlFlow::Continue
    });

    if let Err(err) = res {
        eprintln!("winamp_dock event loop error: {err}");
        std::process::exit(1);
    }
}
