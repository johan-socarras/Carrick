//! The questions of the lock (see `carrick_core::lock`): its password,
//! Windows Hello, a new password, and what to do when it was forgotten. One
//! at a time, over the window, and each for something the person was about to
//! do, which goes on once it is answered.

use std::sync::{mpsc, Arc, Mutex};

use carrick_core::{
    identity::{self, Identity},
    lock::{self, Lock, Password, Refused, Remember, Unlocked},
};
use eframe::egui::{self, Key, Layout, RichText, TextEdit, Ui};

use crate::{
    i18n::{self, k, t, tf},
    job::JobView,
    look,
};

/// What the person was about to do.
#[derive(Clone)]
pub enum Wants {
    Send,
    Receive,
    /// Choose files to add to this send.
    Add(Arc<Mutex<JobView>>),
    /// See and change Settings, Security.
    Security,
    /// Go back to the version before the last update, which may not know the
    /// lock.
    GoBack,
}

type AskWhy = dyn Fn(&str) -> anyhow::Result<Identity> + Send + Sync;

/// How the system is asked who this is. The tests give their own.
#[derive(Clone)]
pub struct Asks {
    pub hello_available: Arc<dyn Fn() -> bool + Send + Sync>,
    pub hello: Arc<AskWhy>,
    pub prove: Arc<dyn Fn() -> anyhow::Result<Identity> + Send + Sync>,
}

impl Default for Asks {
    fn default() -> Self {
        Self { hello_available: Arc::new(identity::hello_available), hello: Arc::new(identity::hello), prove: Arc::new(identity::prove) }
    }
}

/// How a question ended.
pub enum Answered {
    /// Go on with what was wanted.
    Yes(Wants, Unlocked),
    /// The lock changed, or the question was put away; with what Security
    /// was unlocked by, if it was asked from there.
    Over(Option<Unlocked>),
}

enum Step {
    /// The password that unlocks.
    Password,
    /// Windows is asking.
    Hello,
    /// Turning it on with Windows Hello: Windows is asking.
    TurnOnHello(Unlocked, Remember),
    /// Choosing a password, to turn it on or in place of the one before.
    New(Unlocked, Remember),
    /// The system is asking who this is, to choose another password.
    Proving,
    /// Choosing another password, by whoever proved who they are.
    Reset(Identity),
    /// Its file is gone or damaged.
    Broken,
    /// On Linux: how to set another password.
    HowTo,
}

/// What is worked out apart, so that the window goes on drawing.
enum Done {
    Password(Result<Unlocked, Refused>),
    Identity(anyhow::Result<Identity>),
}

pub struct Question {
    step: Step,
    wants: Wants,
    password: Password,
    again: Password,
    problem: Option<String>,
    working: Option<mpsc::Receiver<Done>>,
    focused: bool,
}

pub const PASSWORD: &str = k("Password");
pub const PASSWORD_AGAIN: &str = k("Repeat it");

impl Question {
    fn new(step: Step, wants: Wants) -> Self {
        Self { step, wants, password: Password::default(), again: Password::default(), problem: None, working: None, focused: false }
    }

    /// Asks for whatever opens this lock, which is on.
    pub fn unlock(lock: &Lock, asks: &Asks, wants: Wants, ctx: &egui::Context) -> Self {
        match lock.status() {
            lock::Status::On(config) if config.method == lock::Method::Hello => {
                let mut question = Self::new(Step::Hello, wants);
                question.hello(asks, t("Carrick wants to make sure it is you"), ctx);
                question
            }
            lock::Status::Broken => Self::new(Step::Broken, wants),
            _ => Self::new(Step::Password, wants),
        }
    }

    /// Turns the lock on with a password, or changes the one it has.
    pub fn new_password(by: Unlocked, remember: Remember) -> Self {
        Self::new(Step::New(by, remember), Wants::Security)
    }

    /// Turns the lock on with Windows Hello, once it has said yes.
    pub fn turn_on_hello(by: Unlocked, remember: Remember, asks: &Asks, ctx: &egui::Context) -> Self {
        let mut question = Self::new(Step::TurnOnHello(by, remember), Wants::Security);
        question.hello(asks, t("Carrick will ask for this before sending or receiving"), ctx);
        question
    }

    fn apart(&mut self, ctx: &egui::Context, work: impl FnOnce() -> Done + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        self.working = Some(rx);
        self.problem = None;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        });
    }

    fn hello(&mut self, asks: &Asks, why: &'static str, ctx: &egui::Context) {
        let ask = asks.hello.clone();
        self.apart(ctx, move || Done::Identity(ask(why)));
    }

    /// "I forgot the password".
    fn forgot(&mut self, asks: &Asks, ctx: &egui::Context) {
        self.password = Password::default();
        self.problem = None;
        if cfg!(windows) {
            self.step = Step::Proving;
            let prove = asks.prove.clone();
            self.apart(ctx, move || Done::Identity(prove()));
        } else {
            self.step = Step::HowTo;
        }
    }

    /// Takes in what was worked out apart.
    fn poll(&mut self, lock: &Lock) -> Option<Answered> {
        let done = match self.working.as_ref()?.try_recv() {
            Ok(done) => done,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Done::Identity(Err(anyhow::anyhow!("it could not be asked"))),
        };
        self.working = None;
        match done {
            Done::Password(Ok(by)) => return Some(Answered::Yes(self.wants.clone(), by)),
            Done::Password(Err(refused)) => {
                self.password = Password::default();
                self.focused = false;
                self.problem = match refused {
                    Refused::Wrong { left } => Some(tf("Wrong password. {0} more before having to wait a minute.", &[&left])),
                    // Said, with the seconds left, for as long as it lasts.
                    Refused::Wait { .. } => None,
                    Refused::Other(why) => Some(i18n::t_any(&why)),
                };
            }
            Done::Identity(Err(e)) => {
                let why = format!("{e:#}");
                if why == "cancelled" {
                    return Some(self.over());
                }
                self.problem = Some(i18n::t_any(&why));
            }
            Done::Identity(Ok(who)) => match std::mem::replace(&mut self.step, Step::Broken) {
                Step::Hello => match lock.try_identity(who) {
                    Ok(by) => return Some(Answered::Yes(self.wants.clone(), by)),
                    Err(e) => {
                        self.step = Step::Hello;
                        self.problem = Some(i18n::t_any(&e.to_string()));
                    }
                },
                Step::TurnOnHello(by, remember) => match lock.set_hello(&by, who, remember) {
                    Ok(()) => return Some(Answered::Over(Some(by))),
                    Err(e) => {
                        self.step = Step::TurnOnHello(by, remember);
                        self.problem = Some(format!("{e:#}"));
                    }
                },
                Step::Proving => {
                    self.step = Step::Reset(who);
                    self.focused = false;
                }
                step => self.step = step,
            },
        }
        None
    }

    /// Draws it. Some when it is over.
    pub fn show(&mut self, ctx: &egui::Context, lock: &Lock, asks: &Asks) -> Option<Answered> {
        if let Some(answered) = self.poll(lock) {
            return Some(answered);
        }
        let mut over = None;
        egui::Modal::new(egui::Id::unique("carrick-lock")).show(ctx, |ui| {
            egui::Frame::new().inner_margin(egui::Margin::same(12)).show(ui, |ui| {
                ui.set_width(400.0);
                over = match &self.step {
                    Step::Password => self.ask_password(ui, lock, asks),
                    Step::New(..) | Step::Reset(_) => self.choose_password(ui, lock),
                    Step::Hello | Step::TurnOnHello(..) | Step::Proving => self.wait_for_windows(ui, asks),
                    Step::Broken => self.broken(ui, asks),
                    Step::HowTo => {
                        ui.heading(t("Set another password"));
                        ui.label(t("In a terminal of this computer, run this. It asks for your password of the system; transfers and history stay as they are."));
                        ui.add(egui::Label::new(RichText::new("sudo carrick lock reset").monospace()).selectable(true));
                        ui.add_space(12.0);
                        look::button(ui, t("Close")).clicked().then(|| self.over())
                    }
                };
            })
        });
        if over.is_none() && self.working.is_none() && ctx.input(|i| i.key_pressed(Key::Escape)) {
            over = Some(self.over());
        }
        over
    }

    fn over(&mut self) -> Answered {
        match std::mem::replace(&mut self.step, Step::Broken) {
            Step::New(by, _) | Step::TurnOnHello(by, _) => Answered::Over(Some(by)),
            _ => Answered::Over(None),
        }
    }

    fn problem(&self, ui: &mut Ui) {
        if let Some(problem) = &self.problem {
            ui.add(egui::Label::new(RichText::new(problem).color(look::bad(ui))).wrap());
        }
    }

    /// A field for a password, focused when the question opens.
    fn field(ui: &mut Ui, text: &mut Password, name: &'static str, focus: bool) -> egui::Response {
        let field = ui.add(TextEdit::singleline(&mut **text).password(true).hint_text(t(name)).desired_width(f32::INFINITY));
        ui.ctx().accesskit_node_builder(field.id, |node| node.set_label(t(name)));
        if focus {
            field.request_focus();
        }
        field
    }

    fn ask_password(&mut self, ui: &mut Ui, lock: &Lock, asks: &Asks) -> Option<Answered> {
        ui.heading(t("Unlock Carrick"));
        ui.add_space(6.0);
        let wait = lock.wait();
        let free = wait.is_none() && self.working.is_none();
        let mut enter = false;
        ui.add_enabled_ui(free, |ui| {
            let field = Self::field(ui, &mut self.password, PASSWORD, free && !self.focused);
            self.focused |= free;
            enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        });
        match wait {
            Some(seconds) => {
                self.focused = false;
                ui.label(RichText::new(tf("Too many wrong passwords: wait {0} s.", &[&seconds])).color(look::caution(ui)));
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
            }
            None => {
                ui.label(RichText::new(tf("After {0} wrong ones there is a minute to wait.", &[&lock::TRIES])).small().color(look::weak(ui)));
            }
        }
        self.problem(ui);
        ui.add_space(4.0);
        if ui.link(t("I forgot it")).clicked() {
            let ctx = ui.ctx().clone();
            self.forgot(asks, &ctx);
        }
        ui.add_space(8.0);
        let mut over = None;
        ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
            let ready = free && !self.password.is_empty();
            if (look::primary(ui, ready, t("Unlock")).clicked() || enter) && ready {
                let (lock, password) = (lock.clone(), std::mem::take(&mut self.password));
                let ctx = ui.ctx().clone();
                self.apart(&ctx, move || Done::Password(lock.try_password(&password)));
            }
            if look::button(ui, t("Cancel")).clicked() {
                over = Some(self.over());
            }
        });
        over
    }

    fn choose_password(&mut self, ui: &mut Ui, lock: &Lock) -> Option<Answered> {
        ui.heading(t("Choose a password"));
        ui.add_space(6.0);
        let first = !std::mem::replace(&mut self.focused, true);
        Self::field(ui, &mut self.password, PASSWORD, first);
        ui.add_space(4.0);
        let again = Self::field(ui, &mut self.again, PASSWORD_AGAIN, false);
        let enter = again.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        ui.label(RichText::new(tf("{0} characters or more. Only a hash of it is kept, on this computer; Carrick sends it to nobody.", &[&lock::SHORTEST])).small().color(look::weak(ui)));
        self.problem(ui);
        ui.add_space(12.0);
        let mut over = None;
        ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
            if look::primary(ui, true, t("Save")).clicked() || enter {
                if lock::check_password(&self.password).is_err() {
                    self.problem = Some(tf("It needs {0} characters or more.", &[&lock::SHORTEST]));
                    return;
                }
                if *self.password != *self.again {
                    self.problem = Some(t("They are not the same.").into());
                    return;
                }
                let saved = match std::mem::replace(&mut self.step, Step::Broken) {
                    Step::Reset(who) => lock.reset(who, &self.password),
                    Step::New(by, remember) => {
                        let saved = lock.set_password(&by, &self.password, remember);
                        self.step = Step::New(by, remember);
                        saved
                    }
                    _ => return,
                };
                match saved {
                    Ok(()) => over = Some(self.over()),
                    Err(e) => self.problem = Some(tf("Could not save the settings: {0}", &[&format!("{e:#}")])),
                }
            }
            if look::button(ui, t("Cancel")).clicked() {
                over = Some(self.over());
            }
        });
        over
    }

    fn wait_for_windows(&mut self, ui: &mut Ui, asks: &Asks) -> Option<Answered> {
        ui.heading(t("Unlock Carrick"));
        ui.add_space(6.0);
        ui.label(t("Windows is asking whether it is you, in a window of its own."));
        self.problem(ui);
        ui.add_space(12.0);
        let mut over = None;
        ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
            // Whatever Windows answers after this is not listened to.
            if look::button(ui, t("Cancel")).clicked() {
                over = Some(self.over());
            }
            if self.working.is_none() {
                let ctx = ui.ctx().clone();
                if look::button(ui, t("Try again")).clicked() {
                    match &self.step {
                        Step::Proving => self.forgot(asks, &ctx),
                        _ => self.hello(asks, t("Carrick wants to make sure it is you"), &ctx),
                    }
                }
                if matches!(self.step, Step::Hello) && look::button(ui, t("Use a password instead")).on_hover_text(t("Windows makes sure it is you, and you choose a password")).clicked() {
                    self.forgot(asks, &ctx);
                }
            }
        });
        over
    }

    fn broken(&mut self, ui: &mut Ui, asks: &Asks) -> Option<Answered> {
        ui.heading(t("Carrick is locked"));
        ui.add_space(6.0);
        ui.label(t("The file of its lock is gone or damaged. To unlock it, prove who you are and choose another password."));
        self.problem(ui);
        ui.add_space(12.0);
        let mut over = None;
        ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
            if look::primary(ui, true, t("Set another password")).clicked() {
                let ctx = ui.ctx().clone();
                self.forgot(asks, &ctx);
            }
            if look::button(ui, t("Cancel")).clicked() {
                over = Some(self.over());
            }
        });
        over
    }
}

/// Sentences of the core shown here as they come (`i18n::t_any`), so the
/// languages have them too.
#[allow(dead_code)]
const CORE_TEXTS: [&str; 3] = [
    k("Windows Hello had too many wrong tries"),
    k("Windows did not accept those credentials"),
    k("those are the credentials of another user"),
];
