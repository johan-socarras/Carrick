//! Updating Carrick from its GitHub releases, only when the person chooses to.
//!
//! The newest release is asked of GitHub. If it is newer than this program,
//! the person is told; nothing is downloaded until they choose to update.
//! Then its installer and the installer's signature are downloaded, and the
//! signature is checked against the public key built into this program.
//! Only the person who holds the matching private key can sign a release,
//! so an installer put on GitHub by anyone else is never run, even if the
//! GitHub account were taken over.
//!
//! What is signed binds the installer to its version, so an older signed
//! installer cannot be passed off as a newer one:
//! `carrick-update-v1\n<version>\n<BLAKE3 of the installer, hex>`.
//!
//! Installing is only done on Windows, for a copy installed for the current
//! user, and only when no transfer is running on this computer: the window
//! waits for that, starts the installer silently and closes; the installer
//! opens the window again when it is done.
//!
//! Before installing, the signed installer of the version being left is
//! downloaded from its own release, checked the same way and kept, so the
//! person can go back to it ([`keep_previous`], [`go_back`]).

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{anyhow, bail, ensure, Context, Result};
use ed25519_dalek::{Signature, VerifyingKey};
use semver::Version;
use serde::Deserialize;

use crate::home::Home;

/// Where the releases are.
pub const REPOSITORY: &str = "johan-socarras/Carrick";

/// The public key that release installers are signed with, as hex.
/// The private key never leaves its holder's computer.
const PUBLIC_KEY: &str = include_str!("update-key.pub");

/// What the signature covers, before the version and the hash.
const CONTEXT: &str = "carrick-update-v1";

/// How often a window that stays open looks for a new version.
pub const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// The biggest installer that is downloaded; a real one is about 21 MB.
const MAX_INSTALLER: u64 = 512 * 1024 * 1024;

/// A newer version on GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// The release page, to show a person.
    pub page: String,
    /// The Windows installer and its signature, when the release has them.
    pub installer: Option<(Asset, Asset)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
}

/// This program's version.
pub fn current() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("the package version is semver")
}

/// The message signed for an installer of `version` whose BLAKE3 is `hash`.
fn message(version: &Version, hash: &blake3::Hash) -> String {
    format!("{CONTEXT}\n{version}\n{}", hash.to_hex())
}

/// Signs an installer: used by the release tool, never by Carrick itself.
pub fn sign(secret: &[u8; 32], version: &Version, installer: &[u8]) -> String {
    use ed25519_dalek::Signer;
    let key = ed25519_dalek::SigningKey::from_bytes(secret);
    let signature = key.sign(message(version, &blake3::hash(installer)).as_bytes());
    hex::encode(signature.to_bytes())
}

/// The public key that goes with a private one, as hex.
pub fn public_key_of(secret: &[u8; 32]) -> String {
    hex::encode(ed25519_dalek::SigningKey::from_bytes(secret).verifying_key().to_bytes())
}

/// Checks that `signature` (hex) was made with the private key of `public`
/// (hex) for this installer of this version.
pub fn verify_with(public: &str, version: &Version, installer: &[u8], signature: &str) -> Result<()> {
    let public: [u8; 32] = hex::decode(public.trim())
        .ok()
        .and_then(|b| b.try_into().ok())
        .context("the update key built into Carrick is not valid")?;
    let public = VerifyingKey::from_bytes(&public).map_err(|_| anyhow!("the update key built into Carrick is not valid"))?;
    let signature: [u8; 64] = hex::decode(signature.trim())
        .ok()
        .and_then(|b| b.try_into().ok())
        .context("the signature of the update is not one")?;
    public
        .verify_strict(message(version, &blake3::hash(installer)).as_bytes(), &Signature::from_bytes(&signature))
        .map_err(|_| anyhow!("the update is not signed by the author of Carrick: it was not installed"))
}

/// [`verify_with`] the key built into this program.
pub fn verify(version: &Version, installer: &[u8], signature: &str) -> Result<()> {
    verify_with(PUBLIC_KEY, version, installer, signature)
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
}

/// What a release offers: its version, page and signed installer.
fn offer(release: GitHubRelease) -> Option<Release> {
    if release.draft || release.prerelease {
        return None;
    }
    let version = Version::parse(release.tag_name.trim_start_matches('v')).ok()?;
    let find = |name: String| {
        release
            .assets
            .iter()
            .find(|a| a.name == name)
            .map(|a| Asset { name: a.name.clone(), url: a.browser_download_url.clone() })
    };
    let setup = format!("carrick-{version}-setup.exe");
    let installer = find(setup.clone()).zip(find(format!("{setup}.sig")));
    Some(Release { version, page: release.html_url, installer })
}

/// What a release offers, if it is newer than `current`.
fn newer(release: GitHubRelease, current: &Version) -> Option<Release> {
    offer(release).filter(|r| r.version > *current)
}

fn client(timeout: Duration) -> Result<reqwest::Client> {
    let tls = iroh_relay::tls::CaTlsConfig::embedded()
        .client_config(iroh_relay::tls::default_provider())
        .context("prepare TLS")?;
    reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .user_agent(concat!("carrick/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(20))
        .timeout(timeout)
        .build()
        .context("prepare the HTTP client")
}

/// Where a release is described: the newest one, or the one with `tag`.
/// `CARRICK_UPDATE_URL` names another place that answers the same way, to
/// test an update before it is published (its `…/latest` becomes
/// `…/tags/<tag>`, and `…/latest.json` becomes `…/tags/<tag>.json`); the
/// signature is checked all the same.
fn release_url(tag: Option<&str>) -> String {
    let latest = std::env::var("CARRICK_UPDATE_URL")
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| format!("https://api.github.com/repos/{REPOSITORY}/releases/latest"));
    match tag {
        None => latest,
        Some(tag) => {
            if let Some(base) = latest.strip_suffix("latest") {
                format!("{base}tags/{tag}")
            } else if let Some(base) = latest.strip_suffix("latest.json") {
                format!("{base}tags/{tag}.json")
            } else {
                format!("{}/tags/{tag}", latest.trim_end_matches('/'))
            }
        }
    }
}

async fn fetch(url: &str) -> Result<GitHubRelease> {
    let response = client(Duration::from_secs(60))?
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .context("could not reach GitHub")?;
    ensure!(response.status().is_success(), "GitHub answered {}", response.status());
    let body = response.bytes().await.context("read GitHub's answer")?;
    serde_json::from_slice(&body).context("GitHub's answer is not a release")
}

/// Asks GitHub for the newest release; `None` when this program is as new.
/// Only looks: nothing is downloaded.
pub async fn check() -> Result<Option<Release>> {
    Ok(newer(fetch(&release_url(None)).await?, &current()))
}

/// The release of this program's own version, to keep its installer.
async fn this_release() -> Result<Release> {
    let now = current();
    let release = offer(fetch(&release_url(Some(&format!("v{now}")))).await?)
        .with_context(|| format!("Carrick {now} has no published release"))?;
    ensure!(release.version == now, "GitHub answered with another version");
    Ok(release)
}

/// Downloads a release's installer and its signature, checks the signature,
/// and returns where the installer is. Nothing unchecked is kept.
pub async fn download(release: &Release, dir: &Path) -> Result<PathBuf> {
    let (setup, sig) = release.installer.as_ref().context("this release has no signed Windows installer")?;
    let http = client(Duration::from_secs(30 * 60))?;
    let signature = http
        .get(&sig.url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .context("could not download the signature")?
        .text()
        .await?;
    let response = http.get(&setup.url).send().await.and_then(|r| r.error_for_status()).context("could not download the update")?;
    if response.content_length().is_some_and(|n| n > MAX_INSTALLER) {
        bail!("the update is larger than an installer can be");
    }
    let installer = response.bytes().await.context("could not download the update")?;
    ensure!(installer.len() as u64 <= MAX_INSTALLER, "the update is larger than an installer can be");
    verify(&release.version, &installer, &signature)?;
    tokio::fs::create_dir_all(dir).await?;
    let path = dir.join(&setup.name);
    tokio::fs::write(&path, &installer).await.with_context(|| format!("write {}", path.display()))?;
    Ok(path)
}

/// Where downloaded updates go.
pub fn download_dir(home: &Home) -> PathBuf {
    home.root().join("updates")
}

/// Where the installer of the version before the last update is kept.
fn previous_dir(home: &Home) -> PathBuf {
    home.root().join("updates").join("previous")
}

/// The version that can be gone back to, and its checked installer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Previous {
    pub version: Version,
    pub installer: PathBuf,
}

/// The kept installer of an older version, if there is one. One of this
/// version or newer (after going back and updating again) does not count.
pub fn previous(home: &Home) -> Option<Previous> {
    let now = current();
    std::fs::read_dir(previous_dir(home))
        .ok()?
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let name = path.file_name()?.to_str()?;
            let version = Version::parse(name.strip_prefix("carrick-")?.strip_suffix("-setup.exe")?).ok()?;
            (version < now).then_some(Previous { version, installer: path })
        })
        .max_by(|a, b| a.version.cmp(&b.version))
}

/// Downloads the signed installer of this program's own version from its
/// release, checks it, and keeps it in place of any kept before, so the
/// person can go back after updating. Done just before installing a newer one.
pub async fn keep_previous(home: &Home) -> Result<Previous> {
    let release = this_release().await?;
    let installer = download(&release, &download_dir(home)).await?;
    let dir = previous_dir(home);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).with_context(|| format!("empty {}", dir.display()))?;
    }
    std::fs::create_dir_all(&dir)?;
    let kept = dir.join(installer.file_name().context("an installer has a name")?);
    std::fs::rename(&installer, &kept).with_context(|| format!("keep {}", kept.display()))?;
    Ok(Previous { version: release.version, installer: kept })
}

/// Installs the kept older version, as [`install`] does. Transfers and
/// settings stay as they are.
pub fn go_back(home: &Home, relaunch: bool) -> Result<Version> {
    let previous = previous(home).context("no earlier version is kept on this computer")?;
    install(&previous.installer, relaunch)?;
    Ok(previous.version)
}

/// Whether any transfer is running on this computer, in this program or in
/// another: an update waits for none to be.
pub fn transfers_running(home: &Home) -> bool {
    home.list().map(|records| records.iter().any(|r| home.is_running(&r.id))).unwrap_or(true)
}

/// Whether this copy of Carrick can install updates by itself: Windows, and
/// installed for this user (one installed for everyone needs an administrator).
pub fn can_install() -> bool {
    cfg!(windows)
        && std::env::current_exe()
            .ok()
            .zip(std::env::var_os("LOCALAPPDATA"))
            .is_some_and(|(exe, local)| exe.starts_with(Path::new(&local).join("Programs").join("Carrick")))
}

/// Starts the checked installer silently, for this user, and returns at once:
/// the caller must then close, so its files can be replaced. With `relaunch`
/// the installer opens the window again when it is done.
pub fn install(installer: &Path, relaunch: bool) -> Result<()> {
    ensure!(can_install(), "this copy of Carrick cannot update itself; install the new version by hand");
    let mut args = vec!["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CURRENTUSER"];
    if relaunch {
        args.push("/RELAUNCH=1");
    }
    std::process::Command::new(installer)
        .args(args)
        .spawn()
        .with_context(|| format!("could not start {}", installer.display()))?;
    Ok(())
}

/// Whether the window looks for new versions (when it opens and once a day);
/// it does unless turned off. Looking never downloads or installs anything.
pub fn enabled(home: &Home) -> bool {
    std::fs::read_to_string(setting_file(home)).map(|s| s.trim() != "off").unwrap_or(true)
}

pub fn set_enabled(home: &Home, on: bool) -> Result<()> {
    std::fs::write(setting_file(home), if on { "on" } else { "off" }).context("save the update setting")
}

fn setting_file(home: &Home) -> PathBuf {
    home.root().join("auto-update")
}

/// Whether a newer version found installs by itself, without waiting for
/// "Update now". Off unless the person turns it on. Since 0.4.1.
pub fn installs_by_itself(home: &Home) -> bool {
    std::fs::read_to_string(install_setting_file(home)).map(|s| s.trim() == "on").unwrap_or(false)
}

pub fn set_installs_by_itself(home: &Home, on: bool) -> Result<()> {
    std::fs::write(install_setting_file(home), if on { "on" } else { "off" }).context("save the update setting")
}

fn install_setting_file(home: &Home) -> PathBuf {
    home.root().join("install-updates")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: [u8; 32] = [42u8; 32];

    fn github(tag: &str, assets: &[&str]) -> GitHubRelease {
        GitHubRelease {
            tag_name: tag.into(),
            html_url: format!("https://github.com/{REPOSITORY}/releases/tag/{tag}"),
            draft: false,
            prerelease: false,
            assets: assets
                .iter()
                .map(|n| GitHubAsset { name: n.to_string(), browser_download_url: format!("https://example.test/{n}") })
                .collect(),
        }
    }

    #[test]
    fn only_a_newer_release_is_offered() {
        let now = Version::parse("0.3.0").unwrap();
        assert!(newer(github("v0.3.0", &[]), &now).is_none());
        assert!(newer(github("v0.2.9", &[]), &now).is_none());
        assert!(newer(github("not-a-version", &[]), &now).is_none());
        let mut pre = github("v0.4.0", &[]);
        pre.prerelease = true;
        assert!(newer(pre, &now).is_none());

        let r = newer(github("v0.3.1", &["carrick-0.3.1-setup.exe", "carrick-0.3.1-setup.exe.sig", "carrick_0.3.1-1_amd64.deb"]), &now).unwrap();
        assert_eq!(r.version, Version::parse("0.3.1").unwrap());
        let (setup, sig) = r.installer.unwrap();
        assert_eq!((setup.name.as_str(), sig.name.as_str()), ("carrick-0.3.1-setup.exe", "carrick-0.3.1-setup.exe.sig"));
        // Without a signature there is nothing to install.
        assert!(newer(github("v0.3.1", &["carrick-0.3.1-setup.exe"]), &now).unwrap().installer.is_none());
    }

    #[test]
    fn a_signature_holds_only_for_its_installer_its_version_and_its_key() {
        let public = public_key_of(&SECRET);
        let v = Version::parse("0.3.1").unwrap();
        let installer = b"an installer".as_slice();
        let signature = sign(&SECRET, &v, installer);
        verify_with(&public, &v, installer, &signature).unwrap();
        // Another installer, another version, another key, a damaged signature: no.
        assert!(verify_with(&public, &v, b"another installer", &signature).is_err());
        assert!(verify_with(&public, &Version::parse("0.3.2").unwrap(), installer, &signature).is_err());
        assert!(verify_with(&public_key_of(&[7u8; 32]), &v, installer, &signature).is_err());
        let mut damaged = signature.clone();
        damaged.replace_range(0..2, if &signature[0..2] == "00" { "11" } else { "00" });
        assert!(verify_with(&public, &v, installer, &damaged).is_err());
        assert!(verify_with(&public, &v, installer, "not hex").is_err());
    }

    #[test]
    fn the_built_in_key_is_a_key() {
        let public: [u8; 32] = hex::decode(PUBLIC_KEY.trim()).unwrap().try_into().unwrap();
        VerifyingKey::from_bytes(&public).unwrap();
    }

    #[test]
    fn a_release_is_described_at_its_tag_too() {
        std::env::remove_var("CARRICK_UPDATE_URL");
        assert_eq!(release_url(None), format!("https://api.github.com/repos/{REPOSITORY}/releases/latest"));
        assert_eq!(release_url(Some("v0.3.3")), format!("https://api.github.com/repos/{REPOSITORY}/releases/tags/v0.3.3"));
    }

    #[test]
    fn only_an_older_kept_installer_can_be_gone_back_to() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().to_path_buf()).unwrap();
        assert!(previous(&home).is_none());
        let kept = previous_dir(&home);
        std::fs::create_dir_all(&kept).unwrap();
        let older = Version::parse("0.1.0").unwrap();
        std::fs::write(kept.join(format!("carrick-{older}-setup.exe")), b"x").unwrap();
        std::fs::write(kept.join("something-else.exe"), b"x").unwrap();
        assert_eq!(previous(&home).unwrap().version, older);
        // After going back and updating again, the kept one is this version: not offered.
        std::fs::remove_file(kept.join(format!("carrick-{older}-setup.exe"))).unwrap();
        std::fs::write(kept.join(format!("carrick-{}-setup.exe", current())), b"x").unwrap();
        assert!(previous(&home).is_none());
        assert!(go_back(&home, false).is_err());
    }

    #[test]
    fn updating_is_on_until_turned_off() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().to_path_buf()).unwrap();
        assert!(enabled(&home));
        set_enabled(&home, false).unwrap();
        assert!(!enabled(&home));
        set_enabled(&home, true).unwrap();
        assert!(enabled(&home));
    }
}
