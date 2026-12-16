//! Native macOS top menu bar integration for Astoria (`View -> Scale`, `Texture Filtering`,
//! mode toggle, and `Playback` controls). Compiles to zero-cost no-op stubs on Windows and Linux.

use std::sync::{Mutex, OnceLock};

use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacMenuCommand {
    SetModeClassic,
    SetModeModernized,
    ToggleMode,
    SetScalePercent(u16),
    ZoomIn,
    ZoomOut,
    ResetScale,
    ToggleDoubleSize,
    SetFilterCrisp,
    SetFilterSmooth,
    ToggleEq,
    TogglePl,
    ToggleShade,
    OpenOptions,
    PlayPause,
    Stop,
    PrevTrack,
    NextTrack,
    ToggleShuffle,
    ToggleRepeat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacMenuState {
    pub is_classic: bool,
    pub scale_percent: u16,
    pub smooth_filter: bool,
    pub show_eq: bool,
    pub show_pl: bool,
    pub shade_mode: bool,
    pub shuffle: bool,
    pub repeat: bool,
}

struct MenuChannel {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    tx: UnboundedSender<MacMenuCommand>,
    rx: Mutex<Option<UnboundedReceiver<MacMenuCommand>>>,
}

static CHANNEL: OnceLock<MenuChannel> = OnceLock::new();

fn channel() -> &'static MenuChannel {
    CHANNEL.get_or_init(|| {
        let (tx, rx) = mpsc::unbounded_channel();
        MenuChannel {
            tx,
            rx: Mutex::new(Some(rx)),
        }
    })
}

#[cfg(target_os = "macos")]
fn emit(cmd: MacMenuCommand) {
    let _ = channel().tx.send(cmd);
}

/// Takes the one-shot unbounded receiver so the iced subscription can wake immediately on menu
/// selections with zero polling timers.
pub fn take_receiver() -> Option<UnboundedReceiver<MacMenuCommand>> {
    channel().rx.lock().ok().and_then(|mut g| g.take())
}

#[cfg(not(target_os = "macos"))]
pub fn install(_state: MacMenuState) {}

#[cfg(not(target_os = "macos"))]
pub fn sync_state(_state: MacMenuState) {}

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::RefCell;

    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSApplication, NSControlStateValueOff, NSControlStateValueOn, NSEventModifierFlags, NSMenu,
        NSMenuItem,
    };
    use objc2_foundation::{ns_string, NSInteger, NSObject, NSObjectProtocol, NSString};

    use super::{emit, MacMenuCommand, MacMenuState};
    use crate::settings::SCALE_PRESETS;

    const TAG_MODE_CLASSIC: isize = 1;
    const TAG_MODE_MODERN: isize = 2;
    const TAG_MODE_TOGGLE: isize = 19;
    const TAG_ZOOM_IN: isize = 3;
    const TAG_ZOOM_OUT: isize = 4;
    const TAG_RESET_SCALE: isize = 5;
    const TAG_DOUBLE_SIZE: isize = 6;
    const TAG_FILTER_CRISP: isize = 7;
    const TAG_FILTER_SMOOTH: isize = 8;
    const TAG_TOGGLE_EQ: isize = 9;
    const TAG_TOGGLE_PL: isize = 10;
    const TAG_TOGGLE_SHADE: isize = 11;
    const TAG_OPEN_OPTIONS: isize = 12;
    const TAG_PLAY_PAUSE: isize = 13;
    const TAG_STOP: isize = 14;
    const TAG_PREV: isize = 15;
    const TAG_NEXT: isize = 16;
    const TAG_SHUFFLE: isize = 17;
    const TAG_REPEAT: isize = 18;
    const TAG_SCALE_BASE: isize = 1000;

    fn command_from_tag(tag: NSInteger) -> Option<MacMenuCommand> {
        if tag >= TAG_SCALE_BASE + 50 && tag <= TAG_SCALE_BASE + 300 {
            return Some(MacMenuCommand::SetScalePercent((tag - TAG_SCALE_BASE) as u16));
        }
        match tag {
            TAG_MODE_CLASSIC => Some(MacMenuCommand::SetModeClassic),
            TAG_MODE_MODERN => Some(MacMenuCommand::SetModeModernized),
            TAG_MODE_TOGGLE => Some(MacMenuCommand::ToggleMode),
            TAG_ZOOM_IN => Some(MacMenuCommand::ZoomIn),
            TAG_ZOOM_OUT => Some(MacMenuCommand::ZoomOut),
            TAG_RESET_SCALE => Some(MacMenuCommand::ResetScale),
            TAG_DOUBLE_SIZE => Some(MacMenuCommand::ToggleDoubleSize),
            TAG_FILTER_CRISP => Some(MacMenuCommand::SetFilterCrisp),
            TAG_FILTER_SMOOTH => Some(MacMenuCommand::SetFilterSmooth),
            TAG_TOGGLE_EQ => Some(MacMenuCommand::ToggleEq),
            TAG_TOGGLE_PL => Some(MacMenuCommand::TogglePl),
            TAG_TOGGLE_SHADE => Some(MacMenuCommand::ToggleShade),
            TAG_OPEN_OPTIONS => Some(MacMenuCommand::OpenOptions),
            TAG_PLAY_PAUSE => Some(MacMenuCommand::PlayPause),
            TAG_STOP => Some(MacMenuCommand::Stop),
            TAG_PREV => Some(MacMenuCommand::PrevTrack),
            TAG_NEXT => Some(MacMenuCommand::NextTrack),
            TAG_SHUFFLE => Some(MacMenuCommand::ToggleShuffle),
            TAG_REPEAT => Some(MacMenuCommand::ToggleRepeat),
            _ => None,
        }
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "AstoriaMacMenuTarget"]
        struct AstoriaMenuTarget;

        unsafe impl NSObjectProtocol for AstoriaMenuTarget {}

        impl AstoriaMenuTarget {
            #[unsafe(method(onAstoriaMenuAction:))]
            fn on_action(&self, sender: &NSMenuItem) {
                if let Some(cmd) = command_from_tag(sender.tag()) {
                    emit(cmd);
                }
            }
        }
    );

    impl AstoriaMenuTarget {
        fn new(mtm: MainThreadMarker) -> Retained<Self> {
            let this = mtm.alloc::<Self>().set_ivars(());
            unsafe { msg_send![super(this), init] }
        }
    }

    struct InstalledMenus {
        _target: Retained<AstoriaMenuTarget>,
        mode_classic: Retained<NSMenuItem>,
        mode_modern: Retained<NSMenuItem>,
        scale_menu_item: Retained<NSMenuItem>,
        scale_presets: Vec<(u16, Retained<NSMenuItem>)>,
        filter_crisp: Retained<NSMenuItem>,
        filter_smooth: Retained<NSMenuItem>,
        toggle_eq: Retained<NSMenuItem>,
        toggle_pl: Retained<NSMenuItem>,
        toggle_shade: Retained<NSMenuItem>,
        shuffle: Retained<NSMenuItem>,
        repeat: Retained<NSMenuItem>,
    }

    thread_local! {
        static INSTALLED: RefCell<Option<InstalledMenus>> = const { RefCell::new(None) };
    }

    fn make_item(
        mtm: MainThreadMarker,
        target: &AstoriaMenuTarget,
        title: &str,
        tag: isize,
        key: &str,
        mods: Option<NSEventModifierFlags>,
    ) -> Retained<NSMenuItem> {
        let title_ns = NSString::from_str(title);
        let key_ns = NSString::from_str(key);
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &title_ns,
                Some(sel!(onAstoriaMenuAction:)),
                &key_ns,
            )
        };
        item.setTag(tag);
        if let Some(m) = mods {
            item.setKeyEquivalentModifierMask(m);
        }
        let target_obj: &AnyObject = target.as_ref();
        unsafe { item.setTarget(Some(target_obj)) };
        item
    }

    pub fn install(state: MacMenuState) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };

        let already = INSTALLED.with(|slot| slot.borrow().is_some());
        if already {
            sync_state(state);
            return;
        }

        let app = NSApplication::sharedApplication(mtm);
        let Some(menubar) = app.mainMenu() else {
            return;
        };

        let target = AstoriaMenuTarget::new(mtm);

        // Insert "Options..." (Cmd+,) into the Astoria application menu right below About
        if menubar.numberOfItems() > 0 {
            if let Some(app_item) = menubar.itemAtIndex(0) {
                if let Some(app_submenu) = app_item.submenu() {
                    let sep = NSMenuItem::separatorItem(mtm);
                    let opts_item = make_item(
                        mtm,
                        &target,
                        "Options...",
                        TAG_OPEN_OPTIONS,
                        ",",
                        Some(NSEventModifierFlags::Command),
                    );
                    let insert_idx = 1.min(app_submenu.numberOfItems());
                    app_submenu.insertItem_atIndex(&opts_item, insert_idx);
                    app_submenu.insertItem_atIndex(&sep, insert_idx);
                }
            }
        }

        // ---------- View Menu ----------
        let view_top = NSMenuItem::new(mtm);
        let view_menu = NSMenu::initWithTitle(mtm.alloc(), ns_string!("View"));

        let mode_classic = make_item(mtm, &target, "Classic Winamp Skin", TAG_MODE_CLASSIC, "", None);
        let mode_modern = make_item(mtm, &target, "Modernized Winamp", TAG_MODE_MODERN, "", None);
        let mode_toggle = make_item(
            mtm,
            &target,
            "Switch Classic / Modernized",
            TAG_MODE_TOGGLE,
            "c",
            Some(NSEventModifierFlags::Command | NSEventModifierFlags::Shift),
        );
        view_menu.addItem(&mode_classic);
        view_menu.addItem(&mode_modern);
        view_menu.addItem(&mode_toggle);
        view_menu.addItem(&NSMenuItem::separatorItem(mtm));

        // Scale submenu (top-bar scaling percentage selector)
        let scale_menu_item = NSMenuItem::new(mtm);
        scale_menu_item.setTitle(&NSString::from_str(&format!("Scale ({}%)", state.scale_percent)));
        let scale_submenu = NSMenu::initWithTitle(mtm.alloc(), ns_string!("Scale"));

        let zoom_in = make_item(
            mtm,
            &target,
            "Zoom In (+10%)",
            TAG_ZOOM_IN,
            "=",
            Some(NSEventModifierFlags::Command),
        );
        let zoom_out = make_item(
            mtm,
            &target,
            "Zoom Out (-10%)",
            TAG_ZOOM_OUT,
            "-",
            Some(NSEventModifierFlags::Command),
        );
        let reset_scale = make_item(
            mtm,
            &target,
            "Actual Size (100%)",
            TAG_RESET_SCALE,
            "0",
            Some(NSEventModifierFlags::Command),
        );
        let double_size = make_item(
            mtm,
            &target,
            "Double Size (200%)",
            TAG_DOUBLE_SIZE,
            "d",
            Some(NSEventModifierFlags::Command),
        );
        scale_submenu.addItem(&zoom_in);
        scale_submenu.addItem(&zoom_out);
        scale_submenu.addItem(&reset_scale);
        scale_submenu.addItem(&double_size);
        scale_submenu.addItem(&NSMenuItem::separatorItem(mtm));

        let mut scale_presets = Vec::with_capacity(SCALE_PRESETS.len());
        for &pct in SCALE_PRESETS {
            let item = make_item(
                mtm,
                &target,
                &format!("{pct}%"),
                TAG_SCALE_BASE + pct as isize,
                "",
                None,
            );
            scale_submenu.addItem(&item);
            scale_presets.push((pct, item));
        }

        scale_submenu.addItem(&NSMenuItem::separatorItem(mtm));
        let custom_opts = make_item(
            mtm,
            &target,
            "Custom Scale in Opts...",
            TAG_OPEN_OPTIONS,
            "",
            None,
        );
        scale_submenu.addItem(&custom_opts);
        scale_menu_item.setSubmenu(Some(&scale_submenu));
        view_menu.addItem(&scale_menu_item);

        // Texture Filtering submenu
        let filter_menu_item = NSMenuItem::new(mtm);
        filter_menu_item.setTitle(ns_string!("Texture Filtering"));
        let filter_submenu = NSMenu::initWithTitle(mtm.alloc(), ns_string!("Texture Filtering"));

        let filter_crisp = make_item(
            mtm,
            &target,
            "Crisp (Nearest Neighbor)",
            TAG_FILTER_CRISP,
            "",
            None,
        );
        let filter_smooth = make_item(
            mtm,
            &target,
            "Smooth (Linear)",
            TAG_FILTER_SMOOTH,
            "",
            None,
        );
        filter_submenu.addItem(&filter_crisp);
        filter_submenu.addItem(&filter_smooth);
        filter_menu_item.setSubmenu(Some(&filter_submenu));
        view_menu.addItem(&filter_menu_item);

        view_menu.addItem(&NSMenuItem::separatorItem(mtm));

        let toggle_eq = make_item(mtm, &target, "Equalizer", TAG_TOGGLE_EQ, "", None);
        let toggle_pl = make_item(mtm, &target, "Playlist", TAG_TOGGLE_PL, "", None);
        let toggle_shade = make_item(mtm, &target, "Window Shade", TAG_TOGGLE_SHADE, "", None);
        view_menu.addItem(&toggle_eq);
        view_menu.addItem(&toggle_pl);
        view_menu.addItem(&toggle_shade);

        view_top.setSubmenu(Some(&view_menu));
        menubar.addItem(&view_top);

        // ---------- Playback Menu ----------
        let play_top = NSMenuItem::new(mtm);
        let play_menu = NSMenu::initWithTitle(mtm.alloc(), ns_string!("Playback"));
        play_menu.addItem(&make_item(
            mtm,
            &target,
            "Play / Pause",
            TAG_PLAY_PAUSE,
            "",
            None,
        ));
        play_menu.addItem(&make_item(mtm, &target, "Stop", TAG_STOP, "", None));
        play_menu.addItem(&make_item(
            mtm,
            &target,
            "Previous Track",
            TAG_PREV,
            "",
            None,
        ));
        play_menu.addItem(&make_item(mtm, &target, "Next Track", TAG_NEXT, "", None));
        play_menu.addItem(&NSMenuItem::separatorItem(mtm));

        let shuffle = make_item(mtm, &target, "Shuffle", TAG_SHUFFLE, "", None);
        let repeat = make_item(mtm, &target, "Repeat", TAG_REPEAT, "", None);
        play_menu.addItem(&shuffle);
        play_menu.addItem(&repeat);

        play_top.setSubmenu(Some(&play_menu));
        menubar.addItem(&play_top);

        INSTALLED.with(|slot| {
            *slot.borrow_mut() = Some(InstalledMenus {
                _target: target,
                mode_classic,
                mode_modern,
                scale_menu_item,
                scale_presets,
                filter_crisp,
                filter_smooth,
                toggle_eq,
                toggle_pl,
                toggle_shade,
                shuffle,
                repeat,
            });
        });

        sync_state(state);
    }

    pub fn sync_state(state: MacMenuState) {
        let Some(_mtm) = MainThreadMarker::new() else {
            return;
        };

        let on = NSControlStateValueOn;
        let off = NSControlStateValueOff;

        INSTALLED.with(|slot| {
            let borrow = slot.borrow();
            let Some(m) = borrow.as_ref() else { return };

            m.mode_classic.setState(if state.is_classic { on } else { off });
            m.mode_modern.setState(if state.is_classic { off } else { on });
            m.scale_menu_item
                .setTitle(&NSString::from_str(&format!("Scale ({}%)", state.scale_percent)));
            for (pct, item) in &m.scale_presets {
                item.setState(if *pct == state.scale_percent { on } else { off });
            }
            m.filter_crisp
                .setState(if !state.smooth_filter { on } else { off });
            m.filter_smooth
                .setState(if state.smooth_filter { on } else { off });
            m.toggle_eq.setState(if state.show_eq { on } else { off });
            m.toggle_pl.setState(if state.show_pl { on } else { off });
            m.toggle_shade
                .setState(if state.shade_mode { on } else { off });
            m.shuffle.setState(if state.shuffle { on } else { off });
            m.repeat.setState(if state.repeat { on } else { off });
        });
    }
}

#[cfg(target_os = "macos")]
pub use imp::{install, sync_state};
