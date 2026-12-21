//! Whether a newer version of Scrollback is out. The answer comes from the
//! project's latest release on GitHub; the request carries nothing but the
//! version asking.

use anyhow::{Context, Result};
use serde_json::Value;
use std::time::Duration;

/// Where people download a release.
pub const RELEASES_PAGE: &str = "https://github.com/frankievalentine/Scrollback/releases/latest";

const LATEST: &str = "https://api.github.com/repos/frankievalentine/Scrollback/releases/latest";

/// This build's version.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// A published release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// The version, without the tag's leading `v`.
    pub version: String,
    /// The release's page, to download it from.
    pub url: String,
}

/// The newest published release. Drafts and pre-releases are never it.
pub fn latest() -> Result<Release> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .user_agent(format!("Scrollback/{CURRENT}"))
        .build()
        .into();
    let mut response = agent
        .get(LATEST)
        .header("Accept", "application/vnd.github+json")
        .call()
        .context("asking GitHub for the latest release")?;
    let reply: Value = response.body_mut().read_json().context("reading GitHub's reply")?;
    let tag = reply["tag_name"].as_str().context("GitHub's reply has no version")?;
    Ok(Release {
        version: tag.trim_start_matches('v').to_string(),
        url: reply["html_url"].as_str().unwrap_or(RELEASES_PAGE).to_string(),
    })
}

/// Whether `candidate` is a later version than `current`, comparing the
/// numbers of `major.minor.patch` in turn. Anything that does not read as a
/// version is never newer.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parts(candidate), parts(current)) {
        (Some(candidate), Some(current)) => candidate > current,
        _ => false,
    }
}

fn parts(version: &str) -> Option<(u64, u64, u64)> {
    // A pre-release or build suffix does not count.
    let core = version.trim().trim_start_matches('v').split(['-', '+']).next()?;
    let mut numbers = core.split('.').map(|n| n.parse::<u64>().ok());
    let major = numbers.next()??;
    let minor = numbers.next().unwrap_or(Some(0))?;
    let patch = numbers.next().unwrap_or(Some(0))?;
    Some((major, minor, patch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_versions_are_newer() {
        assert!(is_newer("0.1.4", "0.1.3"));
        assert!(is_newer("v0.2.0", "0.1.9"));
        assert!(is_newer("0.1.10", "0.1.9"));
        assert!(is_newer("1.0", "0.9.9"));
    }

    #[test]
    fn the_same_or_older_is_not() {
        assert!(!is_newer("0.1.3", "0.1.3"));
        assert!(!is_newer("v0.1.3", "0.1.3"));
        assert!(!is_newer("0.1.2", "0.1.3"));
        assert!(!is_newer("0.1.3-beta", "0.1.3"));
    }

    #[test]
    fn nonsense_is_never_newer() {
        assert!(!is_newer("latest", "0.1.3"));
        assert!(!is_newer("", "0.1.3"));
    }
}

#[cfg(test)]
mod network {
    /// Asks GitHub for real: `cargo test -p scrollback-core -- --ignored latest`.
    #[test]
    #[ignore]
    fn latest_release() {
        let release = super::latest().expect("GitHub answers");
        println!("{release:?}");
        assert!(!release.version.is_empty());
    }
}
