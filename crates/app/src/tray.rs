//! The optional menu in the menu bar (the system tray on Windows and Linux):
//! open the window, switch automatic summaries on or off, the settings, and
//! Quit. Off until switched on in the settings. While it is there, the app
//! keeps running after its window is closed.
//!
//! The icon itself comes from the `tray-icon` crate, which talks to each
//! operating system. Its events arrive outside GPUI, so they are passed
//! through a channel to a task that can act on the app.

use crate::open_main;
use crate::settings::{self, Settings, Tab};
use futures::channel::mpsc;
use futures::StreamExt;
use gpui::{App, Global};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

/// The icon's pixels: 36 by 36, black on clear, drawn from `icon/tray.svg`
/// by `scripts/render-tray.swift`.
const PIXELS: &[u8] = include_bytes!("../icon/tray.rgba");
const SIDE: u32 = 36;

struct Tray {
    /// Kept because the icon leaves the menu bar when this is dropped.
    _icon: TrayIcon,
    open: MenuId,
    summarise: CheckMenuItem,
    settings: MenuId,
    quit: MenuId,
}

/// The icon, while it is showing.
struct Showing(Option<Tray>);

impl Global for Showing {}

/// Start following the menu, and show it if the settings say so.
pub fn install(cx: &mut App) {
    cx.set_global(Showing(None));

    let (send, mut receive) = mpsc::unbounded::<MenuId>();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        send.unbounded_send(event.id).ok();
    }));
    cx.spawn(async move |cx| {
        while let Some(chosen) = receive.next().await {
            cx.update(|cx| act(chosen, cx)).ok();
        }
    })
    .detach();

    sync(cx);
    cx.observe_global::<Settings>(sync).detach();
}

/// Show or remove the icon, and tick its menu, to match the settings.
fn sync(cx: &mut App) {
    let config = &cx.global::<Settings>().0;
    let summarising = config.auto_summarize;
    // Development runs that must not touch the menu bar can say so.
    let wanted = config.menu_bar_menu && std::env::var_os("SCROLLBACK_NO_TRAY").is_none();
    if wanted != showing(cx) {
        let tray = if wanted { build(summarising) } else { None };
        cx.set_global(Showing(tray));
    }
    if let Some(tray) = &cx.global::<Showing>().0 {
        tray.summarise.set_checked(summarising);
    }
}

/// The icon's pixels as the system wants them. A Mac tints a black shape
/// itself to suit a light or dark menu bar. Windows and Linux show the
/// pixels as they are, on a bar that may be light or dark, so there the
/// shape takes the app icon's blue, which reads on both.
fn pixels() -> Vec<u8> {
    let mut pixels = PIXELS.to_vec();
    if !cfg!(target_os = "macos") {
        for pixel in pixels.chunks_exact_mut(4) {
            // Only the colour changes; how solid each pixel is stays.
            pixel[..3].copy_from_slice(&[0x8A, 0xA4, 0xFF]);
        }
    }
    pixels
}

fn build(summarising: bool) -> Option<Tray> {
    let icon = Icon::from_rgba(pixels(), SIDE, SIDE).ok()?;
    let open = MenuItem::new("Open Scrollback", true, None);
    let summarise = CheckMenuItem::new("Summarise Automatically", true, summarising, None);
    let settings = MenuItem::new("Settings…", true, None);
    let quit = MenuItem::new("Quit Scrollback", true, None);
    let menu = Menu::new();
    menu.append_items(&[
        &open,
        &PredefinedMenuItem::separator(),
        &summarise,
        &settings,
        &PredefinedMenuItem::separator(),
        &quit,
    ])
    .ok()?;
    let builder = TrayIconBuilder::new();
    #[cfg(target_os = "macos")]
    let builder = builder.with_icon_templated(icon);
    #[cfg(not(target_os = "macos"))]
    let builder = builder.with_icon(icon);
    let built = builder
        .with_tooltip("Scrollback")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(true)
        .build();
    match built {
        Ok(icon) => Some(Tray {
            _icon: icon,
            open: open.id().clone(),
            summarise,
            settings: settings.id().clone(),
            quit: quit.id().clone(),
        }),
        Err(err) => {
            eprintln!("could not add the menu bar icon: {err}");
            None
        }
    }
}

fn act(chosen: MenuId, cx: &mut App) {
    let Some(tray) = &cx.global::<Showing>().0 else { return };
    if chosen == tray.open {
        open_main(cx, None);
    } else if chosen == *tray.summarise.id() {
        // Saving the change ticks the menu and tells the windows.
        let mut config = cx.global::<Settings>().0.clone();
        config.auto_summarize = !config.auto_summarize;
        settings::store(config, cx);
    } else if chosen == tray.settings {
        settings::open(cx, Tab::General);
    } else if chosen == tray.quit {
        cx.quit();
    }
}

/// Whether the icon is in the menu bar, keeping the app alive.
pub fn showing(cx: &App) -> bool {
    cx.global::<Showing>().0.is_some()
}
