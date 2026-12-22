//! Keeping Scrollback up to date. With the setting on, the app asks once at
//! launch and then once a day whether a newer version is out, and downloads
//! it; the About page and the menu can also ask straight away. Installing
//! waits for "Restart to update". Where this copy cannot replace itself, the
//! release is only pointed out. Every window follows along through the
//! `Updates` global.

use crate::settings::Settings;
use gpui::{App, Global};
use scrollback_core::updates::{self, Release};
use std::path::PathBuf;
use std::time::Duration;

/// How long after launch the first check waits, so it never competes with
/// opening the window and refreshing the index.
const FIRST_CHECK: Duration = Duration::from_secs(20);
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// Where updating stands.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Update {
    /// Not asked yet.
    #[default]
    NotYet,
    Checking,
    /// This is the latest version.
    UpToDate,
    /// The check could not be made, and why.
    Failed(String),
    /// A newer release, to be fetched by hand for the reason given.
    ByHand(Release, String),
    Downloading(Release),
    /// Downloaded and checked, waiting to be installed.
    Ready(Release, PathBuf),
    Installing(Release),
}

impl Update {
    /// The newer release, once a check has found one.
    pub fn release(&self) -> Option<&Release> {
        match self {
            Update::ByHand(release, _)
            | Update::Downloading(release)
            | Update::Ready(release, _)
            | Update::Installing(release) => Some(release),
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct Updates(pub Update);

impl Global for Updates {}

fn set(cx: &mut App, update: Update) {
    cx.set_global(Updates(update));
}

pub fn install(cx: &mut App) {
    cx.set_global(Updates::default());
    // Development aid: `SCROLLBACK_DEV_UPDATE=ready:0.9.0` shows how it looks
    // when that version is ready, without asking GitHub; also `checking`,
    // `latest`, `failed`, `hand:`, `downloading:` and `installing:`.
    // `SCROLLBACK_DEV_UPDATE=now` asks at launch.
    if let Ok(dev) = std::env::var("SCROLLBACK_DEV_UPDATE") {
        let (state, version) = dev.split_once(':').unwrap_or((&dev, ""));
        let release = Release {
            version: version.to_string(),
            url: updates::RELEASES_PAGE.to_string(),
            ..Release::default()
        };
        match state {
            "checking" => set(cx, Update::Checking),
            "latest" => set(cx, Update::UpToDate),
            "failed" => set(cx, Update::Failed("asking GitHub for the latest release".into())),
            "hand" => set(cx, Update::ByHand(release, "it was installed as a system package".into())),
            "downloading" => set(cx, Update::Downloading(release)),
            "ready" => set(cx, Update::Ready(release, PathBuf::new())),
            "installing" => set(cx, Update::Installing(release)),
            _ => check(cx),
        }
        return;
    }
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

/// Ask GitHub now, and download what it finds. A check, download or install
/// already under way is left to finish.
pub fn check(cx: &mut App) {
    let before = cx.global::<Updates>().0.clone();
    if matches!(before, Update::Checking | Update::Downloading(_) | Update::Installing(_)) {
        return;
    }
    // A release already found stays on show while it is asked again.
    if before.release().is_none() {
        set(cx, Update::Checking);
    }
    let asking = cx.background_executor().spawn(async {
        let release = updates::latest()?;
        if !updates::is_newer(&release.version, updates::CURRENT) {
            updates::tidy();
            return anyhow::Ok(None);
        }
        let by_hand = release.by_hand();
        Ok(Some((release, by_hand)))
    });
    cx.spawn(async move |cx| {
        let found = asking.await;
        cx.update(|cx| {
            // Restarting was chosen while GitHub was being asked.
            if matches!(cx.global::<Updates>().0, Update::Installing(_)) {
                return;
            }
            match found {
                Ok(None) => set(cx, Update::UpToDate),
                // Ready already, and still the newest.
                Ok(Some((release, _))) if matches!(&before, Update::Ready(ready, _) if ready.version == release.version) => {}
                Ok(Some((release, None))) => download(release, cx),
                Ok(Some((release, Some(why)))) => set(cx, Update::ByHand(release, why)),
                // A failed check keeps a release found earlier.
                Err(_) if before.release().is_some() => {}
                Err(err) => set(cx, Update::Failed(format!("{err:#}"))),
            }
        });
    })
    .detach();
}

fn download(release: Release, cx: &mut App) {
    set(cx, Update::Downloading(release.clone()));
    let wanted = release.clone();
    let fetching = cx.background_executor().spawn(async move { updates::download(&wanted) });
    cx.spawn(async move |cx| {
        let file = fetching.await;
        cx.update(|cx| {
            set(
                cx,
                match file {
                    Ok(path) => Update::Ready(release, path),
                    Err(err) => Update::ByHand(release, format!("{err:#}")),
                },
            );
            // Development aid: install as soon as it is ready, against a
            // test server only.
            let ready = matches!(cx.global::<Updates>().0, Update::Ready(..));
            if ready && updates::test_server().is_some() && std::env::var_os("SCROLLBACK_DEV_UPDATE_INSTALL").is_some() {
                act(cx);
            }
        });
    })
    .detach();
}

/// Take the next step with a newer release: install it and start again when
/// it is ready, or open its page when it has to be fetched by hand.
pub fn act(cx: &mut App) {
    match cx.global::<Updates>().0.clone() {
        Update::ByHand(release, _) => cx.open_url(&release.url),
        Update::Ready(release, path) => {
            set(cx, Update::Installing(release.clone()));
            let wanted = release.clone();
            let installing = cx.background_executor().spawn(async move { updates::install(&wanted, &path) });
            cx.spawn(async move |cx| {
                let done = installing.await;
                cx.update(|cx| match done {
                    Ok(()) => cx.quit(),
                    Err(err) => set(cx, Update::ByHand(release, format!("{err:#}"))),
                });
            })
            .detach();
        }
        _ => {}
    }
}
