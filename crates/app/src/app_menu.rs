//! The application's commands: what the menu bar lists, the shortcuts bound
//! to them, and the ones that act on the app as a whole. Commands that act on
//! the session window are handled by the window itself.
//!
//! On macOS GPUI turns this list into the real menu bar. On Windows and Linux
//! it only keeps the list, for the app to draw.

use crate::settings::{self, Tab};
use gpui::{actions, App, KeyBinding, Menu, MenuItem, SystemMenuType};

actions!(
    scrollback,
    [
        About,
        CheckForUpdates,
        OpenSettings,
        Hide,
        HideOthers,
        ShowAll,
        Quit,
        Reindex,
        CloseWindow,
        Minimize,
        Zoom,
        ShowWindow,
        ShowSessions,
        ShowActivity,
        ReadTranscript,
        CopyResume,
        WriteSummary,
        FindInTranscript,
        ExportSession,
    ]
);

pub fn install(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &OpenSettings, cx| settings::open(cx, Tab::General));
    cx.on_action(|_: &About, cx| settings::open(cx, Tab::About));
    cx.on_action(|_: &CheckForUpdates, cx| {
        settings::open(cx, Tab::About);
        crate::updates::check(cx);
    });
    cx.on_action(|_: &ShowWindow, cx| {
        crate::open_main(cx, None);
    });
    // These act on whichever window is in front.
    cx.on_action(|_: &CloseWindow, cx| in_front(cx, |window| window.remove_window()));
    cx.on_action(|_: &Minimize, cx| in_front(cx, |window| window.minimize_window()));
    cx.on_action(|_: &Zoom, cx| in_front(cx, |window| window.zoom_window()));

    // "secondary" is the command key on a Mac and the control key elsewhere.
    // GPUI only works that out for bindings loaded through `load`.
    let key = |keys: &str, action: Box<dyn gpui::Action>| {
        KeyBinding::load(keys, action, None, false, None, cx).expect("a valid key binding")
    };
    let mut keys = vec![
        key("secondary-,", Box::new(OpenSettings)),
        key("secondary-q", Box::new(Quit)),
        key("secondary-r", Box::new(Reindex)),
        key("secondary-w", Box::new(CloseWindow)),
        key("secondary-0", Box::new(ShowWindow)),
        key("secondary-1", Box::new(ShowSessions)),
        key("secondary-2", Box::new(ShowActivity)),
        key("secondary-s", Box::new(WriteSummary)),
        key("secondary-f", Box::new(FindInTranscript)),
        key("secondary-shift-e", Box::new(ExportSession)),
    ];
    if cfg!(target_os = "macos") {
        // Hiding the app and minimising from the keyboard are Mac habits;
        // elsewhere these keys mean other things.
        keys.extend([
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("alt-cmd-h", HideOthers, None),
            KeyBinding::new("cmd-m", Minimize, None),
        ]);
    }
    cx.bind_keys(keys);
    cx.set_menus(menus());
}

/// The menus, laid out the way each system expects: a Mac has a menu named
/// after the app and a Window menu; elsewhere Settings and Quit sit under
/// File, and About under Help.
fn menus() -> Vec<Menu> {
    let mac = cfg!(target_os = "macos");
    let mut file = vec![MenuItem::action("Reindex", Reindex), MenuItem::separator()];
    if !mac {
        file.extend([MenuItem::action("Settings…", OpenSettings), MenuItem::separator()]);
    }
    file.push(MenuItem::action("Close Window", CloseWindow));
    if !mac {
        file.push(MenuItem::action("Quit", Quit));
    }
    let mut menus = Vec::new();
    if mac {
        menus.push(Menu {
            name: "Scrollback".into(),
            items: vec![
                MenuItem::action("About Scrollback", About),
                MenuItem::action("Check for Updates…", CheckForUpdates),
                MenuItem::separator(),
                MenuItem::action("Settings…", OpenSettings),
                MenuItem::separator(),
                MenuItem::os_submenu("Services", SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action("Hide Scrollback", Hide),
                MenuItem::action("Hide Others", HideOthers),
                MenuItem::action("Show All", ShowAll),
                MenuItem::separator(),
                MenuItem::action("Quit Scrollback", Quit),
            ],
            disabled: false,
        });
    }
    menus.extend([
        Menu { name: "File".into(), items: file, disabled: false },
        Menu {
            name: "Session".into(),
            items: vec![
                MenuItem::action("Read Transcript", ReadTranscript),
                MenuItem::action("Find in Transcript", FindInTranscript),
                MenuItem::action("Copy Resume Command", CopyResume),
                MenuItem::separator(),
                MenuItem::action("Write Summary", WriteSummary),
                MenuItem::action("Export as Markdown…", ExportSession),
            ],
            disabled: false,
        },
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Sessions", ShowSessions),
                MenuItem::action("Activity", ShowActivity),
            ],
            disabled: false,
        },
    ]);
    menus.push(if mac {
        Menu {
            name: "Window".into(),
            items: vec![
                MenuItem::action("Minimize", Minimize),
                MenuItem::action("Zoom", Zoom),
                MenuItem::separator(),
                MenuItem::action("Sessions Window", ShowWindow),
            ],
            disabled: false,
        }
    } else {
        Menu {
            name: "Help".into(),
            items: vec![
                MenuItem::action("Check for Updates…", CheckForUpdates),
                MenuItem::action("About Scrollback", About),
            ],
            disabled: false,
        }
    });
    menus
}

fn in_front(cx: &mut App, act: impl FnOnce(&mut gpui::Window)) {
    if let Some(window) = cx.active_window() {
        window.update(cx, |_, window, _| act(window)).ok();
    }
}
