//! The window keeping Carrick up to date: it looks for a newer release when
//! it opens and then once a day, downloads it and checks its signature in the
//! background, and installs it when no transfer is running on this computer.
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
    /// Newer, but this copy cannot install it by itself (Linux, or installed
    /// for everyone): the person is shown where to get it.
    Available { version: String, page: String },
    Downloading { version: String },
    /// Downloaded and its signature checked: it installs when no transfer runs.
    Ready { version: String, installer: PathBuf },
    /// The installer is running; the window is closing.
    Installing { version: String },
    Failed(String),
}

pub struct Updater {
    state: Arc<Mutex<UpdateState>>,
    /// When it last started looking.
    looked: Option<Instant>,
    /// When it last looked whether transfers are running, while Ready.
    waited: Option<Instant>,
    /// Updating by itself, as saved; the window may look anyway when asked.
    pub enabled: bool,
}

/// How often a ready update looks whether the transfers have ended.
const WAIT_STEP: Duration = Duration::from_secs(5);

impl Updater {
    pub fn new(home: &Home) -> Self {
        Self { state: Arc::new(Mutex::new(UpdateState::Idle)), looked: None, waited: None, enabled: update::enabled(home) }
    }

    pub fn state(&self) -> UpdateState {
        self.state.lock().expect("lock").clone()
    }

    fn busy(&self) -> bool {
        matches!(
            self.state(),
            UpdateState::Checking | UpdateState::Downloading { .. } | UpdateState::Ready { .. } | UpdateState::Installing { .. }
        )
    }

    /// Looks for a newer release now, in the background.
    pub fn look(&mut self, runtime: &tokio::runtime::Handle, home: &Home, ctx: &eframe::egui::Context) {
        if self.busy() {
            return;
        }
        self.looked = Some(Instant::now());
        *self.state.lock().expect("lock") = UpdateState::Checking;
        let state = self.state.clone();
        let dir = update::download_dir(home);
        let ctx = ctx.clone();
        runtime.spawn(async move {
            let set = |s: UpdateState| {
                *state.lock().expect("lock") = s;
                ctx.request_repaint();
            };
            match update::check().await {
                Ok(None) => set(UpdateState::UpToDate),
                Ok(Some(release)) if !update::can_install() || release.installer.is_none() => {
                    set(UpdateState::Available { version: release.version.to_string(), page: release.page })
                }
                Ok(Some(release)) => {
                    let version = release.version.to_string();
                    set(UpdateState::Downloading { version: version.clone() });
                    match update::download(&release, &dir).await {
                        Ok(installer) => set(UpdateState::Ready { version, installer }),
                        Err(e) => set(UpdateState::Failed(format!("{e:#}"))),
                    }
                }
                Err(e) => set(UpdateState::Failed(format!("{e:#}"))),
            }
        });
    }

    /// Called every frame. Looks once a day while updating by itself is on,
    /// and installs a ready update once no transfer runs on this computer.
    /// True when the window must now close for the installer.
    pub fn tick(&mut self, runtime: &tokio::runtime::Handle, home: &Home, ctx: &eframe::egui::Context, window_transfers: usize) -> bool {
        if !self.enabled {
            return false;
        }
        let due = self.looked.is_none_or(|at| at.elapsed() >= update::CHECK_EVERY);
        if due && !self.busy() {
            self.look(runtime, home, ctx);
        }
        if let UpdateState::Ready { version, installer } = self.state() {
            ctx.request_repaint_after(WAIT_STEP);
            if window_transfers == 0 && self.waited.is_none_or(|at| at.elapsed() >= WAIT_STEP) {
                self.waited = Some(Instant::now());
                if !update::transfers_running(home) {
                    return self.install(version, &installer);
                }
            }
        } else {
            // Come back in time for the next look, even with nothing happening.
            let left = self.looked.map(|at| update::CHECK_EVERY.saturating_sub(at.elapsed())).unwrap_or_default();
            ctx.request_repaint_after(left.min(Duration::from_secs(3600)));
        }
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
        if !on && !matches!(self.state(), UpdateState::Installing { .. }) {
            *self.state.lock().expect("lock") = UpdateState::Idle;
        }
        Ok(())
    }
}
