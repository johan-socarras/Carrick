//! One transfer the window runs: what the core reports about it, folded into
//! what the window shows, and the task that runs it.

use std::{
    collections::VecDeque,
    future::Future,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::Result;
use eframe::egui;
use carrick_core::{
    approval::{Approvals, Request},
    events::{self, Event, EventTx, Route},
    home::{Existing, Record, Role},
    recv::{self, ReceiveOutcome},
    send::{Adds, SendOutcome},
    system::{self, Awake},
    CancellationToken,
};

use crate::{
    fmt,
    i18n::{t, tf, tn},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Send,
    Receive,
}

/// Where a transfer stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// Started; the core has not said anything yet.
    Starting,
    /// Fingerprinting the files before they can be offered.
    Preparing { done: u64, total: u64 },
    /// Prepared, waiting in line behind another send.
    Queued,
    /// Off the network while another send goes first.
    Paused,
    /// On offer, waiting for receivers or serving them.
    Offering,
    /// Looking for the sender.
    Looking { attempt: u32 },
    /// The person who sends is being asked whether to let this one receive.
    Awaiting,
    /// Connected; waiting up to `seconds` for a direct path before the copy
    /// starts.
    FindingPath { seconds: u64 },
    /// Looking at what the destination already holds.
    Checking { done: u64, total: u64 },
    Receiving,
    /// The connection dropped; the core tries again by itself.
    Waiting { reason: String, seconds: u64 },
    /// Moving finished files into place.
    Saving { done: u64, total: u64 },
    Done,
    /// A send whose time passed with nobody having everything: it is over.
    Expired,
    /// Stopped from the window; the transfer stays resumable.
    Stopped,
    Failed(String),
}

impl Phase {
    pub fn is_over(&self) -> bool {
        matches!(self, Phase::Done | Phase::Expired | Phase::Stopped | Phase::Failed(_))
    }
}

/// A receiver, as the sender sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receiver {
    pub id: String,
    pub have: u64,
    pub total: u64,
    pub done: bool,
    pub connected: bool,
    /// It paused on its side, at `have`; it comes back when resumed there.
    pub paused: bool,
    pub route: Option<Route>,
    /// Why it is still reached through the relay, once that is known.
    pub why: Option<String>,
}

/// Recent progress, to work out a speed.
#[derive(Debug, Clone, Default)]
pub struct Speed {
    samples: VecDeque<(Instant, u64)>,
}

impl Speed {
    const WINDOW: Duration = Duration::from_secs(8);

    pub fn add(&mut self, at: Instant, have: u64) {
        if self.samples.back().is_some_and(|(_, last)| have < *last) {
            // Started over (a new attempt counts from what is verified).
            self.samples.clear();
        }
        self.samples.push_back((at, have));
        while self.samples.len() > 2 && self.samples.front().is_some_and(|(t, _)| at.duration_since(*t) > Self::WINDOW) {
            self.samples.pop_front();
        }
    }

    pub fn clear(&mut self) {
        self.samples.clear();
    }

    /// Bytes per second over the last few seconds, once there is enough to say.
    pub fn per_second(&self) -> Option<f64> {
        let (t0, b0) = *self.samples.front()?;
        let (t1, b1) = *self.samples.back()?;
        let seconds = t1.duration_since(t0).as_secs_f64();
        (seconds >= 1.0 && b1 > b0).then(|| (b1 - b0) as f64 / seconds)
    }
}

/// How a transfer is going over time: the speed now, the average since the
/// copy began, the time left at that average, and the time taken so far.
#[derive(Debug, Clone, Default)]
pub struct Pace {
    recent: Speed,
    /// The first verified bytes of this run, and when they were seen.
    first: Option<(Instant, u64)>,
    last: Option<(Instant, u64)>,
    /// When it ended, which stops the clock.
    ended: Option<Instant>,
    /// Paused since then: the clock stands still until bytes come again.
    held: Option<Instant>,
    /// Time spent paused before, left out of the average and the time taken.
    held_for: Duration,
}

impl Pace {
    pub fn add(&mut self, at: Instant, have: u64) {
        if let Some(since) = self.held.take() {
            self.held_for += at.saturating_duration_since(since);
        }
        self.recent.add(at, have);
        self.first.get_or_insert((at, have));
        self.last = Some((at, have));
    }

    /// Nothing is arriving for now (a reconnection): no speed "now".
    pub fn pause(&mut self) {
        self.recent.clear();
    }

    /// Paused on purpose: no speed now, and the clock stops until it goes on.
    pub fn hold(&mut self, at: Instant) {
        self.recent.clear();
        if self.first.is_some() && self.ended.is_none() {
            self.held.get_or_insert(at);
        }
    }

    /// Whether it is paused on purpose.
    pub fn held(&self) -> bool {
        self.held.is_some()
    }

    /// The time it has been running, pauses left out.
    fn running(&self, t0: Instant, at: Instant) -> Duration {
        let until = self.ended.or(self.held).unwrap_or(at);
        until.saturating_duration_since(t0).saturating_sub(self.held_for)
    }

    pub fn end(&mut self, at: Instant) {
        self.recent.clear();
        if self.first.is_some() {
            self.ended.get_or_insert(at);
        }
    }

    /// Bytes per second over the last few seconds.
    pub fn now(&self) -> Option<f64> {
        self.recent.per_second()
    }

    /// Bytes per second since the copy began; waits for a reconnection
    /// count, pauses on purpose do not.
    pub fn average(&self, at: Instant) -> Option<f64> {
        let (t0, b0) = self.first?;
        let (_, b1) = self.last?;
        let seconds = self.running(t0, at).as_secs_f64();
        (seconds >= 2.0 && b1 > b0).then(|| (b1 - b0) as f64 / seconds)
    }

    /// What is left, at the average speed.
    pub fn left(&self, have: u64, total: u64, at: Instant) -> Option<Duration> {
        let average = self.average(at)?;
        Some(Duration::from_secs_f64(total.saturating_sub(have) as f64 / average))
    }

    /// Whether the copy has ended, and its clock stopped.
    pub fn ended(&self) -> bool {
        self.ended.is_some()
    }

    /// Time since the copy began, until it ended.
    pub fn taken(&self, at: Instant) -> Option<Duration> {
        let (t0, _) = self.first?;
        Some(self.running(t0, at))
    }
}

/// Everything the window shows about one transfer.
#[derive(Debug, Clone)]
pub struct JobView {
    pub kind: Kind,
    /// The core's identifier, once known.
    pub id: Option<String>,
    pub name: String,
    pub files: u64,
    pub total: u64,
    /// For a receive: verified bytes so far.
    pub have: u64,
    pub code: Option<String>,
    pub ticket: Option<String>,
    /// For a receive: how data reaches this computer.
    pub route: Option<Route>,
    /// For a receive: why it goes through the relay, once that is known.
    pub relay_why: Option<String>,
    /// For a send: everyone who connected, in order of arrival.
    pub receivers: Vec<Receiver>,
    pub phase: Phase,
    /// Files found already at the destination, identical: (files, bytes).
    pub already: Option<(u64, u64)>,
    pub dest: Option<PathBuf>,
    /// Incoming files saved beside a different file of the same name.
    pub kept_aside: Vec<PathBuf>,
    /// The latest remark of the core that is not a state.
    pub note: Option<String>,
    pub pace: Pace,
    /// For a send: how it goes for each receiver, by id.
    pub receiver_pace: std::collections::HashMap<String, Pace>,
    /// Stop, Pause or Cancel was pressed and the transfer is winding down.
    pub stopping: bool,
    /// Cancel was confirmed: once it has stopped, its record and loose
    /// pieces are forgotten and it leaves the window.
    pub cancelled: bool,
    /// Its folder was opened by itself when it arrived (a choice in Settings).
    pub opened: bool,
    /// Files that already exist and differ, waiting for an answer:
    /// (files, bytes, a few of their names).
    pub asking: Option<(u64, u64, Vec<String>)>,
    /// The date of this computer, when it is wrong and keeps the other one
    /// from finding it: waiting for "Copy anyway" or "Don't copy".
    pub wrong_date: Option<std::time::SystemTime>,
    /// For a send: files being added, fingerprinted so far (done, total).
    pub adding: Option<(u64, u64)>,
    /// For a send: how the last addition went, to say on the card.
    pub added: Option<Result<String, String>>,
    /// Reports of why it goes through the relay, on this computer.
    pub reports: Vec<PathBuf>,
    /// How saving them where the person chose went, to say on the card.
    pub report_saved: Option<Result<String, String>>,
    /// For a send: it does not say who sends.
    pub anonymous: bool,
    /// For a send: when it stops being offered (seconds since the Unix
    /// epoch), or that it does once someone has everything.
    pub closes_at: Option<u64>,
    pub closes_after_first: bool,
    /// For a send: it is offered no more, and only finishes what had started.
    pub expired: bool,
    /// For a send: the person is asked before anyone receives, and who waits
    /// for the answer, first come first.
    pub approve: bool,
    pub requests: Vec<Request>,
    /// The fixed port wanted, and the one in use.
    pub port: Option<(u16, u16)>,
}

impl JobView {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            id: None,
            name: String::new(),
            files: 0,
            total: 0,
            have: 0,
            code: None,
            ticket: None,
            route: None,
            relay_why: None,
            receivers: Vec::new(),
            phase: Phase::Starting,
            already: None,
            dest: None,
            kept_aside: Vec::new(),
            note: None,
            pace: Pace::default(),
            receiver_pace: std::collections::HashMap::new(),
            stopping: false,
            cancelled: false,
            opened: false,
            asking: None,
            wrong_date: None,
            adding: None,
            added: None,
            reports: Vec::new(),
            report_saved: None,
            anonymous: false,
            closes_at: None,
            closes_after_first: false,
            expired: false,
            approve: false,
            requests: Vec::new(),
            port: None,
        }
    }

    /// Whether more files can be added to it now: a send with a code that
    /// is offered, in line, or paused, and not adding already.
    pub fn can_grow(&self) -> bool {
        self.kind == Kind::Send
            && self.code.is_some()
            && self.id.is_some()
            && self.adding.is_none()
            && !self.stopping
            && !self.cancelled
            && !self.expired
            && matches!(self.phase, Phase::Offering | Phase::Queued | Phase::Paused | Phase::Stopped)
    }

    /// The view of a transfer continued from its record.
    pub fn from_record(record: &Record) -> Self {
        let kind = match record.role {
            Role::Send => Kind::Send,
            Role::Receive => Kind::Receive,
        };
        Self {
            id: Some(record.id.clone()),
            name: record.name.clone(),
            files: record.files,
            total: record.total_bytes,
            code: record.code.clone(),
            dest: record.dest.clone(),
            anonymous: record.anonymous,
            closes_at: record.expires_at,
            closes_after_first: record.first_copy,
            expired: record.closed,
            approve: record.approve,
            ..Self::new(kind)
        }
    }

    fn receiver(&mut self, id: &str) -> &mut Receiver {
        if let Some(i) = self.receivers.iter().position(|r| r.id == id) {
            return &mut self.receivers[i];
        }
        self.receivers.push(Receiver { id: id.to_string(), have: 0, total: 0, done: false, connected: true, paused: false, route: None, why: None });
        self.receivers.last_mut().expect("just pushed")
    }

    /// Folds one event of the core into the view.
    pub fn apply(&mut self, event: Event, now: Instant) {
        match event {
            Event::Hashing { done, total } => {
                self.total = total;
                self.phase = Phase::Preparing { done, total };
            }
            Event::Ready { id, code, ticket, name, files, total } => {
                self.id = Some(id);
                self.code = code;
                self.ticket = ticket;
                self.name = name;
                self.files = files;
                self.total = total;
                self.phase = Phase::Offering;
            }
            Event::Queued { id, code, name, files, total } => {
                self.id = Some(id);
                self.code = code;
                self.name = name;
                self.files = files;
                self.total = total;
                self.phase = Phase::Queued;
            }
            Event::Asks(request) => match self.requests.iter_mut().find(|r| r.receiver == request.receiver) {
                Some(known) => *known = request,
                None => self.requests.push(request),
            },
            Event::AskedNoMore { receiver } => self.requests.retain(|r| r.receiver != receiver),
            Event::WaitingApproval => self.phase = Phase::Awaiting,
            Event::Closes { at, first_copy } => {
                self.closes_at = at;
                self.closes_after_first = first_copy;
            }
            Event::Expired { .. } => self.expired = true,
            Event::Port { wanted, used } => self.port = Some((wanted, used)),
            Event::WrongDate { today } => self.wrong_date = Some(today),
            Event::DateSettled => self.wrong_date = None,
            Event::Paused => {
                self.wrong_date = None;
                for r in &mut self.receivers {
                    r.connected = false;
                }
                self.receiver_pace.values_mut().for_each(Pace::pause);
                self.phase = Phase::Paused;
            }
            Event::ReceiverJoined { receiver } => {
                let r = self.receiver(&receiver);
                r.connected = true;
                r.paused = false;
            }
            Event::ReceiverPaused { receiver, have, total } => {
                self.receiver_pace.entry(receiver.clone()).or_default().hold(now);
                let r = self.receiver(&receiver);
                r.have = have;
                r.total = total;
                r.paused = true;
            }
            Event::ReceiverRoute { receiver, route } => {
                let r = self.receiver(&receiver);
                // A path change reported after it left says nothing true.
                if r.connected {
                    r.route = Some(route);
                }
            }
            Event::ReceiverRelayWhy { receiver, why } => {
                self.receiver(&receiver).why = Some(why);
            }
            // The names and addresses of the computers are for History, which
            // the core writes.
            Event::ReceiverName { .. } | Event::SenderName { .. } | Event::ReceiverAddress { .. } | Event::SenderAddress { .. } => {}
            Event::ReceiverProgress { receiver, have, total } => {
                self.receiver_pace.entry(receiver.clone()).or_default().add(now, have);
                let r = self.receiver(&receiver);
                r.have = have;
                r.total = total;
            }
            Event::ReceiverDone { receiver } => {
                self.receiver_pace.entry(receiver.clone()).or_default().end(now);
                let r = self.receiver(&receiver);
                r.done = true;
                r.have = r.total;
            }
            Event::Adding { done, total } => {
                self.adding = Some((done, total));
                self.added = None;
            }
            Event::Grew { added, files, total } => {
                self.adding = None;
                self.files = files;
                self.total = total;
                // Nobody has the new files yet.
                for r in &mut self.receivers {
                    r.done = false;
                }
                let what = tn(added, "1 item added", "{0} items added", &[]);
                self.added = Some(Ok(format!("{what}: {}", t("whoever has the code gets them too."))));
            }
            Event::AddFailed { reason } => {
                self.adding = None;
                self.added = Some(Err(tf("Not added: {0}", &[&crate::i18n::t_any(&reason)])));
            }
            Event::ReceiverLeft { receiver } => {
                // Gone, paused or cut off: its clock stops until bytes come
                // again, so its average does not keep falling meanwhile. The
                // route stays for one that has everything: it says how it was
                // reached; for one that left half way it no longer holds.
                if let Some(pace) = self.receiver_pace.get_mut(&receiver) {
                    pace.hold(now);
                }
                let r = self.receiver(&receiver);
                r.connected = false;
                if !r.done {
                    r.route = None;
                    r.why = None;
                }
            }
            Event::Connecting { attempt } => {
                self.phase = Phase::Looking { attempt };
            }
            Event::Connected { route } => {
                self.route = Some(route);
            }
            Event::FindingPath { seconds } => {
                self.phase = Phase::FindingPath { seconds };
            }
            Event::RelayWhy { why } => {
                self.relay_why = Some(why);
            }
            Event::RelayReport { path, .. } => {
                if !self.reports.contains(&path) {
                    self.reports.push(path);
                }
            }
            Event::Listing { name, files, total } => {
                self.name = name;
                self.files = files;
                self.total = total;
            }
            Event::Checking { done, total } => {
                self.phase = Phase::Checking { done, total };
            }
            Event::AlreadyHave { files, bytes } => {
                self.already = Some((files, bytes));
            }
            Event::Progress { have, total } => {
                self.have = have;
                self.total = total;
                self.pace.add(now, have);
                self.phase = Phase::Receiving;
            }
            Event::Waiting { reason, seconds } => {
                self.route = None;
                self.pace.pause();
                self.phase = Phase::Waiting { reason, seconds };
            }
            Event::Saving { done, total } => {
                self.phase = Phase::Saving { done, total };
            }
            Event::Done { dest, .. } => {
                self.dest = Some(dest);
            }
            Event::AlreadyExist { files, bytes, examples } => {
                self.asking = Some((files, bytes, examples));
            }
            Event::Note(text) => {
                self.note = Some(text);
            }
        }
    }

    /// Records how the transfer ended.
    pub fn finish(&mut self, outcome: Result<Finish>) {
        self.stopping = false;
        self.requests.clear();
        self.wrong_date = None;
        let now = Instant::now();
        self.pace.end(now);
        self.receiver_pace.values_mut().for_each(|p| p.end(now));
        match outcome {
            Ok(Finish::Sent(SendOutcome::Completed { .. })) => self.phase = Phase::Done,
            Ok(Finish::Sent(SendOutcome::Expired)) => self.phase = Phase::Expired,
            Ok(Finish::Sent(SendOutcome::Stopped { .. })) | Ok(Finish::Received(ReceiveOutcome::Stopped)) => {
                self.phase = Phase::Stopped;
            }
            Ok(Finish::Received(ReceiveOutcome::Completed { files, bytes, dest, kept_aside })) => {
                self.files = files;
                self.have = self.total.max(bytes);
                self.dest = Some(dest);
                self.kept_aside = kept_aside.into_iter().map(|(_, path)| path).collect();
                self.phase = Phase::Done;
            }
            Err(e) => self.phase = Phase::Failed(format!("{e:#}")),
        }
    }

    /// A send that is only on offer: ready (or in line) and nobody copying
    /// it now. Receivers that finished, left or paused on their side do not
    /// count; a send still preparing, or any receive, is a copy.
    pub fn only_on_offer(&self) -> bool {
        self.kind == Kind::Send
            && matches!(self.phase, Phase::Offering | Phase::Queued | Phase::Paused)
            && !self.receivers.iter().any(|r| r.connected && !r.done && !r.paused)
    }

    /// How far along it is, from 0 to 1, when there is a sensible answer.
    pub fn fraction(&self) -> Option<f32> {
        match &self.phase {
            Phase::Preparing { done, total } | Phase::Checking { done, total } => Some(fmt::fraction(*done, *total)),
            Phase::Receiving | Phase::Waiting { .. } => Some(fmt::fraction(self.have, self.total)),
            Phase::Saving { done, total } => Some(fmt::fraction(*done, *total)),
            Phase::Done if self.kind == Kind::Receive => Some(1.0),
            // Paused: the bar stays where it stopped.
            Phase::Stopped if self.kind == Kind::Receive && self.have > 0 => Some(fmt::fraction(self.have, self.total)),
            _ => None,
        }
    }

    /// What it is doing, for the tag before the name: "Sending", "Sent"…
    pub fn verb(&self) -> &'static str {
        match (self.kind, self.phase == Phase::Done) {
            (Kind::Send, false) => "Sending",
            (Kind::Send, true) => "Sent",
            (Kind::Receive, false) => "Receiving",
            (Kind::Receive, true) => "Received",
        }
    }

    /// The name, or "…" before the core has told it.
    pub fn shown_name(&self) -> &str {
        if self.name.is_empty() { "…" } else { &self.name }
    }

    /// The name to show, before the core has told it.
    pub fn title(&self) -> String {
        let what = if self.name.is_empty() { "…" } else { &self.name };
        match (self.kind, self.phase == Phase::Done) {
            (Kind::Send, false) => tf("Sending {0}", &[&what]),
            (Kind::Send, true) => tf("Sent {0}", &[&what]),
            (Kind::Receive, false) => tf("Receiving {0}", &[&what]),
            (Kind::Receive, true) => tf("Received {0}", &[&what]),
        }
    }
}

/// How the core said a transfer ended.
#[derive(Debug)]
pub enum Finish {
    Sent(SendOutcome),
    Received(ReceiveOutcome),
}

/// Tells whether a record on disk belongs to a transfer.
type OwnsFn = Box<dyn Fn(&Record, &JobView) -> bool + Send>;

/// A transfer started from this window.
pub struct Job {
    pub view: Arc<Mutex<JobView>>,
    stop: CancellationToken,
    /// Tells whether a record on disk is this transfer, so the list of
    /// unfinished transfers does not offer to continue it twice.
    owns: OwnsFn,
    /// Where the answer goes when a receive asks about files that exist.
    pub answer: Option<recv::AnswerTx>,
    /// For a send: whether it may be on the network now, and its place in
    /// the line of sends (lower goes first).
    pub turn: Option<tokio::sync::watch::Sender<bool>>,
    pub place: i64,
    /// For a send: where files to add to it go while it runs.
    pub adds: Option<Adds>,
    /// For a send that asks: where the answers about who may receive go.
    pub approvals: Option<Approvals>,
}

impl Job {
    /// Starts `work` on `runtime`; its events update the view as they come.
    pub fn start<F, Fut>(
        runtime: &tokio::runtime::Handle,
        ctx: &egui::Context,
        view: JobView,
        notify: bool,
        owns: impl Fn(&Record, &JobView) -> bool + Send + 'static,
        work: F,
    ) -> Self
    where
        F: FnOnce(EventTx, CancellationToken) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Finish>> + Send + 'static,
    {
        let view = Arc::new(Mutex::new(view));
        let stop = CancellationToken::new();
        let (tx, mut rx) = events::channel();
        let shown = view.clone();
        let repaint = ctx.clone();
        let listener = runtime.spawn(async move {
            while let Some(event) = rx.recv().await {
                if notify {
                    if let Event::AlreadyExist { files, .. } = &event {
                        system::notify(
                            t("Carrick is waiting for you"),
                            &tn(*files, "1 file already exists with different content: replace, skip or keep both?", "{0} files already exist with different content: replace, skip or keep both?", &[]),
                        );
                    }
                    if let Event::Asks(request) = &event {
                        let view = shown.lock().expect("view");
                        // Once for each: what changes later is how it is reached.
                        if !view.requests.iter().any(|r| r.receiver == request.receiver) {
                            let who = request.name.clone().unwrap_or_else(|| t("A computer that gives no name").into());
                            system::notify(t("Carrick is waiting for you"), &tf("{0} wants to receive {1}. Let it?", &[&who, &view.name]));
                        }
                    }
                    if let Event::WrongDate { .. } = &event {
                        system::notify(t("Carrick is waiting for you"), t("The date of this computer looks wrong: copy anyway, or not?"));
                    }
                    if let Event::ReceiverDone { receiver } = &event {
                        let name = shown.lock().expect("view").name.clone();
                        system::notify(t("Carrick: a receiver has everything"), &tf("{0} arrived complete at {1}", &[&name, receiver]));
                    }
                }
                shown.lock().expect("view").apply(event, Instant::now());
                repaint.request_repaint();
            }
        });
        let shown = view.clone();
        let repaint = ctx.clone();
        let token = stop.clone();
        runtime.spawn(async move {
            let _awake = Awake::hold();
            let outcome = work(tx, token).await;
            // Let the last events in before the outcome; the core closes the
            // channel when it is done with it.
            let _ = tokio::time::timeout(Duration::from_secs(5), listener).await;
            if notify {
                tell(&shown.lock().expect("view"), &outcome);
            }
            shown.lock().expect("view").finish(outcome);
            repaint.request_repaint();
        });
        Self { view, stop, owns: Box::new(owns), answer: None, turn: None, place: 0, adds: None, approvals: None }
    }

    /// Answers whether a receiver may receive.
    pub fn allow(&self, receiver: &str, yes: bool) {
        if let Some(approvals) = &self.approvals {
            approvals.answer(receiver, yes);
        }
        self.view.lock().expect("view").requests.retain(|r| r.receiver != receiver);
    }

    /// Answers the receive's question about files that already exist.
    pub fn answer(&self, choice: Existing) {
        if let Some(tx) = &self.answer {
            let _ = tx.send(choice);
        }
        self.view.lock().expect("view").asking = None;
    }

    /// Stops the transfer and leaves it resumable: what arrived is kept, and
    /// Resume carries on from there. The window shows this as a pause.
    pub fn stop(&self) {
        self.view.lock().expect("view").stopping = true;
        self.stop.cancel();
    }

    /// Stops it for good: once stopped, the window forgets its record.
    pub fn cancel(&self) {
        let mut view = self.view.lock().expect("view");
        view.cancelled = true;
        if !view.phase.is_over() {
            view.stopping = true;
            self.stop.cancel();
        }
    }

    pub fn is_running(&self) -> bool {
        !self.view.lock().expect("view").phase.is_over()
    }

    pub fn owns(&self, record: &Record) -> bool {
        (self.owns)(record, &self.view.lock().expect("view"))
    }
}

/// The system notification for an ending, as the terminal shows it.
fn tell(view: &JobView, outcome: &Result<Finish>) {
    match outcome {
        Ok(Finish::Received(ReceiveOutcome::Completed { files, bytes, dest, .. })) => system::notify(
            t("Carrick: transfer received"),
            &tf("{0}, {1}, saved in {2}", &[&fmt::files(*files), &fmt::bytes(*bytes), &dest.display()]),
        ),
        Err(e) => {
            let title = match view.kind {
                Kind::Send => t("Carrick: sending failed"),
                Kind::Receive => t("Carrick: receiving failed"),
            };
            system::notify(title, &crate::i18n::t_any(&format!("{e:#}")));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Johan's case of 2026-12-14: both receivers already had it all, and
    /// closing said a transfer was still running. A send is only on offer
    /// while nobody is copying it; a receive never is.
    #[test]
    fn a_send_nobody_is_copying_is_only_on_offer() {
        let now = Instant::now();
        let mut v = JobView::new(Kind::Send);
        v.apply(Event::Hashing { done: 1, total: 10 }, now);
        assert!(!v.only_on_offer(), "a send still preparing is work, not an offer");
        v.apply(Event::Ready { id: "abc".into(), code: Some("a-b-c-d".into()), ticket: None, name: "photos".into(), files: 1, total: 10 }, now);
        assert!(v.only_on_offer());
        v.apply(Event::ReceiverJoined { receiver: "r1".into() }, now);
        v.apply(Event::ReceiverProgress { receiver: "r1".into(), have: 4, total: 10 }, now);
        assert!(!v.only_on_offer(), "a receiver is copying it");
        v.apply(Event::ReceiverPaused { receiver: "r1".into(), have: 4, total: 10 }, now);
        assert!(v.only_on_offer(), "the receiver paused on its side");
        v.apply(Event::ReceiverJoined { receiver: "r1".into() }, now);
        assert!(!v.only_on_offer());
        v.apply(Event::ReceiverDone { receiver: "r1".into() }, now);
        v.apply(Event::ReceiverJoined { receiver: "r2".into() }, now);
        v.apply(Event::ReceiverDone { receiver: "r2".into() }, now);
        assert!(v.only_on_offer(), "both have it all");
        v.apply(Event::ReceiverJoined { receiver: "r3".into() }, now);
        v.apply(Event::ReceiverLeft { receiver: "r3".into() }, now);
        assert!(v.only_on_offer(), "a receiver that left");
        assert!(!JobView::new(Kind::Receive).only_on_offer());
    }

    /// A receiver that vanishes half way (a power cut, a killed program):
    /// the sender stops its clock and says no more how it reaches it.
    #[test]
    fn a_receiver_that_left_half_way_stops_its_clock_and_route() {
        let t0 = Instant::now();
        let mut v = JobView::new(Kind::Send);
        v.apply(Event::ReceiverJoined { receiver: "r1".into() }, t0);
        v.apply(Event::ReceiverRoute { receiver: "r1".into(), route: Route::Direct }, t0);
        v.apply(Event::ReceiverProgress { receiver: "r1".into(), have: 0, total: 100 }, t0);
        v.apply(Event::ReceiverProgress { receiver: "r1".into(), have: 40, total: 100 }, t0 + Duration::from_secs(4));
        // The direct path dies first, then the connection.
        v.apply(Event::ReceiverRoute { receiver: "r1".into(), route: Route::Relay }, t0 + Duration::from_secs(14));
        v.apply(Event::ReceiverLeft { receiver: "r1".into() }, t0 + Duration::from_secs(15));
        v.apply(Event::ReceiverRoute { receiver: "r1".into(), route: Route::Relay }, t0 + Duration::from_secs(16));
        let r = &v.receivers[0];
        assert!(!r.connected);
        assert_eq!(r.route, None, "a receiver that left is still shown on a route");
        let pace = &v.receiver_pace["r1"];
        let a = pace.average(t0 + Duration::from_secs(20)).unwrap();
        let b = pace.average(t0 + Duration::from_secs(600)).unwrap();
        assert_eq!(a, b, "the average keeps falling while it is gone");

        // Back: the route shows again, and the clock goes on from where it stopped.
        let back = t0 + Duration::from_secs(600);
        v.apply(Event::ReceiverJoined { receiver: "r1".into() }, back);
        v.apply(Event::ReceiverRoute { receiver: "r1".into(), route: Route::Direct }, back);
        v.apply(Event::ReceiverProgress { receiver: "r1".into(), have: 60, total: 100 }, back + Duration::from_secs(2));
        assert_eq!(v.receivers[0].route, Some(Route::Direct));
        let taken = v.receiver_pace["r1"].taken(back + Duration::from_secs(2)).unwrap();
        assert!(taken < Duration::from_secs(30), "the time away counted: {taken:?}");
    }

    #[test]
    fn a_send_follows_its_receivers() {
        let now = Instant::now();
        let mut v = JobView::new(Kind::Send);
        v.apply(Event::Hashing { done: 5, total: 10 }, now);
        assert_eq!(v.phase, Phase::Preparing { done: 5, total: 10 });
        assert_eq!(v.fraction(), Some(0.5));
        v.apply(
            Event::Ready {
                id: "abc".into(),
                code: Some("one-two-three-four".into()),
                ticket: None,
                name: "photos".into(),
                files: 3,
                total: 10,
            },
            now,
        );
        assert_eq!(v.phase, Phase::Offering);
        assert_eq!(v.code.as_deref(), Some("one-two-three-four"));
        assert_eq!(v.title(), "Sending photos");

        v.apply(Event::ReceiverJoined { receiver: "r1".into() }, now);
        v.apply(Event::ReceiverRoute { receiver: "r1".into(), route: Route::Relay }, now);
        v.apply(Event::ReceiverProgress { receiver: "r1".into(), have: 4, total: 10 }, now);
        v.apply(Event::ReceiverJoined { receiver: "r2".into() }, now);
        v.apply(Event::ReceiverRoute { receiver: "r1".into(), route: Route::Direct }, now);
        v.apply(Event::ReceiverDone { receiver: "r1".into() }, now);
        v.apply(Event::ReceiverLeft { receiver: "r2".into() }, now);
        assert_eq!(v.receivers.len(), 2);
        assert_eq!(v.receivers[0], Receiver { id: "r1".into(), have: 10, total: 10, done: true, connected: true, paused: false, route: Some(Route::Direct), why: None });
        assert!(!v.receivers[1].connected);

        v.finish(Ok(Finish::Sent(SendOutcome::Completed { receivers: 1 })));
        assert_eq!(v.phase, Phase::Done);
        assert!(v.phase.is_over());
        assert_eq!(v.title(), "Sent photos");
    }

    #[test]
    fn the_wait_for_a_direct_path_and_the_reason_for_the_relay_are_shown() {
        let now = Instant::now();
        let mut v = JobView::new(Kind::Receive);
        v.apply(Event::Connecting { attempt: 1 }, now);
        v.apply(Event::Connected { route: Route::Relay }, now);
        v.apply(Event::FindingPath { seconds: 10 }, now);
        assert_eq!(v.phase, Phase::FindingPath { seconds: 10 });
        assert_eq!(v.fraction(), None);
        v.apply(Event::RelayWhy { why: "The other computer's network blocks UDP.".into() }, now);
        assert_eq!(v.relay_why.as_deref(), Some("The other computer's network blocks UDP."));
        v.apply(Event::Progress { have: 1, total: 10 }, now);
        assert_eq!(v.phase, Phase::Receiving);

        let mut v = JobView::new(Kind::Send);
        v.apply(Event::ReceiverJoined { receiver: "r1".into() }, now);
        v.apply(Event::ReceiverRoute { receiver: "r1".into(), route: Route::Relay }, now);
        v.apply(Event::ReceiverRelayWhy { receiver: "r1".into(), why: "This computer's network blocks UDP.".into() }, now);
        assert_eq!(v.receivers[0].why.as_deref(), Some("This computer's network blocks UDP."));
    }

    #[test]
    fn a_receive_shows_route_progress_and_retries() {
        let t0 = Instant::now();
        let mut v = JobView::new(Kind::Receive);
        v.apply(Event::Connecting { attempt: 1 }, t0);
        assert_eq!(v.phase, Phase::Looking { attempt: 1 });
        v.apply(Event::Connected { route: Route::Direct }, t0);
        v.apply(Event::Listing { name: "video.bin".into(), files: 1, total: 1000 }, t0);
        v.apply(Event::AlreadyHave { files: 0, bytes: 0 }, t0);
        v.apply(Event::Progress { have: 100, total: 1000 }, t0);
        v.apply(Event::Progress { have: 600, total: 1000 }, t0 + Duration::from_secs(2));
        assert_eq!(v.route, Some(Route::Direct));
        assert_eq!(v.fraction(), Some(0.6));
        assert_eq!(v.pace.now(), Some(250.0));
        assert_eq!(v.pace.average(t0 + Duration::from_secs(2)), Some(250.0));
        assert_eq!(v.pace.left(600, 1000, t0 + Duration::from_secs(2)), Some(Duration::from_secs_f64(1.6)));
        assert_eq!(v.pace.taken(t0 + Duration::from_secs(5)), Some(Duration::from_secs(5)));

        v.apply(Event::Waiting { reason: "the connection dropped".into(), seconds: 2 }, t0);
        assert_eq!(v.route, None);
        assert_eq!(v.pace.now(), None, "no speed now while waiting");
        assert!(v.pace.average(t0 + Duration::from_secs(4)).is_some(), "the average keeps counting");
        assert_eq!(v.fraction(), Some(0.6), "what arrived is kept while waiting");
        // After the wait the core looks again.
        v.apply(Event::Connecting { attempt: 2 }, t0);
        assert_eq!(v.phase, Phase::Looking { attempt: 2 });

        v.apply(Event::Saving { done: 1, total: 1 }, t0);
        v.finish(Ok(Finish::Received(ReceiveOutcome::Completed {
            files: 1,
            bytes: 1000,
            dest: PathBuf::from("dest"),
            kept_aside: vec![("video.bin".into(), PathBuf::from("dest/video (2).bin"))],
        })));
        assert_eq!(v.phase, Phase::Done);
        assert_eq!(v.fraction(), Some(1.0));
        assert_eq!(v.kept_aside, vec![PathBuf::from("dest/video (2).bin")]);
    }

    #[test]
    fn errors_and_stops_end_a_transfer() {
        let mut v = JobView::new(Kind::Receive);
        v.finish(Err(anyhow::anyhow!("refused: wrong code or ticket")));
        assert_eq!(v.phase, Phase::Failed("refused: wrong code or ticket".into()));
        let mut v = JobView::new(Kind::Send);
        v.stopping = true;
        v.finish(Ok(Finish::Sent(SendOutcome::Stopped { receivers: 0 })));
        assert_eq!(v.phase, Phase::Stopped);
        assert!(!v.stopping);
    }
}
