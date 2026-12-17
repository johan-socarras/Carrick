//! The window keeping Carrick up to date, only when the person chooses to:
//! it looks for a newer release when it opens and then once a day, and says
//! so. Nothing is downloaded until they press "Update now"; then the update
//! and the installer of the version being left are downloaded and checked in
//! the background, and the update installs once no transfer is running on
//! this computer. "Go back" installs the kept earlier version.
//! The work itself is in `carrick_core::update`.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use carrick_core::{home::Home, update};

/// Where updating stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateState {
    /// Not looked yet, or turned off.
    Idle,
    Checking,
    UpToDate,
    /// Newer. With `installable`, "Update now" can install it; otherwise
    /// (Linux, installed for everyone, no signed installer) the person is
    /// shown where to get it.
    Available { version: String, page: String, installable: bool },
    Downloading { version: String },
    /// Downloaded and its signature checked, as the person asked: it installs
    /// when no transfer is running on this computer.
    Ready { version: String, installer: PathBuf },
    /// The installer is running; the window is closing.
    Installing { version: String },
    Failed(String),
}

pub struct Updater {
    state: Arc<Mutex<UpdateState>>,
    /// The newer release found, to download when the person asks.
    release: Arc<Mutex<Option<update::Release>>>,
    /// The earlier version that can be gone back to, if one is kept.
    previous: Arc<Mutex<Option<update::Previous>>>,
    /// Why the earlier version could not be kept, when it could not.
    no_back: Arc<Mutex<Option<String>>>,
    /// When it last started looking.
    looked: Option<Instant>,
    /// When it last looked whether transfers are running, while Ready.
    waited: Option<Instant>,
    /// Looking for new versions by itself, as saved; "Look now" works anyway.
    pub enabled: bool,
    /// A newer version found is downloaded and installed without waiting for
    /// "Update now", as saved. Off unless the person turns it on.
    pub by_itself: bool,
    /// "Later" was pressed: no notice at the top until the window opens again.
    pub later: bool,
}

/// How often a ready update looks whether the transfers have ended.
const WAIT_STEP: Duration = Duration::from_secs(5);

impl Updater {
    pub fn new(home: &Home) -> Self {
        Self {
            state: Arc::new(Mutex::new(UpdateState::Idle)),
            release: Arc::new(Mutex::new(None)),
            previous: Arc::new(Mutex::new(update::previous(home))),
            no_back: Arc::new(Mutex::new(None)),
            looked: None,
            waited: None,
            enabled: update::enabled(home),
            by_itself: update::installs_by_itself(home),
            later: false,
        }
    }

    pub fn state(&self) -> UpdateState {
        self.state.lock().expect("lock").clone()
    }

    /// The earlier version kept, that "Go back" installs.
    pub fn previous(&self) -> Option<update::Previous> {
        self.previous.lock().expect("lock").clone()
    }

    /// Why the version being left could not be kept, if it could not.
    pub fn no_back(&self) -> Option<String> {
        self.no_back.lock().expect("lock").clone()
    }

    /// Whether this copy can install updates and go back by itself.
    pub fn can_install(&self) -> bool {
        update::can_install()
    }

    fn busy(&self) -> bool {
        matches!(
            self.state(),
            UpdateState::Checking | UpdateState::Downloading { .. } | UpdateState::Ready { .. } | UpdateState::Installing { .. }
        )
    }

    /// Looks for a newer release now, in the background. Only looks.
    pub fn look(&mut self, runtime: &tokio::runtime::Handle, ctx: &eframe::egui::Context) {
        if self.busy() {
            return;
        }
        self.looked = Some(Instant::now());
        *self.state.lock().expect("lock") = UpdateState::Checking;
        let (state, found, ctx) = (self.state.clone(), self.release.clone(), ctx.clone());
        runtime.spawn(async move {
            let next = match update::check().await {
                Ok(None) => UpdateState::UpToDate,
                Ok(Some(release)) => {
                    let next = UpdateState::Available {
                        version: release.version.to_string(),
                        page: release.page.clone(),
                        installable: update::can_install() && release.installer.is_some(),
                    };
                    *found.lock().expect("lock") = Some(release);
                    next
                }
                Err(e) => UpdateState::Failed(format!("{e:#}")),
            };
            *state.lock().expect("lock") = next;
            ctx.request_repaint();
        });
    }

    /// "Update now": downloads the release found and checks it, keeps the
    /// installer of this version for going back, and then waits for no
    /// transfer to be running to install.
    pub fn update_now(&mut self, runtime: &tokio::runtime::Handle, home: &Home, ctx: &eframe::egui::Context) {
        let UpdateState::Available { version, installable: true, .. } = self.state() else { return };
        let Some(release) = self.release.lock().expect("lock").clone() else { return };
        self.later = false;
        *self.state.lock().expect("lock") = UpdateState::Downloading { version: version.clone() };
        let (state, previous, no_back, home, ctx) =
            (self.state.clone(), self.previous.clone(), self.no_back.clone(), home.clone(), ctx.clone());
        runtime.spawn(async move {
            let next = match update::download(&release, &update::download_dir(&home)).await {
                Ok(installer) => {
                    // Going back needs this version's own installer. If it
                    // cannot be had, the update still goes on, and says so.
                    match update::keep_previous(&home).await {
                        Ok(kept) => {
                            *previous.lock().expect("lock") = Some(kept);
                            *no_back.lock().expect("lock") = None;
                        }
                        Err(e) => *no_back.lock().expect("lock") = Some(format!("{e:#}")),
                    }
                    UpdateState::Ready { version, installer }
                }
                Err(e) => UpdateState::Failed(format!("{e:#}")),
            };
            *state.lock().expect("lock") = next;
            ctx.request_repaint();
        });
    }

    /// "Go back": installs the kept earlier version if no transfer runs on
    /// this computer. True when the window must now close for the installer.
    pub fn go_back(&mut self, home: &Home, window_transfers: usize) -> anyhow::Result<bool> {
        anyhow::ensure!(
            window_transfers == 0 && !update::transfers_running(home),
            "a transfer is running on this computer: go back when it ends, or stop it first (it can be continued)"
        );
        // Going back while new versions install by themselves would bring
        // the newer one straight back: going back turns that off.
        if self.by_itself {
            self.set_by_itself(home, false)?;
        }
        let version = update::go_back(home, true)?;
        *self.state.lock().expect("lock") = UpdateState::Installing { version: version.to_string() };
        Ok(true)
    }

    /// Called every frame. Looks once a day while looking is on, and installs
    /// an update the person asked for once no transfer runs on this computer.
    /// True when the window must now close for the installer.
    pub fn tick(&mut self, runtime: &tokio::runtime::Handle, home: &Home, ctx: &eframe::egui::Context, window_transfers: usize) -> bool {
        if let UpdateState::Ready { version, installer } = self.state() {
            ctx.request_repaint_after(WAIT_STEP);
            if window_transfers == 0 && self.waited.is_none_or(|at| at.elapsed() >= WAIT_STEP) {
                self.waited = Some(Instant::now());
                if !update::transfers_running(home) {
                    return self.install(version, &installer);
                }
            }
            return false;
        }
        // Installing by itself: what "Update now" does, as soon as it is
        // found. It still waits for the transfers to end, as above.
        if self.by_itself && matches!(self.state(), UpdateState::Available { installable: true, .. }) {
            self.update_now(runtime, home, ctx);
            return false;
        }
        if !self.enabled {
            return false;
        }
        let due = self.looked.is_none_or(|at| at.elapsed() >= update::CHECK_EVERY);
        if due && !self.busy() {
            self.look(runtime, ctx);
        }
        // Come back in time for the next look, even with nothing happening.
        let left = self.looked.map(|at| update::CHECK_EVERY.saturating_sub(at.elapsed())).unwrap_or_default();
        ctx.request_repaint_after(left.min(Duration::from_secs(3600)));
        false
    }

    fn install(&mut self, version: String, installer: &std::path::Path) -> bool {
        match update::install(installer, true) {
            Ok(()) => {
                *self.state.lock().expect("lock") = UpdateState::Installing { version };
                true
            }
            Err(e) => {
                *self.state.lock().expect("lock") = UpdateState::Failed(format!("{e:#}"));
                false
            }
        }
    }

    pub fn set_enabled(&mut self, home: &Home, on: bool) -> anyhow::Result<()> {
        update::set_enabled(home, on)?;
        self.enabled = on;
        if !on && matches!(self.state(), UpdateState::Checking | UpdateState::UpToDate | UpdateState::Failed(_)) {
            *self.state.lock().expect("lock") = UpdateState::Idle;
        }
        Ok(())
    }

    pub fn set_by_itself(&mut self, home: &Home, on: bool) -> anyhow::Result<()> {
        update::set_installs_by_itself(home, on)?;
        self.by_itself = on;
        Ok(())
    }

    /// For the window's tests: as if a newer version had been found.
    #[doc(hidden)]
    pub fn pretend_found(&mut self, version: &str, installable: bool) {
        *self.state.lock().expect("lock") =
            UpdateState::Available { version: version.into(), page: format!("https://example.test/{version}"), installable };
    }
}
