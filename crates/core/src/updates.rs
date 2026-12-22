//! Updates: finding a newer release of Scrollback on GitHub, downloading it,
//! checking it, and putting it in place of the running copy.
//!
//! Each release carries a `SHA256SUMS` file listing its packages; a download
//! is only installed if it matches. Where Scrollback cannot replace itself
//! (a .deb install, or a copy somewhere it cannot write), it says a release
//! is out and links to it instead.
//!
//! Asking for the latest release carries nothing but the version asking.

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Where people download a release.
pub const RELEASES_PAGE: &str = "https://github.com/frankievalentine/Scrollback/releases/latest";

const LATEST: &str = "https://api.github.com/repos/frankievalentine/Scrollback/releases/latest";

/// The file in a release that lists its packages' checksums.
const SUMS: &str = "SHA256SUMS";

/// This build's version.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// A published release.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Release {
    /// The version, without the tag's leading `v`.
    pub version: String,
    /// The release's page, to download it from by hand.
    pub url: String,
    /// The package for this system, when there is one.
    pub package: Option<Package>,
    /// Where its checksums are, when it has them.
    pub sums: Option<String>,
}

/// One of a release's files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    pub url: String,
    pub size: u64,
}

impl Release {
    /// Why this copy cannot install the release by itself, or `None` when it
    /// can.
    pub fn by_hand(&self) -> Option<String> {
        if let Method::Manual(why) = method() {
            return Some(why);
        }
        if self.package.is_none() || self.sums.is_none() {
            return Some("this release has no package Scrollback can install".into());
        }
        // Installed before, and still the old version: doing it again would
        // only go round in circles.
        if std::fs::read_to_string(tried_path()).is_ok_and(|tried| tried.trim() == self.version) {
            return Some("installing it did not work last time".into());
        }
        None
    }
}

/// Notes the version last installed, kept beside the index.
fn tried_path() -> PathBuf {
    crate::data_dir().join("update-installed")
}

#[derive(Deserialize)]
struct Reply {
    tag_name: String,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// Development aid: `SCROLLBACK_UPDATE_URL` asks a server on this machine
/// about releases instead of GitHub. Anywhere else is ignored.
pub fn test_server() -> Option<String> {
    let url = std::env::var("SCROLLBACK_UPDATE_URL").ok()?;
    ["http://127.0.0.1:", "http://localhost:"].iter().any(|start| url.starts_with(start)).then_some(url)
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .user_agent(format!("Scrollback/{CURRENT}"))
        .build()
        .into()
}

/// The newest published release. Drafts and pre-releases are never it.
pub fn latest() -> Result<Release> {
    let mut response = agent(Duration::from_secs(15))
        .get(test_server().as_deref().unwrap_or(LATEST))
        .header("Accept", "application/vnd.github+json")
        .call()
        .context("asking GitHub for the latest release")?;
    let reply: Reply = response.body_mut().read_json().context("reading GitHub's reply")?;
    Ok(release(reply, package_name))
}

fn release(reply: Reply, package_name: impl Fn(&str) -> Option<String>) -> Release {
    let version = reply.tag_name.trim_start_matches('v').to_string();
    let find = |name: &str| reply.assets.iter().find(|asset| asset.name == name);
    Release {
        package: package_name(&version).as_deref().and_then(find).map(|asset| Package {
            name: asset.name.clone(),
            url: asset.browser_download_url.clone(),
            size: asset.size,
        }),
        sums: find(SUMS).map(|asset| asset.browser_download_url.clone()),
        url: reply.html_url.unwrap_or_else(|| RELEASES_PAGE.to_string()),
        version,
    }
}

/// The package a release offers for this system.
fn package_name(version: &str) -> Option<String> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", _) => Some(format!("scrollback-{version}-macos.zip")),
        ("windows", "x86_64") => Some(format!("scrollback-{version}-windows-x64-setup.exe")),
        ("linux", "x86_64") => Some(format!("scrollback-{version}-linux-x86_64.tar.gz")),
        _ => None,
    }
}

/// Where downloads are kept until they are installed.
fn downloads() -> PathBuf {
    crate::data_dir().join("updates")
}

/// Throw away downloads that are no longer needed.
pub fn tidy() {
    let _ = std::fs::remove_dir_all(downloads());
}

/// Download a release's package and check it against the release's
/// checksums. One already downloaded and still whole is used again.
/// Returns the file.
pub fn download(release: &Release) -> Result<PathBuf> {
    let package = release.package.as_ref().ok_or_else(|| anyhow!("no package for this system"))?;
    let sums = release.sums.as_ref().ok_or_else(|| anyhow!("the release lists no checksums"))?;
    let agent = agent(Duration::from_secs(30 * 60));
    let sums = agent.get(sums).call().context("downloading the checksums")?.body_mut().read_to_string()?;
    let expected = expected_sum(&sums, &package.name)
        .ok_or_else(|| anyhow!("{} is not in the release's checksums", package.name))?;

    let path = downloads().join(&package.name);
    let have = std::fs::File::open(&path).ok().and_then(|file| copy_and_sum(file, std::io::sink()).ok());
    if have.as_ref() == Some(&expected) {
        return Ok(path);
    }
    // Earlier downloads are of no more use.
    tidy();
    std::fs::create_dir_all(downloads())?;
    let mut response = agent.get(&package.url).call().context("downloading the update")?;
    let body = response.body_mut().with_config().limit(1024 * 1024 * 1024).reader();
    let got = copy_and_sum(body, std::fs::File::create(&path)?);
    if got.as_ref().ok() != Some(&expected) {
        let _ = std::fs::remove_file(&path);
        got.context("downloading the update")?;
        bail!("the download does not match the release's checksum, so it was not kept");
    }
    Ok(path)
}

/// The checksum listed for `name`, in the form `sha256sum` writes.
fn expected_sum(sums: &str, name: &str) -> Option<String> {
    sums.lines()
        .filter_map(|line| line.split_once(char::is_whitespace))
        .find(|(_, listed)| listed.trim().trim_start_matches('*') == name)
        .map(|(sum, _)| sum.trim().to_lowercase())
}

/// Copy everything from one to the other, and give its SHA-256.
fn copy_and_sum(mut from: impl Read, mut to: impl Write) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = from.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        to.write_all(&buffer[..read])?;
    }
    to.flush()?;
    Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

/// How this copy of Scrollback can be updated.
#[derive(Debug, Clone, PartialEq)]
pub enum Method {
    /// macOS: replace this app bundle.
    Replace(PathBuf),
    /// Windows: run the release's installer.
    Installer,
    /// Linux: unpack the tarball over this prefix, such as `~/.local`.
    Prefix(PathBuf),
    /// By hand, for this reason.
    Manual(String),
}

/// How the running copy can be updated, from where it is.
pub fn method() -> Method {
    match std::env::current_exe().and_then(|exe| exe.canonicalize()) {
        Ok(exe) if cfg!(target_os = "macos") => method_mac(&exe),
        Ok(exe) if cfg!(windows) => method_windows(&exe),
        Ok(exe) => method_linux(&exe),
        Err(_) => Method::Manual("Scrollback cannot tell where it is running from".into()),
    }
}

/// From `…/Scrollback.app/Contents/MacOS/scrollback`.
fn method_mac(exe: &Path) -> Method {
    let Some(bundle) = exe.ancestors().nth(3).filter(|bundle| bundle.extension().is_some_and(|e| e == "app")) else {
        return Method::Manual("it is not running from an app".into());
    };
    // macOS runs an app that has not been moved since it was downloaded
    // from a hidden, read-only copy.
    if bundle.components().any(|part| part.as_os_str() == "AppTranslocation") {
        return Method::Manual("it has to be moved to Applications first".into());
    }
    match bundle.parent() {
        Some(folder) if writable(folder) => Method::Replace(bundle.to_path_buf()),
        _ => Method::Manual("it is in a folder it cannot change".into()),
    }
}

/// The installer registers an uninstaller beside the program; a copy from
/// the zip has none.
fn method_windows(exe: &Path) -> Method {
    if exe.parent().is_some_and(|dir| dir.join("unins000.exe").is_file()) {
        Method::Installer
    } else {
        Method::Manual("it did not come from the installer".into())
    }
}

/// From `…/bin/scrollback-app`, where `install.sh` puts it.
fn method_linux(exe: &Path) -> Method {
    match exe.parent().filter(|bin| bin.ends_with("bin")).and_then(Path::parent) {
        Some(prefix) if prefix.starts_with("/usr") && !prefix.starts_with("/usr/local") => {
            Method::Manual("it was installed as a system package".into())
        }
        Some(prefix) if writable(&prefix.join("bin")) => Method::Prefix(prefix.to_path_buf()),
        Some(_) => Method::Manual("it is in a folder it cannot change".into()),
        None => Method::Manual("it did not come from install.sh".into()),
    }
}

fn writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".scrollback-write-test-{}", std::process::id()));
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// Put a downloaded release in place, and arrange for Scrollback to start
/// again once this copy has quit. The caller quits straight after.
pub fn install(release: &Release, package: &Path) -> Result<()> {
    let _ = std::fs::write(tried_path(), &release.version);
    let done = match method() {
        Method::Replace(bundle) => install_mac(release, package, &bundle),
        // The installer closes this copy, replaces it, and opens the new
        // one because of `/REOPEN`, which is Scrollback's own.
        Method::Installer => Command::new(package)
            .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CLOSEAPPLICATIONS", "/REOPEN=1"])
            .spawn()
            .map(drop)
            .context("starting the installer"),
        Method::Prefix(prefix) => install_linux(package, &prefix),
        Method::Manual(why) => Err(anyhow!(why)),
    };
    // One that failed here changed nothing, so it can be tried again.
    if done.is_err() {
        let _ = std::fs::remove_file(tried_path());
    }
    done
}

fn install_mac(release: &Release, package: &Path, bundle: &Path) -> Result<()> {
    let unpacked = downloads().join("unpacked");
    let _ = std::fs::remove_dir_all(&unpacked);
    std::fs::create_dir_all(&unpacked)?;
    run(Command::new("/usr/bin/ditto").arg("-x").arg("-k").arg(package).arg(&unpacked), "unpacking the update")?;
    let fresh = unpacked.join("Scrollback.app");
    if !fresh.is_dir() {
        bail!("the update holds no Scrollback.app");
    }
    // It must be the version it says it is, and whole.
    let output = Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", "Print :CFBundleShortVersionString"])
        .arg(fresh.join("Contents/Info.plist"))
        .output()?;
    let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if version != release.version {
        bail!("the update says it is version {version:?}, not {}", release.version);
    }
    run(
        Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(&fresh),
        "checking the update's signature",
    )?;

    // Swap the bundles: the old one aside, the new one in, the old one gone.
    let parent = bundle.parent().ok_or_else(|| anyhow!("the app has no folder"))?;
    let aside = parent.join(format!(".Scrollback-{}.app", std::process::id()));
    std::fs::rename(bundle, &aside).context("moving the old version aside")?;
    let placed = std::fs::rename(&fresh, bundle).or_else(|_| {
        // A different disk: copy it instead.
        run(Command::new("/usr/bin/ditto").arg(&fresh).arg(bundle), "copying the update into place")
    });
    if let Err(err) = placed {
        let _ = std::fs::rename(&aside, bundle);
        return Err(err.context("putting the update in place"));
    }
    let _ = std::fs::remove_dir_all(&aside);
    let _ = std::fs::remove_dir_all(&unpacked);
    let _ = std::fs::remove_file(package);
    let mut open = Command::new("/usr/bin/open");
    // Development aid: `open` starts an app without this copy's environment,
    // so against a test server the test's own settings are passed along.
    if test_server().is_some() {
        open.arg("-n").arg("-g");
        for (name, value) in std::env::vars().filter(|(name, _)| name.starts_with("SCROLLBACK_")) {
            open.arg("--env").arg(format!("{name}={value}"));
        }
    }
    reopen_after_exit(open.arg(bundle))
}

fn install_linux(package: &Path, prefix: &Path) -> Result<()> {
    let unpacked = downloads().join("unpacked");
    let _ = std::fs::remove_dir_all(&unpacked);
    std::fs::create_dir_all(&unpacked)?;
    run(Command::new("tar").arg("-xzf").arg(package).arg("-C").arg(&unpacked), "unpacking the update")?;
    let script = std::fs::read_dir(&unpacked)?
        .flatten()
        .map(|entry| entry.path().join("install.sh"))
        .chain([unpacked.join("install.sh")])
        .find(|path| path.is_file())
        .ok_or_else(|| anyhow!("the update holds no install.sh"))?;
    run(Command::new("sh").arg(&script).env("PREFIX", prefix), "installing the update")?;
    let _ = std::fs::remove_dir_all(&unpacked);
    let _ = std::fs::remove_file(package);
    reopen_after_exit(&mut Command::new(prefix.join("bin/scrollback-app")))
}

fn run(command: &mut Command, doing: &str) -> Result<()> {
    let output = command.output().with_context(|| doing.to_string())?;
    if !output.status.success() {
        let why = String::from_utf8_lossy(&output.stderr);
        bail!("{doing} failed: {}", why.trim());
    }
    Ok(())
}

/// Start `command` once this process has exited, from a small shell that
/// waits for it.
fn reopen_after_exit(command: &mut Command) -> Result<()> {
    let program = command.get_program().to_string_lossy().into_owned();
    let args: Vec<String> = command.get_args().map(|arg| arg.to_string_lossy().into_owned()).collect();
    let script = r#"pid="$1"; shift; while kill -0 "$pid" 2>/dev/null; do sleep 0.2; done; exec "$@""#;
    Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .arg("sh")
        .arg(std::process::id().to_string())
        .arg(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("arranging to start again")?;
    Ok(())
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
    fn a_release_offers_this_systems_package() {
        let reply: Reply = serde_json::from_str(
            r#"{"tag_name": "v0.3.0", "html_url": "https://example.test/v0.3.0", "assets": [
                {"name": "scrollback-0.3.0-other.zip", "browser_download_url": "https://example.test/other", "size": 1},
                {"name": "scrollback-0.3.0-mine.zip", "browser_download_url": "https://example.test/mine", "size": 2},
                {"name": "SHA256SUMS", "browser_download_url": "https://example.test/sums", "size": 3}]}"#,
        )
        .unwrap();
        let found = release(reply, |version| Some(format!("scrollback-{version}-mine.zip")));
        assert_eq!(found.version, "0.3.0");
        assert_eq!(found.package.unwrap().url, "https://example.test/mine");
        assert_eq!(found.sums.as_deref(), Some("https://example.test/sums"));

        // Releases before the updater have no checksums.
        let reply: Reply = serde_json::from_str(r#"{"tag_name": "v0.2.2"}"#).unwrap();
        let found = release(reply, |_| Some("x".into()));
        assert_eq!((found.package, found.sums), (None, None));
        assert_eq!(found.url, RELEASES_PAGE);
    }

    #[test]
    fn checksums_are_found_by_whole_name() {
        let sums = "AA11  scrollback-0.3.0-windows-x64.zip\nbb22 *scrollback-0.3.0-macos.zip\n";
        assert_eq!(expected_sum(sums, "scrollback-0.3.0-macos.zip").as_deref(), Some("bb22"));
        assert_eq!(expected_sum(sums, "scrollback-0.3.0-windows-x64.zip").as_deref(), Some("aa11"));
        assert_eq!(expected_sum(sums, "macos.zip"), None);
        let mut copied = Vec::new();
        assert_eq!(
            copy_and_sum(&b"abc"[..], &mut copied).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(copied, b"abc");
    }

    #[test]
    fn where_a_copy_is_decides_how_it_updates() {
        let root = std::env::temp_dir().join(format!("scrollback-method-{}", std::process::id()));
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let app = root.join("Scrollback.app");
        assert_eq!(method_mac(&app.join("Contents/MacOS/scrollback")), Method::Replace(app));
        assert_eq!(method_linux(&root.join("bin/scrollback-app")), Method::Prefix(root.clone()));

        let by_hand = |method| matches!(method, Method::Manual(_));
        assert!(by_hand(method_mac(Path::new("/x/target/release/scrollback-app"))));
        assert!(by_hand(method_mac(&root.join("AppTranslocation/1/d/Scrollback.app/Contents/MacOS/scrollback"))));
        assert!(by_hand(method_linux(Path::new("/usr/bin/scrollback-app"))));
        assert!(by_hand(method_linux(&root.join("scrollback-app"))));
        assert!(by_hand(method_windows(&root.join("scrollback-app.exe"))));
        std::fs::write(root.join("unins000.exe"), b"").unwrap();
        assert_eq!(method_windows(&root.join("scrollback-app.exe")), Method::Installer);
        std::fs::remove_dir_all(&root).unwrap();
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
