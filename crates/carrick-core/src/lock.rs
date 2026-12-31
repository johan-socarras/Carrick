//! The lock on sending and receiving, for whoever shares a computer.
//!
//! There is one per user of the computer, for every copy of Carrick they
//! run: the window, the terminal, the one from GitHub and the one from the
//! Microsoft Store. It lives in `.carrick/lock.json` in the user's own folder,
//! asked of the system and not of the environment, so pointing
//! `CARRICK_HOME` elsewhere leaves it where it is; and outside AppData, of
//! which Windows gives packaged programs a view of their own.
//!
//! A send, a receive and an addition need an [`Unlocked`], which only this
//! module makes: no way in can forget to ask. What already runs, and what is
//! resumed, does not need one.
//!
//! What it is not: a wall against someone who knows their way around. With
//! the user's session open they can delete that file, or run another copy of
//! Carrick or another program. It stops whoever sits down at the computer.
//!
//! The password is kept only as an Argon2id hash with a random salt. Failed
//! tries are counted in the same file, before each is looked at, so another
//! window, another terminal or killing the program gives no more of them.

use std::{
    fs::File,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use anyhow::{bail, ensure, Context, Result};
use argon2::{Algorithm, Argon2, Params, Version};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{
    home::{now_secs, Home},
    identity::{self, Identity},
};

/// The fewest characters of a password.
pub const SHORTEST: usize = 8;
/// Wrong passwords in a row before having to wait, and how long.
pub const TRIES: u32 = 5;
pub const WAIT_SECS: u64 = 60;

const FORMAT: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    Password,
    /// Windows Hello: a fingerprint, a face or the PIN of Windows.
    Hello,
}

/// How long an unlocked window stays so. A terminal always asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Remember {
    No,
    Five,
    Fifteen,
    /// Until that window closes.
    Open,
}

impl Remember {
    fn limit(self) -> Option<Duration> {
        match self {
            Remember::No => Some(Duration::ZERO),
            Remember::Five => Some(Duration::from_secs(5 * 60)),
            Remember::Fifteen => Some(Duration::from_secs(15 * 60)),
            Remember::Open => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub method: Method,
    pub remember: Remember,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Off,
    On(Config),
    /// It was on, and its file is gone or damaged: locked, until the password
    /// is set again by whoever proves who they are.
    Broken,
}

/// Proof that whoever asks may send and receive now.
#[derive(Debug)]
pub struct Unlocked(());

/// Why a password did not unlock.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("wrong password; {left} more before having to wait a minute")]
    Wrong { left: u32 },
    #[error("too many wrong passwords: wait {seconds} s")]
    Wait { seconds: u64 },
    #[error("{0}")]
    Other(String),
}

fn other(e: impl std::fmt::Display) -> Refused {
    Refused::Other(e.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Saved {
    format: u32,
    on: bool,
    method: Method,
    remember: Remember,
    /// Hex; none with Windows Hello.
    salt: Option<String>,
    hash: Option<String>,
    /// Wrong passwords in a row, and until when to wait (seconds since the
    /// Unix epoch).
    fails: u32,
    wait_until: u64,
    /// New whenever the way to unlock changes: what was unlocked before that
    /// no longer is.
    stamp: String,
}

impl Saved {
    fn is_whole(&self) -> bool {
        let hex32 = |s: &Option<String>, n: usize| s.as_ref().is_some_and(|s| hex::decode(s).is_ok_and(|b| b.len() == n));
        self.format == FORMAT && (!self.on || self.method == Method::Hello || (hex32(&self.salt, 16) && hex32(&self.hash, 32)))
    }
}

/// Where the lock of this user is.
#[derive(Debug, Clone)]
pub struct Lock {
    file: PathBuf,
    /// Left in a data folder that has seen the lock on, so that its file
    /// going missing does not open it.
    marker: Option<PathBuf>,
}

impl Lock {
    /// The lock of the user this program runs as, seen from a data folder.
    pub fn of(home: &Home) -> Self {
        match identity::user_folder() {
            Some(folder) => Self::at(folder.join(".carrick").join("lock.json"), Some(home)),
            // A user the system has no folder for, as in some containers.
            None => Self::at(home.root().join("lock.json"), Some(home)),
        }
    }

    /// The lock of the user this program runs as, for `carrick lock reset`.
    pub fn of_user() -> Result<Self> {
        let folder = identity::user_folder().context("the system has no folder for this user")?;
        Ok(Self::at(folder.join(".carrick").join("lock.json"), None))
    }

    /// A lock somewhere else: for tests, so they never meet the real one.
    #[doc(hidden)]
    pub fn at(file: impl Into<PathBuf>, home: Option<&Home>) -> Self {
        Self { file: file.into(), marker: home.map(|h| h.root().join("locked")) }
    }

    /// None: there is no file. An error: there is, and it says nothing.
    fn read(&self) -> Result<Option<Saved>> {
        let bytes = match std::fs::read(&self.file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            bytes => bytes.with_context(|| format!("read {}", self.file.display()))?,
        };
        let saved: Saved = serde_json::from_slice(&bytes).context("the lock file is damaged")?;
        ensure!(saved.is_whole(), "the lock file is damaged");
        Ok(Some(saved))
    }

    fn write(&self, saved: &Saved) -> Result<()> {
        let folder = self.file.parent().context("a lock file is in a folder")?;
        make_private_folder(folder)?;
        let tmp = self.file.with_extension("json.tmp");
        let _ = std::fs::remove_file(&tmp);
        write_private(&tmp, &serde_json::to_vec_pretty(saved)?).with_context(|| format!("write {}", tmp.display()))?;
        std::fs::rename(&tmp, &self.file).with_context(|| format!("replace {}", self.file.display()))?;
        self.mark(saved.on);
        Ok(())
    }

    fn mark(&self, on: bool) {
        let Some(marker) = &self.marker else { return };
        if on && !marker.exists() {
            let _ = std::fs::write(marker, "");
        } else if !on {
            let _ = std::fs::remove_file(marker);
        }
    }

    /// Held while the file is read and written again: two programs trying
    /// passwords at once are counted one after the other.
    fn hold(&self) -> Result<File> {
        let folder = self.file.parent().context("a lock file is in a folder")?;
        make_private_folder(folder)?;
        let path = self.file.with_extension("guard");
        let guard = File::options().create(true).truncate(false).write(true).open(&path).with_context(|| format!("open {}", path.display()))?;
        guard.lock().with_context(|| format!("lock {}", path.display()))?;
        Ok(guard)
    }

    pub fn status(&self) -> Status {
        match self.read() {
            Ok(Some(saved)) => {
                self.mark(saved.on);
                if saved.on {
                    Status::On(Config { method: saved.method, remember: saved.remember })
                } else {
                    Status::Off
                }
            }
            // Turned off, the file stays, saying so: missing is not off if
            // this folder saw it on.
            Ok(None) if !self.marker.as_ref().is_some_and(|m| m.exists()) => Status::Off,
            Ok(None) | Err(_) => Status::Broken,
        }
    }

    /// With the lock off, nothing is asked.
    pub fn pass_if_off(&self) -> Option<Unlocked> {
        (self.status() == Status::Off).then_some(Unlocked(()))
    }

    /// How long there is to wait before another password can be tried.
    pub fn wait(&self) -> Option<u64> {
        let saved = self.read().ok()??;
        // Never more than the whole wait: the clock may have been moved back.
        let left = saved.wait_until.saturating_sub(now_secs()).min(WAIT_SECS);
        (left > 0).then_some(left)
    }

    /// Unlocks with the password. Slow on purpose, a fraction of a second.
    pub fn try_password(&self, password: &str) -> Result<Unlocked, Refused> {
        let _held = self.hold().map_err(other)?;
        let mut saved = self.read().map_err(other)?.context("the lock file is gone").map_err(other)?;
        let (Some(salt), Some(hash), true) = (&saved.salt, &saved.hash, saved.method == Method::Password) else {
            return Err(other("this lock has no password"));
        };
        let now = now_secs();
        if saved.wait_until > now {
            if saved.wait_until - now > WAIT_SECS {
                saved.wait_until = now + WAIT_SECS;
                self.write(&saved).map_err(other)?;
            }
            return Err(Refused::Wait { seconds: saved.wait_until - now });
        }
        let salt = hex::decode(salt).map_err(other)?;
        let right: [u8; 32] = hex::decode(hash).ok().and_then(|h| h.try_into().ok()).context("the lock file is damaged").map_err(other)?;
        // Counted before it is looked at: closing Carrick half way is a try too.
        saved.fails += 1;
        if saved.fails >= TRIES {
            saved.fails = 0;
            saved.wait_until = now + WAIT_SECS;
        }
        self.write(&saved).map_err(other)?;
        // blake3::Hash compares in constant time.
        if blake3::Hash::from(hash_of(password, &salt).map_err(other)?) != blake3::Hash::from(right) {
            return Err(if saved.wait_until > now { Refused::Wait { seconds: WAIT_SECS } } else { Refused::Wrong { left: TRIES - saved.fails } });
        }
        saved.fails = 0;
        saved.wait_until = 0;
        self.write(&saved).map_err(other)?;
        Ok(Unlocked(()))
    }

    /// Unlocks for whoever Windows Hello has said yes to.
    pub fn try_identity(&self, _who: Identity) -> Result<Unlocked, Refused> {
        match self.status() {
            Status::On(Config { method: Method::Hello, .. }) => {}
            _ => return Err(other("this lock does not use Windows Hello")),
        }
        Ok(Unlocked(()))
    }

    fn renew(&self, method: Method, remember: Remember, password: Option<&str>) -> Result<()> {
        let mut rng = rand::rng();
        let salt: [u8; 16] = rng.random();
        let stamp: [u8; 16] = rng.random();
        let hash = password.map(|p| hash_of(p, &salt)).transpose()?;
        self.write(&Saved {
            format: FORMAT,
            on: true,
            method,
            remember,
            salt: hash.map(|_| hex::encode(salt)),
            hash: hash.map(hex::encode),
            fails: 0,
            wait_until: 0,
            stamp: hex::encode(stamp),
        })
    }

    /// Turns it on with a password, or changes the password.
    pub fn set_password(&self, _by: &Unlocked, password: &str, remember: Remember) -> Result<()> {
        check_password(password)?;
        let _held = self.hold()?;
        self.renew(Method::Password, remember, Some(password))
    }

    /// Turns it on with Windows Hello, which has to have said yes just now: a
    /// lock that Hello could not open would be of no use.
    pub fn set_hello(&self, _by: &Unlocked, _who: Identity, remember: Remember) -> Result<()> {
        let _held = self.hold()?;
        self.renew(Method::Hello, remember, None)
    }

    pub fn set_remember(&self, _by: &Unlocked, remember: Remember) -> Result<()> {
        let _held = self.hold()?;
        let mut saved = self.read()?.context("the lock is not on")?;
        saved.remember = remember;
        self.write(&saved)
    }

    pub fn turn_off(&self, _by: &Unlocked) -> Result<()> {
        let _held = self.hold()?;
        let Some(mut saved) = self.read()? else { return Ok(()) };
        saved.on = false;
        (saved.salt, saved.hash) = (None, None);
        self.write(&saved)
    }

    /// A new password from whoever forgot it and proved to the system who
    /// they are. Nothing else changes: transfers and history stay, and the
    /// lock stays on.
    pub fn reset(&self, _by: Identity, password: &str) -> Result<()> {
        check_password(password)?;
        let _held = self.hold()?;
        let remember = self.read().ok().flatten().map_or(Remember::Five, |s| s.remember);
        self.renew(Method::Password, remember, Some(password))
    }

    fn stamp(&self) -> Option<String> {
        Some(self.read().ok()??.stamp)
    }
}

/// Whether a password can be used.
pub fn check_password(password: &str) -> Result<()> {
    if password.chars().count() < SHORTEST {
        bail!("the password needs {SHORTEST} characters or more");
    }
    Ok(())
}

fn hash_of(password: &str, salt: &[u8]) -> Result<[u8; 32]> {
    let params = Params::new(64 * 1024, 3, 1, Some(32)).map_err(|e| anyhow::anyhow!("argon2 parameters: {e}"))?;
    let mut out = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut out)
        .map_err(|e| anyhow::anyhow!("argon2: {e}"))?;
    Ok(out)
}

/// A password on its way, wiped from memory once used.
pub type Password = Zeroizing<String>;

fn make_private_folder(folder: &Path) -> Result<()> {
    std::fs::create_dir_all(folder).with_context(|| format!("create {}", folder.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// What one window remembers of having been unlocked: only in its memory.
#[derive(Debug)]
pub struct Session {
    lock: Lock,
    open: Option<Open>,
}

#[derive(Debug)]
struct Open {
    stamp: Option<String>,
    limit: Option<Duration>,
    /// By both clocks: one may stand still while the computer sleeps, and the
    /// other can be moved.
    since: Instant,
    on: SystemTime,
}

impl Open {
    fn left(&self) -> Option<Option<Duration>> {
        let Some(limit) = self.limit else { return Some(None) };
        let gone = self.on.elapsed().ok()?.max(self.since.elapsed());
        limit.checked_sub(gone).filter(|left| !left.is_zero()).map(Some)
    }
}

impl Session {
    pub fn new(lock: Lock) -> Self {
        Self { lock, open: None }
    }

    pub fn lock(&self) -> &Lock {
        &self.lock
    }

    /// Whether something can start now without asking.
    pub fn pass(&self) -> Option<Unlocked> {
        match self.lock.status() {
            Status::Off => Some(Unlocked(())),
            Status::On(_) => self.left().map(|_| Unlocked(())),
            Status::Broken => None,
        }
    }

    /// While the lock is on and this window unlocked: how long is left, or
    /// None inside for until it closes.
    pub fn left(&self) -> Option<Option<Duration>> {
        let open = self.open.as_ref()?;
        let left = open.left()?;
        (matches!(self.lock.status(), Status::On(_)) && open.stamp == self.lock.stamp()).then_some(left)
    }

    /// It was just unlocked: remembered for as long as was chosen.
    pub fn opened(&mut self, _by: &Unlocked) {
        self.open = match self.lock.status() {
            Status::On(config) => Some(Open { stamp: self.lock.stamp(), limit: config.remember.limit(), since: Instant::now(), on: SystemTime::now() }),
            _ => None,
        };
    }

    /// Locks this window again.
    pub fn close(&mut self) {
        self.open = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RIGHT: &str = "correct horse";

    fn locked(dir: &Path) -> (Home, Lock) {
        let home = Home::at(dir.join("home")).unwrap();
        let lock = Lock::at(dir.join("user/.carrick/lock.json"), Some(&home));
        let free = lock.pass_if_off().expect("off out of the box");
        lock.set_password(&free, RIGHT, Remember::Five).unwrap();
        (home, lock)
    }

    #[test]
    fn it_is_off_until_turned_on_and_opens_with_its_password_only() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join("home")).unwrap();
        let lock = Lock::at(dir.path().join("lock.json"), Some(&home));
        assert_eq!(lock.status(), Status::Off);
        assert!(!dir.path().join("lock.json").exists(), "looking wrote something");
        let free = lock.pass_if_off().unwrap();
        assert!(lock.set_password(&free, "1234567", Remember::No).is_err(), "seven characters are too few");
        assert!(lock.set_password(&free, "ñandúñan", Remember::No).is_ok(), "eight characters, more bytes");

        let (_, lock) = locked(&dir.path().join("another"));
        assert_eq!(lock.status(), Status::On(Config { method: Method::Password, remember: Remember::Five }));
        assert!(lock.pass_if_off().is_none());
        assert!(lock.try_identity(Identity::for_tests()).is_err(), "Hello opened a lock with a password");
        assert_eq!(lock.try_password("correct horsf").unwrap_err(), Refused::Wrong { left: 4 });
        let yes = lock.try_password(RIGHT).unwrap();
        // Only a hash is kept, another one each time.
        let text = std::fs::read_to_string(&lock.file).unwrap();
        assert!(!text.contains(RIGHT));
        lock.set_password(&yes, RIGHT, Remember::Five).unwrap();
        assert_ne!(serde_json::from_str::<Saved>(&text).unwrap().hash, lock.read().unwrap().unwrap().hash);
        lock.turn_off(&yes).unwrap();
        assert_eq!(lock.status(), Status::Off);
        assert!(!std::fs::read_to_string(&lock.file).unwrap().contains("\"hash\": \""), "off, no hash is left behind");
    }

    #[test]
    fn five_wrong_ones_make_everyone_wait_a_minute() {
        let dir = tempfile::tempdir().unwrap();
        let (_, lock) = locked(dir.path());
        // Another copy, with its own data folder: the same count.
        let elsewhere = Home::at(dir.path().join("elsewhere")).unwrap();
        let other = Lock::at(&lock.file, Some(&elsewhere));
        for (n, one) in [&lock, &other, &lock, &other].into_iter().enumerate() {
            assert_eq!(one.try_password("wrong one").unwrap_err(), Refused::Wrong { left: 4 - n as u32 });
        }
        assert_eq!(lock.try_password("wrong one").unwrap_err(), Refused::Wait { seconds: 60 });
        assert!(matches!(other.try_password(RIGHT).unwrap_err(), Refused::Wait { .. }), "the right one got in while waiting");
        assert!(lock.wait().is_some());

        // The clock moved back a year: still a minute, not a year.
        let mut saved = lock.read().unwrap().unwrap();
        saved.wait_until = now_secs() + 365 * 86_400;
        lock.write(&saved).unwrap();
        assert_eq!(lock.try_password(RIGHT).unwrap_err(), Refused::Wait { seconds: 60 });
        assert!(lock.read().unwrap().unwrap().wait_until <= now_secs() + 60);
        saved.wait_until = now_secs() - 1;
        lock.write(&saved).unwrap();
        assert!(lock.wait().is_none());
        assert_eq!(lock.try_password("wrong one").unwrap_err(), Refused::Wrong { left: 4 });
        lock.try_password(RIGHT).unwrap();
        assert_eq!(lock.read().unwrap().unwrap().fails, 0);
    }

    #[test]
    fn tries_at_once_are_all_counted() {
        let dir = tempfile::tempdir().unwrap();
        let (_, lock) = locked(dir.path());
        let refused: Vec<Refused> = std::thread::scope(|s| {
            let all: Vec<_> = (0..8).map(|_| s.spawn(|| lock.try_password("wrong one").unwrap_err())).collect();
            all.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert_eq!(refused.iter().filter(|r| matches!(r, Refused::Wrong { .. })).count(), 4, "{refused:?}");
    }

    #[test]
    fn a_missing_or_damaged_file_does_not_open_it() {
        let dir = tempfile::tempdir().unwrap();
        let (home, lock) = locked(dir.path());
        // Another data folder sees the same lock, and is marked too.
        let other_home = Home::at(dir.path().join("elsewhere")).unwrap();
        let other = Lock::at(&lock.file, Some(&other_home));
        assert!(matches!(other.status(), Status::On(_)));
        let whole = std::fs::read(&lock.file).unwrap();
        for damage in ["", "{}", "{nope", r#"{"format":1,"on":true,"method":"password","remember":"No","salt":null,"hash":null,"fails":0,"wait_until":0,"stamp":""}"#] {
            std::fs::write(&lock.file, damage).unwrap();
            assert_eq!(lock.status(), Status::Broken, "{damage}");
            assert!(lock.pass_if_off().is_none() && lock.try_password(RIGHT).is_err() && Session::new(lock.clone()).pass().is_none());
        }
        std::fs::remove_file(&lock.file).unwrap();
        assert_eq!((lock.status(), other.status()), (Status::Broken, Status::Broken));
        // Turned off from one copy, the other sees it off, not broken.
        std::fs::write(&lock.file, whole).unwrap();
        lock.turn_off(&lock.try_password(RIGHT).unwrap()).unwrap();
        assert_eq!((lock.status(), other.status()), (Status::Off, Status::Off));
        assert!(!home.root().join("locked").exists());
    }

    #[test]
    fn a_reset_keeps_the_lock_on_with_the_new_password() {
        let dir = tempfile::tempdir().unwrap();
        let (_, lock) = locked(dir.path());
        for _ in 0..5 {
            let _ = lock.try_password("wrong one");
        }
        assert!(lock.reset(Identity::for_tests(), "short").is_err());
        lock.reset(Identity::for_tests(), "a new password").unwrap();
        assert_eq!(lock.status(), Status::On(Config { method: Method::Password, remember: Remember::Five }));
        assert!(matches!(lock.try_password(RIGHT), Err(Refused::Wrong { .. })));
        lock.try_password("a new password").unwrap();
        // Also when the file is gone.
        std::fs::remove_file(&lock.file).unwrap();
        lock.reset(Identity::for_tests(), "yet another one").unwrap();
        lock.try_password("yet another one").unwrap();
    }

    #[test]
    fn a_window_stays_unlocked_as_long_as_was_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let (_, lock) = locked(dir.path());
        let mut window = Session::new(lock.clone());
        assert!(window.pass().is_none());
        let yes = lock.try_password(RIGHT).unwrap();
        window.opened(&yes);
        assert!(window.pass().is_some() && window.left().unwrap().is_some());
        assert!(Session::new(lock.clone()).pass().is_none(), "a second window got in without asking");
        // Five minutes later, by either clock; or the date moved back.
        let ago = Duration::from_secs(5 * 60 + 1);
        let good = window.open.take().unwrap();
        for (since, on) in [(good.since - ago, good.on), (good.since, good.on - ago), (good.since, good.on + ago)] {
            window.open = Some(Open { stamp: good.stamp.clone(), limit: good.limit, since, on });
            assert!(window.pass().is_none());
        }
        lock.set_remember(&yes, Remember::Open).unwrap();
        window.opened(&yes);
        assert_eq!(window.left(), Some(None));
        // The password changes elsewhere: this window asks again.
        lock.set_password(&yes, "another password", Remember::Open).unwrap();
        assert!(window.pass().is_none());
        lock.set_remember(&yes, Remember::No).unwrap();
        window.opened(&yes);
        assert!(window.pass().is_none(), "with No, every time");
    }
}
