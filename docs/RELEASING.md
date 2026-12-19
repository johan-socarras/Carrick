# Releasing

How a new version of Carrick is made and published. A release is a tag
`vX.Y.Z` on GitHub with three files:

| File | What it is |
|---|---|
| `carrick-X.Y.Z-setup.exe` | The Windows installer, per user, without administrator rights. |
| `carrick-X.Y.Z-setup.exe.sig` | Its Ed25519 signature from the release key. |
| `carrick_X.Y.Z-1_amd64.deb` | The package for Ubuntu 24.04 and newer. |

Installed copies and the install scripts depend on these names, so two rules
hold for every release:

- **Every release carries the signed Windows installer.** Copies on Windows
  look at the latest release to offer an update, and `install.ps1` downloads
  the installer from it. A release without it breaks both.
- **Old releases are never deleted.** *Go back* in the window downloads the
  installer of the version being left from that version's own release.

## Before

- The CI is green on `main`: clippy and `cargo test` on Ubuntu and Windows.
- The manual checks in [testing.md](testing.md) that the changes touch have
  been run: the ones that need the Internet, a graphics adapter or two real
  networks are not in the CI.

## 1. Version and changelog

1. Set the new version in the root `Cargo.toml` (the crates take it from the
   workspace) and update `Cargo.lock` (`cargo build` does it).
2. In `CHANGELOG.md`, turn `[Unreleased]` into `[X.Y.Z] - YYYY-MM-DD`.
3. Commit as `Release X.Y.Z` and tag it `vX.Y.Z`.

## 2. Windows installer

On Windows, with Rust, Python 3 and [Inno Setup 6](https://jrsoftware.org/isinfo.php)
(`winget install JRSoftware.InnoSetup`):

```powershell
pwsh -File packaging\build-windows.ps1
```

It builds the release programs, writes `THIRD-PARTY-LICENSES.txt`, makes
`carrick-X.Y.Z-setup.exe` in `<target>\dist\` and signs it with
`crates/carrick-sign`. The private key is read from `CARRICK_SIGN_KEY`, or
from `Carrick-keys\carrick-update.key` in the home folder; it never goes in
this repository. Without it the installer is still built, with a warning, but
installed copies will not update themselves to it: such an installer must not
be released. Its public half is `crates/carrick-core/src/update-key.pub`
([security.md](security.md) explains what is signed).

Then install it on a clean user account and check that `carrick` is on the
PATH, the window opens from the Start menu and it uninstalls cleanly.

## 3. Linux package

The `.deb` is built on **Ubuntu 24.04**, so it asks for glibc 2.39 at most and
installs on 24.04 and anything newer. A container is enough:

```sh
docker run --rm -v "$PWD:/src" -w /src ubuntu:24.04 bash -c '
  apt-get update -qq && apt-get install -y -qq build-essential pkg-config curl ca-certificates python3
  curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
  . "$HOME/.cargo/env"
  cargo install --locked cargo-deb
  sh packaging/build-deb.sh'
```

The package is left in `<target>/debian/`. Install it on a clean 24.04 and
check `carrick --version` and that the window opens from the menu.

## 4. Screenshots

Only if the window changed. The screenshots in the README and on the website
are drawn by a test that needs a graphics adapter:

```sh
CARRICK_SCREENS=<folder> cargo test -p carrick-gui --test screens -- --ignored
```

Copy the ones that changed into `docs/screenshots/` with the same names.

## 5. Publish

Create the release from the tag with the three files. Its text is the
version's section of `CHANGELOG.md`, followed by a SHA-256 table:

```markdown
### SHA-256

| File | SHA-256 |
|---|---|
| `carrick-X.Y.Z-setup.exe` | `…` |
| `carrick-X.Y.Z-setup.exe.sig` | `…` |
| `carrick_X.Y.Z-1_amd64.deb` | `…` |

To check a download: `Get-FileHash carrick-X.Y.Z-setup.exe` in PowerShell, or `sha256sum carrick_X.Y.Z-1_amd64.deb` on Linux.
```

GitHub computes the digests once the files are uploaded:

```sh
gh api repos/johan-socarras/Carrick/releases/tags/vX.Y.Z --jq '.assets[] | .name + " " + .digest'
```

## 6. After

- On Windows, `carrick update` (or *Update now* in the window) on a copy of
  the previous version moves it to the new one, and *Go back* returns it.
- On Linux, `install.sh` installs the new `.deb`: copies on Linux do not
  update themselves.
