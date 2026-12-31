//! What the core tells whoever is showing the transfer to a person.

use std::{net::IpAddr, path::PathBuf, time::SystemTime};

/// How data is reaching the other side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Straight from one computer to the other.
    Direct,
    /// Through a relay server, still encrypted end to end.
    Relay,
}

#[derive(Debug, Clone)]
pub enum Event {
    // ---- sending ----
    /// Fingerprinting the files before they can be offered.
    Hashing { done: u64, total: u64 },
    /// Prepared, and waiting for its turn behind another send: not on the
    /// network yet. A code is already good to give; a ticket comes with
    /// `Ready`, because it carries addresses only known then.
    Queued {
        id: String,
        code: Option<String>,
        name: String,
        files: u64,
        total: u64,
    },
    /// Taken off the network for now, to let another send go first; it
    /// comes back by itself. Receivers wait and then carry on.
    Paused,
    /// The transfer is on offer.
    Ready {
        id: String,
        code: Option<String>,
        ticket: Option<String>,
        name: String,
        files: u64,
        total: u64,
    },
    /// When this send stops being offered by itself, if it does: at a moment
    /// (seconds since the Unix epoch), or once someone has everything.
    Closes { at: Option<u64>, first_copy: bool },
    /// It is offered no more. Nobody new gets in; the `finishing` copies that
    /// had started go on to their end, and then the send is over.
    Expired { finishing: u32 },
    /// Someone with the code asks to receive, on a send that asks first (see
    /// `approval`). Said again if how it is reached changes.
    Asks(crate::approval::Request),
    /// That question needs no answer any more: whoever asked is gone.
    AskedNoMore { receiver: String },
    ReceiverJoined { receiver: String },
    /// The name of the receiver's computer, when its Carrick says it (0.4.1
    /// and later).
    ReceiverName { receiver: String, name: String },
    /// The address of the receiver's computer, for the history: the one in
    /// use on a direct path, or the public one it gives when data goes
    /// through the relay. Sent again whenever it changes.
    ReceiverAddress { receiver: String, address: IpAddr },
    /// How data reaches this receiver; sent again whenever it changes.
    ReceiverRoute { receiver: String, route: Route },
    /// Why this receiver is still reached through the relay a while after
    /// it connected.
    ReceiverRelayWhy { receiver: String, why: String },
    ReceiverProgress { receiver: String, have: u64, total: u64 },
    ReceiverDone { receiver: String },
    /// The receiver paused on its side, holding `have` of `total`; it
    /// leaves now and comes back when resumed there.
    ReceiverPaused { receiver: String, have: u64, total: u64 },
    ReceiverLeft { receiver: String },
    /// Files are being added to the send (see `send::Adds`): fingerprinting
    /// them, `done` of `total` bytes. It stays offered meanwhile.
    Adding { done: u64, total: u64 },
    /// Files were added: the send now holds `files` files, `total` bytes,
    /// `added` of them (files and empty folders) new. Receivers connected are
    /// told and carry on with them; nobody has everything any more.
    Grew { added: u64, files: u64, total: u64 },
    /// What was to be added was not; the send goes on as it was.
    AddFailed { reason: String },

    // ---- receiving ----
    Connecting { attempt: u32 },
    /// The person who sends is being asked whether to let this one receive.
    WaitingApproval,
    Connected { route: Route },
    /// The name of the sender's computer, when its Carrick says it (0.4.1
    /// and later).
    SenderName { name: String },
    /// The address of the sender's computer, as in `ReceiverAddress`. Never
    /// said of an anonymous send.
    SenderAddress { address: IpAddr },
    /// Connected through the relay; waiting up to `seconds` for a direct
    /// path before the copy starts.
    FindingPath { seconds: u64 },
    /// Why the copy goes through the relay, said once it starts that way.
    RelayWhy { why: String },
    /// A report of why data goes through the relay was written on this
    /// computer (see `report`); `receiver` says whom it is about on a send.
    RelayReport { receiver: Option<String>, path: PathBuf },
    /// The list of files arrived.
    Listing { name: String, files: u64, total: u64 },
    /// Looking at what the destination already holds.
    Checking { done: u64, total: u64 },
    /// Files found already present and identical; they will not travel.
    AlreadyHave { files: u64, bytes: u64 },
    /// Files whose place in the destination is taken by different files.
    /// The receive waits for an answer (see `recv::Answers`).
    AlreadyExist { files: u64, bytes: u64, examples: Vec<String> },
    Progress { have: u64, total: u64 },
    /// The connection dropped or stalled; trying again by itself.
    Waiting { reason: String, seconds: u64 },
    /// Moving finished files into place.
    Saving { done: u64, total: u64 },
    Done { files: u64, bytes: u64, dest: PathBuf },

    /// A fixed port was asked for: `wanted`, and the one in use, which is
    /// another when that one was taken.
    Port { wanted: u16, used: u16 },

    /// The date of this computer, `today`, is so wrong that the other
    /// computer may never find it. Nothing stops: whoever
    /// shows it can offer `date::ignore`, to go on all the same, or to stop.
    WrongDate { today: SystemTime },
    /// The date no longer stands in the way: it was put right, or ignored.
    DateSettled,

    /// Anything else worth a line.
    Note(String),
}

/// Whether a send may be on the network now. Whoever keeps a line of sends
/// holds the other end; a send without one goes on at once.
pub type Turn = tokio::sync::watch::Receiver<bool>;

pub type EventTx = tokio::sync::mpsc::UnboundedSender<Event>;
pub type EventRx = tokio::sync::mpsc::UnboundedReceiver<Event>;

pub fn channel() -> (EventTx, EventRx) {
    tokio::sync::mpsc::unbounded_channel()
}

/// Sends an event; a closed listener is not an error.
pub(crate) fn emit(tx: &EventTx, event: Event) {
    let _ = tx.send(event);
}
