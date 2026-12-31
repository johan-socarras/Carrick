//! The accepting side of a Carrick connection.
//!
//! Every connection must first prove it holds the transfer key. Only then is
//! it handed to iroh-blobs, which serves verified ranges of the transfer.
//! The original sender and every receiver run the same gate, each over its
//! own store, which is what lets receivers pass pieces to one another.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use iroh::{
    endpoint::Connection,
    protocol::{AcceptError, ProtocolHandler},
    Endpoint, EndpointId, TransportAddr,
};
use iroh_blobs::{
    api::Store,
    provider::events::{EventMask, EventSender, ObserveMode},
};
use tokio::{sync::watch, time::Instant};

use crate::{
    approval::{Answer, Approvals, Request},
    events::{emit, Event, EventTx, Route},
    home::ANONYMOUS,
    net::{self, NetSummary},
    proto::{self, ClientMsg, Hello, Peer, Reply, ServerMsg, Welcome},
    report::{About, Reports},
};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);

/// What whoever comes to an expired send is told.
const EXPIRED: &str = "this send has expired; ask for a new code";
/// What whoever is not let in is told.
const NOT_ALLOWED: &str = "the sender did not allow it";

/// Who may still come for a send that expires. While it is open anyone with
/// the key gets in, and is remembered; once closed, only those do, so that a
/// copy that had started can finish after a cut or a restart. The sender keeps
/// one for as long as the send runs, across the gates of each round.
#[derive(Debug, Clone)]
pub struct Door {
    inner: Arc<DoorInner>,
}

#[derive(Debug)]
struct DoorInner {
    state: Mutex<DoorState>,
    /// Bumped whenever it closes or someone new gets in.
    version: watch::Sender<u64>,
}

#[derive(Debug)]
struct DoorState {
    open: bool,
    /// It closes by itself at this moment, whatever the sender is doing then.
    due: Option<Instant>,
    /// It closes as soon as someone has everything.
    first_copy: bool,
    let_in: BTreeSet<EndpointId>,
}

impl DoorState {
    fn is_open(&self) -> bool {
        self.open && self.due.is_none_or(|due| Instant::now() < due)
    }
}

impl Door {
    pub fn new(open: bool, due: Option<Instant>, first_copy: bool, let_in: impl IntoIterator<Item = EndpointId>) -> Self {
        let state = DoorState { open, due, first_copy, let_in: let_in.into_iter().collect() };
        Self { inner: Arc::new(DoorInner { state: Mutex::new(state), version: watch::channel(0).0 }) }
    }

    /// Whether this receiver would get in now.
    fn would_admit(&self, id: &EndpointId) -> bool {
        let state = self.inner.state.lock().expect("lock");
        state.is_open() || state.let_in.contains(id)
    }

    /// Whether this receiver, which already proved it holds the key, gets in.
    fn admits(&self, id: &EndpointId) -> bool {
        let mut state = self.inner.state.lock().expect("lock");
        if state.let_in.contains(id) {
            return true;
        }
        if !state.is_open() {
            return false;
        }
        state.let_in.insert(*id);
        drop(state);
        self.inner.version.send_modify(|v| *v += 1);
        true
    }

    /// Someone has everything.
    fn copied(&self) {
        if self.inner.state.lock().expect("lock").first_copy {
            self.close();
        }
    }

    pub fn close(&self) {
        let was = std::mem::replace(&mut self.inner.state.lock().expect("lock").open, false);
        if was {
            self.inner.version.send_modify(|v| *v += 1);
        }
    }

    pub fn is_open(&self) -> bool {
        self.inner.state.lock().expect("lock").is_open()
    }

    /// Everyone who got in.
    pub fn let_in(&self) -> Vec<EndpointId> {
        self.inner.state.lock().expect("lock").let_in.iter().copied().collect()
    }

    /// Resolves each time it closes or someone new gets in.
    pub fn watch(&self) -> watch::Receiver<u64> {
        self.inner.version.subscribe()
    }
}

/// A name another computer gives itself, fit to be shown in a question: one
/// line, not long, and nothing that turns the text around it.
fn shown_name(name: &str) -> String {
    let hidden = |c: char| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    name.trim().chars().filter(|c| !hidden(*c)).take(64).collect()
}

/// What a gate knows about one connected receiver.
#[derive(Debug, Clone, Default)]
pub struct ReceiverState {
    pub have: u64,
    pub total: u64,
    pub done: bool,
    /// Where other receivers can reach it, if it serves.
    pub reachable: Option<Peer>,
    /// Number of live connections from this receiver.
    connections: u32,
}

#[derive(Debug)]
struct Inner {
    me: EndpointId,
    store: Store,
    auth_key: [u8; 32],
    /// The transfer's root; the sender changes it when files are added.
    root: watch::Sender<[u8; 32]>,
    origin: bool,
    blob_events: EventSender,
    receivers: Mutex<BTreeMap<EndpointId, ReceiverState>>,
    /// Bumped whenever the set of reachable receivers changes.
    peers_version: watch::Sender<u64>,
    /// Bumped whenever a receiver reports it is done.
    done_version: watch::Sender<u64>,
    events: EventTx,
    /// How this side's network looks, told to whoever connects.
    net: watch::Receiver<NetSummary>,
    /// Writes down why a receiver is reached through the relay, if wanted.
    reports: Option<(Reports, Endpoint)>,
    /// Neither this computer's name nor its public addresses are told.
    anonymous: bool,
    /// Who may still come, for a send that expires. None: anyone with the key.
    door: Option<Door>,
    /// Whom the person who sends lets receive. None: anyone with the key.
    approvals: Option<Approvals>,
}

/// Protocol handler for [`proto::ALPN`].
#[derive(Debug, Clone)]
pub struct Gate {
    inner: Arc<Inner>,
}

impl Gate {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        me: EndpointId,
        store: Store,
        auth_key: [u8; 32],
        root: [u8; 32],
        origin: bool,
        events: EventTx,
        net: watch::Receiver<NetSummary>,
        reports: Option<(Reports, Endpoint)>,
        anonymous: bool,
        door: Option<Door>,
        approvals: Option<Approvals>,
    ) -> Self {
        // Reads are allowed without asking; observe lets a peer learn which
        // ranges we hold. Push stays disabled: nobody writes into our store.
        let mask = EventMask {
            observe: ObserveMode::None,
            ..EventMask::DEFAULT
        };
        let (blob_events, _unused) = EventSender::channel(1, mask);
        Self {
            inner: Arc::new(Inner {
                me,
                store,
                auth_key,
                root: watch::channel(root).0,
                origin,
                blob_events,
                receivers: Mutex::new(BTreeMap::new()),
                peers_version: watch::channel(0).0,
                done_version: watch::channel(0).0,
                events,
                net,
                reports,
                anonymous,
                door,
                approvals,
            }),
        }
    }

    /// The transfer grew to a new root: whoever connects learns it, and
    /// receivers connected now are told. Nobody has everything any more.
    pub fn set_root(&self, root: [u8; 32]) {
        let mut receivers = self.inner.receivers.lock().expect("lock");
        for state in receivers.values_mut() {
            state.done = false;
        }
        drop(receivers);
        self.inner.root.send_replace(root);
    }

    /// Receivers that reported the whole transfer, as endpoint ids.
    pub fn finished(&self) -> Vec<EndpointId> {
        let receivers = self.inner.receivers.lock().expect("lock");
        receivers
            .iter()
            .filter(|(_, state)| state.done)
            .map(|(id, _)| *id)
            .collect()
    }

    /// Resolves each time a receiver reports it is done.
    pub fn watch_done(&self) -> watch::Receiver<u64> {
        self.inner.done_version.subscribe()
    }

    /// Whether any of these receivers, by endpoint id, is connected now.
    pub fn is_any_connected<'a>(&self, mut ids: impl Iterator<Item = &'a String>) -> bool {
        let connected: BTreeSet<String> = {
            let receivers = self.inner.receivers.lock().expect("lock");
            receivers.iter().filter(|(_, s)| s.connections > 0).map(|(id, _)| id.to_string()).collect()
        };
        ids.any(|id| connected.contains(id))
    }

    /// Number of receivers connected right now.
    pub fn connected(&self) -> usize {
        let receivers = self.inner.receivers.lock().expect("lock");
        receivers.values().filter(|s| s.connections > 0).count()
    }

    fn peers_for(&self, asking: &EndpointId) -> Vec<Peer> {
        if self.inner.approvals.is_some() {
            // Older receivers would still pass pieces on: nobody hears of them.
            return Vec::new();
        }
        let receivers = self.inner.receivers.lock().expect("lock");
        receivers
            .iter()
            .filter(|(id, state)| *id != asking && state.connections > 0)
            .filter_map(|(_, state)| state.reachable.clone())
            .collect()
    }

    /// Whether whoever holds the key may receive, asking the person who sends
    /// if it is their choice. None: yes; or why not. Nothing about the
    /// transfer has been said by then.
    async fn may_receive(&self, conn: &Connection, hello: &Hello, send: &mut iroh::endpoint::SendStream) -> anyhow::Result<Option<&'static str>> {
        let inner = &self.inner;
        let remote = conn.remote_id();
        let expired = || inner.door.as_ref().is_some_and(|door| !door.would_admit(&remote));
        if let Some(approvals) = &inner.approvals {
            // Before looking, so no answer is missed.
            let mut answered = approvals.watch();
            let reached = || {
                let paths = conn.paths();
                let selected = (&paths).into_iter().find(|p| p.is_selected());
                match selected.as_ref().map(|p| p.remote_addr()) {
                    Some(TransportAddr::Ip(addr)) => (Some(addr.ip().to_canonical()), Some(Route::Direct)),
                    Some(_) => (None, Some(Route::Relay)),
                    None => (None, None),
                }
            };
            let mut asking = None;
            loop {
                if expired() {
                    return Ok(Some(EXPIRED));
                }
                match approvals.of(&remote) {
                    Answer::Yes => break,
                    Answer::No => return Ok(Some(NOT_ALLOWED)),
                    Answer::NotYet => {}
                }
                let (address, route) = reached();
                match &asking {
                    None => {
                        let name = hello.computer.as_deref().map(shown_name).filter(|n| !n.is_empty());
                        let request = Request { receiver: remote.fmt_short().to_string(), name, address, route };
                        let Some(handle) = approvals.ask(remote, request, hello.waits, &inner.events) else {
                            conn.close(2u32.into(), b"later");
                            anyhow::bail!("too many wait for an answer; {} comes back later", remote.fmt_short());
                        };
                        asking = Some(handle);
                        if hello.waits {
                            proto::write_frame(send, &Reply::Pending).await?;
                        }
                    }
                    Some(asking) => asking.update(address, route),
                }
                tokio::select! {
                    _ = answered.changed() => {}
                    // How it is reached may change, and the send may expire.
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                    _ = conn.closed() => anyhow::bail!("{} left before it was answered", remote.fmt_short()),
                }
            }
        }
        Ok(inner.door.as_ref().is_some_and(|door| !door.admits(&remote)).then_some(EXPIRED))
    }

    async fn serve(&self, conn: Connection) -> anyhow::Result<()> {
        let inner = &self.inner;
        let remote = conn.remote_id();
        let (mut send, mut recv) =
            tokio::time::timeout(HANDSHAKE_TIMEOUT, conn.accept_bi()).await??;
        let hello: Hello =
            tokio::time::timeout(HANDSHAKE_TIMEOUT, proto::read_hello(&mut recv)).await??;

        let refusal = if hello.version != proto::VERSION {
            Some("the other side runs an incompatible Carrick version")
        } else if !proto::token_matches(&inner.auth_key, &remote, &inner.me, &hello.token) {
            Some("wrong code or ticket")
        } else {
            // What follows is only said to whoever proved they hold the key.
            self.may_receive(&conn, &hello, &mut send).await?
        };
        if let Some(reason) = refusal {
            let _ = proto::write_frame(&mut send, &Reply::Reject(reason.to_string())).await;
            let _ = send.finish();
            // Give the refusal a moment to arrive before closing.
            let _ = tokio::time::timeout(Duration::from_secs(2), conn.closed()).await;
            conn.close(1u32.into(), b"refused");
            anyhow::bail!("refused {}: {reason}", remote.fmt_short());
        }

        let mut root_changed = inner.root.subscribe();
        let mut net = inner.net.borrow().clone();
        if inner.anonymous {
            // Whether UDP gets out is still told: it identifies nobody,
            // and explains a copy that goes through the relay.
            net.exits.clear();
        }
        let welcome = Welcome {
            root: *root_changed.borrow_and_update(),
            origin: inner.origin,
            peers: self.peers_for(&remote),
            net: Some(net),
            computer: if inner.anonymous { Some(ANONYMOUS.into()) } else { crate::home::computer_name() },
            alone: inner.approvals.is_some(),
        };
        proto::write_frame(&mut send, &Reply::Welcome(welcome)).await?;

        let first_connection = {
            let mut receivers = inner.receivers.lock().expect("lock");
            let state = receivers.entry(remote).or_default();
            state.connections += 1;
            state.connections == 1
        };
        // The first connection of a receiver is its control connection;
        // the sender reports how it reaches that receiver.
        let (_route, _why, _report) = if inner.origin && first_connection {
            let receiver = remote.fmt_short().to_string();
            emit(&inner.events, Event::ReceiverJoined { receiver: receiver.clone() });
            if let Some(name) = hello.computer.clone() {
                emit(&inner.events, Event::ReceiverName { receiver: receiver.clone(), name });
            }
            // Until a direct path says which address is in use.
            if let Some(address) = hello.net.as_ref().and_then(|n| n.exits.first().copied()) {
                emit(&inner.events, Event::ReceiverAddress { receiver: receiver.clone(), address });
            }
            let route = net::watch_route(
                conn.clone(),
                {
                    let (events, receiver) = (inner.events.clone(), receiver.clone());
                    move |route| emit(&events, Event::ReceiverRoute { receiver: receiver.clone(), route })
                },
                {
                    let (events, receiver) = (inner.events.clone(), receiver.clone());
                    move |address| emit(&events, Event::ReceiverAddress { receiver: receiver.clone(), address })
                },
            );
            // If the receiver is still reached through the relay once it has
            // had its time to find a direct path, say why.
            let why = {
                let conn = conn.clone();
                let events = inner.events.clone();
                let mine = inner.net.clone();
                let theirs = hello.net.clone();
                n0_future::task::AbortOnDropHandle::new(tokio::spawn(async move {
                    if !net::wait_direct(&conn, net::DIRECT_WAIT).await {
                        let why = net::relay_why(&mine.borrow().clone(), theirs.as_ref());
                        emit(&events, Event::ReceiverRelayWhy { receiver, why });
                    }
                }))
            };
            let report = inner.reports.as_ref().and_then(|(reports, endpoint)| {
                let about = About { computer: hello.computer.clone(), theirs: hello.net.clone(), notes: Vec::new() };
                reports.watch(endpoint, &conn, inner.net.clone(), about, Some(remote.fmt_short().to_string()), inner.events.clone())
            });
            (Some(route), Some(why), report)
        } else {
            (None, None, None)
        };

        // From here on the connection may ask for blobs.
        let blobs = tokio::spawn(iroh_blobs::provider::handle_connection(
            conn.clone(),
            inner.store.clone(),
            inner.blob_events.clone(),
        ));

        // Reading a frame cannot be cancelled half way without losing bytes,
        // so the control stream has its own task and the loop below only
        // sees whole messages.
        let (msg_tx, mut msg_rx) = tokio::sync::mpsc::channel::<ClientMsg>(16);
        let reader = tokio::spawn(async move {
            while let Ok(msg) = proto::read_frame::<ClientMsg>(&mut recv).await {
                if msg_tx.send(msg).await.is_err() {
                    break;
                }
            }
        });

        let mut peers_changed = inner.peers_version.subscribe();
        peers_changed.mark_unchanged();
        // A connection opened only to fetch blobs closes its control stream
        // right after the handshake; it keeps being served all the same.
        let mut control_open = true;
        loop {
            tokio::select! {
                msg = msg_rx.recv(), if control_open => {
                    match msg {
                        Some(ClientMsg::Progress { have, total, done }) => {
                            self.on_progress(remote, have, total, done);
                        }
                        Some(ClientMsg::Paused { have, total }) => {
                            self.on_progress(remote, have, total, false);
                            if inner.origin {
                                emit(&inner.events, Event::ReceiverPaused { receiver: remote.fmt_short().to_string(), have, total });
                            }
                        }
                        Some(ClientMsg::Reachable(peer)) => {
                            // A receiver can only announce itself.
                            if peer.id == *remote.as_bytes() {
                                let mut receivers = inner.receivers.lock().expect("lock");
                                receivers.entry(remote).or_default().reachable = Some(peer);
                                drop(receivers);
                                inner.peers_version.send_modify(|v| *v += 1);
                            }
                        }
                        None => control_open = false,
                    }
                }
                changed = root_changed.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let root = *root_changed.borrow_and_update();
                    if control_open {
                        let _ = proto::write_frame(&mut send, &ServerMsg::Grew { root }).await;
                    }
                }
                changed = peers_changed.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    if control_open {
                        let peers = self.peers_for(&remote);
                        // A client that stopped listening is not an error.
                        let _ = proto::write_frame(&mut send, &ServerMsg::Peers(peers)).await;
                    }
                }
                _ = conn.closed() => break,
            }
        }
        reader.abort();

        blobs.abort();
        let last_connection = {
            let mut receivers = inner.receivers.lock().expect("lock");
            let state = receivers.entry(remote).or_default();
            state.connections = state.connections.saturating_sub(1);
            state.connections == 0
        };
        if last_connection {
            inner.peers_version.send_modify(|v| *v += 1);
            if inner.origin {
                emit(&inner.events, Event::ReceiverLeft { receiver: remote.fmt_short().to_string() });
            }
        }
        Ok(())
    }

    fn on_progress(&self, remote: EndpointId, have: u64, total: u64, done: bool) {
        let inner = &self.inner;
        let newly_done = {
            let mut receivers = inner.receivers.lock().expect("lock");
            let state = receivers.entry(remote).or_default();
            state.have = have;
            state.total = total;
            let newly = done && !state.done;
            state.done |= done;
            newly
        };
        if !inner.origin {
            return;
        }
        let receiver = remote.fmt_short().to_string();
        emit(&inner.events, Event::ReceiverProgress { receiver: receiver.clone(), have, total });
        if newly_done {
            emit(&inner.events, Event::ReceiverDone { receiver });
            if let Some(door) = &inner.door {
                door.copied();
            }
            inner.done_version.send_modify(|v| *v += 1);
        }
    }
}

impl ProtocolHandler for Gate {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        if let Err(e) = self.serve(connection).await {
            tracing::debug!("connection ended: {e:#}");
        }
        Ok(())
    }
}
