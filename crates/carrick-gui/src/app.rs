//! The window: one main screen over the core, and History and About.
//!
//! The main screen has two columns. On the left, where a transfer starts:
//! **Send** (choose or drop files or a folder) or **Receive** (the code and
//! a folder). On the right, every transfer, live, beside where it started:
//! what is being copied now (a send shows its code there), what was left
//! unfinished on this computer, and what finished in this window. A narrow
//! window puts the right column under the left one.

use std::{
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

use eframe::egui::{self, Align, Layout, RichText, ScrollArea, TextEdit, Ui, ViewportCommand};
use carrick_core::{
    approval::Approvals,
    choices::{self, Choices, Expiry},
    events::{self, Event, Route},
    home::{now_secs, Existing, Home, Record, Role, State},
    lock::{Lock, Method, Remember, Session, Status, Unlocked},
    net::NetOptions,
    recv::{self, ReceiveOptions},
    report,
    running::{Finished, Progress, Stage},
    send::{self, SendOptions},
};


use crate::{
    i18n::{self, k, t, tf, tn, Lang},
    prefs::{self, Prefs},
    browser::{Browser, Outcome},
    job::Pace,
    fmt,
    job::{Finish, Job, JobView, Kind, Phase},
    look,
    firewall::Firewall,
    unlock::{Answered, Asks, Question, Wants},
};
#[cfg(not(feature = "store"))]
use crate::updater::{UpdateState, Updater};

/// What the window works with. The tests give their own.
pub struct Settings {
    /// Where transfers are recorded.
    pub home: Home,
    pub net: NetOptions,
    /// Show a system notification when a transfer ends.
    pub notify: bool,
    /// The folder the receive screen offers first.
    pub default_dest: Option<PathBuf>,
    /// Worker threads for transfers.
    pub threads: usize,
    /// Whether this window keeps Carrick up to date (see `updater`). Off in
    /// tests, and with `CARRICK_NO_UPDATE`.
    pub updates: bool,
    /// Whether Settings may change what the system starts at login. Off in
    /// tests, so they never touch the computer's own settings.
    pub system: bool,
    /// Started by the system at login (`--background`): the window opens
    /// minimized, because something interrupted waits.
    pub background: bool,
    /// The lock on sending and receiving of this user.
    pub lock: Lock,
}

impl Settings {
    /// As the terminal reads them: `CARRICK_HOME`, `CARRICK_RELAY`,
    /// `CARRICK_NO_NOTIFY`, `CARRICK_THREADS`. Files go to Downloads.
    pub fn from_env() -> anyhow::Result<Self> {
        let dirs = directories::UserDirs::new();
        let default_dest = dirs
            .as_ref()
            .and_then(|d| d.download_dir().map(Path::to_path_buf))
            .or_else(|| dirs.as_ref().map(|d| d.home_dir().to_path_buf()));
        let threads = std::env::var("CARRICK_THREADS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(4));
        let home = Home::open()?;
        // What is chosen under Settings joins them when a transfer starts.
        let net = NetOptions::from_variables(&Choices::read(&home))?;
        Ok(Self {
            lock: Lock::of(&home),
            home,
            net,
            notify: std::env::var_os("CARRICK_NO_NOTIFY").is_none(),
            default_dest,
            threads: threads.max(2),
            updates: std::env::var_os("CARRICK_NO_UPDATE").is_none(),
            system: true,
            background: std::env::args_os().any(|a| a == crate::prefs::BACKGROUND),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// Start on the left, follow on the right.
    Home,
    History,
    Settings,
}

/// What the left column of the main screen starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Send,
    Receive,
}

/// The send form: what is chosen, and the send it started last.
pub struct SendForm {
    pub paths: Vec<PathBuf>,
    /// Give a long ticket instead of a four-word code. The window no longer
    /// offers it (the words work without the Internet too); tests still use it.
    pub ticket: bool,
    /// Do not say who sends. For the next send only: it goes back to off.
    pub anonymous: bool,
    /// The send started last, followed on the right.
    pub current: Option<Arc<Mutex<JobView>>>,
}

/// Below this width the two columns go one under the other.
const TWO_COLUMNS: f32 = 760.0;
/// The share of the window the left column takes, where transfers start:
/// a bit more than half, so its form breathes. It never changes with what
/// it shows, so nothing in it can push the line between the columns.
const LEFT_SHARE: f32 = 0.54;
/// The narrowest and widest the left column gets.
const LEFT_MIN: f32 = 340.0;
const LEFT_MAX: f32 = 640.0;

/// The receive screen: what was entered, and the receive it started.
pub struct ReceiveForm {
    pub code: String,
    pub dest: String,
    /// What to do with files that already exist; asking by default.
    pub existing: Existing,
    pub current: Option<Arc<Mutex<JobView>>>,
    /// Folders received into lately, newest first, kept between runs.
    pub recent: Vec<PathBuf>,
}

/// The answers about who may receive, and the switches of Security.
pub const ALLOW: &str = k("Allow");
pub const REFUSE: &str = k("Refuse");
pub const UNLOCK: &str = k("Unlock");
pub const LOCK: &str = k("Lock Send and Receive");
pub const ASK_FIRST: &str = k("Ask me before anyone receives");

/// How long a question about who may receive is on screen before it takes an
/// answer.
const NOT_THAT_CLICK: Duration = Duration::from_millis(700);

/// The switch of the send form.
pub const SEND_ANONYMOUSLY: &str = k("Send anonymously");

/// How many folders "Save to" remembers.
pub const RECENT_FOLDERS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Picking {
    Destination,
    /// Where to put the relay reports of a transfer.
    Report,
}

/// A file dialog that is open, on a thread of its own so the window keeps drawing.
struct Dialog {
    what: Picking,
    rx: mpsc::Receiver<Vec<PathBuf>>,
}

pub struct App {
    settings: Settings,
    runtime: Option<tokio::runtime::Runtime>,
    pub screen: Screen,
    pub mode: Mode,
    pub send: SendForm,
    pub receive: ReceiveForm,
    /// Transfers started in this window, newest first.
    pub jobs: Vec<Job>,
    /// Unfinished transfers on this computer that nothing is running.
    pub unfinished: Vec<Record>,
    /// Transfers another Carrick on this computer is running (a terminal,
    /// another window), with where they stand when they have said.
    pub elsewhere: Vec<(Record, Option<Progress>)>,
    /// The last transfers that ended well, newest first, and whether they
    /// are on screen.
    pub history: Vec<Finished>,
    scanned: Option<Instant>,
    /// The send whose code or command was copied, which of the two, and when.
    copied: Option<(Arc<Mutex<JobView>>, Copied, Instant)>,
    /// The transfer whose Cancel waits to be confirmed.
    confirm_cancel: Option<Arc<Mutex<JobView>>>,
    /// How many transfers were found interrupted when the window opened,
    /// until the person answers the notice about them; None once answered.
    pub interrupted: Option<usize>,
    /// Whether the records on disk were read once since the window opened.
    looked: bool,
    /// The window was closed with transfers running: the question is open.
    pub asking_to_close: bool,
    /// What the person chose under Settings.
    pub prefs: Prefs,
    /// Whether the system starts Carrick at login; read when Settings opens.
    starts_with_system: Option<bool>,
    /// Started at login: minimized once, on the first frame.
    minimized: bool,
    /// Something the window itself could not do.
    pub problem: Option<String>,
    dialog: Option<Dialog>,
    /// The transfer whose relay reports are being saved.
    saving_report: Option<Arc<Mutex<JobView>>>,
    /// Whether relay reports are kept, as last read or chosen.
    keep_reports: bool,
    /// "Choose in PC", while it is open, and the folder it showed last.
    pub browser: Option<Browser>,
    browsed: Option<PathBuf>,
    /// The send the browser adds to, when it was opened from a card.
    adding_to: Option<Arc<Mutex<JobView>>>,
    closing: Option<Instant>,
    /// The unfinished transfer whose Forget is waiting to be confirmed.
    forgetting: Option<String>,
    /// Light, dark or as the system is, as last saved; None until read.
    theme: Option<egui::ThemePreference>,
    /// The title bar was told the theme again once the window had the focus.
    title_bar_told: bool,
    /// The title bars are to be drawn again this frame: winit was told the
    /// theme after the last one.
    title_bar_redraw: bool,
    /// The choices every transfer of this computer goes by, the terminal's
    /// too: the port, UPnP and when a send expires.
    pub choices: Choices,
    /// The port as it is being typed, until it is one.
    port_text: String,
    /// The rules of Windows Firewall, where Carrick can change them.
    pub firewall: Option<Firewall>,
    /// Whether this window is unlocked, and the question of the lock on screen.
    pub session: Session,
    question: Option<Question>,
    /// How the system is asked who this is.
    pub asks: Asks,
    /// Whether there is Windows Hello; asked when Security opens.
    hello: Arc<Mutex<Option<bool>>>,
    hello_asked: bool,
    /// Settings, Security was unlocked, until the person leaves it.
    security: Option<Unlocked>,
    /// The browser that adds to a send was let open.
    adding: Option<Unlocked>,
    /// Whom the person is being asked about, and since when.
    asking_about: Option<(String, Instant)>,
    /// Keeps Carrick up to date, when the settings allow it. Not in the copy
    /// of the Microsoft Store, which the Store updates.
    #[cfg(not(feature = "store"))]
    pub updater: Option<Updater>,
    /// "Go back" was pressed and waits to be confirmed.
    #[cfg(not(feature = "store"))]
    confirm_back: bool,
    /// The folder "Open in Explorer" showed last.
    pub opened: Option<PathBuf>,
    /// A History entry whose Show files found no folder, and what it says:
    /// (when it ended, its name, the words).
    pub history_missing: Option<(u64, String, String)>,
    /// The tab of Settings on screen.
    pub settings_tab: SettingsTab,
    /// Whether that button opens the system's file manager; tests turn it
    /// off so nothing opens on the screen.
    pub open_folders: bool,
    /// Carrick has an icon next to the clock: the window can hide while
    /// transfers carry on, and the icon brings it back. Set by the program
    /// when the system took the icon; without one the window minimizes.
    pub tray: bool,
    /// The window is hidden, with only the icon next to the clock left.
    pub hidden: bool,
}

/// The tabs of Settings, left to right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Transfers,
    Security,
    Network,
    History,
    #[cfg(not(feature = "store"))]
    Updates,
    About,
}

/// How long closing waits for transfers to stop cleanly.
const CLOSE_LIMIT: Duration = Duration::from_secs(10);

impl App {
    pub fn new(settings: Settings) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(settings.threads)
            .thread_name("carrick")
            .enable_all()
            .build()
            .expect("start the runtime");
        // The folder used last time, or the default one the first time.
        let recent = read_folders(&settings.home);
        let dest = recent
            .first()
            .or(settings.default_dest.as_ref())
            .map(|d| d.display().to_string())
            .unwrap_or_default();
        let choices = Choices::read(&settings.home);
        let firewall = settings.system.then(Firewall::here).flatten();
        #[cfg(not(feature = "store"))]
        let updater = settings.updates.then(|| Updater::new(&settings.home));
        let prefs = Prefs::read(&settings.home);
        let keep_reports = report::enabled(&settings.home);
        Self {
            session: Session::new(settings.lock.clone()),
            question: None,
            asks: Asks::default(),
            hello: Arc::default(),
            hello_asked: false,
            security: None,
            adding: None,
            asking_about: None,
            choices,
            port_text: choices.port.unwrap_or(choices::FIRST_PORT).to_string(),
            firewall,
            #[cfg(not(feature = "store"))]
            updater,
            #[cfg(not(feature = "store"))]
            confirm_back: false,
            opened: None,
            history_missing: None,
            settings_tab: SettingsTab::General,
            open_folders: true,
            tray: false,
            hidden: false,
            settings,
            runtime: Some(runtime),
            screen: Screen::Home,
            mode: Mode::Send,
            send: SendForm { paths: Vec::new(), ticket: false, anonymous: false, current: None },
            receive: ReceiveForm { code: String::new(), dest, existing: Existing::Ask, current: None, recent },
            jobs: Vec::new(),
            unfinished: Vec::new(),
            elsewhere: Vec::new(),
            history: Vec::new(),
            scanned: None,
            copied: None,
            confirm_cancel: None,
            interrupted: None,
            looked: false,
            asking_to_close: false,
            prefs,
            starts_with_system: None,
            minimized: false,
            problem: None,
            dialog: None,
            saving_report: None,
            keep_reports,
            browser: None,
            browsed: None,
            adding_to: None,
            closing: None,
            forgetting: None,
            theme: None,
            title_bar_told: false,
            title_bar_redraw: false,
        }
    }

    fn runtime(&self) -> &tokio::runtime::Handle {
        self.runtime.as_ref().expect("runtime").handle()
    }

    pub fn running(&self) -> usize {
        self.jobs.iter().filter(|j| j.is_running()).count()
    }

    /// Draws the whole window. eframe calls it every frame, and so do the tests.
    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        // The style and the language chosen, before anything is drawn.
        look::set_style(&ctx, self.prefs.terminal);
        i18n::apply(&ctx, self.prefs.language, self.settings.system);
        // The theme chosen last time, then saved whenever it changes.
        let theme = *self.theme.get_or_insert_with(|| {
            let saved = read_theme(&self.settings.home);
            ctx.set_theme(saved);
            saved
        });
        let now = ctx.options(|o| o.theme_preference);
        if now != theme {
            write_theme(&self.settings.home, now);
            self.theme = Some(now);
        }
        // The theme reaches the window before it shows, and Windows keeps the
        // title bar of the system's colors until the window is activated
        // again. Told once more when it first has the focus, it repaints it.
        // On Windows that alone left the bar dark until the window was
        // activated again: the title bars are also drawn again at once, and
        // once more the frame after winit was told (it does it after a frame).
        crate::titlebar::keep_in(&ctx, std::mem::take(&mut self.title_bar_redraw));
        if look::tell_title_bar(&ctx, &mut self.title_bar_told) {
            self.title_bar_redraw = true;
            ctx.request_repaint();
        }
        self.handle_close(&ctx);
        #[cfg(not(feature = "store"))]
        self.update_tick(&ctx);
        self.line_up();
        self.tidy();
        self.open_what_arrived();
        if self.settings.background && !self.minimized {
            // Started at login because something was interrupted: out of the way.
            self.minimized = true;
            self.out_of_the_way(&ctx);
        }
        if !self.looked {
            self.scan();
            self.after_first_look(&ctx);
        }
        self.poll_dialog();
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if !dropped.is_empty() {
            self.choose(dropped);
            self.screen = Screen::Home;
            self.mode = Mode::Send;
        }
        if self.screen == Screen::Home {
            // What runs elsewhere moves on its own; look again more often.
            let every = if self.elsewhere.is_empty() { Duration::from_secs(2) } else { Duration::from_secs(1) };
            if self.scanned.is_none_or(|at| at.elapsed() > every) {
                self.scan();
            }
            if !self.elsewhere.is_empty() {
                ctx.request_repaint_after(every);
            }
        }

        egui::Panel::top("tabs")
            .frame(egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin { left: 18, right: 18, top: 8, bottom: 0 }))
            .show(ui, |ui| self.tabs(ui));
        egui::CentralPanel::default().show(ui, |ui| match self.screen {
            Screen::Home => self.home_screen(ui, hovering),
            // History and Settings use the width of the window, so they grow
            // sideways rather than down.
            Screen::History => {
                ScrollArea::vertical().auto_shrink(false).show(ui, |ui| wide_column(ui, |ui| self.history_screen(ui)));
            }
            Screen::Settings => {
                ScrollArea::vertical().auto_shrink(false).show(ui, |ui| wide_column(ui, |ui| self.settings_screen(ui)));
            }
        });
        if hovering && !(self.screen == Screen::Home && self.mode == Mode::Send) {
            look::drop_cover(&ctx);
        }
        if let Some(browser) = &mut self.browser {
            let outcome = browser.show(&ctx);
            if outcome != Outcome::Open {
                self.browsed = Some(browser.cwd().to_path_buf());
                self.browser = None;
                let adding_to = self.adding_to.take();
                let by = self.adding.take();
                if let Outcome::Add(paths) = outcome {
                    match (adding_to, by) {
                        (Some(view), Some(by)) => self.add_to(&ctx, &view, paths, by),
                        (Some(_), None) => {}
                        (None, _) => self.choose(paths),
                    }
                }
            }
        }
        if !(self.screen == Screen::Settings && self.settings_tab == SettingsTab::Security) {
            // Left: it asks again the next time.
            self.security = None;
        }
        self.lock_question(&ctx);
        self.approval_question(&ctx);
        if self.running() > 0 || self.closing.is_some() {
            // Speeds, times left and countdowns move even without events.
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    /// The network options of a transfer started now.
    fn net(&self) -> NetOptions {
        self.settings.net.clone().with_choices(&self.choices)
    }

    #[cfg(not(feature = "store"))]
    fn update_tick(&mut self, ctx: &egui::Context) {
        let runtime = self.runtime().clone();
        let window_transfers = self.running();
        if let Some(updater) = &mut self.updater {
            if updater.tick(&runtime, &self.settings.home, ctx, window_transfers) {
                // The installer replaces this program; it opens it again after.
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    // ------------------------------------------------------ lock, approval

    /// Does what the person wants, asking first for what unlocks Carrick if
    /// this window is locked.
    fn want(&mut self, ctx: &egui::Context, wants: Wants) {
        match self.session.pass() {
            Some(by) => self.go_on(ctx, wants, by),
            None => self.question = Some(Question::unlock(self.session.lock(), &self.asks, wants, ctx)),
        }
    }

    fn go_on(&mut self, ctx: &egui::Context, wants: Wants, by: Unlocked) {
        match wants {
            Wants::Send => self.start_send(ctx, by),
            Wants::Receive => self.start_receive(ctx, by),
            Wants::Security => self.security = Some(by),
            Wants::Add(view) => {
                let name = view.lock().expect("view").name.clone();
                self.adding_to = Some(view);
                self.adding = Some(by);
                self.browser = Some(Browser::new(self.browsed.clone()).titled(tf("Carrick explorer - Add to {0}", &[&name])));
            }
            #[cfg(not(feature = "store"))]
            Wants::GoBack => {
                let window_transfers = self.running();
                let home = &self.settings.home;
                match self.updater.as_mut().map(|u| u.go_back(home, window_transfers)) {
                    Some(Ok(true)) => ctx.send_viewport_cmd(ViewportCommand::Close),
                    Some(Err(e)) => self.problem = Some(format!("{e:#}")),
                    _ => {}
                }
            }
            #[cfg(feature = "store")]
            Wants::GoBack => {}
        }
    }

    fn lock_question(&mut self, ctx: &egui::Context) {
        let Some(question) = &mut self.question else { return };
        match question.show(ctx, self.session.lock(), &self.asks) {
            None => {}
            Some(Answered::Over(by)) => {
                self.question = None;
                self.security = by;
            }
            Some(Answered::Yes(wants, by)) => {
                self.question = None;
                self.session.opened(&by);
                self.go_on(ctx, wants, by);
            }
        }
    }

    /// Whether to let someone receive: one question at a time.
    fn approval_question(&mut self, ctx: &egui::Context) {
        if self.question.is_some() || self.asking_to_close {
            return;
        }
        let waiting = self.jobs.iter().rev().find_map(|job| {
            let view = job.view.lock().expect("view");
            let request = view.requests.first().filter(|_| !view.phase.is_over())?.clone();
            Some((job, request, view.name.clone(), view.files, view.total))
        });
        let Some((job, request, name, files, total)) = waiting else {
            self.asking_about = None;
            return;
        };
        // A question that takes the place of another does not take the click
        // that was on its way to that one.
        let since = match &self.asking_about {
            Some((receiver, since)) if *receiver == request.receiver => *since,
            _ => self.asking_about.insert((request.receiver.clone(), Instant::now())).1,
        };
        let ready = since.elapsed() >= NOT_THAT_CLICK;
        if !ready {
            ctx.request_repaint_after(NOT_THAT_CLICK);
        }
        let mut answer = None;
        egui::Modal::new(egui::Id::unique("carrick-approve")).show(ctx, |ui| egui::Frame::new().inner_margin(egui::Margin::same(12)).show(ui, |ui| {
            ui.set_width(420.0);
            ui.heading(t("Let it receive?"));
            ui.add_space(6.0);
            let who = request.name.clone().unwrap_or_else(|| t("A computer that gives no name").into());
            ui.add(egui::Label::new(RichText::new(tf("{0} entered the code of {1}", &[&who, &name])).strong()).wrap());
            let mut line: Vec<String> = request.address.iter().map(|a| a.to_string()).collect();
            line.push(format!("{}, {}", fmt::files(files), fmt::bytes(total)));
            match request.route {
                Some(Route::Direct) => line.push(t("direct connection").into()),
                Some(Route::Relay) => line.push(t("through a relay").into()),
                None => {}
            }
            ui.label(RichText::new(line.join(" · ")).color(look::weak(ui)));
            ui.add_space(4.0);
            ui.label(RichText::new(t("The other computer gives that name: check it is who you expect.")).small().color(look::weak(ui)));
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if look::primary(ui, ready, t(ALLOW)).clicked() && ready {
                    answer = Some(true);
                }
                if look::button_ex(ui, ready, t(REFUSE), None, egui::vec2(0.0, 30.0)).clicked() && ready {
                    answer = Some(false);
                }
            });
        }));
        if let Some(yes) = answer {
            job.allow(&request.receiver, yes);
        }
    }

    /// Beside Send and Receive: that this window is unlocked, and until when.
    fn unlocked_note(&mut self, ui: &mut Ui) {
        let Some(left) = self.session.left() else { return };
        let text = match left {
            Some(left) => {
                ui.ctx().request_repaint_after(Duration::from_secs(1));
                tf("Unlocked, {0}", &[&fmt::eta(left)])
            }
            None => t("Unlocked until it closes").into(),
        };
        if ui.link(RichText::new(text).small().color(look::weak(ui))).on_hover_text(t("Click to lock it now")).clicked() {
            self.session.close();
        }
    }

    /// Whether transfers started now tell about their ending in a notification.
    fn notifies(&self) -> bool {
        self.settings.notify && self.prefs.notify
    }

    /// What was found interrupted when the window opened: resumed at once if
    /// the person chose so, and told about in a notification when the window
    /// opened by itself at login.
    fn after_first_look(&mut self, ctx: &egui::Context) {
        let count = self.unfinished.len();
        if count == 0 {
            return;
        }
        let names: Vec<String> = self.unfinished.iter().map(|r| r.name.clone()).filter(|n| !n.is_empty()).collect();
        let list = if names.is_empty() { String::new() } else { format!(": {}", names.join(", ")) };
        if self.prefs.resume_by_itself {
            self.interrupted = None;
            for record in std::mem::take(&mut self.unfinished) {
                self.resume(ctx, record);
            }
            if self.notifies() {
                let what = tn(count as u64, "1 interrupted transfer resumed", "{0} interrupted transfers resumed", &[]);
                carrick_core::system::notify(&format!("Carrick: {what}"), &tf("They carry on where they were{0}.", &[&list]));
            }
        } else if self.settings.background && self.notifies() {
            let what = tn(count as u64, "1 transfer was interrupted", "{0} transfers were interrupted", &[]);
            carrick_core::system::notify(&format!("Carrick: {what}"), &tf("Open Carrick to resume{0}.", &[&list]));
        }
    }

    /// Opens the folder of each receive that just finished, if the person chose so.
    fn open_what_arrived(&mut self) {
        if !self.prefs.open_when_received {
            return;
        }
        let mut open = Vec::new();
        for job in &self.jobs {
            let mut view = job.view.lock().expect("view");
            if view.kind == Kind::Receive && view.phase == Phase::Done && !view.opened {
                view.opened = true;
                if let Some(dest) = view.dest.clone() {
                    open.push(dest);
                }
            }
        }
        for dest in open {
            self.opened = Some(dest.clone());
            if self.open_folders {
                if let Err(e) = open_in_system(&dest) {
                    self.problem = Some(tf("Could not open {0}: {1}", &[&dest.display(), &e]));
                }
            }
        }
    }

    /// Closing with something copying asks first: pause everything and close
    /// (it is left resumable), or keep copying with the window minimized.
    fn handle_close(&mut self, ctx: &egui::Context) {
        let running = self.running() > 0;
        if ctx.input(|i| i.viewport().close_requested()) && running {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            if self.closing.is_none() {
                if self.prefs.ask_before_closing {
                    self.asking_to_close = true;
                } else {
                    // Not asked: the safe answer, everything paused and resumable.
                    self.jobs.iter().filter(|j| j.is_running()).for_each(Job::stop);
                    self.closing = Some(Instant::now());
                }
            }
        }
        if !running {
            self.asking_to_close = false;
        }
        if self.asking_to_close {
            self.close_question(ctx);
        }
        if let Some(since) = self.closing {
            if !running || since.elapsed() > CLOSE_LIMIT {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    /// The question when the window is closed while transfers run. Copies
    /// (something on its way) and sends only on offer (nobody copying them)
    /// are told apart: closing pauses a copy, but only ends an offer.
    fn close_question(&mut self, ctx: &egui::Context) {
        let mut copying = Vec::new();
        let mut offers = Vec::new();
        for job in self.jobs.iter().filter(|j| j.is_running()) {
            let view = job.view.lock().expect("view");
            if view.only_on_offer() {
                offers.push(view.name.clone());
            } else {
                copying.push(match view.fraction() {
                    Some(f) if view.kind == Kind::Receive => format!("{} ({}%)", view.name, (f * 100.0).floor()),
                    _ => view.name.clone(),
                });
            }
        }
        let wording = CloseWording::for_counts(copying.len(), offers.len(), self.tray);
        let only_offers = copying.is_empty();
        let names: Vec<String> = copying.into_iter().chain(offers).collect();
        let mut answer = None;
        egui::Modal::new(egui::Id::unique("carrick-close")).show(ctx, |ui| egui::Frame::new().inner_margin(egui::Margin::same(12)).show(ui, |ui| {
            ui.set_width(440.0);
            ui.heading(&wording.heading);
            ui.add_space(4.0);
            ui.label(names.join(", "));
            ui.add_space(4.0);
            ui.label(RichText::new(&wording.note).color(look::weak(ui)));
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if look::brand(ui, wording.keep).on_hover_text(wording.keep_how).clicked() {
                    answer = Some(CloseAnswer::Minimize);
                }
                // Reddish when it ends the offers; pausing copies loses nothing.
                let close = if only_offers {
                    look::button_colored(ui, wording.close, look::bad(ui))
                } else {
                    look::button(ui, wording.close)
                };
                if close.clicked() {
                    answer = Some(CloseAnswer::PauseAndClose);
                }
                if look::button(ui, t("Don't close")).clicked() {
                    answer = Some(CloseAnswer::Stay);
                }
            });
        }));
        let Some(answer) = answer else { return };
        self.asking_to_close = false;
        match answer {
            CloseAnswer::Minimize => self.out_of_the_way(ctx),
            CloseAnswer::PauseAndClose => self.quit(ctx),
            CloseAnswer::Stay => {}
        }
    }

    /// Out of the way while transfers carry on: hidden with the icon next to
    /// the clock, or minimized to the taskbar when there is no icon.
    fn out_of_the_way(&mut self, ctx: &egui::Context) {
        if self.tray {
            self.hidden = true;
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        } else {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
        }
    }

    /// The icon next to the clock was clicked: the window comes back, in front.
    pub fn bring_back(&mut self, ctx: &egui::Context) {
        self.hidden = false;
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
    }

    /// Closes Carrick for good: what runs pauses first, resumable next time,
    /// and the window closes once it has (or after `CLOSE_LIMIT`).
    pub fn quit(&mut self, ctx: &egui::Context) {
        if self.running() == 0 {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        self.jobs.iter().filter(|j| j.is_running()).for_each(Job::stop);
        self.closing = Some(Instant::now());
    }

    fn tabs(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            // No name here: the title bar of the window already says it. The
            // knot of the icon instead.
            // The knot goes back to the main screen from History or About.
            look::knot(ui);
            ui.add_space(6.0);
            if look::tab(ui, self.screen == Screen::Home, "Transfers", t("Transfers")).clicked() {
                self.screen = Screen::Home;
                self.scanned = None;
            }
            if look::tab(ui, self.screen == Screen::History, "History", t("History")).clicked() {
                self.screen = Screen::History;
                self.history = self.settings.home.history();
                self.history.truncate(self.prefs.history_shows);
            }
            // On the right: Settings, which holds the look, updates and About.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // A gear, the same in every language; its name shows on hover.
                if look::tab(ui, self.screen == Screen::Settings, "Settings", SETTINGS_ICON).on_hover_text(t("Settings")).clicked() {
                    self.screen = Screen::Settings;
                    self.starts_with_system = None;
                }
                #[cfg(not(feature = "store"))]
                self.update_news(ui);
            });
        });
        ui.separator();
        #[cfg(not(feature = "store"))]
        self.update_notice(ui);
    }

    /// A new version, in a few words beside the gear.
    #[cfg(not(feature = "store"))]
    fn update_news(&mut self, ui: &mut Ui) {
        let news = match self.updater.as_ref().map(Updater::state) {
            Some(UpdateState::Downloading { version } | UpdateState::Ready { version, .. }) => Some(tf("Updating to {0}", &[&version])),
            Some(UpdateState::Available { version, .. }) if !self.updater.as_ref().is_some_and(|u| u.later) => {
                Some(tf("Carrick {0} is out", &[&version]))
            }
            _ => None,
        };
        if let Some(news) = news {
            if ui.link(RichText::new(news).small().color(look::good(ui))).on_hover_text(t("See Settings, Updates")).clicked() {
                self.screen = Screen::Settings;
            }
        }
    }

    // ---------------------------------------------------------------- send

    /// Adds files or folders to send.
    pub fn choose(&mut self, paths: Vec<PathBuf>) {
        for path in paths {
            if !self.send.paths.contains(&path) {
                self.send.paths.push(path);
            }
        }
    }

    /// The main screen: where transfers start, and every transfer beside it.
    fn home_screen(&mut self, ui: &mut Ui, hovering: bool) {
        let width = ui.available_width();
        if width < TWO_COLUMNS {
            // Narrow: one column, the transfers under the form.
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                column(ui, |ui| {
                    self.start_column(ui, hovering);
                    ui.add_space(16.0);
                    ui.separator();
                    ui.add_space(8.0);
                    self.transfers_column(ui);
                });
            });
            return;
        }
        let height = ui.available_height();
        let left = (width * LEFT_SHARE).clamp(LEFT_MIN, LEFT_MAX);
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(egui::vec2(left, height), Layout::top_down(Align::Min), |ui| {
                ui.set_width(left);
                ScrollArea::vertical().id_salt("start").auto_shrink([false, false]).show(ui, |ui| {
                    egui::Frame::new().inner_margin(egui::Margin { left: 18, right: 14, top: 14, bottom: 14 }).show(ui, |ui| {
                        ui.set_width(left - 32.0);
                        self.start_column(ui, hovering);
                    });
                });
            });
            ui.separator();
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), height), Layout::top_down(Align::Min), |ui| {
                ScrollArea::vertical().id_salt("transfers").auto_shrink([false, false]).show(ui, |ui| {
                    egui::Frame::new().inner_margin(egui::Margin { left: 14, right: 18, top: 14, bottom: 14 }).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        self.transfers_column(ui);
                    });
                });
            });
        });
    }

    /// The left column: Send or Receive, and its form.
    fn start_column(&mut self, ui: &mut Ui, hovering: bool) {
        ui.horizontal(|ui| {
            for (mode, label) in [(Mode::Send, k("Send")), (Mode::Receive, k("Receive"))] {
                if look::mode_tab(ui, self.mode == mode, label, t(label)).clicked() {
                    self.mode = mode;
                }
            }
            self.unlocked_note(ui);
        });
        ui.add_space(10.0);
        match self.mode {
            Mode::Send => self.send_form(ui, hovering),
            Mode::Receive => self.receive_form(ui),
        }
    }

    fn send_form(&mut self, ui: &mut Ui, hovering: bool) {
        let mut browse = false;
        look::drop_zone(ui, hovering, |ui| {
            ui.label(RichText::new(t("Drop files or a folder here")).size(if look::terminal() { 15.0 } else { 18.0 }));
            ui.add_space(6.0);
            ui.label(RichText::new(t("or")).color(look::weak(ui)));
            ui.add_space(6.0);
            // One button for files and folders alike: Carrick's own browser.
            let busy = self.dialog.is_some() || self.browser.is_some();
            if look::button_ex(ui, !busy, t("Choose in PC…"), None, egui::vec2(200.0, 34.0)).clicked() {
                browse = true;
            }
        });
        if browse {
            self.browser = Some(Browser::new(self.browsed.clone()));
        }

        if !self.send.paths.is_empty() {
            ui.add_space(8.0);
            ui.label(RichText::new(t("To send:")).strong());
            let mut remove = None;
            for (i, path) in self.send.paths.iter().enumerate() {
                // Remove first, at the right edge; the name and the folder take
                // what is left and are cut short there, so a long one never
                // widens the column and pushes "Now" out of the window.
                ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 24.0), Layout::right_to_left(Align::Center), |ui| {
                    if look::small_button(ui, t("Remove")).on_hover_text(t("Do not send this")).clicked() {
                        remove = Some(i);
                    }
                    let room = ui.available_width();
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.set_max_width(room);
                        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.display().to_string());
                        let parent = path.parent().map(|p| p.display().to_string()).unwrap_or_default();
                        // The name keeps most of the room; the folder gets the rest.
                        let name_room = room * 0.7;
                        ui.scope(|ui| {
                            ui.set_max_width(name_room);
                            ui.add(egui::Label::new(RichText::new(name).strong()).truncate())
                        })
                        .inner
                        .on_hover_text(path.display().to_string());
                        ui.add(egui::Label::new(RichText::new(parent).small().color(look::weak(ui))).truncate());
                    });
                });
            }
            if let Some(i) = remove {
                self.send.paths.remove(i);
            }
        }

        // No choice between a code and a long ticket any more: the four
        // words also work between computers on the same network without the
        // Internet (see `carrick_core::lan`). The terminal keeps `--ticket`.
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            let title = t(SEND_ANONYMOUSLY);
            look::switch(ui, &mut self.send.anonymous, title);
            if ui.add(egui::Label::new(title).sense(egui::Sense::click())).clicked() {
                self.send.anonymous = !self.send.anonymous;
            }
        });
        ui.label(
            RichText::new(t("The other computer's History will show neither this computer's name nor its IP address. The copy still goes directly, so the address is not hidden from the network."))
                .small()
                .color(look::weak(ui)),
        );
        ui.add_space(12.0);
        let missing = self.send.paths.is_empty().then_some(t("Choose files or a folder to send first."));
        if look::primary_needing(ui, missing, t("Start sending")) {
            self.want(&ui.ctx().clone(), Wants::Send);
        }
    }

    fn start_send(&mut self, ctx: &egui::Context, unlocked: Unlocked) {
        let paths = self.send.paths.clone();
        let ticket = self.send.ticket;
        let anonymous = std::mem::take(&mut self.send.anonymous);
        let expires = self.choices.expires;
        let approvals = self.choices.approve.then(Approvals::asking);
        let answers = approvals.clone();
        let home = self.settings.home.clone();
        let net = self.net();
        let absolute: Vec<PathBuf> = paths.iter().map(|p| std::path::absolute(p).unwrap_or_else(|_| p.clone())).collect();
        let (go, turn) = tokio::sync::watch::channel(self.line_is_free());
        let adds = send::Adds::new();
        let more = adds.clone();
        let mut job = Job::start(
            self.runtime(),
            ctx,
            JobView { anonymous, approve: approvals.is_some(), ..JobView::new(Kind::Send) },
            self.notifies(),
            move |record, view| {
                view.id.as_deref() == Some(record.id.as_str())
                    || (record.role == Role::Send && record.root.is_none() && record.sources == absolute)
            },
            move |events, stop| async move {
                let opts = SendOptions { paths, ticket, receivers: None, net, turn: Some(turn), adds: Some(more), anonymous, expires, approvals, unlocked };
                send::send(&home, opts, events, stop).await.map(Finish::Sent)
            },
        );
        job.turn = Some(go);
        job.adds = Some(adds);
        job.approvals = answers;
        job.place = self.next_place();
        self.send.current = Some(job.view.clone());
        self.jobs.insert(0, job);
        // It is followed on the right, with its code: the form is ready for another.
        self.send.paths.clear();
    }

    // ------------------------------------------------------- line of sends

    /// The place after every send in line.
    fn next_place(&self) -> i64 {
        self.jobs.iter().filter(|j| j.turn.is_some()).map(|j| j.place + 1).max().unwrap_or(0)
    }

    /// Whether a send started now could go on at once: no send in line
    /// still has someone waiting for it.
    fn line_is_free(&self) -> bool {
        !self.jobs.iter().any(|j| j.turn.is_some() && j.is_running() && !served(&j.view.lock().expect("view")))
    }

    /// Gives the turn to the first send in line that still has work, and
    /// holds back the others. A send someone already has in full stays on
    /// offer for latecomers without holding the line.
    fn line_up(&self) {
        let mut sends: Vec<&Job> = self.jobs.iter().filter(|j| j.turn.is_some() && j.is_running()).collect();
        sends.sort_by_key(|j| j.place);
        let mut taken = false;
        for job in sends {
            let go = if served(&job.view.lock().expect("view")) {
                true
            } else if !taken {
                taken = true;
                true
            } else {
                false
            };
            if let Some(turn) = &job.turn {
                turn.send_if_modified(|now| std::mem::replace(now, go) != go);
            }
        }
    }

    /// Puts a send at the front of the line; the one it passes pauses and
    /// carries on after it.
    fn first(&mut self, view: &Arc<Mutex<JobView>>) {
        let front = self.jobs.iter().filter(|j| j.turn.is_some()).map(|j| j.place).min().unwrap_or(0);
        if let Some(job) = self.jobs.iter_mut().find(|j| Arc::ptr_eq(&j.view, view)) {
            job.place = front - 1;
        }
        self.line_up();
    }

    // ------------------------------------------------------------- receive

    /// Always the form: a receive, once started, is followed on the right.
    fn receive_form(&mut self, ui: &mut Ui) {
        // The first thing to do here, so it looks like it: in the same blue
        // box the sender sees the code in, with the words large.
        look::code_frame(ui, |ui| {
            let label = ui.label(RichText::new(t("Code")).strong().size(17.0));
            ui.label(
                RichText::new(t("Type or paste the four words the sender sees, or the long code."))
                    .small()
                    .color(look::weak(ui)),
            );
            ui.add_space(2.0);
            ui.add(
                TextEdit::singleline(&mut self.receive.code)
                    .hint_text("payday-launch-limping-expenses")
                    .font(egui::FontId::monospace(18.0))
                    .text_color(look::code_color(ui))
                    .margin(egui::Margin::symmetric(10, 8))
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(label.id);
        });
        ui.add_space(10.0);
        let label = ui.label(RichText::new(t("Save to")).strong());
        let mut pick = false;
        let mut chosen = None;
        let mut drop_folder = None;
        ui.horizontal(|ui| {
            let button_width = 84.0;
            let menu_width = 34.0;
            // The text box draws its margin outside the width it is given.
            let margin = 8.0;
            let width = ui.available_width() - button_width - menu_width - margin - 2.0 * ui.spacing().item_spacing.x;
            ui.add(TextEdit::singleline(&mut self.receive.dest).desired_width(width)).labelled_by(label.id);
            // The folders used lately, to pick one without looking for it.
            let recent = &self.receive.recent;
            let current = self.receive.dest.trim().to_string();
            ui.add_enabled_ui(!recent.is_empty(), |ui| {
                ui.menu_button(RECENT_ICON, |ui| {
                    // A fixed width, so the crosses stay inside the window.
                    ui.set_width(400.0);
                    ui.label(RichText::new(t("Recent folders")).small().color(look::weak(ui)));
                    for (i, folder) in recent.iter().enumerate() {
                        let shown = folder.display().to_string();
                        // The cross first, from the right, so a long path is
                        // cut short instead of pushing it out of sight.
                        ui.horizontal(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.small_button(REMOVE_ICON).on_hover_text(t("Take it off this list")).clicked() {
                                    drop_folder = Some(i);
                                }
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    let item = egui::Button::selectable(same_folder(&shown, &current), &shown).truncate();
                                    if ui.add(item).clicked() {
                                        chosen = Some(shown.clone());
                                        ui.close();
                                    }
                                });
                            });
                        });
                    }
                })
                .response
                .on_hover_text(t("Folders used lately"));
            });
            pick = look::button_ex(ui, self.dialog.is_none(), t("Choose…"), None, egui::vec2(button_width, 30.0)).clicked();
        });
        if let Some(folder) = chosen {
            self.receive.dest = folder;
        }
        if let Some(i) = drop_folder {
            self.receive.recent.remove(i);
            write_folders(&self.settings.home, &self.receive.recent);
        }
        if pick {
            self.pick(ui.ctx(), Picking::Destination);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(t("If a file already exists:"));
            egui::ComboBox::from_id_salt("existing")
                .selected_text(existing_label(self.receive.existing))
                .show_ui(ui, |ui| {
                    for choice in [Existing::Ask, Existing::Replace, Existing::Skip, Existing::KeepBoth] {
                        ui.selectable_value(&mut self.receive.existing, choice, existing_label(choice));
                    }
                });
        });
        ui.label(
            RichText::new(t("Files already here and identical never travel. Keep both saves the incoming one beside the old, as name (2).ext."))
                .small()
                .color(look::weak(ui)),
        );
        ui.add_space(8.0);
        let missing = if self.receive.code.trim().is_empty() {
            Some(t("Type the code from the other computer first."))
        } else if self.receive.dest.trim().is_empty() {
            Some(t("Choose where to save first."))
        } else {
            None
        };
        if look::primary_needing(ui, missing, t("Start receiving")) {
            self.want(&ui.ctx().clone(), Wants::Receive);
        }
    }

    fn start_receive(&mut self, ctx: &egui::Context, unlocked: Unlocked) {
        let key = self.receive.code.trim().to_string();
        let dest = PathBuf::from(self.receive.dest.trim());
        // Remembered first in the list, and offered first next time.
        let shown = dest.display().to_string();
        self.receive.recent.retain(|f| !same_folder(&f.display().to_string(), &shown));
        self.receive.recent.insert(0, dest.clone());
        self.receive.recent.truncate(RECENT_FOLDERS);
        write_folders(&self.settings.home, &self.receive.recent);
        let existing = self.receive.existing;
        let (ask, answers) = recv::answers();
        let home = self.settings.home.clone();
        let net = self.net();
        let view = JobView { dest: Some(dest.clone()), ..JobView::new(Kind::Receive) };
        let mine = key.clone();
        let job = Job::start(
            self.runtime(),
            ctx,
            view,
            self.notifies(),
            move |record, _| record.role == Role::Receive && record.key.as_deref() == Some(mine.as_str()),
            move |events, stop| async move {
                let opts = ReceiveOptions { key, dest, existing, answers: Some(answers), seed: false, net, unlocked };
                recv::receive(&home, opts, events, stop).await.map(Finish::Received)
            },
        );
        let mut job = job;
        job.answer = Some(ask);
        self.receive.current = Some(job.view.clone());
        self.jobs.insert(0, job);
        // It is followed on the right: the form is ready for another code.
        self.receive.code.clear();
    }


    // --------------------------------------------------------------- about

    /// What Carrick is, its version, its licence and whose work it uses.
    fn about_section(&mut self, ui: &mut Ui) {
        ui.label(RichText::new(tf("Version {0}", &[&carrick_core::VERSION])).strong());
        ui.label(t("Send files and folders from one computer to another: directly when the networks allow it, encrypted end to end, verified piece by piece, and carrying on by itself after a dropped connection."));
        ui.add_space(10.0);
        ui.label(RichText::new(t("Licence")).strong());
        ui.label(tf("Copyright © 2026 {0}. Carrick is free software, licensed under the MIT licence or the Apache License 2.0, at your option.", &[&AUTHOR]));
        #[cfg(not(feature = "store"))]
        ui.hyperlink_to(REPOSITORY.trim_start_matches("https://"), REPOSITORY);
        ui.add_space(4.0);
        for (title, text) in [("MIT licence", LICENSE_MIT), ("Apache License 2.0", LICENSE_APACHE)] {
            ui.collapsing(title, |ui| {
                ScrollArea::vertical().id_salt(title).max_height(260.0).show(ui, |ui| {
                    ui.label(RichText::new(text).small().monospace());
                });
            });
        }
        ui.add_space(10.0);
        ui.label(RichText::new(t("Privacy")).strong());
        #[cfg(feature = "store")]
        ui.label(t("Carrick has no accounts and does not report your use of it to its author. What it writes down about your transfers stays on this computer, relay reports included: they are off unless you turn them on, and only you can share them. To connect two computers it uses lookup and relay servers, and public servers that tell it its own address; they see network addresses but cannot read your files. The Microsoft Store looks after new versions."));
        #[cfg(not(feature = "store"))]
        ui.label(t("Carrick has no accounts and does not report your use of it to its author. What it writes down about your transfers stays on this computer, relay reports included: they are off unless you turn them on, and only you can share them. To connect two computers it uses lookup and relay servers, and public servers that tell it its own address; they see network addresses but cannot read your files, and it asks GitHub for new versions."));
        #[cfg(not(feature = "store"))]
        ui.hyperlink_to("docs/relay-reports.md", format!("{REPOSITORY}/blob/main/docs/relay-reports.md"));
        ui.add_space(10.0);
        ui.label(RichText::new(t("Third-party software")).strong());
        ui.label(t("Carrick is built on open-source libraries, among them iroh and iroh-blobs by n0, and egui. Their licences come with Carrick, in THIRD-PARTY-LICENSES.txt."));
        ui.add_space(4.0);
        ui.label(t(WORD_LIST_CREDIT));
        ui.horizontal_wrapped(|ui| {
            ui.hyperlink_to("eff.org/dice", "https://www.eff.org/dice");
            ui.label("·");
            ui.hyperlink_to("CC BY 3.0 US", "https://creativecommons.org/licenses/by/3.0/us/");
        });
        ui.add_space(4.0);
        match third_party_licences() {
            Some(path) => {
                if look::button(ui, t("Open the third-party licences")).clicked() {
                    if let Err(e) = open_in_system(&path) {
                        self.problem = Some(tf("Could not open {0}: {1}", &[&path.display(), &e]));
                    }
                }
                ui.label(RichText::new(path.display().to_string()).small().color(look::weak(ui)));
            }
            None => {
                ui.label(RichText::new(t("Not found next to this copy of Carrick (it comes with the installers).")).small().color(look::weak(ui)));
            }
        }
    }

    /// The notice under the tabs when a newer version is out: "Update now"
    /// or "Later". Nothing is downloaded until the person chooses.
    #[cfg(not(feature = "store"))]
    fn update_notice(&mut self, ui: &mut Ui) {
        let runtime = self.runtime().clone();
        let home = &self.settings.home;
        let Some(updater) = &mut self.updater else { return };
        let UpdateState::Available { version, page, installable } = updater.state() else { return };
        if updater.later {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(tf("Carrick {0} is out.", &[&version])).color(look::good(ui)));
            if installable {
                if look::primary(ui, true, t("Update now")).on_hover_text(t("Downloads it, checks its signature, and installs it when no transfer is running; the window opens again")).clicked() {
                    updater.update_now(&runtime, home, ui.ctx());
                }
            } else {
                ui.hyperlink_to(t("Get it"), &page);
            }
            if look::button(ui, t("Later")).clicked() {
                updater.later = true;
            }
        });
        ui.add_space(4.0);
    }

    /// Updates: looking for new versions, where updating stands, "Update
    /// now", "Look now" and "Go back".
    #[cfg(not(feature = "store"))]
    fn updates_section(&mut self, ui: &mut Ui) {
        let runtime = self.runtime().clone();
        let home = &self.settings.home;
        let Some(updater) = &mut self.updater else { return };
        let mut on = updater.enabled;
        let title = t("Look for new versions");
        if look::setting_row(ui, title, t("On GitHub, when the window opens and then once a day."), |ui| {
            look::switch(ui, &mut on, title).changed()
        }) {
            if let Err(e) = updater.set_enabled(home, on) {
                self.problem = Some(format!("{e:#}"));
            }
        }
        // Only a copy that can install updates by itself offers it.
        if updater.can_install() {
            let mut by_itself = updater.by_itself;
            let title = t("Install new versions by themselves");
            if look::setting_row(
                ui,
                title,
                t("Off: Carrick shows Update now and waits for you. On: it downloads a new version, checks its signature and installs it when no transfer is running."),
                |ui| look::switch(ui, &mut by_itself, title).changed(),
            ) {
                if let Err(e) = updater.set_by_itself(home, by_itself) {
                    self.problem = Some(format!("{e:#}"));
                }
            }
        }
        let go_back = look::card(ui, |ui| self.update_state(ui, runtime));
        if go_back {
            self.want(&ui.ctx().clone(), Wants::GoBack);
        }
    }

    /// The version running, where updating stands, and its buttons. True when
    /// going back was confirmed.
    #[cfg(not(feature = "store"))]
    fn update_state(&mut self, ui: &mut Ui, runtime: tokio::runtime::Handle) -> bool {
        let mut go_back = false;
        let home = &self.settings.home;
        let Some(updater) = &mut self.updater else { return false };
        ui.label(RichText::new(tf("Version {0}", &[&env!("CARGO_PKG_VERSION")])).color(ui.visuals().strong_text_color()));
        let state = updater.state();
        let weak = look::weak(ui);
        match &state {
            UpdateState::Idle => {}
            UpdateState::Checking => {
                ui.label(RichText::new(t("Looking for a newer version…")).color(weak));
            }
            UpdateState::UpToDate => {
                ui.label(RichText::new(t("This is the newest version.")).color(weak));
            }
            UpdateState::Available { version, page, installable: true } => {
                ui.label(tf("Carrick {0} is out. Update now downloads it, checks its signature and installs it when no transfer is running; the window opens again. You can go back to this version afterwards.", &[version]));
                ui.horizontal(|ui| {
                    if look::primary(ui, true, t("Update now")).clicked() {
                        updater.update_now(&runtime, home, ui.ctx());
                    }
                    ui.hyperlink_to(t("What is new"), page);
                });
            }
            UpdateState::Available { version, page, installable: false } => {
                ui.label(tf("Carrick {0} is out. This copy cannot install it by itself: get it from its page.", &[version]));
                ui.hyperlink_to(page.trim_start_matches("https://"), page);
            }
            UpdateState::Downloading { version } => {
                ui.label(RichText::new(tf("Downloading Carrick {0} and checking its signature…", &[version])).color(weak));
            }
            UpdateState::Ready { version, .. } => {
                ui.label(tf("Carrick {0} is downloaded and its signature checks out. It installs when no transfer is running on this computer, and the window opens again.", &[version]));
            }
            UpdateState::Installing { version } => {
                ui.label(tf("Installing Carrick {0}…", &[version]));
            }
            UpdateState::Failed(why) => {
                ui.label(RichText::new(tf("Could not update: {0}", &[&i18n::t_any(why)])).color(look::caution(ui)));
            }
        }
        if let (UpdateState::Ready { .. }, Some(why)) = (&state, updater.no_back()) {
            ui.label(RichText::new(tf("Going back to this version will not be possible: {0}", &[&i18n::t_any(&why.to_string())])).color(look::caution(ui)));
        }
        if !matches!(state, UpdateState::Checking | UpdateState::Downloading { .. } | UpdateState::Ready { .. } | UpdateState::Installing { .. })
            && look::button(ui, t("Look now")).clicked()
        {
            updater.look(&runtime, ui.ctx());
        }
        // Going back to the version before the last update.
        let busy = matches!(state, UpdateState::Downloading { .. } | UpdateState::Ready { .. } | UpdateState::Installing { .. });
        if let (Some(previous), true, false) = (updater.previous(), updater.can_install(), busy) {
            ui.add_space(6.0);
            if !self.confirm_back {
                if look::button(ui, &tf("Go back to {0}", &[&previous.version]))
                    .on_hover_text(t("Installs the version you had before the last update; transfers and settings stay as they are"))
                    .clicked()
                {
                    self.confirm_back = true;
                }
            } else {
                ui.label(tf(
                    "Go back to Carrick {0}? The window closes, that version is installed, and the window opens again. Transfers and settings stay as they are.",
                    &[&previous.version],
                ));
                ui.horizontal(|ui| {
                    if look::button(ui, &tf("Go back to {0}", &[&previous.version])).clicked() {
                        self.confirm_back = false;
                        go_back = true;
                    }
                    if look::button(ui, t("Cancel")).clicked() {
                        self.confirm_back = false;
                    }
                });
            }
        }
        go_back
    }

    // ----------------------------------------------------------- transfers

    /// Reads from disk the transfers of this computer that did not finish:
    /// those another Carrick is running, and those nothing is running.
    pub fn scan(&mut self) {
        send::end_expired(&self.settings.home);
        match self.settings.home.list() {
            Ok(records) => {
                let home = &self.settings.home;
                let (elsewhere, unfinished): (Vec<Record>, Vec<Record>) = records
                    .into_iter()
                    .filter(|r| r.state == State::Active)
                    // Paused in this window: shown with its own card, not twice.
                    .filter(|r| !self.jobs.iter().any(|j| j.owns(r)))
                    .rev()
                    .partition(|r| home.is_running(&r.id));
                self.elsewhere = elsewhere
                    .into_iter()
                    .map(|r| {
                        let progress = home.progress(&r.id);
                        (r, progress)
                    })
                    .collect();
                // The first look, when the window opens: what a power cut or
                // a closed window left half way is told about at once.
                if !self.looked && !unfinished.is_empty() {
                    self.interrupted = Some(unfinished.len());
                }
                self.looked = true;
                self.unfinished = unfinished;
                self.problem = None;
            }
            Err(e) => self.problem = Some(tf("Could not read the list of transfers: {0}", &[&format!("{e:#}")])),
        }
        self.history = self.settings.home.history();
        self.history.truncate(self.prefs.history_shows);
        self.scanned = Some(Instant::now());
    }

    /// What was copied lately from this send's card, to say so beside its buttons.
    fn copied_from(&self, view: &Arc<Mutex<JobView>>) -> Option<Copied> {
        self.copied
            .as_ref()
            .filter(|(v, _, at)| Arc::ptr_eq(v, view) && at.elapsed() < Duration::from_secs(2))
            .map(|(_, what, _)| *what)
    }

    /// The right column: every transfer, live. A notice about what was cut
    /// short before the window opened; what is being copied or paused now;
    /// what was left interrupted on this computer; what finished here.
    fn transfers_column(&mut self, ui: &mut Ui) {
        if let Some(problem) = &self.problem {
            ui.colored_label(look::bad(ui), problem);
        }
        let ctx = ui.ctx().clone();

        // A power cut or a window closed half way: said at once, not left to
        // be found. Until answered, or until there is nothing left to resume.
        if self.unfinished.is_empty() {
            self.interrupted = None;
        }
        if self.interrupted.is_some() {
            let count = self.unfinished.len();
            let mut answer = None;
            look::notice(ui, |ui| {
                ui.label(
                    RichText::new(tn(count as u64, "1 transfer was interrupted", "{0} transfers were interrupted", &[]))
                        .strong()
                        .size(15.0),
                );
                ui.label(t("Carrick or the computer closed while they were running. What arrived is kept."));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if look::brand(ui, t("Resume all")).clicked() {
                        answer = Some(true);
                    }
                    if look::button(ui, t("Not now")).clicked() {
                        answer = Some(false);
                    }
                });
            });
            ui.add_space(10.0);
            match answer {
                Some(true) => {
                    self.interrupted = None;
                    for record in std::mem::take(&mut self.unfinished) {
                        self.resume(&ctx, record);
                    }
                }
                Some(false) => self.interrupted = None,
                None => {}
            }
        }

        // Now: running, and paused here (they carry on from their card).
        let now: Vec<&Job> = self
            .jobs
            .iter()
            .filter(|j| j.is_running() || j.view.lock().expect("view").phase == Phase::Stopped)
            .collect();
        let mut action = None;
        ui.horizontal(|ui| {
            look::heading(ui, t("Now"));
            let count = now.len() + self.elsewhere.len();
            if count > 0 {
                ui.label(RichText::new(tn(count as u64, "1 transfer", "{0} transfers", &[])).color(look::weak(ui)));
            }
        });
        ui.add_space(4.0);
        if now.is_empty() && self.elsewhere.is_empty() {
            ui.label(RichText::new(t("Nothing is being copied right now. What you send or receive appears here, as it goes.")).color(look::weak(ui)));
        }
        for job in now {
            let view = job.view.lock().expect("view").clone();
            let confirming = self.confirm_cancel.as_ref().is_some_and(|c| Arc::ptr_eq(c, &job.view));
            if let Some(pressed) = job_card(ui, &view, false, self.copied_from(&job.view), confirming) {
                action = Some((pressed, job.view.clone()));
            }
            ui.add_space(6.0);
        }
        for (record, progress) in &self.elsewhere {
            elsewhere_card(ui, record, progress.as_ref());
            ui.add_space(6.0);
        }
        if let Some((action, view)) = action.take() {
            self.act(&ctx, action, &view);
        }

        let mut resume = None;
        let mut forget = None;
        if !self.unfinished.is_empty() {
            ui.add_space(12.0);
            look::heading(ui, t("Interrupted"));
            ui.label(RichText::new(t("Stopped before the end, when Carrick or the computer closed. Resume carries on where it was.")).color(look::weak(ui)));
            ui.add_space(4.0);
            for record in &self.unfinished {
                let asking = self.forgetting.as_deref() == Some(record.id.as_str());
                look::card(ui, |ui| {
                    // Buttons first, from the right, so long names are cut
                    // short with "…" instead of pushing the card wider.
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if asking {
                                if look::button_colored(ui, t("Cancel it"), look::bad(ui)).clicked() {
                                    forget = Some(record.id.clone());
                                }
                                if look::button(ui, t("Keep it")).clicked() {
                                    self.forgetting = None;
                                }
                            } else {
                                if look::button_colored(ui, t("Cancel"), look::bad(ui)).on_hover_text(t("Stop it for good")).clicked() {
                                    self.forgetting = Some(record.id.clone());
                                }
                                if look::brand(ui, &format!("▶ {}", t("Resume"))).clicked() {
                                    resume = Some(record.clone());
                                }
                            }
                            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                let what = match record.role {
                                    Role::Send => "Sending",
                                    Role::Receive => "Receiving",
                                };
                                let name = if record.name.is_empty() { t("(not listed yet)") } else { &record.name };
                                ui.horizontal(|ui| {
                                    look::role_tag(ui, what);
                                    ui.add(egui::Label::new(RichText::new(name).strong()).truncate());
                                });
                                let mut line = Vec::new();
                                if record.total_bytes > 0 {
                                    line.push(format!("{}, {}", fmt::files(record.files), fmt::bytes(record.total_bytes)));
                                }
                                match record.role {
                                    Role::Send => line.push(match &record.code {
                                        Some(code) => tf("code {0}", &[code]),
                                        None => t("with a long code").to_string(),
                                    }),
                                    Role::Receive => {
                                        if let Some(dest) = &record.dest {
                                            line.push(tf("into {0}", &[&dest.display()]));
                                        }
                                    }
                                }
                                ui.add(egui::Label::new(RichText::new(line.join(" · ")).small().color(look::weak(ui))).truncate());
                            });
                        });
                    });
                    if asking {
                        let text = match record.role {
                            Role::Receive => t("Cancel it? What has not become whole files is deleted; the files already saved stay."),
                            Role::Send => t("Cancel it? It can no longer be resumed; your files are not touched."),
                        };
                        ui.label(RichText::new(text).color(look::caution(ui)));
                    }
                });
                ui.add_space(6.0);
            }
        }
        if let Some(record) = resume {
            self.forgetting = None;
            self.resume(&ctx, record);
        }
        if let Some(id) = forget {
            self.forgetting = None;
            if let Err(e) = self.settings.home.forget(&id) {
                self.problem = Some(tf("Could not cancel that transfer: {0}", &[&format!("{e:#}")]));
            }
            self.scan();
        }

        // What ended in this window stays here, with its buttons, until it is
        // removed: "Open in Explorer" is needed right when a receive ends.
        // Paused ones stay under Now, with Resume.
        let ended: Vec<&Job> = self
            .jobs
            .iter()
            .filter(|j| !j.is_running() && !matches!(j.view.lock().expect("view").phase, Phase::Stopped))
            .collect();
        let mut clear = false;
        if !ended.is_empty() {
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                look::heading(ui, t("Finished"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    clear = look::button(ui, t("Clear")).on_hover_text(t("Takes them off this list; History keeps them")).clicked();
                });
            });
            ui.add_space(4.0);
            for job in ended {
                let view = job.view.lock().expect("view").clone();
                if let Some(pressed) = job_card(ui, &view, true, None, false) {
                    action = Some((pressed, job.view.clone()));
                }
                ui.add_space(6.0);
            }
        }
        if let Some((action, view)) = action {
            self.act(&ctx, action, &view);
        }
        if clear {
            self.jobs.retain(|j| j.is_running() || matches!(j.view.lock().expect("view").phase, Phase::Stopped));
        }
    }

    /// What the person can choose, in tabs the width of the window: General
    /// (starting with the computer and the look), Transfers, History,
    /// Updates and About. Each choice is a line with its switch on the right.
    fn settings_screen(&mut self, ui: &mut Ui) {
        let before = self.prefs;
        // The bar of tabs, as in the mock-up Johan chose on 2026-12-16.
        let mut tabs = vec![
            (SettingsTab::General, k("General")),
            (SettingsTab::Transfers, k("Transfers")),
            (SettingsTab::Security, k("Security")),
            (SettingsTab::Network, k("Network")),
            (SettingsTab::History, k("History")),
        ];
        #[cfg(not(feature = "store"))]
        if self.updater.is_some() {
            tabs.push((SettingsTab::Updates, k("Updates")));
        }
        tabs.push((SettingsTab::About, k("About")));
        if !tabs.iter().any(|(t, _)| *t == self.settings_tab) {
            self.settings_tab = SettingsTab::General;
        }
        look::card(ui, |ui| {
            // Seven tabs, that go on in a second row where they do not fit.
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for (tab, text) in &tabs {
                    if look::pill_tab(ui, self.settings_tab == *tab, &format!("Settings: {text}"), t(text)).clicked() {
                        self.settings_tab = *tab;
                    }
                }
            });
        });
        ui.add_space(12.0);

        match self.settings_tab {
            SettingsTab::General => {
                if self.settings.system {
                    // Starting with the computer is what the system says, not a saved choice.
                    let mut on = *self.starts_with_system.get_or_insert_with(prefs::starts_with_system);
                    let label = t(prefs::start_label());
                    let changed = look::setting_row(
                        ui,
                        label,
                        t("Only when a restart or a power cut interrupted a transfer: Carrick opens minimized and resumes it, or tells you. Otherwise it does not start."),
                        |ui| look::switch(ui, &mut on, label).changed(),
                    );
                    if changed {
                        match prefs::set_start_with_system(on) {
                            Ok(()) => self.starts_with_system = Some(on),
                            Err(e) => self.problem = Some(tf("Could not change how Carrick starts: {0}", &[&e])),
                        }
                    }
                }
                let mut theme = ui.ctx().options(|o| o.theme_preference);
                let was = theme;
                look::setting_row(ui, t("Appearance"), t("Carrick remembers the choice."), |ui| {
                    // Right to left: the last is drawn first.
                    for (choice, text) in [
                        (egui::ThemePreference::Dark, k("Dark")),
                        (egui::ThemePreference::Light, k("Light")),
                        (egui::ThemePreference::System, k("As the system is")),
                    ] {
                        // Named in English for screen readers and tests, shown in the language.
                        let label = format!("{} {text}", choice.icon());
                        let shown = if look::terminal() { t(text).to_string() } else { format!("{} {}", choice.icon(), t(text)) };
                        if look::choice(ui, theme == choice, &label, &shown).clicked() {
                            theme = choice;
                        }
                    }
                });
                if theme != was {
                    ui.ctx().set_theme(theme);
                }
                let terminal = &mut self.prefs.terminal;
                look::setting_row(ui, t("Style"), t("Classic is how Carrick looked until 0.4.1. Light and dark work with both."), |ui| {
                    for (value, text) in [(true, k("Terminal")), (false, k("Classic"))] {
                        if look::choice(ui, *terminal == value, &format!("Style: {text}"), t(text)).clicked() {
                            *terminal = value;
                        }
                    }
                });
                // The names of Chinese and Japanese in the list need their font, asked for now,
                // before the list can open.
                i18n::want_cjk_names(ui.ctx());
                // Every language in sight, each in its own words: whoever
                // cannot read the one on screen finds theirs at a glance.
                let language = &mut self.prefs.language;
                look::card(ui, |ui| {
                    ui.label(RichText::new(t("Language")).color(ui.visuals().strong_text_color()));
                    ui.add_space(6.0);
                    // Until one is chosen, the system's is used, and it is the one marked.
                    let shown_now = i18n::current();
                    // Chinese and Japanese once their font is there, the frame after.
                    let cjk = i18n::cjk_ready(ui.ctx());
                    if !cjk {
                        ui.ctx().request_repaint();
                    }
                    let choices: Vec<(Option<Lang>, String, String)> = i18n::offered()
                        .into_iter()
                        .filter(|l| cjk || !l.needs_cjk())
                        .map(|l| (Some(l), format!("Language: {}", l.code()), l.name().to_string()))
                        .collect();
                    // Two rows of five, or more rows when the window is narrow.
                    for row in choices.chunks(5) {
                        ui.horizontal_wrapped(|ui| {
                            for (choice, label, text) in row {
                                if look::choice(ui, language.unwrap_or(shown_now) == choice.unwrap_or(shown_now), label, text).clicked() {
                                    *language = *choice;
                                }
                            }
                        });
                    }
                });
                ui.add_space(8.0);
            }
            SettingsTab::Transfers => {
                let prefs = &mut self.prefs;
                for (on, title, note) in [
                    (&mut prefs.resume_by_itself, t("Resume interrupted transfers by themselves"), t("Off: Carrick asks you when it opens.").to_string()),
                    (
                        &mut prefs.notify,
                        t("Notify me when a transfer ends, fails or needs an answer"),
                        t("A notification of the system, also while the window is minimized.").to_string(),
                    ),
                    (&mut prefs.open_when_received, t("Open the folder when a receive finishes"), tf("Without pressing {0}.", &[&t(OPEN_FOLDER)])),
                    (
                        &mut prefs.ask_before_closing,
                        t("Ask before closing while something is copying"),
                        t("Off: closing pauses what is copying, and it can be resumed the next time.").to_string(),
                    ),
                ] {
                    look::setting_row(ui, title, &note, |ui| look::switch(ui, on, title));
                }
                // Not among the others: the terminal reads this choice too.
                let title = t(KEEP_REPORTS);
                let mut on = self.keep_reports;
                let note = tf(
                    "Off unless you turn it on. When a copy started after that goes through a relay for {0} seconds, Carrick writes down why in a file on this computer. It holds network addresses and the names of both computers, never the code or anything about your files. Carrick does not send it to anyone: only you can share it. The last {1} are kept.",
                    &[&carrick_core::net::DIRECT_WAIT.as_secs(), &report::KEPT],
                );
                if look::setting_row(ui, title, &note, |ui| look::switch(ui, &mut on, title).changed()) {
                    match report::set_enabled(&self.settings.home, on) {
                        Ok(()) => self.keep_reports = on,
                        Err(e) => self.problem = Some(tf("Could not save the settings: {0}", &[&format!("{e:#}")])),
                    }
                }
                let folder = report::folder(&self.settings.home);
                if folder.is_dir() && look::button(ui, t("Open the reports folder")).on_hover_text(t("To read them or delete them")).clicked() {
                    self.opened = Some(folder.clone());
                    if self.open_folders {
                        if let Err(e) = open_in_system(&folder) {
                            self.problem = Some(tf("Could not open {0}: {1}", &[&folder.display(), &e]));
                        }
                    }
                }
            }
            SettingsTab::History => {
                let shows = &mut self.prefs.history_shows;
                look::setting_row(
                    ui,
                    t("Transfers shown in History"),
                    &tf("{0} unless you change it; up to {1}.", &[&prefs::HISTORY_SHOWS, &carrick_core::running::HISTORY_KEEPS]),
                    |ui| {
                        ui.add(egui::DragValue::new(shows).range(1..=carrick_core::running::HISTORY_KEEPS).speed(0.2))
                            .on_hover_text(t("transfers shown in History"))
                    },
                );
            }
            SettingsTab::Security => self.security_section(ui),
            SettingsTab::Network => self.network_section(ui),
            #[cfg(not(feature = "store"))]
            SettingsTab::Updates => self.updates_section(ui),
            SettingsTab::About => {
                look::card(ui, |ui| self.about_section(ui));
            }
        }

        if self.prefs != before {
            if let Err(e) = self.prefs.write(&self.settings.home) {
                self.problem = Some(tf("Could not save the settings: {0}", &[&e]));
            }
        }
        if let Some(problem) = &self.problem {
            ui.add_space(8.0);
            ui.colored_label(look::bad(ui), problem);
        }
    }

    /// Settings, Security: the lock, asking before anyone receives, and when a
    /// send stops being offered. With the lock on, it opens like the rest.
    fn security_section(&mut self, ui: &mut Ui) {
        if self.security.is_none() {
            if let Some(by) = self.session.pass() {
                self.security = Some(by);
            } else {
                look::card(ui, |ui| {
                    ui.label(RichText::new(t("Carrick is locked")).color(ui.visuals().strong_text_color()));
                    ui.label(RichText::new(t("Unlock it to see and change what is here.")).small().color(look::weak(ui)));
                    ui.add_space(6.0);
                    if self.question.is_none() && look::button(ui, t(UNLOCK)).clicked() {
                        self.want(&ui.ctx().clone(), Wants::Security);
                    }
                });
                return;
            }
        }
        self.lock_card(ui);
        let before = self.choices;
        let title = t(ASK_FIRST);
        let approve = &mut self.choices.approve;
        look::setting_row(ui, title, t("Even with the code, nobody receives anything until you say yes. For the sends you start from now on."), |ui| {
            look::switch(ui, approve, title)
        });
        let expires = &mut self.choices.expires;
        look::card(ui, |ui| look::setting_choices(ui, t("The send expires"), t("It stops being offered by itself. A copy that had started finishes. For the sends you start from now on."), |ui| {
            // Right to left: the last is drawn first.
            for (choice, text) in [
                (Expiry::FirstCopy, k("After the first copy")),
                (Expiry::Day, k("24 h")),
                (Expiry::Hour, k("1 h")),
                (Expiry::Never, k("Never")),
            ] {
                if look::choice(ui, *expires == choice, &format!("Expires: {}", choice.name()), t(text)).clicked() {
                    *expires = choice;
                }
            }
        }));
        ui.add_space(8.0);
        self.keep_choices(before);
    }

    /// The lock: on or off, what opens it, and for how long.
    fn lock_card(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let hello = *self.hello.lock().expect("lock");
        if hello.is_none() && !self.hello_asked {
            // Windows may take a moment to say.
            self.hello_asked = true;
            let (ask, hello, ctx) = (self.asks.hello_available.clone(), self.hello.clone(), ctx.clone());
            std::thread::spawn(move || {
                let there = ask();
                *hello.lock().expect("lock") = Some(there);
                ctx.request_repaint();
            });
        }
        let lock = self.session.lock().clone();
        let config = match lock.status() {
            Status::On(config) => Some(config),
            _ => None,
        };
        let mut on = config.is_some();
        // What is pressed, done once the card is drawn.
        let (mut turn, mut method, mut remember) = (None, None, None);
        look::card(ui, |ui| {
            let title = t(LOCK);
            let changed = look::setting_line(ui, title, t("Asks before sending, receiving, adding files or changing this tab."), |ui| {
                ui.add_enabled_ui(hello.is_some(), |ui| look::switch(ui, &mut on, title).changed()).inner
            });
            if changed {
                turn = Some(on);
            }
            if let Some(config) = config {
                ui.add_space(8.0);
                look::setting_choices(ui, t("How to unlock"), "", |ui| {
                    let password = config.method == Method::Password;
                    if look::choice(ui, password, "Unlock: password", t("Password")).clicked() {
                        method = Some(Method::Password);
                    }
                    // Not offered where there is none, unless it is the one in use.
                    if (hello == Some(true) || !password) && look::choice(ui, !password, "Unlock: hello", "Windows Hello").clicked() && password {
                        method = Some(Method::Hello);
                    }
                    if password && look::button(ui, t("Change it…")).clicked() {
                        method = Some(Method::Password);
                    }
                });
                ui.add_space(4.0);
                look::setting_choices(ui, t("Stay unlocked"), t("The terminal always asks."), |ui| {
                    for (choice, name, text) in [
                        (Remember::Open, "open", k("Until it closes")),
                        (Remember::Fifteen, "15", k("15 min")),
                        (Remember::Five, "5", k("5 min")),
                        (Remember::No, "no", k("No")),
                    ] {
                        if look::choice(ui, config.remember == choice, &format!("Stay: {name}"), t(text)).clicked() {
                            remember = Some(choice);
                        }
                    }
                });
            }
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new(t("It stops whoever sits down at this computer, not someone who knows it well: with your session open, they could use another copy of Carrick. What already runs goes on."))
                        .small()
                        .color(look::weak(ui)),
                )
                .wrap(),
            );
        });
        ui.add_space(8.0);
        let Some(by) = &self.security else { return };
        let keep = config.map_or(Remember::Five, |c| c.remember);
        let done = match (turn, method, remember) {
            (Some(false), ..) => lock.turn_off(by),
            (_, _, Some(remember)) => lock.set_remember(by, remember),
            (Some(true), ..) | (_, Some(_), _) => {
                let to_hello = method.map_or(hello == Some(true), |m| m == Method::Hello);
                // It comes back when the question is over.
                if let Some(by) = self.security.take() {
                    self.question = Some(if to_hello { Question::turn_on_hello(by, keep, &self.asks, &ctx) } else { Question::new_password(by, keep) });
                }
                Ok(())
            }
            _ => Ok(()),
        };
        if let Err(e) = done {
            self.problem = Some(tf("Could not save the settings: {0}", &[&format!("{e:#}")]));
        }
    }

    /// Settings, Network: the port, the router and public networks.
    fn network_section(&mut self, ui: &mut Ui) {
        let before = self.choices;
        let (port, text) = (&mut self.choices.port, &mut self.port_text);
        let by_hand = self.settings.net.port;
        look::card(ui, |ui| {
            look::setting_line(ui, t("Port (UDP)"), t("Automatic: a random one for each transfer."), |ui| {
                if look::choice(ui, port.is_some(), "Port: manual", t("Manual")).clicked() && port.is_none() {
                    *port = text.trim().parse().ok().filter(|p| choices::PORTS.contains(p)).or(Some(choices::FIRST_PORT));
                    *text = port.unwrap_or(choices::FIRST_PORT).to_string();
                }
                if look::choice(ui, port.is_none(), "Port: automatic", t("Automatic")).clicked() {
                    *port = None;
                }
            });
            if port.is_some() {
                ui.add_space(6.0);
                let field = ui
                    .scope(|ui| {
                        // On a white card, the box is told apart by its edge.
                        ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::new(1.0, look::weak(ui));
                        ui.add(TextEdit::singleline(text).desired_width(80.0).char_limit(5))
                    })
                    .inner;
                ui.ctx().accesskit_node_builder(field.id, |node| node.set_label(t("Port (UDP)")));
                let typed = text.trim().parse().ok().filter(|p| choices::PORTS.contains(p));
                // Until what is typed is a port, the last one that was holds.
                if typed.is_some() {
                    *port = typed;
                }
                let color = if typed.is_some() { look::weak(ui) } else { look::bad(ui) };
                ui.label(
                    RichText::new(tf("Between {0} and {1}. If it is in use, Carrick says so and uses another.", &[choices::PORTS.start(), choices::PORTS.end()]))
                        .small()
                        .color(color),
                );
            }
            if let Some(by_hand) = by_hand {
                ui.label(RichText::new(tf("CARRICK_PORT is set on this computer: port {0} is used instead.", &[&by_hand])).small().color(look::caution(ui)));
            }
        });
        ui.add_space(8.0);
        let upnp = &mut self.choices.upnp;
        look::card(ui, |ui| {
            let title = t("Ask the router to open the port (UPnP)");
            look::setting_line(ui, title, t("Helps to connect directly from outside."), |ui| look::switch(ui, upnp, title));
            if !*upnp {
                ui.label(RichText::new(t("On some networks the copy will go through the relay and be much slower.")).small().color(look::caution(ui)));
            }
        });
        ui.add_space(8.0);
        self.keep_choices(before);
        if let Some(firewall) = &self.firewall {
            firewall.look(ui.ctx());
            let state = firewall.state();
            look::card(ui, |ui| {
                let title = t("Accept connections on public networks");
                let mut on = state.public.unwrap_or(true);
                let changed = look::setting_line(ui, title, t("A rule of Windows Firewall. Changing it asks for administrator permission."), |ui| {
                    ui.add_enabled_ui(!state.busy, |ui| look::switch(ui, &mut on, title).changed()).inner
                });
                if changed {
                    firewall.set(on, ui.ctx());
                }
                if state.public == Some(false) {
                    ui.label(RichText::new(t("On a network marked as public, copies may go through the relay.")).small().color(look::caution(ui)));
                }
                if let Some(problem) = &state.problem {
                    ui.label(RichText::new(tf("It was not changed: {0}", &[&i18n::t_any(problem)])).small().color(look::bad(ui)));
                }
            });
            ui.add_space(8.0);
        }
        ui.label(RichText::new(t("The port and UPnP hold for the transfers you start from now on.")).small().color(look::weak(ui)));
    }

    /// Saves the choices of every transfer if they changed.
    fn keep_choices(&mut self, before: Choices) {
        if self.choices != before {
            if let Err(e) = self.choices.write(&self.settings.home) {
                self.problem = Some(tf("Could not save the settings: {0}", &[&format!("{e:#}")]));
            }
        }
    }

    /// The transfers that ended well on this computer, newest first.
    fn history_screen(&mut self, ui: &mut Ui) {
        look::heading(ui, t("History"));
        ui.label(RichText::new(t("The last transfers that ended well on this computer.")).color(look::weak(ui)));
        ui.add_space(8.0);
        if self.history.is_empty() {
            ui.label(RichText::new(t("No transfer has ended on this computer yet.")).color(look::weak(ui)));
        }
        let now = now_secs();
        let mut show = None;
        for finished in &self.history {
            let missing = self
                .history_missing
                .as_ref()
                .filter(|(ended, name, _)| *ended == finished.ended && *name == finished.name)
                .map(|(_, _, text)| text.as_str());
            if history_card(ui, finished, now, missing) {
                show = Some(finished.clone());
            }
            ui.add_space(6.0);
        }
        if let Some(finished) = show {
            self.show_files(&finished);
        }
    }

    /// Opens the folder of a History entry: where a receive went, or where
    /// what was sent is. When it is not there any more, the entry says so.
    fn show_files(&mut self, finished: &Finished) {
        self.history_missing = None;
        let folder = match finished.role {
            Role::Receive => finished.dest.clone(),
            Role::Send => sent_from(&finished.sources),
        };
        let Some(folder) = folder else {
            self.history_missing = Some((
                finished.ended,
                finished.name.clone(),
                t("Carrick 0.4.0 did not keep where these files were.").to_string(),
            ));
            return;
        };
        if !folder.is_dir() {
            self.history_missing = Some((
                finished.ended,
                finished.name.clone(),
                tf("This folder no longer exists: {0}", &[&folder.display()]),
            ));
            return;
        }
        self.opened = Some(folder.clone());
        if self.open_folders {
            if let Err(e) = open_in_system(&folder) {
                self.problem = Some(tf("Could not open {0}: {1}", &[&folder.display(), &e]));
            }
        }
    }

    /// Continues an unfinished transfer, as `carrick resume` does.
    pub fn resume(&mut self, ctx: &egui::Context, record: Record) {
        let id = record.id.clone();
        let role = record.role;
        let home = self.settings.home.clone();
        let (ask, answers) = recv::answers();
        let (go, turn) = tokio::sync::watch::channel(self.line_is_free());
        let adds = send::Adds::new();
        let more = adds.clone();
        let approvals = record.approve.then(Approvals::asking);
        let given = approvals.clone();
        let mut job = Job::start(
            self.runtime(),
            ctx,
            JobView::from_record(&record),
            self.notifies(),
            move |r, _| r.id == id,
            move |events, stop| async move {
                match role {
                    Role::Send => send::resume_send(&home, record, Some(turn), Some(more), approvals, events, stop).await.map(Finish::Sent),
                    Role::Receive => recv::resume_receive(&home, record, Some(answers), events, stop).await.map(Finish::Received),
                }
            },
        );
        job.answer = Some(ask);
        if role == Role::Send {
            job.turn = Some(go);
            job.adds = Some(adds);
            job.approvals = given;
            job.place = self.next_place();
        }
        self.jobs.insert(0, job);
        self.scan();
    }

    /// Does what a button of a transfer card asks.
    fn act(&mut self, ctx: &egui::Context, action: CardAction, view: &Arc<Mutex<JobView>>) {
        match action {
            CardAction::First => self.first(view),
            CardAction::Stop | CardAction::Pause => self.stop(view),
            CardAction::Resume => self.resume_paused(ctx, view),
            CardAction::Cancel => self.confirm_cancel = Some(view.clone()),
            CardAction::Keep => self.confirm_cancel = None,
            CardAction::CancelConfirmed => {
                self.confirm_cancel = None;
                // Its record goes with it, so it has to be known first.
                self.record_id(view);
                if let Some(job) = self.jobs.iter().find(|j| Arc::ptr_eq(&j.view, view)) {
                    job.cancel();
                }
                self.tidy();
            }
            CardAction::Remove => self.jobs.retain(|j| !Arc::ptr_eq(&j.view, view)),
            CardAction::Add => self.want(ctx, Wants::Add(view.clone())),
            CardAction::OpenFolder => {
                let dest = view.lock().expect("view").dest.clone();
                if let Some(dest) = dest {
                    self.opened = Some(dest.clone());
                    if self.open_folders {
                        if let Err(e) = open_in_system(&dest) {
                            self.problem = Some(tf("Could not open {0}: {1}", &[&dest.display(), &e]));
                        }
                    }
                }
            }
            CardAction::Answer(choice) => {
                if let Some(job) = self.jobs.iter().find(|j| Arc::ptr_eq(&j.view, view)) {
                    job.answer(choice);
                }
            }
            // The date is the computer's: this answers for every transfer.
            CardAction::IgnoreDate => carrick_core::date::ignore(),
            CardAction::SaveReport => {
                self.saving_report = Some(view.clone());
                self.pick(ctx, Picking::Report);
            }
            CardAction::Copied(what) => self.copied = Some((view.clone(), what, Instant::now())),
        }
    }

    /// Adds files and folders to a send of this window: through the send
    /// itself while it runs, or to its record while it is paused, so that it
    /// is offered with them when resumed.
    pub fn add_to(&mut self, ctx: &egui::Context, view: &Arc<Mutex<JobView>>, paths: Vec<PathBuf>, by: Unlocked) {
        if paths.is_empty() {
            return;
        }
        let Some(job) = self.jobs.iter().find(|j| Arc::ptr_eq(&j.view, view)) else { return };
        if job.is_running() {
            if let Some(adds) = &job.adds {
                view.lock().expect("view").added = None;
                adds.add(paths, by);
            }
            return;
        }
        let Some(id) = self.record_id(view) else {
            self.problem = Some(t("Files cannot be added to that send: its record is gone.").into());
            return;
        };
        let home = self.settings.home.clone();
        let shown = view.clone();
        let repaint = ctx.clone();
        shown.lock().expect("view").added = None;
        self.runtime().spawn(async move {
            let (tx, mut rx) = events::channel();
            let work = send::add_to_stopped(&home, &id, paths, tx, by);
            let listen = async {
                while let Some(event) = rx.recv().await {
                    shown.lock().expect("view").apply(event, Instant::now());
                    repaint.request_repaint();
                }
            };
            let (result, ()) = tokio::join!(work, listen);
            if let Err(e) = result {
                shown.lock().expect("view").apply(Event::AddFailed { reason: format!("{e:#}") }, Instant::now());
            }
            repaint.request_repaint();
        });
    }

    fn stop(&mut self, view: &Arc<Mutex<JobView>>) {
        if let Some(job) = self.jobs.iter().find(|j| Arc::ptr_eq(&j.view, view)) {
            job.stop();
        }
        self.scanned = None;
    }

    /// The record of a transfer of this window. A send learns its id from
    /// the core; a receive started from the form does not, so it is found
    /// among the records on disk, and remembered.
    fn record_id(&mut self, view: &Arc<Mutex<JobView>>) -> Option<String> {
        if let Some(id) = view.lock().expect("view").id.clone() {
            return Some(id);
        }
        let job = self.jobs.iter().find(|j| Arc::ptr_eq(&j.view, view))?;
        let records = match self.settings.home.list() {
            Ok(records) => records,
            Err(e) => {
                self.problem = Some(tf("Could not read the list of transfers: {0}", &[&format!("{e:#}")]));
                return None;
            }
        };
        let id = records.into_iter().find(|r| job.owns(r))?.id;
        view.lock().expect("view").id = Some(id.clone());
        Some(id)
    }

    /// Carries on with a paused transfer from its record, in the same place
    /// of the list.
    fn resume_paused(&mut self, ctx: &egui::Context, view: &Arc<Mutex<JobView>>) {
        let Some(id) = self.record_id(view) else {
            self.problem = Some(t("That transfer can no longer be resumed: its record is gone.").into());
            return;
        };
        let record = match self.settings.home.load(&id) {
            Ok(Some(record)) => record,
            Ok(None) => {
                self.problem = Some(t("That transfer can no longer be resumed: its record is gone.").into());
                return;
            }
            Err(e) => {
                self.problem = Some(tf("Could not read that transfer: {0}", &[&format!("{e:#}")]));
                return;
            }
        };
        let place = self.jobs.iter().position(|j| Arc::ptr_eq(&j.view, view));
        self.jobs.retain(|j| !Arc::ptr_eq(&j.view, view));
        self.resume(ctx, record);
        // `resume` puts it first; back where it was.
        if let Some(place) = place.filter(|p| *p > 0 && *p < self.jobs.len()) {
            let job = self.jobs.remove(0);
            self.jobs.insert(place, job);
        }
        let new = self.jobs.iter().find(|j| j.view.lock().expect("view").id.as_deref() == Some(id.as_str())).map(|j| j.view.clone());
        for current in [&mut self.send.current, &mut self.receive.current] {
            if current.as_ref().is_some_and(|c| Arc::ptr_eq(c, view)) {
                *current = new.clone();
            }
        }
    }

    /// Forgets the transfers whose Cancel was confirmed once they have
    /// stopped: their records and loose pieces go, and so do their cards.
    fn tidy(&mut self) {
        let mut gone = false;
        let home = self.settings.home.clone();
        let mut problem = None;
        self.jobs.retain(|j| {
            let view = j.view.lock().expect("view");
            if !(view.cancelled && view.phase.is_over()) {
                return true;
            }
            if let Some(id) = &view.id {
                if let Err(e) = home.forget(id) {
                    problem = Some(tf("Could not cancel that transfer: {0}", &[&format!("{e:#}")]));
                }
            }
            gone = true;
            false
        });
        if gone {
            self.scanned = None;
        }
        if problem.is_some() {
            self.problem = problem;
        }
    }

    // ------------------------------------------------------------- dialogs

    fn pick(&mut self, ctx: &egui::Context, what: Picking) {
        if self.dialog.is_some() {
            return;
        }
        let start = match what {
            Picking::Destination => Some(PathBuf::from(self.receive.dest.trim())).filter(|p| p.is_dir()),
            Picking::Report => None,
        };
        let (tx, rx) = mpsc::channel();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new();
            if let Some(dir) = start {
                dialog = dialog.set_directory(dir);
            }
            let picked = match what {
                Picking::Destination => dialog.set_title(t("Choose where to save")).pick_folder().map(|p| vec![p]),
                Picking::Report => {
                    let computer = carrick_core::home::computer_name().unwrap_or_default();
                    let computer: String = computer.chars().filter(|c| c.is_alphanumeric() || *c == '-').collect();
                    dialog
                        .set_title(t("Choose where to save the report"))
                        .set_file_name(format!("carrick-relay-report-{computer}.txt"))
                        .add_filter("txt", &["txt"])
                        .save_file()
                        .map(|p| vec![p])
                }
            };
            let _ = tx.send(picked.unwrap_or_default());
            repaint.request_repaint();
        });
        self.dialog = Some(Dialog { what, rx });
    }

    /// Puts the relay reports of the transfer whose button was pressed in one
    /// file, where the person chose.
    pub fn save_report_of(&mut self, view: &Arc<Mutex<JobView>>, to: &Path) {
        let mut view = view.lock().expect("view");
        view.report_saved = Some(match report::save_together(&view.reports, to) {
            Ok(()) => Ok(tf("Report saved: {0}", &[&to.display()])),
            Err(e) => Err(tf("Could not save the report: {0}", &[&format!("{e:#}")])),
        });
    }

    fn poll_dialog(&mut self) {
        let Some(dialog) = &self.dialog else { return };
        let picked = match dialog.rx.try_recv() {
            Ok(paths) => paths,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Vec::new(),
        };
        let what = dialog.what;
        self.dialog = None;
        if picked.is_empty() {
            return;
        }
        match what {
            Picking::Destination => self.receive.dest = picked[0].display().to_string(),
            Picking::Report => {
                if let Some(view) = self.saving_report.take() {
                    self.save_report_of(&view, &picked[0]);
                }
            }
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // Stopped transfers save their state; give them a moment to.
        self.jobs.iter().filter(|j| j.is_running()).for_each(Job::stop);
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(3));
        }
    }
}

/// Who holds the copyright, and where the source is.
const AUTHOR: &str = "Johan Socarras";
#[cfg(not(feature = "store"))]
const REPOSITORY: &str = "https://github.com/johan-socarras/Carrick";
const LICENSE_MIT: &str = include_str!("../../../LICENSE-MIT");
const LICENSE_APACHE: &str = include_str!("../../../LICENSE-APACHE");
/// The words of the codes come from the EFF, under CC BY 3.0 US, which asks
/// for this credit wherever the list goes.
const WORD_LIST_CREDIT: &str = k("The words in the codes come from the EFF Large Wordlist for Passphrases, by the Electronic Frontier Foundation, licensed under CC BY 3.0 US. Carrick uses it without its four hyphenated words.");

/// The licences of the libraries in Carrick, where the installers put them:
/// next to the program on Windows, in the package's documentation on Linux.
fn third_party_licences() -> Option<PathBuf> {
    let mut places = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(PathBuf::from)) {
        places.push(dir.join("THIRD-PARTY-LICENSES.txt"));
    }
    places.push(PathBuf::from("/usr/share/doc/carrick/THIRD-PARTY-LICENSES.txt"));
    places.into_iter().find(|p| p.is_file())
}

/// Opens a file with the program the system uses for it.
fn open_in_system(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    let mut command = {
        let mut c = std::process::Command::new("explorer");
        c.arg(path);
        c
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(path);
        c
    };
    command.spawn().map(|_| ())
}

/// The tab of Settings.
const SETTINGS_ICON: &str = "⚙";

/// The arrow that opens the recent folders, and the cross that takes one off.
const RECENT_ICON: &str = "⏷";
const REMOVE_ICON: &str = "🗙";

/// Where the window remembers the folders received into lately.
fn folders_file(home: &carrick_core::home::Home) -> PathBuf {
    home.root().join("carrick-gui.folders")
}

/// The folders received into lately, newest first: one per line.
fn read_folders(home: &carrick_core::home::Home) -> Vec<PathBuf> {
    std::fs::read_to_string(folders_file(home))
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(PathBuf::from)
        .take(RECENT_FOLDERS)
        .collect()
}

fn write_folders(home: &carrick_core::home::Home, folders: &[PathBuf]) {
    let body: String = folders.iter().map(|f| format!("{}\n", f.display())).collect();
    let _ = std::fs::write(folders_file(home), body);
}

/// Whether two folders are the same one: on Windows, letter case and a
/// trailing separator do not make another folder.
fn same_folder(a: &str, b: &str) -> bool {
    let tidy = |s: &str| {
        let s = s.trim().trim_end_matches(['\\', '/']);
        if cfg!(windows) { s.to_lowercase() } else { s.to_string() }
    };
    tidy(a) == tidy(b)
}

/// Where the window remembers light, dark or system.
fn theme_file(home: &carrick_core::home::Home) -> PathBuf {
    home.root().join("carrick-gui.theme")
}

fn read_theme(home: &carrick_core::home::Home) -> egui::ThemePreference {
    match std::fs::read_to_string(theme_file(home)).as_deref().map(str::trim) {
        Ok("light") => egui::ThemePreference::Light,
        Ok("dark") => egui::ThemePreference::Dark,
        _ => egui::ThemePreference::System,
    }
}

fn write_theme(home: &carrick_core::home::Home, theme: egui::ThemePreference) {
    let word = match theme {
        egui::ThemePreference::Light => "light",
        egui::ThemePreference::Dark => "dark",
        egui::ThemePreference::System => "system",
    };
    let _ = std::fs::write(theme_file(home), word);
}


/// The centred column every screen sits in.
fn column(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    column_up_to(ui, 600.0, add);
}

/// The column of History and Settings: the whole window, up to a width
/// where lines would get too long to read.
fn wide_column(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    column_up_to(ui, 1240.0, add);
}

fn column_up_to(ui: &mut Ui, most: f32, add: impl FnOnce(&mut Ui)) {
    let width = ui.available_width();
    let inner = width.min(most);
    let side = ((width - inner) / 2.0).max(0.0);
    ui.add_space(14.0);
    ui.horizontal_top(|ui| {
        ui.add_space(side + 18.0);
        ui.vertical(|ui| {
            ui.set_width(inner - 36.0);
            add(ui);
        });
    });
    ui.add_space(20.0);
}

/// What a button on a transfer card asks for.
#[cfg(test)]
mod tests {
    use super::{same_folder, CloseWording};

    /// The question on closing tells copies from sends only on offer.
    #[test]
    fn closing_tells_copies_from_offers() {
        let offer = CloseWording::for_counts(0, 1, true);
        assert_eq!(offer.heading, "1 send is still on offer");
        assert!(offer.note.starts_with("Whoever has the code can still take it"));
        assert_eq!((offer.keep, offer.close), ("Keep offering in the background", "Stop offering and close"));
        assert_eq!(CloseWording::for_counts(0, 2, false).heading, "2 sends are still on offer");
        assert_eq!(CloseWording::for_counts(0, 2, false).keep, "Keep offering, minimized");

        let copy = CloseWording::for_counts(1, 0, true);
        assert_eq!(copy.heading, "1 transfer is still running");
        assert_eq!((copy.keep, copy.close), ("Keep copying in the background", "Pause and close"));

        let both = CloseWording::for_counts(1, 1, false);
        assert_eq!(both.heading, "1 transfer is copying and 1 send is on offer");
        assert_eq!((both.keep, both.close), ("Keep copying, minimized", "Pause and close"));
        assert_eq!(CloseWording::for_counts(2, 3, true).heading, "2 transfers are copying and 3 sends are on offer");
    }

    #[test]
    fn a_folder_is_the_same_with_or_without_a_final_separator() {
        assert!(same_folder("C:\\Users\\x\\Downloads", "C:\\Users\\x\\Downloads\\"));
        assert!(!same_folder("C:\\Users\\x\\Downloads", "C:\\Users\\x\\Documents"));
        #[cfg(windows)]
        assert!(same_folder("C:\\Users\\X\\downloads", "c:\\users\\x\\Downloads"));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardAction {
    /// Send this before the others in line.
    First,
    /// End a send someone already has in full: it is done.
    Stop,
    /// Stop it for now; what arrived is kept, and Resume carries on.
    Pause,
    /// Carry on with a paused transfer.
    Resume,
    /// Ask whether to cancel it; then cancel it, or keep it.
    Cancel,
    CancelConfirmed,
    Keep,
    /// Take a finished transfer off the list of this window.
    Remove,
    /// The answer about files that already exist.
    Answer(Existing),
    /// Go on with the date of this computer wrong.
    IgnoreDate,
    /// Show the folder a finished receive saved into.
    OpenFolder,
    /// The code of a send, or the command with it, went to the clipboard.
    Copied(Copied),
    /// Save the reports of why it goes through the relay.
    SaveReport,
    /// Choose files to add to a send.
    Add,
}

/// The answers to the question on closing with transfers running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseAnswer {
    Minimize,
    PauseAndClose,
    Stay,
}

/// The words of the question on closing, after what runs: copies, sends
/// only on offer, or both.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CloseWording {
    heading: String,
    note: String,
    keep: &'static str,
    keep_how: &'static str,
    close: &'static str,
}

impl CloseWording {
    fn for_counts(copying: usize, offers: usize, tray: bool) -> Self {
        let (copying, offers) = (copying as u64, offers as u64);
        let (keep_copying, keep_copying_how) = if tray {
            (t("Keep copying in the background"), t("The window hides and the transfers carry on. Carrick's icon stays next to the clock: click it to see them again."))
        } else {
            (t("Keep copying, minimized"), t("The window goes to the taskbar and the transfers carry on"))
        };
        if copying == 0 {
            let note = if offers == 1 {
                t("Whoever has the code can still take it while Carrick is open. If you close, the offer stops; you can offer it again later with the same code.")
            } else {
                t("Whoever has the codes can still take them while Carrick is open. If you close, the offers stop; you can offer them again later with the same codes.")
            };
            let (keep, keep_how) = if tray {
                (t("Keep offering in the background"), t("The window hides and the offer stays open. Carrick's icon stays next to the clock: click it to see it again."))
            } else {
                (t("Keep offering, minimized"), t("The window goes to the taskbar and the offer stays open"))
            };
            let heading = tn(offers, "1 send is still on offer", "{0} sends are still on offer", &[]);
            return Self { heading, note: note.into(), keep, keep_how, close: t("Stop offering and close") };
        }
        let (heading, note) = if offers == 0 {
            (
                tn(copying, "1 transfer is still running", "{0} transfers are still running", &[]),
                t("If you close Carrick they pause, and you can resume them the next time you open it."),
            )
        } else {
            (
                tf(
                    "{0} copying and {1} on offer",
                    &[&tn(copying, "1 transfer is", "{0} transfers are", &[]), &tn(offers, "1 send is", "{0} sends are", &[])],
                ),
                t("If you close Carrick the copies pause and the offers stop; you can resume them the next time you open it."),
            )
        };
        Self { heading, note: note.into(), keep: keep_copying, keep_how: keep_copying_how, close: t("Pause and close") }
    }
}

/// What the copy buttons of a send put on the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Copied {
    Code,
    Command,
}

/// The button that shows where a receive saved its files, named as the
/// system calls the program it opens.
#[cfg(windows)]
pub const OPEN_FOLDER: &str = k("Open in Explorer");
#[cfg(not(windows))]
pub const OPEN_FOLDER: &str = k("Open folder");

/// A send someone already has in full: it stays on offer for latecomers
/// but no longer holds up the sends behind it.
fn served(view: &JobView) -> bool {
    view.receivers.iter().any(|r| r.done)
}

/// How the choice about files that already exist reads.
fn existing_label(choice: Existing) -> &'static str {
    match choice {
        Existing::Ask => t("Ask me"),
        Existing::Replace => t("Replace them"),
        Existing::Skip => t("Skip them"),
        Existing::KeepBoth => t("Keep both"),
    }
}

/// The code of a send in large type, with buttons to copy it or the whole
/// command for a terminal. `copied` says which was copied a moment ago.
fn code_in_card(ui: &mut Ui, view: &JobView, copied: Option<Copied>) -> Option<Copied> {
    let key = view.code.clone().map(|c| (c, true)).or_else(|| view.ticket.clone().map(|t| (t, false)));
    // No code yet: the line under it says why (preparing, or in line).
    let (key, is_code) = key?;
    let mut pressed = None;
    look::code_frame(ui, |ui| {
        ui.label(
            RichText::new(if is_code {
                t("On the other computer, open Carrick, choose Receive and enter this code:")
            } else {
                t("On the other computer, open Carrick, choose Receive and paste this long code:")
            })
            .small()
            .color(look::weak(ui)),
        );
        let color = look::code_color(ui);
        if is_code {
            // As large as fits on one line: the longest codes have 39 letters.
            let size = (ui.available_width() / (key.chars().count() as f32 * 0.61)).clamp(14.0, 26.0);
            ui.add(egui::Label::new(RichText::new(&key).monospace().size(size).strong().color(color)).wrap());
        } else {
            ui.add(egui::Label::new(RichText::new(&key).monospace().size(12.0).color(color)).wrap());
        }
        if view.anonymous {
            ui.label(RichText::new(t("Anonymous: this computer's name is not sent.")).small().color(look::good(ui)));
        }
        ui.add_space(4.0);
        // Two blocks, each with its own button that says what it copies:
        // the code, for Carrick; the whole command, for a terminal.
        let shown = pressed.or(copied);
        let note = |ui: &mut Ui, which: Copied| {
            if shown == Some(which) {
                ui.label(RichText::new(format!("✔ {}", t("Copied"))).color(look::good(ui)));
                ui.ctx().request_repaint_after(Duration::from_millis(300));
            }
        };
        ui.horizontal(|ui| {
            let copy = if is_code { t(COPY_CODE) } else { t(COPY_LONG_CODE) };
            if look::brand(ui, copy).on_hover_text(t("For Carrick on the other computer")).clicked() {
                ui.ctx().copy_text(key.clone());
                pressed = Some(Copied::Code);
            }
            note(ui, Copied::Code);
        });
        ui.add_space(6.0);
        ui.separator();
        let command = format!("carrick receive {key}");
        ui.label(
            RichText::new(t("Or, without the window: in PowerShell or a terminal on the other computer, run"))
                .small()
                .color(look::weak(ui)),
        );
        ui.add(egui::Label::new(RichText::new(&command).monospace().size(12.5)).truncate());
        ui.horizontal(|ui| {
            if look::button(ui, t(COPY_COMMAND)).on_hover_text(if is_code { command.clone() } else { t("carrick receive and the long code").into() }).clicked() {
                ui.ctx().copy_text(command.clone());
                pressed = Some(Copied::Command);
            }
            note(ui, Copied::Command);
        });
    });
    pressed
}

/// The buttons of a send's code: the four words, the long code, and the
/// command for a terminal.
pub const COPY_CODE: &str = k("Copy code");
pub const COPY_LONG_CODE: &str = k("Copy long code");
pub const COPY_COMMAND: &str = k("Copy terminal command");

/// One transfer: where it stands, its bar, its route and its receivers; a
/// send waiting for someone also shows its code. `removable` puts "Remove
/// from list" on a finished one.
/// The button on a send's card that adds more to it, and what it does.
pub const ADD_FILES: &str = k("+ Add files…");
const ADD_FILES_HOW: &str = k("Adds more files or folders to this send, after what it has. The code stays the same: whoever is copying gets them too, and whoever already has everything gets only the new ones by entering the code again.");

/// Turns relay reports on, under Settings, Transfers.
pub const KEEP_REPORTS: &str = k("Keep a report when a copy goes through a relay");
/// Saves the reports of a transfer where the person chooses.
pub const SAVE_REPORT: &str = k("Save report…");

fn job_card(ui: &mut Ui, view: &JobView, removable: bool, copied: Option<Copied>, confirming: bool) -> Option<CardAction> {
    look::card(ui, |ui| {
        // The size first, from the right; the title takes what is left and
        // is cut short with "…" rather than push the card wider.
        // Inside a row, so the layout takes one line, not the whole card.
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if view.total > 0 || view.files > 0 {
                    ui.label(RichText::new(format!("{}, {}", fmt::files(view.files), fmt::bytes(view.total))).color(look::weak(ui)));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    look::role_tag(ui, view.verb());
                    ui.add(egui::Label::new(RichText::new(view.shown_name()).strong().size(16.0)).truncate())
                        .on_hover_text(view.title());
                });
            });
        });
        // A send on offer shows its code here, beside where it was started,
        // for as long as someone else may still come for it.
        if view.kind == Kind::Send && !view.phase.is_over() && !view.expired {
            ui.add_space(4.0);
            if let Some(what) = code_in_card(ui, view, copied) {
                return Some(CardAction::Copied(what));
            }
        }
        if let Some(today) = view.wrong_date.filter(|_| !view.stopping) {
            if let Some(action) = wrong_date(ui, today) {
                return Some(action);
            }
        }
        if let Some((files, bytes, examples)) = &view.asking {
            let mut answer = None;
            look::card(ui, |ui| {
                ui.label(
                    RichText::new(tn(
                        *files,
                        "1 file already exists here with different content ({1}), like {2}.",
                        "{0} files already exist here with different content ({1}), like {2}.",
                        &[&fmt::bytes(*bytes), &examples.join(", ")],
                    ))
                    .strong(),
                );
                ui.label(RichText::new(t("The copy waits until you choose. Files that are identical never travel.")).color(look::weak(ui)));
                ui.horizontal(|ui| {
                    for choice in [Existing::Replace, Existing::Skip, Existing::KeepBoth] {
                        if look::button(ui, existing_label(choice)).clicked() {
                            answer = Some(choice);
                        }
                    }
                });
            });
            if let Some(choice) = answer {
                return Some(CardAction::Answer(choice));
            }
        }
        status(ui, view);
        if let Some(terms) = terms(view, now_secs()) {
            ui.label(RichText::new(terms).small().color(look::weak(ui)));
        }
        if let Some((wanted, used)) = view.port.filter(|(wanted, used)| wanted != used && !view.phase.is_over()) {
            let text = tf("Port {0} is in use by another program or transfer, so this one uses port {1}. It works all the same, but a port opened by hand on the router does not help.", &[&wanted, &used]);
            ui.add(egui::Label::new(RichText::new(text).color(look::caution(ui))).wrap());
        }
        if let Some((done, total)) = view.adding {
            ui.label(RichText::new(tf("Adding files: preparing {0} of {1}…", &[&fmt::bytes(done), &fmt::bytes(total)])).color(look::weak(ui)));
            look::progress(ui, fmt::fraction(done, total), 6.0, false);
        }
        match &view.added {
            Some(Ok(text)) => {
                ui.label(RichText::new(text).color(look::good(ui)));
            }
            Some(Err(text)) => {
                ui.add(egui::Label::new(RichText::new(text).color(look::caution(ui))).wrap());
            }
            None => {}
        }
        if let Some(fraction) = view.fraction() {
            look::progress(ui, fraction, 14.0, true);
        }
        if !view.phase.is_over() {
            if let Some(route) = view.route {
                route_line(ui, route, view.relay_why.as_deref());
            }
        }
        if view.kind == Kind::Send && !view.receivers.is_empty() {
            ui.add_space(4.0);
            for r in &view.receivers {
                let (text, color) = if r.done {
                    (t("has everything").to_string(), look::good(ui))
                } else if r.paused {
                    (paused_there(r.have, r.total), look::caution(ui))
                } else if !r.connected {
                    (t("disconnected").to_string(), look::weak(ui))
                } else {
                    (tf("{0} of {1}", &[&fmt::bytes(r.have), &fmt::bytes(r.total)]), look::weak(ui))
                };
                // How far it is goes at the end of the line when it fits
                // after the tag; in a narrow card it takes the next line
                // instead of being written over the tag.
                let amount = egui::WidgetText::from(RichText::new(text).color(color));
                let wide = amount.clone().into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body).size().x;
                let at_the_end = |ui: &mut Ui, amount: egui::WidgetText| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(amount));
                };
                let left_over = ui
                    .horizontal(|ui| {
                        ui.label(receiver_label(&r.id));
                        match r.route {
                            Some(Route::Direct) => look::chip(ui, t("direct"), look::good(ui)),
                            Some(Route::Relay) => look::chip(ui, t("through a relay"), look::caution(ui)),
                            None => {}
                        }
                        if ui.available_width() >= wide {
                            at_the_end(ui, amount);
                            None
                        } else {
                            Some(amount)
                        }
                    })
                    .inner;
                if let Some(amount) = left_over {
                    ui.horizontal(|ui| at_the_end(ui, amount));
                }
                if let (Some(Route::Relay), Some(why), true) = (r.route, &r.why, r.connected && !r.done) {
                    ui.add(egui::Label::new(RichText::new(i18n::t_any(why)).small().color(look::weak(ui))).wrap());
                }
                let pace = view.receiver_pace.get(&r.id);
                let now = Instant::now();
                if r.paused && !r.done {
                    // Frozen where the receiver paused it.
                    look::progress(ui, fmt::fraction(r.have, r.total), 8.0, false);
                } else if r.connected && !r.done {
                    look::progress(ui, fmt::fraction(r.have, r.total), 8.0, false);
                    if let Some(left) = pace.and_then(|p| p.left(r.have, r.total, now)) {
                        ui.label(RichText::new(tf("{0} left", &[&fmt::eta(left)])).color(look::weak(ui)));
                    }
                }
                if let Some(pace) = pace {
                    pace_line(ui, pace, now);
                }
            }
        }
        if let Some((files, bytes)) = view.already.filter(|(files, _)| *files > 0) {
            ui.label(
                RichText::new(tf("{0}, {1}, already here and identical: they did not travel.", &[&fmt::files(files), &fmt::bytes(bytes)]))
                    .color(look::weak(ui)),
            );
        }
        if !view.kept_aside.is_empty() {
            ui.label(tf(
                "{0} already existed with different content; the incoming ones were saved beside them, like {1}.",
                &[
                    &fmt::files(view.kept_aside.len() as u64),
                    &view.kept_aside[0].file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                ],
            ));
        }
        if let Some(note) = &view.note {
            if !view.phase.is_over() {
                ui.label(RichText::new(i18n::t_any(note)).color(look::weak(ui)));
            }
        }
        if !view.reports.is_empty() {
            ui.add_space(4.0);
            ui.add(egui::Label::new(RichText::new(t("Why it goes through a relay was written in a report on this computer. It was not sent to anyone.")).small().color(look::weak(ui))).wrap());
            let pressed = look::button(ui, t(SAVE_REPORT))
                .on_hover_text(t("Saves it in a file where you choose. It holds network addresses and the names of the computers: read it before you share it."))
                .clicked();
            match &view.report_saved {
                Some(Ok(text)) => {
                    ui.add(egui::Label::new(RichText::new(text).small().color(look::good(ui))).wrap());
                }
                Some(Err(text)) => {
                    ui.add(egui::Label::new(RichText::new(text).small().color(look::caution(ui))).wrap());
                }
                None => {}
            }
            if pressed {
                return Some(CardAction::SaveReport);
            }
        }
        ui.add_space(2.0);
        if confirming {
            // Cancel asks first: it cannot be undone.
            let text = match view.kind {
                Kind::Receive => t("Cancel it? What has not become whole files is deleted; the files already saved stay."),
                Kind::Send => t("Cancel it? Nobody can receive it with this code any more; your files are not touched."),
            };
            ui.label(RichText::new(text).color(look::caution(ui)));
            return ui
                .horizontal(|ui| {
                    let mut pressed = None;
                    if look::button(ui, t("Keep it")).clicked() {
                        pressed = Some(CardAction::Keep);
                    }
                    if look::button_colored(ui, t("Cancel it"), look::bad(ui)).clicked() {
                        pressed = Some(CardAction::CancelConfirmed);
                    }
                    pressed
                })
                .inner;
        }
        if !view.phase.is_over() {
            // Wrapped: in some languages the three do not fit in a narrow card.
            ui.horizontal_wrapped(|ui| {
                let mut pressed = None;
                if matches!(view.phase, Phase::Queued | Phase::Paused)
                    && look::button(ui, t("Send this first")).on_hover_text(t("Goes before the others in line; the one sending now pauses and carries on after")).clicked()
                {
                    pressed = Some(CardAction::First);
                }
                if view.can_grow() && look::button(ui, t(ADD_FILES)).on_hover_text(t(ADD_FILES_HOW)).clicked() {
                    pressed = Some(CardAction::Add);
                }
                // The rest of the row, while it winds down.
                if view.stopping {
                    ui.disable();
                }
                if look::button(ui, &format!("⏸ {}", t("Pause"))).on_hover_text(t("Stops it for now: what arrived is kept, and Resume carries on")).clicked() {
                    pressed = Some(CardAction::Pause);
                }
                if served(view) {
                    // Someone has it all: ending it now loses nothing.
                    if look::button(ui, t("Stop offering")).on_hover_text(t("Someone already has everything; nobody else can come for it after")).clicked() {
                        pressed = Some(CardAction::Stop);
                    }
                } else if look::button_colored(ui, t("Cancel"), look::bad(ui)).clicked() {
                    pressed = Some(CardAction::Cancel);
                }
                pressed
            })
            .inner
        } else if view.phase == Phase::Stopped {
            ui.horizontal(|ui| {
                let mut pressed = None;
                if look::brand(ui, &format!("▶ {}", t("Resume"))).clicked() {
                    pressed = Some(CardAction::Resume);
                }
                if view.can_grow() && look::button(ui, t(ADD_FILES)).on_hover_text(t(ADD_FILES_HOW)).clicked() {
                    pressed = Some(CardAction::Add);
                }
                if look::button_colored(ui, t("Cancel"), look::bad(ui)).clicked() {
                    pressed = Some(CardAction::Cancel);
                }
                pressed
            })
            .inner
        } else {
            ui.horizontal(|ui| {
                let mut pressed = None;
                let saved = view.kind == Kind::Receive && view.phase == Phase::Done && view.dest.is_some();
                if saved && look::button(ui, t(OPEN_FOLDER)).on_hover_text(t("Opens the folder the files were saved in")).clicked() {
                    pressed = Some(CardAction::OpenFolder);
                }
                if removable && look::button(ui, t("Remove from list")).clicked() {
                    pressed = Some(CardAction::Remove);
                }
                pressed
            })
            .inner
        }
    })
}

/// The date of this computer keeps the other one from finding it: says so,
/// and asks whether to copy anyway. Putting the date right answers it too.
fn wrong_date(ui: &mut Ui, today: std::time::SystemTime) -> Option<CardAction> {
    let secs = today.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut action = None;
    look::card(ui, |ui| {
        ui.label(RichText::new(tf("The date of this computer looks wrong: {0}.", &[&fmt::day_and_time(&fmt::local(secs))])).strong().color(look::caution(ui)));
        ui.label(
            RichText::new(t("With it, the other computer may not find this one. Put it right in the system's settings and Carrick goes on by itself, or copy anyway: Carrick then goes by the date of its servers."))
                .color(look::weak(ui)),
        );
        ui.horizontal_wrapped(|ui| {
            if look::button(ui, t(COPY_ANYWAY)).clicked() {
                action = Some(CardAction::IgnoreDate);
            }
            if look::button(ui, t(DO_NOT_COPY)).on_hover_text(t("Stops it for now: what arrived is kept, and Resume carries on")).clicked() {
                action = Some(CardAction::Pause);
            }
        });
    });
    action
}

/// The two answers when the date of this computer is wrong.
pub const COPY_ANYWAY: &str = k("Copy anyway");
pub const DO_NOT_COPY: &str = k("Don't copy");

/// When a send stops being offered and the fixed port in use, for the line
/// under where it stands; None when there is nothing out of the ordinary.
fn terms(view: &JobView, now: u64) -> Option<String> {
    if view.phase.is_over() {
        return None;
    }
    let mut parts = Vec::new();
    if view.approve {
        parts.push(t("asks you before anyone receives").to_string());
    }
    if !view.expired {
        if let Some(at) = view.closes_at {
            parts.push(tf("Expires in {0}", &[&fmt::eta(Duration::from_secs(at.saturating_sub(now)))]));
        } else if view.closes_after_first {
            parts.push(t("Expires after the first copy").to_string());
        }
    }
    parts.extend(view.port.filter(|(wanted, used)| wanted == used).map(|(_, used)| tf("port {0}", &[&used])));
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn status(ui: &mut Ui, view: &JobView) {
    if view.stopping && !view.phase.is_over() {
        ui.label(t("Stopping…"));
        return;
    }
    if view.asking.is_some() {
        ui.label(RichText::new(t("Waiting for your answer…")).color(look::caution(ui)));
        return;
    }
    match &view.phase {
        Phase::Starting => {
            ui.label(t("Starting…"));
        }
        Phase::Preparing { done, total } => {
            ui.label(tf("Preparing: {0} of {1}", &[&fmt::bytes(*done), &fmt::bytes(*total)]));
        }
        Phase::Queued => {
            ui.label(RichText::new(t("In line: it starts by itself when the send before it is done.")).color(look::caution(ui)));
        }
        Phase::Paused => {
            ui.label(RichText::new(t("Paused: another send goes first. It carries on by itself after; its receivers wait.")).color(look::caution(ui)));
        }
        Phase::Offering if view.expired => {
            ui.label(RichText::new(t("Expired: nobody else can receive it. The copy that had started goes on to the end.")).color(look::caution(ui)));
        }
        Phase::Offering => {
            let waiting = view.receivers.iter().all(|r| !r.connected || r.done || r.paused);
            let paused: Vec<_> = view.receivers.iter().filter(|r| r.paused && !r.done).collect();
            if view.receivers.is_empty() {
                ui.label(if view.code.is_some() {
                    t("Waiting for someone to enter the code. Keep Carrick open until they have everything.")
                } else {
                    t("Waiting for someone to enter the long code. Keep Carrick open until they have everything.")
                });
            } else if waiting && !paused.is_empty() {
                let what = match paused.as_slice() {
                    [r] => tf("The receiver paused the copy on their side at {0}%.", &[&percent(r.have, r.total)]),
                    many => tn(many.len() as u64, "1 receiver paused the copy on their side.", "{0} receivers paused the copy on their side.", &[]),
                };
                ui.label(RichText::new(format!("⏸ {what} {}", t("It carries on when they resume it there; keep Carrick open."))).color(look::caution(ui)));
            } else if waiting {
                let done = view.receivers.iter().filter(|r| r.done).count();
                let who = match (done, view.receivers.len()) {
                    (1, 1) => t("The receiver has everything.").to_string(),
                    (done, all) => tn(all as u64, "{1} of 1 receiver has everything.", "{1} of {0} receivers have everything.", &[&done]),
                };
                ui.label(format!("{who} {}", t("Still on offer until you stop it.")));
            } else {
                let busy = view.receivers.iter().filter(|r| r.connected && !r.done && !r.paused).count();
                ui.label(tn(busy as u64, "Sending to 1 receiver", "Sending to {0} receivers", &[]));
            }
        }
        Phase::Looking { attempt } => {
            if *attempt <= 1 {
                ui.label(t("Looking for the sender…"));
            } else {
                ui.label(tf("Looking for the sender again (attempt {0})…", &[attempt]));
            }
        }
        Phase::Awaiting => {
            ui.label(RichText::new(t("Waiting for the other computer to allow it…")).color(look::caution(ui)));
        }
        Phase::FindingPath { seconds } => {
            ui.label(tf("Connected. Looking for the fastest path, up to {0} s, before the copy starts…", &[seconds]));
        }
        Phase::Checking { .. } => {
            ui.label(t("Checking what is already here"));
        }
        Phase::Receiving => {
            let now = Instant::now();
            let mut line = tf("{0} of {1}", &[&fmt::bytes(view.have), &fmt::bytes(view.total)]);
            if let Some(left) = view.pace.left(view.have, view.total, now) {
                line.push_str(&format!("  ·  {}", tf("{0} left", &[&fmt::eta(left)])));
            }
            ui.label(line);
            pace_line(ui, &view.pace, now);
        }
        Phase::Waiting { reason, seconds } => {
            ui.label(RichText::new(tf("Interrupted: {0}. Trying again in {1} s…", &[&i18n::t_any(reason), seconds])).color(look::caution(ui)));
        }
        Phase::Saving { done, total } => {
            ui.label(tf("Saving files: {0} of {1}", &[done, total]));
        }
        Phase::Done => match view.kind {
            Kind::Send => {
                let done = view.receivers.iter().filter(|r| r.done).count();
                look::dot_label(ui, look::good(ui), tn(done as u64, "Done: 1 receiver has everything.", "Done: {0} receivers have everything.", &[]));
            }
            Kind::Receive => {
                let place = view.dest.as_ref().map(|d| d.display().to_string()).unwrap_or_default();
                look::dot_label(ui, look::good(ui), tf("Done: saved in {0}", &[&place]));
                pace_line(ui, &view.pace, Instant::now());
            }
        },
        Phase::Expired => {
            ui.label(RichText::new(t("Expired: nobody had received everything. Send it again for a new code.")).color(look::caution(ui)));
        }
        Phase::Stopped => {
            let text = match view.kind {
                Kind::Send => format!("⏸ {}", t("Paused. Resume offers it again with the same code; the receivers wait.")),
                Kind::Receive if view.total > 0 => format!(
                    "⏸ {}",
                    tf("Paused at {0}%. What arrived is kept; Resume carries on from there.", &[&(fmt::fraction(view.have, view.total) * 100.0).floor()])
                ),
                Kind::Receive => format!("⏸ {}", t("Paused. What arrived is kept; Resume carries on from there.")),
            };
            ui.label(RichText::new(text).color(look::caution(ui)));
        }
        Phase::Failed(error) => {
            ui.label(RichText::new(tf("Failed: {0}", &[&i18n::t_any(error)])).color(look::bad(ui)));
        }
    }
}

/// The folder that holds what a send sent: the one place, or the folder the
/// first of them is in when there were several. None if it was not kept.
fn sent_from(sources: &[PathBuf]) -> Option<PathBuf> {
    match sources {
        [] => None,
        [one] if one.is_dir() => Some(one.clone()),
        [first, ..] => first.parent().map(Path::to_path_buf),
    }
}

/// Sentences the core says in English that the window shows as they come
/// (`i18n::t_any`), so the languages have them too. Errors and sentences
/// with numbers in them stay in English.
#[allow(dead_code)]
const CORE_TEXTS: [&str; 6] = [
    k("This computer's network does not let direct connections out (it blocks UDP), so the data goes through the relay."),
    k("The other computer's network does not let direct connections out (it blocks UDP), so the data goes through the relay."),
    k("No direct path was found yet, so it started through the relay; Carrick keeps looking and moves over by itself if one appears."),
    k("Everything is here. Still passing pieces to other receivers; Ctrl+C stops."),
    k("The sender added files; they come too."),
    k("no relay reachable yet; receivers on this network can still connect"),
];

/// What History says where 0.4.0 kept nothing.
const UNKNOWN: &str = "—";

/// The ten facts of a History entry, as (label, value), in the order they
/// are shown: two lines of five.
pub fn history_facts(f: &Finished, this_year: i32) -> Vec<(&'static str, String)> {
    let seconds = f.ended.saturating_sub(f.started);
    let average_bytes = (seconds > 0 && f.moved > 0).then(|| f.moved / seconds);
    let average = average_bytes.map(|a| format!("{}/s", fmt::bytes(a)));
    // The peak is measured over a few seconds and the average over whole
    // seconds, so a short copy could show a peak under its average: never.
    let peak = f.peak.map(|p| format!("{}/s", fmt::bytes(p.max(average_bytes.unwrap_or(0)))));
    let speeds = match (average, peak) {
        (Some(a), Some(p)) => format!("{a} · {p}"),
        (Some(a), None) => format!("{a} · {UNKNOWN}"),
        (None, Some(p)) => format!("{UNKNOWN} · {p}"),
        (None, None) => UNKNOWN.to_string(),
    };
    let travelled = if f.moved >= f.bytes {
        tf("{0} (all)", &[&fmt::bytes(f.moved)])
    } else {
        tf("{0}; the rest was there", &[&fmt::bytes(f.moved)])
    };
    let route = match f.direct {
        Some(true) => t("Direct"),
        Some(false) => t("Relay"),
        None => UNKNOWN,
    };
    let route = match &f.address {
        Some(address) => format!("{route} · {address}"),
        None => route.to_string(),
    };
    // The word an anonymous send gives for a name, in the language on screen.
    let with = match f.with.as_deref() {
        Some(carrick_core::home::ANONYMOUS) => t("Anonymous").to_string(),
        Some(name) => name.to_string(),
        None => UNKNOWN.to_string(),
    };
    let last = match f.role {
        Role::Send => ("Receivers", tn(f.receivers as u64, "1 got everything", "{0} got everything", &[])),
        Role::Receive => ("Saved in", f.dest.as_ref().map(|d| d.display().to_string()).unwrap_or_else(|| UNKNOWN.into())),
    };
    let interruptions = match f.interruptions {
        None => UNKNOWN.to_string(),
        Some(0) => t("None").to_string(),
        Some(n) => tf("{0}, resumed", &[&n]),
    };
    vec![
        ("Started", fmt::moment(&fmt::local(f.started), this_year)),
        ("Ended", fmt::moment(&fmt::local(f.ended), this_year)),
        ("Took", if seconds > 0 { fmt::took_exactly(seconds) } else { t("Under 1 s").to_string() }),
        ("Average · peak", speeds),
        ("Size", format!("{}, {}", fmt::files(f.files), fmt::bytes(f.bytes))),
        ("Travelled", travelled),
        ("With", with),
        ("Route · IP", route),
        last,
        ("Interruptions", interruptions),
    ]
}

/// The name of a fact of History, in the language on screen.
fn fact_label(label: &str) -> &'static str {
    match label {
        "Started" => t("Started"),
        "Ended" => t("Ended"),
        "Took" => t("Took"),
        "Average · peak" => t("Average · peak"),
        "Size" => t("Size"),
        "Travelled" => t("Travelled"),
        "With" => t("With"),
        "Route · IP" => t("Route · IP"),
        "Receivers" => t("Receivers"),
        "Saved in" => t("Saved in"),
        _ => t("Interruptions"),
    }
}

/// One transfer of the history, the width of the window: what it was, when
/// to the second, how long, how fast and with whom, and Show files. True
/// when Show files was pressed. `missing` is what it says when its folder
/// was not found.
fn history_card(ui: &mut Ui, f: &Finished, now: u64, missing: Option<&str>) -> bool {
    use chrono::Datelike;
    let mut show = false;
    look::card(ui, |ui| {
        let what = match f.role {
            Role::Send => "Sent",
            Role::Receive => "Received",
        };
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                show = look::button(ui, t("Show files")).clicked();
                let when = format!("{} · {}", fmt::ago(now.saturating_sub(f.ended)), fmt::day_and_time(&fmt::local(f.ended)));
                ui.label(RichText::new(when).color(look::weak(ui)));
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    look::role_tag(ui, what);
                    ui.add(egui::Label::new(RichText::new(&f.name).strong().size(16.0)).truncate());
                });
            });
        });
        if let Some(text) = missing {
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                ui.add(egui::Label::new(RichText::new(text).color(look::bad(ui))).truncate());
            });
        }
        ui.separator();
        let facts = history_facts(f, fmt::local(now).year());
        for line in facts.chunks(5) {
            ui.columns(5, |cols| {
                for (col, (label, value)) in cols.iter_mut().zip(line) {
                    col.label(RichText::new(fact_label(label)).small().color(look::weak(col)));
                    col.add(egui::Label::new(value.as_str()).truncate());
                }
            });
            ui.add_space(4.0);
        }
    });
    show
}

/// A transfer another Carrick on this computer is running: where it stands,
/// as it last wrote it. No buttons: it is stopped where it runs.
fn elsewhere_card(ui: &mut Ui, record: &Record, progress: Option<&Progress>) {
    look::card(ui, |ui| {
        let name = progress.map(|p| p.name.as_str()).filter(|n| !n.is_empty()).unwrap_or(&record.name);
        let name = if name.is_empty() { "…" } else { name };
        let files = progress.map(|p| p.files).filter(|f| *f > 0).unwrap_or(record.files);
        let total = progress.map(|p| p.total).filter(|t| *t > 0).unwrap_or(record.total_bytes);
        let what = match record.role {
            Role::Send => "Sending",
            Role::Receive => "Receiving",
        };
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if total > 0 || files > 0 {
                    ui.label(RichText::new(format!("{}, {}", fmt::files(files), fmt::bytes(total))).color(look::weak(ui)));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    look::role_tag(ui, what);
                    ui.add(egui::Label::new(RichText::new(name).strong().size(16.0)).truncate());
                });
            });
        });
        let terminal = progress.is_none_or(|p| p.program == "carrick");
        ui.label(
            RichText::new(if terminal {
                t("In a terminal on this computer. Ctrl+C there stops it.")
            } else {
                t("In another Carrick window on this computer.")
            })
            .color(look::weak(ui)),
        );
        let Some(p) = progress else { return };
        let now = now_secs();
        let moved = if p.receivers.is_empty() { p.have } else { p.receivers.iter().map(|r| r.have).sum() };
        let average = p.since.and_then(|since| {
            let seconds = now.saturating_sub(since);
            (seconds >= 2 && moved > p.since_have).then(|| (moved - p.since_have) as f64 / seconds as f64)
        });
        match &p.stage {
            Stage::Starting => {
                ui.label(t("Starting…"));
            }
            Stage::Preparing => {
                ui.label(tf("Preparing: {0} of {1}", &[&fmt::bytes(p.have), &fmt::bytes(p.total)]));
            }
            Stage::Queued => {
                ui.label(t("In line behind another send."));
            }
            Stage::Paused => {
                ui.label(t("Paused while another send goes first."));
            }
            Stage::Offering => {
                let busy = p.receivers.iter().filter(|r| r.connected && !r.done && !r.paused).count();
                let done = p.receivers.iter().filter(|r| r.done).count();
                ui.label(match (busy, done) {
                    (0, 0) => t("Waiting for someone to enter the code.").to_string(),
                    (0, done) => format!(
                        "{} {}",
                        tn(p.receivers.len() as u64, "{1} of 1 receiver has everything.", "{1} of {0} receivers have everything.", &[&done]),
                        t("Still on offer.")
                    ),
                    (busy, _) => tn(busy as u64, "Sending to 1 receiver", "Sending to {0} receivers", &[]),
                });
            }
            Stage::Looking => {
                ui.label(t("Looking for the sender…"));
            }
            Stage::Checking => {
                ui.label(t("Checking what is already here"));
            }
            Stage::Receiving => {
                let mut line = tf("{0} of {1}", &[&fmt::bytes(p.have), &fmt::bytes(p.total)]);
                if let Some(speed) = average {
                    let left = p.total.saturating_sub(p.have) as f64 / speed;
                    line.push_str(&format!("  ·  {}", tf("{0} left", &[&fmt::eta(Duration::from_secs_f64(left))])));
                }
                ui.label(line);
            }
            Stage::Waiting { reason } => {
                ui.label(RichText::new(tf("Interrupted: {0}. Trying again by itself…", &[&i18n::t_any(reason)])).color(look::caution(ui)));
            }
            Stage::Asking => {
                ui.label(RichText::new(t("Some files already exist with different content: it is waiting for an answer there.")).color(look::caution(ui)));
            }
            Stage::Saving { done, total } => {
                ui.label(tf("Saving files: {0} of {1}", &[done, total]));
            }
        }
        let fraction = match &p.stage {
            Stage::Preparing | Stage::Checking | Stage::Receiving | Stage::Waiting { .. } => Some(fmt::fraction(p.have, p.total)),
            Stage::Saving { done, total } => Some(fmt::fraction(*done, *total)),
            _ => None,
        };
        if let Some(fraction) = fraction {
            look::progress(ui, fraction, 14.0, true);
        }
        if record.role == Role::Receive {
            match p.direct {
                Some(true) => route_line(ui, Route::Direct, None),
                Some(false) => route_line(ui, Route::Relay, None),
                None => {}
            }
        }
        for r in &p.receivers {
            ui.horizontal(|ui| {
                ui.label(receiver_label(&r.id));
                match r.direct {
                    Some(true) => look::chip(ui, t("direct"), look::good(ui)),
                    Some(false) => look::chip(ui, t("through a relay"), look::caution(ui)),
                    None => {}
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if r.done {
                        ui.label(RichText::new(t("has everything")).color(look::good(ui)));
                    } else if r.paused {
                        ui.label(RichText::new(paused_there(r.have, r.total)).color(look::caution(ui)));
                    } else if !r.connected {
                        ui.label(RichText::new(t("disconnected")).color(look::weak(ui)));
                    } else {
                        ui.label(RichText::new(tf("{0} of {1}", &[&fmt::bytes(r.have), &fmt::bytes(r.total)])).color(look::weak(ui)));
                    }
                });
            });
            if r.connected && !r.done {
                look::progress(ui, fmt::fraction(r.have, r.total), 8.0, false);
            }
        }
        let mut parts = Vec::new();
        if let Some(speed) = p.speed {
            parts.push(tf("now {0}/s", &[&fmt::bytes(speed as u64)]));
        }
        if let Some(speed) = average {
            parts.push(tf("average {0}/s", &[&fmt::bytes(speed as u64)]));
        }
        if let Some(since) = p.since {
            parts.push(tf("{0} so far", &[&fmt::eta(Duration::from_secs(now.saturating_sub(since)))]));
        }
        if !parts.is_empty() {
            let mut text = parts.join("  ·  ");
            text = capitalized(&text);
            ui.add(egui::Label::new(RichText::new(text).color(look::weak(ui))).truncate());
        }
    });
}

/// The speed now, the average since the copy began, and the time it has
/// taken: while it runs, and frozen once it ends.
fn pace_line(ui: &mut Ui, pace: &Pace, at: Instant) {
    let mut parts = Vec::new();
    if let Some(speed) = pace.now() {
        parts.push(tf("now {0}/s", &[&fmt::bytes(speed as u64)]));
    }
    if let Some(speed) = pace.average(at) {
        parts.push(tf("average {0}/s", &[&fmt::bytes(speed as u64)]));
    }
    if let Some(taken) = pace.taken(at) {
        // "So far" only while it runs: an ended copy took that long.
        parts.push(if pace.ended() { tf("took {0}", &[&fmt::eta(taken)]) } else { tf("{0} so far", &[&fmt::eta(taken)]) });
    }
    if parts.is_empty() {
        return;
    }
    let mut text = parts.join("  ·  ");
    text = capitalized(&text);
    ui.add(egui::Label::new(RichText::new(text).color(look::weak(ui))).truncate());
}

/// How data travels; through the relay, why, once that is known.
fn route_line(ui: &mut Ui, route: Route, why: Option<&str>) {
    ui.horizontal_wrapped(|ui| match route {
        Route::Direct => look::chip(ui, t("Direct, computer to computer"), look::good(ui)),
        Route::Relay => {
            look::chip(ui, t("Through a relay"), look::caution(ui));
            ui.label(
                RichText::new(t("still encrypted end to end. The free public relays are slow on purpose."))
                    .small()
                    .color(look::weak(ui)),
            );
        }
    });
    if let (Route::Relay, Some(why)) = (route, why) {
        ui.add(egui::Label::new(RichText::new(i18n::t_any(why)).small().color(look::weak(ui))).wrap());
    }
}

/// "Receiver 1a2b3c", in a smaller type in Terminal, where every letter is
/// as wide as the widest and the line has also to hold how far it is.
fn receiver_label(id: &str) -> RichText {
    let text = RichText::new(tf("Receiver {0}", &[&id])).monospace();
    if look::terminal() { text.small() } else { text }
}

/// The text with its first letter in capitals, whatever the letter.
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// How far along, in whole percent.
fn percent(have: u64, total: u64) -> u64 {
    have.saturating_mul(100).checked_div(total).unwrap_or(0)
}

/// What a sender shows for a receiver that paused on its side.
fn paused_there(have: u64, total: u64) -> String {
    format!("⏸ {}", tf("paused there at {0}%", &[&percent(have, total)]))
}
