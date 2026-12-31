//! Asking the person who sends before anyone receives.
//!
//! With this on, proving to hold the code is not enough. Whoever does is kept
//! waiting before being told anything of the transfer, its list of files
//! included, until the person who sends says yes. The answer is for that
//! receive, known by its endpoint id, which QUIC authenticates and which it
//! keeps after a cut or a restart; so it is asked once. Whoever starts over
//! on the other side is someone new.
//!
//! Receivers do not pass pieces to one another on such a send: only the
//! sender decides who gets them.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use iroh::EndpointId;
use tokio::{sync::watch, time::Instant};

use crate::events::{emit, Event, EventTx, Route};

/// How many can wait for an answer at once. The rest try again later: the
/// person is not to be buried in questions by whoever got hold of the code.
const MOST_WAITING: usize = 8;

/// How long the question stays for a receiver that cannot be told to wait
/// (0.8.1 and before): it gives up after 20 s and tries again within 60.
const OLD_COMES_BACK: Duration = Duration::from_secs(100);

/// Who asks to receive, as the sender is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// The short form of its endpoint id, to answer it by.
    pub receiver: String,
    /// The name it gives itself: nothing proves it.
    pub name: Option<String>,
    /// The address it is reached at, when that is direct.
    pub address: Option<IpAddr>,
    pub route: Option<Route>,
}

#[derive(Debug, Default)]
struct State {
    approved: BTreeSet<EndpointId>,
    denied: BTreeSet<EndpointId>,
    waiting: BTreeMap<EndpointId, Waiting>,
}

#[derive(Debug)]
struct Waiting {
    request: Request,
    connections: u32,
    /// It knows how to wait: when its connection goes, so does the question.
    knows: bool,
    seen: Instant,
}

/// Who may receive a send, by the answers given. Whoever shows the send
/// keeps one and gives a copy to it.
#[derive(Debug, Clone)]
pub struct Approvals {
    state: Arc<Mutex<State>>,
    /// Bumped with every answer.
    version: Arc<watch::Sender<u64>>,
    /// Someone is there to answer.
    attended: bool,
}

/// What is known of a receiver when it comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    Yes,
    No,
    /// Asked, or to be asked.
    NotYet,
}

impl Approvals {
    /// Someone will answer, with [`Approvals::answer`].
    pub fn asking() -> Self {
        Self { state: Arc::default(), version: Arc::new(watch::channel(0).0), attended: true }
    }

    /// Nobody is there to answer: whoever was not approved before is refused.
    pub fn unattended() -> Self {
        Self { attended: false, ..Self::asking() }
    }

    /// Answers the question about a receiver. False if it is not waiting.
    pub fn answer(&self, receiver: &str, yes: bool) -> bool {
        let mut state = self.state.lock().expect("lock");
        let Some(id) = state.waiting.iter().find(|(_, w)| w.request.receiver == receiver).map(|(id, _)| *id) else {
            return false;
        };
        state.waiting.remove(&id);
        if yes {
            state.approved.insert(id);
        } else {
            state.denied.insert(id);
        }
        drop(state);
        self.version.send_modify(|v| *v += 1);
        true
    }

    /// The answers given in an earlier run of the send.
    pub(crate) fn recall<'a>(&self, approved: impl Iterator<Item = &'a String>, denied: impl Iterator<Item = &'a String>) {
        let mut state = self.state.lock().expect("lock");
        state.approved.extend(approved.filter_map(|id| id.parse::<EndpointId>().ok()));
        state.denied.extend(denied.filter_map(|id| id.parse::<EndpointId>().ok()));
    }

    /// Everyone approved and everyone refused so far.
    pub(crate) fn given(&self) -> (Vec<String>, Vec<String>) {
        let state = self.state.lock().expect("lock");
        let list = |ids: &BTreeSet<EndpointId>| ids.iter().map(|id| id.to_string()).collect();
        (list(&state.approved), list(&state.denied))
    }

    pub(crate) fn watch(&self) -> watch::Receiver<u64> {
        self.version.subscribe()
    }

    pub(crate) fn of(&self, id: &EndpointId) -> Answer {
        let state = self.state.lock().expect("lock");
        if state.denied.contains(id) {
            Answer::No
        } else if state.approved.contains(id) {
            Answer::Yes
        } else if self.attended {
            Answer::NotYet
        } else {
            Answer::No
        }
    }

    /// Asks about a receiver, for as long as the handle lives. None when too
    /// many wait already.
    pub(crate) fn ask(&self, id: EndpointId, request: Request, knows: bool, events: &EventTx) -> Option<Asking> {
        let mut state = self.state.lock().expect("lock");
        if state.waiting.len() >= MOST_WAITING && !state.waiting.contains_key(&id) {
            return None;
        }
        let known = state.waiting.get_mut(&id);
        let news = match known {
            Some(waiting) => {
                waiting.connections += 1;
                waiting.knows = knows;
                waiting.request != request
            }
            None => true,
        };
        if news {
            let connections = state.waiting.get(&id).map_or(1, |w| w.connections);
            state.waiting.insert(id, Waiting { request: request.clone(), connections, knows, seen: Instant::now() });
            emit(events, Event::Asks(request));
        }
        Some(Asking { approvals: self.clone(), id, events: events.clone() })
    }

    /// Takes away the questions about whoever is gone. Called every so often.
    pub(crate) fn sweep(&self, events: &EventTx) {
        let mut state = self.state.lock().expect("lock");
        state.waiting.retain(|_, w| {
            let stays = w.connections > 0 || (!w.knows && w.seen.elapsed() < OLD_COMES_BACK);
            if !stays {
                emit(events, Event::AskedNoMore { receiver: w.request.receiver.clone() });
            }
            stays
        });
    }
}

/// A receiver that waits on a connection.
pub(crate) struct Asking {
    approvals: Approvals,
    id: EndpointId,
    events: EventTx,
}

impl Asking {
    /// It is reached some other way now.
    pub(crate) fn update(&self, address: Option<IpAddr>, route: Option<Route>) {
        let mut state = self.approvals.state.lock().expect("lock");
        if let Some(w) = state.waiting.get_mut(&self.id) {
            if (w.request.address, w.request.route) != (address, route) {
                (w.request.address, w.request.route) = (address, route);
                emit(&self.events, Event::Asks(w.request.clone()));
            }
        }
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        if let Some(w) = self.approvals.state.lock().expect("lock").waiting.get_mut(&self.id) {
            w.connections = w.connections.saturating_sub(1);
            w.seen = Instant::now();
        }
        self.approvals.sweep(&self.events);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> EndpointId {
        iroh::SecretKey::from_bytes(&[n; 32]).public()
    }

    fn request(n: u8) -> Request {
        Request { receiver: id(n).fmt_short().to_string(), name: None, address: None, route: None }
    }

    #[test]
    fn nobody_gets_in_without_an_answer_and_answers_are_remembered() {
        let (tx, mut rx) = crate::events::channel();
        let a = Approvals::asking();
        assert_eq!(a.of(&id(1)), Answer::NotYet);
        let one = a.ask(id(1), request(1), true, &tx).unwrap();
        // A second connection of the same receiver does not ask again.
        let two = a.ask(id(1), request(1), true, &tx).unwrap();
        assert!(matches!(rx.try_recv(), Ok(Event::Asks(r)) if r == request(1)));
        assert!(rx.try_recv().is_err());
        assert!(!a.answer(&request(2).receiver, true), "it answered for someone who does not wait");
        assert!(a.answer(&request(1).receiver, true));
        assert_eq!((a.of(&id(1)), a.of(&id(2))), (Answer::Yes, Answer::NotYet));
        drop((one, two));

        let _three = a.ask(id(3), request(3), true, &tx).unwrap();
        assert!(a.answer(&request(3).receiver, false));
        let (approved, denied) = a.given();
        // Later, with nobody there: the answers hold, and anyone else is refused.
        let later = Approvals::unattended();
        later.recall(approved.iter(), denied.iter());
        assert_eq!([1, 2, 3].map(|n| later.of(&id(n))), [Answer::Yes, Answer::No, Answer::No]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_question_goes_with_whoever_asked() {
        let (tx, mut rx) = crate::events::channel();
        let a = Approvals::asking();
        drop(a.ask(id(1), request(1), true, &tx));
        rx.try_recv().unwrap();
        assert!(matches!(rx.try_recv(), Ok(Event::AskedNoMore { .. })));
        assert!(!a.answer(&request(1).receiver, true), "it said yes to someone who left");
        // One that cannot be told to wait comes and goes: it is still asked about.
        drop(a.ask(id(2), request(2), false, &tx));
        rx.try_recv().unwrap();
        tokio::time::advance(Duration::from_secs(90)).await;
        a.sweep(&tx);
        assert!(rx.try_recv().is_err());
        tokio::time::advance(Duration::from_secs(20)).await;
        a.sweep(&tx);
        assert!(matches!(rx.try_recv(), Ok(Event::AskedNoMore { .. })));
        // No more than a few at once.
        let all: Vec<_> = (10..30).filter_map(|n| a.ask(id(n), request(n), true, &tx)).collect();
        assert_eq!(all.len(), MOST_WAITING);
    }
}
