//! `carrick-sign`: makes the key that release installers are signed with, and
//! signs them. Carrick installs an update only if its signature checks out
//! against the public key built into it (`carrick-core/src/update-key.pub`).
//!
//! ```text
//! carrick-sign keygen [--key FILE]             once: makes the private key
//! carrick-sign sign INSTALLER [--key FILE]     writes INSTALLER.sig
//! carrick-sign public [--key FILE]             prints the public key
//! ```
//!
//! The private key is `%USERPROFILE%\Carrick-keys\carrick-update.key` unless
//! `--key` or `CARRICK_SIGN_KEY` says otherwise. It must stay out of the
//! repository and out of any synced folder; losing it means the copies
//! already installed can no longer update themselves.

use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use carrick_core::update;
use semver::Version;

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let key = match args.iter().position(|a| a == "--key") {
        Some(i) => {
            ensure!(i + 1 < args.len(), "--key needs a file");
            let file = PathBuf::from(args.remove(i + 1));
            args.remove(i);
            file
        }
        None => default_key()?,
    };
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["keygen"] => keygen(&key),
        ["sign", installer] => sign(&key, Path::new(installer)),
        ["public"] => {
            println!("{}", update::public_key_of(&read_key(&key)?));
            Ok(())
        }
        _ => bail!("usage: carrick-sign keygen | sign INSTALLER | public   [--key FILE]"),
    }
}

fn default_key() -> Result<PathBuf> {
    if let Some(file) = std::env::var_os("CARRICK_SIGN_KEY").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(file));
    }
    let profile = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).context("no home folder")?;
    Ok(Path::new(&profile).join("Carrick-keys").join("carrick-update.key"))
}

fn keygen(key: &Path) -> Result<()> {
    ensure!(!key.exists(), "{} already exists: a new key would stop the installed copies from updating", key.display());
    use rand::RngExt;
    let secret: [u8; 32] = rand::rng().random();
    if let Some(dir) = key.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    std::fs::write(key, hex::encode(secret)).with_context(|| format!("write {}", key.display()))?;
    println!("Private key: {}  (keep a copy somewhere safe; never in the repository)", key.display());
    println!("Public key, for crates/carrick-core/src/update-key.pub:");
    println!("{}", update::public_key_of(&secret));
    Ok(())
}

fn read_key(key: &Path) -> Result<[u8; 32]> {
    let text = std::fs::read_to_string(key).with_context(|| format!("read the private key {}", key.display()))?;
    hex::decode(text.trim())
        .ok()
        .and_then(|b| b.try_into().ok())
        .with_context(|| format!("{} is not a Carrick signing key", key.display()))
}

/// The version is read from the installer's name, `carrick-<version>-setup.exe`,
/// which is also what Carrick looks for in a release.
fn sign(key: &Path, installer: &Path) -> Result<()> {
    let name = installer.file_name().and_then(|n| n.to_str()).context("the installer has no name")?;
    let version = name
        .strip_prefix("carrick-")
        .and_then(|n| n.strip_suffix("-setup.exe"))
        .and_then(|v| Version::parse(v).ok())
        .with_context(|| format!("{name} is not named carrick-<version>-setup.exe"))?;
    let bytes = std::fs::read(installer).with_context(|| format!("read {}", installer.display()))?;
    let signature = update::sign(&read_key(key)?, &version, &bytes);
    // The key must be the one Carrick trusts, or the signature is useless.
    update::verify(&version, &bytes, &signature)
        .context("this key is not the one built into Carrick (update-key.pub); nothing was written")?;
    let out = PathBuf::from(format!("{}.sig", installer.display()));
    std::fs::write(&out, &signature).with_context(|| format!("write {}", out.display()))?;
    println!("Signed {name} as version {version}: {}", out.display());
    Ok(())
}
