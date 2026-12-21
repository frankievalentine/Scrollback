//! Keeping track of whether a newer Scrollback is out. With the setting on,
//! the app asks once at launch and then once a day; the About page can also
//! ask straight away. Every window follows the answer through the `Updates`
//! global.

use crate::settings::Settings;
use gpui::{App, Global};
use scrollback_core::updates::{self, Release};
use std::time::Duration;

/// How long after launch the first check waits, so it never competes with
/// opening the window and refreshing the index.
const FIRST_CHECK: Duration = Duration::from_secs(20);
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// What the last check found.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Check {
    /// Not asked yet.
    #[default]
    NotYet,
    Checking,
    /// This is the latest version.
    UpToDate,
    Available(Release),
    /// The check could not be made, and why.
    Failed(String),
}

#[derive(Default)]
pub struct Updates(pub Check);

impl Global for Updates {}

/// A newer release, once a check has found one.
pub fn available(cx: &App) -> Option<Release> {
    match &cx.global::<Updates>().0 {
        Check::Available(release) => Some(release.clone()),
        _ => None,
    }
}

pub fn install(cx: &mut App) {
    // Development aids: `SCROLLBACK_DEV_UPDATE=0.1.9` acts as if that
    // version were out, without asking GitHub; `SCROLLBACK_DEV_UPDATE=now`
    // asks GitHub at launch.
    let dev = std::env::var("SCROLLBACK_DEV_UPDATE").ok();
    if dev.as_deref() == Some("now") {
        cx.set_global(Updates::default());
        check(cx);
        return;
    }
    if let Some(version) = dev {
        cx.set_global(Updates(Check::Available(Release {
            version,
            url: updates::RELEASES_PAGE.to_string(),
        })));
        return;
    }
    cx.set_global(Updates::default());
    cx.spawn(async move |cx| {
        let mut wait = FIRST_CHECK;
        loop {
            cx.background_executor().timer(wait).await;
            wait = EVERY;
            let wanted = cx.update(|cx| cx.global::<Settings>().0.check_for_updates);
            if wanted {
                cx.update(check);
            }
        }
    })
    .detach();
}

/// Ask GitHub now. A check already under way is left to finish.
pub fn check(cx: &mut App) {
    if cx.global::<Updates>().0 == Check::Checking {
        return;
    }
    // A release already found stays on show while it is asked again.
    if available(cx).is_none() {
        cx.set_global(Updates(Check::Checking));
    }
    let asking = cx.background_executor().spawn(async { updates::latest() });
    cx.spawn(async move |cx| {
        let found = match asking.await {
            Ok(release) if updates::is_newer(&release.version, updates::CURRENT) => {
                Check::Available(release)
            }
            Ok(_) => Check::UpToDate,
            Err(err) => Check::Failed(format!("{err:#}")),
        };
        cx.update(|cx| {
            // A failed check keeps a release found earlier.
            if matches!(found, Check::Failed(_)) && available(cx).is_some() {
                return;
            }
            cx.set_global(Updates(found));
        });
    })
    .detach();
}
