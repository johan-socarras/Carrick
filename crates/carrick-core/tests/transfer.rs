//! Whole transfers between endpoints in this process.
//!
//! They use tickets and no relay, so they need no server and no Internet:
//! the endpoints find each other by the addresses in the ticket.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use carrick_core::{
    access::Ticket,
    approval::Approvals,
    choices::{Choices, Expiry},
    events::{self, Event, EventRx, Route},
    home::{Existing, Home, Role, State},
    net::{NetOptions, RelayChoice},
    recv::{self, ReceiveOptions, ReceiveOutcome},
    send::{self, SendOptions, SendOutcome},
    CancellationToken,
};
use tokio::task::JoinHandle;

const WAIT: Duration = Duration::from_secs(120);

fn offline() -> NetOptions {
    NetOptions { relay: RelayChoice::Disabled, ..Default::default() }
}

/// No lock in sight: what these tests start needs no password.
fn free() -> carrick_core::lock::Unlocked {
    carrick_core::lock::Lock::at("no-such-folder/lock.json", None).pass_if_off().unwrap()
}

/// Repeatable bytes that do not compress, without a dependency.
fn fill(path: &Path, size: usize, seed: u64) {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut data = Vec::with_capacity(size + 8);
    while data.len() < size {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        data.extend_from_slice(&state.to_le_bytes());
    }
    data.truncate(size);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, data).unwrap();
}

/// Every file under `root`, as (relative path, content), sorted.
fn snapshot(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            if name.starts_with(".carrick-") {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else {
                let relative = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                out.push((relative, std::fs::read(&path).unwrap()));
            }
        }
    }
    out.sort();
    out
}

struct Sending {
    ticket: String,
    task: JoinHandle<anyhow::Result<SendOutcome>>,
    stop: CancellationToken,
    /// What the sender reported after it was ready.
    seen: Arc<Mutex<Vec<Event>>>,
}

/// Starts a sender and waits until it has a ticket to give.
async fn start_sender(home: &Home, paths: Vec<PathBuf>, receivers: Option<u32>) -> Sending {
    let (tx, mut rx) = events::channel();
    let stop = CancellationToken::new();
    let task = tokio::spawn({
        let home = home.clone();
        let stop = stop.clone();
        async move {
            let opts = SendOptions { paths, ticket: true, receivers, net: offline(), turn: None, adds: None, anonymous: false, expires: Default::default(), approvals: None, unlocked: free() };
            send::send(&home, opts, tx, stop).await
        }
    });
    let ticket = loop {
        match tokio::time::timeout(WAIT, rx.recv()).await.expect("sender got ready in time") {
            Some(Event::Ready { ticket: Some(ticket), .. }) => break ticket,
            Some(_) => continue,
            None => panic!("the sender ended before it was ready: {:?}", task.await),
        }
    };
    let seen = collect(rx);
    Sending { ticket, task, stop, seen }
}

/// Collects events while a receive runs.
fn collect(mut rx: EventRx) -> Arc<Mutex<Vec<Event>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            sink.lock().unwrap().push(event);
        }
    });
    seen
}

async fn receive_all(home: &Home, key: &str, dest: &Path, overwrite: bool) -> (anyhow::Result<ReceiveOutcome>, Arc<Mutex<Vec<Event>>>) {
    let (tx, rx) = events::channel();
    let seen = collect(rx);
    let opts = ReceiveOptions {
        key: key.to_string(),
        dest: dest.to_path_buf(),
        existing: if overwrite { Existing::Replace } else { Existing::KeepBoth },
        answers: None,
        seed: false,
        net: offline(),
        unlocked: free(),
    };
    let outcome = tokio::time::timeout(WAIT, recv::receive(home, opts, tx, CancellationToken::new()))
        .await
        .expect("receive finished in time");
    (outcome, seen)
}

fn sample_tree(root: &Path) -> PathBuf {
    let top = root.join("photos");
    fill(&top.join("big.bin"), 9 * 1024 * 1024 + 123, 1);
    fill(&top.join("nested/deep/small.bin"), 4_321, 2);
    fill(&top.join("nested/twin-a.bin"), 300_000, 3);
    fill(&top.join("nested/twin-b.bin"), 300_000, 3); // same content twice
    std::fs::write(top.join("empty.txt"), b"").unwrap();
    std::fs::write(top.join("with space and ñ.txt"), "hola").unwrap();
    std::fs::create_dir_all(top.join("empty-folder")).unwrap();
    top
}

/// With relay reports on, a copy that goes directly still leaves none.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_direct_copy_leaves_no_relay_report() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let (a, b) = (Home::at(tmp.path().join("a")).unwrap(), Home::at(tmp.path().join("b")).unwrap());
    for home in [&a, &b] {
        carrick_core::report::set_enabled(home, true).unwrap();
    }
    let sending = start_sender(&a, vec![source], Some(1)).await;
    let (outcome, seen) = receive_all(&b, &sending.ticket, &tmp.path().join("dest"), false).await;
    assert!(matches!(outcome.unwrap(), ReceiveOutcome::Completed { .. }));
    sending.task.await.unwrap().unwrap();
    assert!(!seen.lock().unwrap().iter().any(|e| matches!(e, Event::RelayReport { .. })));
    assert!(!carrick_core::report::folder(&a).exists() && !carrick_core::report::folder(&b).exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_arrives_identical() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let sender_home = Home::at(tmp.path().join("home-a")).unwrap();
    let receiver_home = Home::at(tmp.path().join("home-b")).unwrap();
    let dest = tmp.path().join("dest");

    let sending = start_sender(&sender_home, vec![source], Some(1)).await;
    let (outcome, _) = receive_all(&receiver_home, &sending.ticket, &dest, false).await;
    match outcome.unwrap() {
        ReceiveOutcome::Completed { files, kept_aside, .. } => {
            assert_eq!(files, 6);
            assert!(kept_aside.is_empty());
        }
        other => panic!("unexpected outcome {other:?}"),
    }
    assert_eq!(snapshot(&tmp.path().join("source")), snapshot(&dest));
    assert!(dest.join("photos/empty-folder").is_dir());
    // Nothing of the working store is left next to the files.
    assert!(std::fs::read_dir(&dest).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().starts_with(".carrick-")));

    let sent = tokio::time::timeout(WAIT, sending.task).await.unwrap().unwrap().unwrap();
    assert_eq!(sent, SendOutcome::Completed { receivers: 1 });
    // Without a relay the only way is direct, and the sender says so.
    let routes: Vec<Route> = sending
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| if let Event::ReceiverRoute { route, .. } = e { Some(*route) } else { None })
        .collect();
    assert_eq!(routes, vec![Route::Direct]);
    assert!(sender_home.list().unwrap().iter().all(|r| r.state == State::Done));
    assert!(receiver_home.list().unwrap().iter().all(|r| r.state == State::Done));
}

/// On offer to anyone (no number of receivers), as the window sends: once
/// someone has everything, stopping ends the send instead of leaving it to
/// be offered again for nobody.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopping_a_send_someone_received_ends_it() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let sender_home = Home::at(tmp.path().join("home-a")).unwrap();
    let receiver_home = Home::at(tmp.path().join("home-b")).unwrap();
    let dest = tmp.path().join("dest");

    let sending = start_sender(&sender_home, vec![source], None).await;
    let id = sender_home.list().unwrap()[0].id.clone();
    assert!(sender_home.is_running(&id), "a send on offer is running");
    let (outcome, _) = receive_all(&receiver_home, &sending.ticket, &dest, false).await;
    assert!(matches!(outcome.unwrap(), ReceiveOutcome::Completed { .. }));
    let receive_id = receiver_home.list().unwrap()[0].id.clone();
    assert!(!receiver_home.is_running(&receive_id), "a finished receive lets go");

    // Stopped right away, maybe before the sender has counted the receiver.
    sending.stop.cancel();
    let sent = tokio::time::timeout(WAIT, sending.task).await.unwrap().unwrap().unwrap();
    assert_eq!(sent, SendOutcome::Completed { receivers: 1 });
    assert!(sender_home.list().unwrap().iter().all(|r| r.state == State::Done));
    assert!(!sender_home.is_running(&id));
}

/// A transfer can only run once on a computer: a second receive of the same
/// thing, from a terminal while the window has it, say, is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_transfer_runs_only_once_on_a_computer() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let sender_home = Home::at(tmp.path().join("home-a")).unwrap();
    let receiver_home = Home::at(tmp.path().join("home-b")).unwrap();
    let dest = tmp.path().join("dest");

    let sending = start_sender(&sender_home, vec![source], Some(1)).await;
    let (outcome, _) = receive_all(&receiver_home, &sending.ticket, &dest, false).await;
    assert!(matches!(outcome.unwrap(), ReceiveOutcome::Completed { .. }));
    let record = receiver_home.list().unwrap().remove(0);

    // As if another program held it: a second receive is refused, and
    // forgetting it is too.
    let held = receiver_home.claim(&record.id).unwrap();
    let mut again = record.clone();
    again.state = State::Active;
    let (tx, _rx) = events::channel();
    let error = recv::resume_receive(&receiver_home, again, None, tx, CancellationToken::new()).await.unwrap_err();
    assert!(format!("{error:#}").contains("already running"), "{error:#}");
    assert!(format!("{:#}", receiver_home.forget(&record.id).unwrap_err()).contains("running"));
    drop(held);
    assert!(receiver_home.forget(&record.id).unwrap());
    let _ = tokio::time::timeout(WAIT, sending.task).await;
}

/// A send in line is off the network until its turn, and says so; one that
/// gives way to another goes off and comes back, and its receiver carries on
/// by itself. Both ends then keep the transfer in their history.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_send_waits_its_turn_and_can_give_way() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let sender_home = Home::at(tmp.path().join("home-a")).unwrap();
    let receiver_home = Home::at(tmp.path().join("home-b")).unwrap();
    let dest = tmp.path().join("dest");
    // A fixed port, so the ticket still points at the sender when it comes back.
    let port = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let net = NetOptions { port: Some(port), ..offline() };

    // A send that never gets its turn: in line, with no ticket yet.
    let (_hold, waiting) = tokio::sync::watch::channel(false);
    let (tx, mut rx) = events::channel();
    let stop_queued = CancellationToken::new();
    let queued = tokio::spawn({
        let home = sender_home.clone();
        let stop = stop_queued.clone();
        let opts = SendOptions { paths: vec![source.clone()], ticket: true, receivers: None, net: offline(), turn: Some(waiting), adds: None, anonymous: false, expires: Default::default(), approvals: None, unlocked: free() };
        async move { send::send(&home, opts, tx, stop).await }
    });
    loop {
        match tokio::time::timeout(WAIT, rx.recv()).await.expect("the send said it is in line").unwrap() {
            Event::Queued { name, .. } => {
                assert_eq!(name, "photos");
                break;
            }
            Event::Ready { .. } => panic!("a send in line went on the network"),
            _ => {}
        }
    }
    stop_queued.cancel();
    assert_eq!(queued.await.unwrap().unwrap(), SendOutcome::Stopped { receivers: 0 });

    // A send with its turn, which then gives way.
    let (go, turn) = tokio::sync::watch::channel(true);
    let (tx, mut rx) = events::channel();
    let sending = tokio::spawn({
        let home = sender_home.clone();
        let opts = SendOptions { paths: vec![source], ticket: true, receivers: Some(1), net, turn: Some(turn), adds: None, anonymous: false, expires: Default::default(), approvals: None, unlocked: free() };
        async move { send::send(&home, opts, tx, CancellationToken::new()).await }
    });
    let ticket = loop {
        if let Event::Ready { ticket: Some(ticket), .. } = tokio::time::timeout(WAIT, rx.recv()).await.unwrap().unwrap() {
            break ticket;
        }
    };
    go.send(false).unwrap();
    loop {
        if let Event::Paused = tokio::time::timeout(WAIT, rx.recv()).await.expect("the send paused").unwrap() {
            break;
        }
    }
    let seen = collect(rx);
    let receiving = tokio::spawn({
        let home = receiver_home.clone();
        let dest = dest.clone();
        async move { receive_all(&home, &ticket, &dest, false).await.0 }
    });
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!receiving.is_finished(), "received from a paused send");

    go.send(true).unwrap();
    let outcome = tokio::time::timeout(WAIT, receiving).await.unwrap().unwrap();
    assert!(matches!(outcome.unwrap(), ReceiveOutcome::Completed { files: 6, .. }));
    assert_eq!(snapshot(&tmp.path().join("source")), snapshot(&dest));
    let sent = tokio::time::timeout(WAIT, sending).await.unwrap().unwrap().unwrap();
    assert_eq!(sent, SendOutcome::Completed { receivers: 1 });
    assert!(seen.lock().unwrap().iter().any(|e| matches!(e, Event::Ready { .. })), "it came back on the network");

    let sent = sender_home.history();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!((sent[0].role, sent[0].name.as_str(), sent[0].files, sent[0].receivers), (Role::Send, "photos", 6, 1));
    let got = receiver_home.history();
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!((got[0].role, got[0].files, got[0].dest.as_deref()), (Role::Receive, 6, Some(dest.as_path())));
    assert_eq!(got[0].direct, Some(true));
    assert!(got[0].ended >= got[0].started);
    // What 0.4.1 adds: the other computer's name both ways, what was sent,
    // and no interruption (pausing the send is not one).
    let me = carrick_core::home::computer_name();
    assert!(me.is_some(), "this computer has a name");
    assert_eq!((got[0].with.clone(), sent[0].with.clone()), (me.clone(), me));
    // And the address each was reached at.
    for one in [&got[0], &sent[0]] {
        let address = one.address.as_deref().expect("an address");
        assert!(address.parse::<std::net::IpAddr>().is_ok(), "{address}");
    }
    assert!(matches!(sent[0].sources.as_slice(), [one] if one.ends_with("photos")), "{:?}", sent[0].sources);
    assert!(got[0].sources.is_empty());
    assert_eq!((got[0].interruptions, sent[0].interruptions), (Some(0), Some(0)));
}

/// The history keeps the last HISTORY_KEEPS, newest first.
#[test]
fn the_history_keeps_the_last_ones() {
    let tmp = tempfile::tempdir().unwrap();
    let home = Home::at(tmp.path()).unwrap();
    let keeps = carrick_core::running::HISTORY_KEEPS as u64;
    for n in 0..keeps + 2 {
        home.remember(carrick_core::running::Finished {
            role: Role::Receive,
            name: format!("t{n}"),
            files: 1,
            bytes: n,
            moved: n,
            started: n,
            ended: n,
            dest: None,
            receivers: 0,
            direct: None,
            sources: Vec::new(),
            with: None,
            address: None,
            peak: None,
            interruptions: None,
        });
    }
    let names: Vec<String> = home.history().into_iter().map(|f| f.name).collect();
    assert_eq!(names.len(), keeps as usize);
    assert_eq!(names.first().map(String::as_str), Some(format!("t{}", keeps + 1).as_str()));
    assert_eq!(names.last().map(String::as_str), Some("t2"));
}

/// A folder's hidden desktop.ini arrives hidden, not as a stray file.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hidden_desktop_ini_stays_hidden() {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source").join("videos");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("clip.bin"), b"a video").unwrap();
    let ini = source.join("desktop.ini");
    std::fs::write(&ini, "[.ShellClassInfo]\r\nIconResource=shell32.dll,3\r\n").unwrap();
    let status = std::process::Command::new("attrib").args(["+h", "+s"]).arg(&ini).status().unwrap();
    assert!(status.success());
    let sender_home = Home::at(tmp.path().join("home-a")).unwrap();
    let receiver_home = Home::at(tmp.path().join("home-b")).unwrap();
    let dest = tmp.path().join("dest");

    let sending = start_sender(&sender_home, vec![source], Some(1)).await;
    let (outcome, _) = receive_all(&receiver_home, &sending.ticket, &dest, false).await;
    assert!(matches!(outcome.unwrap(), ReceiveOutcome::Completed { .. }));
    let arrived = std::fs::metadata(dest.join("videos/desktop.ini")).unwrap().file_attributes();
    assert_eq!(arrived & (HIDDEN | SYSTEM), HIDDEN | SYSTEM, "attributes {arrived:#x}");
    let clip = std::fs::metadata(dest.join("videos/clip.bin")).unwrap().file_attributes();
    assert_eq!(clip & HIDDEN, 0, "an ordinary file came out hidden");
    let _ = tokio::time::timeout(WAIT, sending.task).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wrong_key_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let sender_home = Home::at(tmp.path().join("home-a")).unwrap();
    let receiver_home = Home::at(tmp.path().join("home-b")).unwrap();
    let dest = tmp.path().join("dest");

    let sending = start_sender(&sender_home, vec![source], None).await;
    // Same sender, same addresses, but a key the sender never gave out.
    let mut forged = Ticket::decode(&sending.ticket).unwrap();
    forged.auth_key[0] ^= 0xFF;
    let (outcome, _) = receive_all(&receiver_home, &forged.encode(), &dest, false).await;
    let error = format!("{:#}", outcome.unwrap_err());
    assert!(error.contains("refused"), "unexpected error: {error}");
    assert!(snapshot(&dest).is_empty());

    sending.stop.cancel();
    let sent = tokio::time::timeout(WAIT, sending.task).await.unwrap().unwrap().unwrap();
    assert_eq!(sent, SendOutcome::Stopped { receivers: 0 });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopped_receive_continues_from_where_it_was() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source/video.bin");
    fill(&source, 192 * 1024 * 1024, 7);
    let sender_home = Home::at(tmp.path().join("home-a")).unwrap();
    let receiver_home = Home::at(tmp.path().join("home-b")).unwrap();
    let dest = tmp.path().join("dest");

    let sending = start_sender(&sender_home, vec![source.clone()], Some(1)).await;

    // First run: stop as soon as some of the file has arrived.
    let (tx, mut rx) = events::channel();
    let stop = CancellationToken::new();
    let first = tokio::spawn({
        let home = receiver_home.clone();
        let stop = stop.clone();
        let opts = ReceiveOptions { key: sending.ticket.clone(), dest: dest.clone(), existing: Existing::KeepBoth, answers: None, seed: false, net: offline(), unlocked: free() };
        async move { recv::receive(&home, opts, tx, stop).await }
    });
    let mut arrived = 0;
    while let Ok(Some(event)) = tokio::time::timeout(WAIT, rx.recv()).await {
        if let Event::Progress { have, .. } = event {
            if have > 8 * 1024 * 1024 {
                arrived = have;
                stop.cancel();
                break;
            }
        }
    }
    assert!(arrived > 0, "no progress was seen");
    let outcome = tokio::time::timeout(WAIT, first).await.unwrap().unwrap().unwrap();
    if outcome != ReceiveOutcome::Stopped {
        // The machine was fast enough to finish first; nothing left to resume.
        assert_eq!(std::fs::read(&source).unwrap(), std::fs::read(dest.join("video.bin")).unwrap());
        return;
    }
    assert!(!dest.join("video.bin").exists());

    // Second run, from the record alone: it must not start from zero.
    let record = receiver_home.list().unwrap().into_iter().find(|r| r.state == State::Active).expect("an active record");
    let (tx, mut rx) = events::channel();
    let second = tokio::spawn({
        let home = receiver_home.clone();
        async move { recv::resume_receive(&home, record, None, tx, CancellationToken::new()).await }
    });
    let mut first_progress = None;
    while let Ok(Some(event)) = tokio::time::timeout(WAIT, rx.recv()).await {
        if let Event::Progress { have, .. } = event {
            first_progress.get_or_insert(have);
        }
    }
    let outcome = tokio::time::timeout(WAIT, second).await.unwrap().unwrap().unwrap();
    assert!(matches!(outcome, ReceiveOutcome::Completed { .. }));
    assert!(first_progress.unwrap() >= 8 * 1024 * 1024, "resumed from {first_progress:?}");
    assert_eq!(std::fs::read(&source).unwrap(), std::fs::read(dest.join("video.bin")).unwrap());

    let sent = tokio::time::timeout(WAIT, sending.task).await.unwrap().unwrap().unwrap();
    assert_eq!(sent, SendOutcome::Completed { receivers: 1 });
}

/// Pausing on the receiving side is known on the sending side at once:
/// the receiver says it paused, and where, and the sender stops counting.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_sender_learns_at_once_that_the_receiver_paused() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source/video.bin");
    fill(&source, 192 * 1024 * 1024, 8);
    let sender_home = Home::at(tmp.path().join("home-a")).unwrap();
    let receiver_home = Home::at(tmp.path().join("home-b")).unwrap();
    let dest = tmp.path().join("dest");
    let sending = start_sender(&sender_home, vec![source.clone()], Some(1)).await;

    let (tx, mut rx) = events::channel();
    let stop = CancellationToken::new();
    let receiving = tokio::spawn({
        let home = receiver_home.clone();
        let stop = stop.clone();
        let opts = ReceiveOptions { key: sending.ticket.clone(), dest: dest.clone(), existing: Existing::KeepBoth, answers: None, seed: false, net: offline(), unlocked: free() };
        async move { recv::receive(&home, opts, tx, stop).await }
    });
    while let Ok(Some(event)) = tokio::time::timeout(WAIT, rx.recv()).await {
        if matches!(event, Event::Progress { have, .. } if have > 8 * 1024 * 1024) {
            stop.cancel();
            break;
        }
    }
    let outcome = tokio::time::timeout(WAIT, receiving).await.unwrap().unwrap().unwrap();
    if outcome != ReceiveOutcome::Stopped {
        return; // Finished before the pause: nothing to tell.
    }
    let paused_at = std::time::Instant::now();
    let told = loop {
        let told = sending.seen.lock().unwrap().iter().find_map(|e| match e {
            Event::ReceiverPaused { have, .. } => Some(*have),
            _ => None,
        });
        if told.is_some() || paused_at.elapsed() > Duration::from_secs(5) {
            break told;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let seen = sending.seen.lock().unwrap().clone();
    let have = told.unwrap_or_else(|| panic!("the sender was not told of the pause in 5 s: {seen:?}"));
    assert!(have >= 8 * 1024 * 1024, "paused at {have}");
    assert!(seen.iter().any(|e| matches!(e, Event::ReceiverLeft { .. })), "the receiver did not leave: {seen:?}");
    sending.stop.cancel();
    let _ = tokio::time::timeout(WAIT, sending.task).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn finished_files_are_in_place_before_the_end_and_after_a_stop() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("source/fotos");
    for i in 0..40 {
        fill(&folder.join(format!("foto-{i:02}.bin")), 4 * 1024 * 1024, 100 + i);
    }
    let sender_home = Home::at(tmp.path().join("home-a")).unwrap();
    let receiver_home = Home::at(tmp.path().join("home-b")).unwrap();
    let dest = tmp.path().join("dest");
    let sending = start_sender(&sender_home, vec![folder.clone()], Some(1)).await;

    // Stop when about half has arrived.
    let (tx, mut rx) = events::channel();
    let stop = CancellationToken::new();
    let first = tokio::spawn({
        let home = receiver_home.clone();
        let stop = stop.clone();
        let opts = ReceiveOptions { key: sending.ticket.clone(), dest: dest.clone(), existing: Existing::KeepBoth, answers: None, seed: false, net: offline(), unlocked: free() };
        async move { recv::receive(&home, opts, tx, stop).await }
    });
    while let Ok(Some(event)) = tokio::time::timeout(WAIT, rx.recv()).await {
        if let Event::Progress { have, total } = event {
            if have > total / 2 {
                stop.cancel();
                break;
            }
        }
    }
    let outcome = tokio::time::timeout(WAIT, first).await.unwrap().unwrap().unwrap();
    if outcome == ReceiveOutcome::Stopped {
        // What had arrived whole is already in its place, identical; nothing
        // half-written is there under a real name.
        let placed: Vec<_> = std::fs::read_dir(dest.join("fotos")).map(|d| d.flatten().collect()).unwrap_or_default();
        assert!(!placed.is_empty(), "no finished file was in place after the stop");
        assert!(placed.len() < 40, "everything was in place before the end");
        for entry in &placed {
            let original = folder.join(entry.file_name());
            assert_eq!(std::fs::read(entry.path()).unwrap(), std::fs::read(&original).unwrap(), "{:?}", entry.file_name());
        }
        // And the rest arrives when it continues.
        let record = receiver_home.list().unwrap().into_iter().find(|r| r.state == State::Active).expect("an active record");
        assert_eq!(record.saved.len(), placed.len(), "the record knows what is in place");
        let (tx, _rx) = events::channel();
        let outcome = recv::resume_receive(&receiver_home, record, None, tx, CancellationToken::new()).await.unwrap();
        assert!(matches!(outcome, ReceiveOutcome::Completed { .. }));
    }
    assert_eq!(snapshot(&folder), snapshot(&dest.join("fotos")));
    let sent = tokio::time::timeout(WAIT, sending.task).await.unwrap().unwrap().unwrap();
    assert_eq!(sent, SendOutcome::Completed { receivers: 1 });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_already_there_do_not_travel() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let sender_home = Home::at(tmp.path().join("home-a")).unwrap();
    let receiver_home = Home::at(tmp.path().join("home-b")).unwrap();
    let dest = tmp.path().join("dest");

    let sending = start_sender(&sender_home, vec![source.clone()], Some(1)).await;
    let (outcome, _) = receive_all(&receiver_home, &sending.ticket, &dest, false).await;
    outcome.unwrap();
    sending.task.await.unwrap().unwrap();

    // One file changes, one is new; the folder is sent again.
    std::fs::write(source.join("with space and ñ.txt"), "adiós, versión dos").unwrap();
    fill(&source.join("new.bin"), 70_000, 9);
    let sending = start_sender(&sender_home, vec![source.clone()], Some(1)).await;
    let (outcome, seen) = receive_all(&receiver_home, &sending.ticket, &dest, false).await;
    let kept_aside = match outcome.unwrap() {
        ReceiveOutcome::Completed { kept_aside, .. } => kept_aside,
        other => panic!("unexpected outcome {other:?}"),
    };
    sending.task.await.unwrap().unwrap();

    // The four non-empty unchanged files were recognised in place.
    let already: Vec<u64> = seen
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| if let Event::AlreadyHave { files, .. } = e { Some(*files) } else { None })
        .collect();
    assert_eq!(already, vec![4]);
    // Without --overwrite the old file stays and the new one sits beside it.
    assert_eq!(kept_aside.len(), 1);
    assert_eq!(std::fs::read_to_string(dest.join("photos/with space and ñ.txt")).unwrap(), "hola");
    assert_eq!(std::fs::read_to_string(dest.join("photos/with space and ñ (2).txt")).unwrap(), "adiós, versión dos");
    assert!(dest.join("photos/new.bin").exists());

    // With --overwrite the destination ends up equal to the source.
    std::fs::remove_file(dest.join("photos/with space and ñ (2).txt")).unwrap();
    let sending = start_sender(&sender_home, vec![source], Some(1)).await;
    let (outcome, _) = receive_all(&receiver_home, &sending.ticket, &dest, true).await;
    outcome.unwrap();
    sending.task.await.unwrap().unwrap();
    assert_eq!(snapshot(&tmp.path().join("source")), snapshot(&dest));
}

/// A folder to send, and a destination that already holds a different
/// `a.bin` and an identical `b.bin`.
fn taken_destination(tmp: &Path) -> (PathBuf, PathBuf) {
    let folder = tmp.join("source/fotos");
    for (i, name) in ["a.bin", "b.bin", "c.bin"].iter().enumerate() {
        fill(&folder.join(name), 3 * 1024 * 1024, 300 + i as u64);
    }
    let dest = tmp.join("dest");
    fill(&dest.join("fotos/a.bin"), 1024, 999);
    std::fs::copy(folder.join("b.bin"), dest.join("fotos/b.bin")).unwrap();
    (folder, dest)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_that_already_exist_are_asked_about_and_can_be_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    let (folder, dest) = taken_destination(tmp.path());
    let old_a = std::fs::read(dest.join("fotos/a.bin")).unwrap();
    let sender_home = Home::at(tmp.path().join("home-a")).unwrap();
    let receiver_home = Home::at(tmp.path().join("home-b")).unwrap();
    let sending = start_sender(&sender_home, vec![folder.clone()], Some(1)).await;

    let (tx, mut rx) = events::channel();
    let (ask, answers) = recv::answers();
    let receiving = tokio::spawn({
        let home = receiver_home.clone();
        let opts = ReceiveOptions {
            key: sending.ticket.clone(),
            dest: dest.clone(),
            existing: Existing::Ask,
            answers: Some(answers),
            seed: false,
            net: offline(),
            unlocked: free(),
        };
        async move { recv::receive(&home, opts, tx, CancellationToken::new()).await }
    });
    let mut asked = None;
    while let Ok(Some(event)) = tokio::time::timeout(WAIT, rx.recv()).await {
        if let Event::AlreadyExist { files, examples, .. } = event {
            asked = Some((files, examples));
            ask.send(Existing::Skip).unwrap();
        }
    }
    let outcome = tokio::time::timeout(WAIT, receiving).await.unwrap().unwrap().unwrap();
    // Only the different one is asked about; the identical one never counts.
    assert_eq!(asked, Some((1, vec!["fotos/a.bin".to_string()])));
    assert!(matches!(outcome, ReceiveOutcome::Completed { files: 2, .. }), "{outcome:?}");
    assert_eq!(std::fs::read(dest.join("fotos/a.bin")).unwrap(), old_a, "a skipped file was touched");
    assert_eq!(std::fs::read(dest.join("fotos/c.bin")).unwrap(), std::fs::read(folder.join("c.bin")).unwrap());
    assert!(!dest.join("fotos/a (2).bin").exists());
    // The answer is kept for this transfer.
    let record = receiver_home.list().unwrap().pop().unwrap();
    assert_eq!(record.existing, Some(Existing::Skip));
    let sent = tokio::time::timeout(WAIT, sending.task).await.unwrap().unwrap().unwrap();
    assert_eq!(sent, SendOutcome::Completed { receivers: 1 });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_that_already_exist_can_be_replaced() {
    let tmp = tempfile::tempdir().unwrap();
    let (folder, dest) = taken_destination(tmp.path());
    let sender_home = Home::at(tmp.path().join("home-a")).unwrap();
    let receiver_home = Home::at(tmp.path().join("home-b")).unwrap();
    let sending = start_sender(&sender_home, vec![folder.clone()], Some(1)).await;
    let (outcome, _) = receive_all(&receiver_home, &sending.ticket, &dest, true).await;
    assert!(matches!(outcome.unwrap(), ReceiveOutcome::Completed { files: 3, .. }));
    assert_eq!(snapshot(&folder), snapshot(&dest.join("fotos")));
}

/// A four-word code with no relay and no DNS to publish to: the receiver
/// finds the sender by asking this network, as two computers at home with
/// the Internet down would.
#[tokio::test(flavor = "multi_thread")]
async fn a_code_works_on_the_same_network_without_the_internet() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let sender_home = Home::at(tmp.path().join("home-a")).unwrap();
    let receiver_home = Home::at(tmp.path().join("home-b")).unwrap();
    let (tx, mut rx) = events::channel();
    let stop = CancellationToken::new();
    let task = tokio::spawn({
        let (home, stop) = (sender_home.clone(), stop.clone());
        async move {
            let opts = SendOptions { paths: vec![source], ticket: false, receivers: Some(1), net: offline(), turn: None, adds: None, anonymous: false, expires: Default::default(), approvals: None, unlocked: free() };
            send::send(&home, opts, tx, stop).await
        }
    });
    // The code is given at once, without waiting for a relay that is not there.
    let started = std::time::Instant::now();
    let code = loop {
        match tokio::time::timeout(WAIT, rx.recv()).await.expect("sender got ready in time") {
            Some(Event::Ready { code: Some(code), .. }) => break code,
            Some(_) => continue,
            None => panic!("the sender ended before it was ready: {:?}", task.await),
        }
    };
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "the code took {:?}", started.elapsed());
    let _seen = collect(rx);

    let dest = tmp.path().join("dest");
    let (outcome, _) = receive_all(&receiver_home, &code, &dest, false).await;
    outcome.expect("received with the code over this network");
    assert_eq!(snapshot(&tmp.path().join("source")), snapshot(&dest));
    stop.cancel();
    let _ = task.await;
}
/// A send with a four-word code that can take more files, and its code.
struct Growing {
    code: String,
    task: JoinHandle<anyhow::Result<SendOutcome>>,
    stop: CancellationToken,
    adds: send::Adds,
    seen: Arc<Mutex<Vec<Event>>>,
}

async fn start_growing(home: &Home, paths: Vec<PathBuf>) -> Growing {
    let (tx, mut rx) = events::channel();
    let stop = CancellationToken::new();
    let adds = send::Adds::new();
    let task = tokio::spawn({
        let (home, stop, adds) = (home.clone(), stop.clone(), adds.clone());
        async move {
            let opts = SendOptions { paths, ticket: false, receivers: None, net: offline(), turn: None, adds: Some(adds), anonymous: false, expires: Default::default(), approvals: None, unlocked: free() };
            send::send(&home, opts, tx, stop).await
        }
    });
    let code = loop {
        match tokio::time::timeout(WAIT, rx.recv()).await.expect("sender got ready in time") {
            Some(Event::Ready { code: Some(code), .. }) => break code,
            Some(_) => continue,
            None => panic!("the sender ended before it was ready: {:?}", task.await),
        }
    };
    Growing { code, task, stop, adds, seen: collect(rx) }
}

/// Waits until the sender says the files were added, or why not.
async fn wait_grown(seen: &Arc<Mutex<Vec<Event>>>, files: u64) {
    let started = std::time::Instant::now();
    loop {
        {
            let seen = seen.lock().unwrap();
            if let Some(Event::AddFailed { reason }) = seen.iter().find(|e| matches!(e, Event::AddFailed { .. })) {
                panic!("adding failed: {reason}");
            }
            if seen.iter().any(|e| matches!(e, Event::Grew { files: f, .. } if *f == files)) {
                return;
            }
        }
        assert!(started.elapsed() < WAIT, "the send did not grow: {:?}", seen.lock().unwrap());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// What gets added to the sends below: a folder and a loose file.
fn more(root: &Path) -> Vec<PathBuf> {
    fill(&root.join("notes/a.bin"), 70_000, 21);
    fill(&root.join("notes/b/c.bin"), 5_000, 22);
    fill(&root.join("extra.bin"), 1024 * 1024 + 7, 23);
    vec![root.join("notes"), root.join("extra.bin")]
}

/// Files added while a receiver is half way arrive too, with the same code:
/// it keeps what it had, and the copy ends with everything.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_added_half_way_arrive_too() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source/video.bin");
    fill(&source, 256 * 1024 * 1024, 30);
    let added = more(&tmp.path().join("more"));
    let sender_home = Home::at(tmp.path().join("home-a")).unwrap();
    let receiver_home = Home::at(tmp.path().join("home-b")).unwrap();
    let dest = tmp.path().join("dest");
    let sending = start_growing(&sender_home, vec![source.clone()]).await;

    let (tx, mut rx) = events::channel();
    let receiving = tokio::spawn({
        let home = receiver_home.clone();
        let opts = ReceiveOptions { key: sending.code.clone(), dest: dest.clone(), existing: Existing::KeepBoth, answers: None, seed: false, net: offline(), unlocked: free() };
        async move { recv::receive(&home, opts, tx, CancellationToken::new()).await }
    });
    let mut told = Vec::new();
    let mut asked = false;
    while let Ok(Some(event)) = tokio::time::timeout(WAIT, rx.recv()).await {
        if !asked && matches!(event, Event::Progress { have, .. } if have > 8 * 1024 * 1024) {
            sending.adds.add(added.clone(), free());
            asked = true;
        }
        told.push(event);
    }
    let outcome = tokio::time::timeout(WAIT, receiving).await.unwrap().unwrap().unwrap();
    assert!(matches!(outcome, ReceiveOutcome::Completed { files: 4, .. }), "{outcome:?}: {told:?}");
    assert!(told.iter().any(|e| matches!(e, Event::Note(n) if n.contains("added files"))), "not told half way: {told:?}");
    // What had arrived before was kept: after the note, the count goes on
    // from where it was instead of starting again. The store keeps only
    // whole, checked blocks of 16 KiB, so the block that was half way when
    // the connection closed is fetched again: the count may step back by it.
    let note = told.iter().position(|e| matches!(e, Event::Note(n) if n.contains("added files"))).unwrap();
    let before = told[..note].iter().filter_map(|e| if let Event::Progress { have, .. } = e { Some(*have) } else { None }).max().unwrap();
    let after = told[note..].iter().find_map(|e| if let Event::Progress { have, .. } = e { Some(*have) } else { None }).unwrap();
    const BLOCK: u64 = 16 * 1024;
    assert!(after + BLOCK >= before, "started again from {after} after having {before}");
    let mut expected = snapshot(&tmp.path().join("source"));
    expected.extend(snapshot(&tmp.path().join("more")));
    expected.sort();
    assert_eq!(expected, snapshot(&dest));
    let seen = sending.seen.lock().unwrap().clone();
    assert!(seen.iter().any(|e| matches!(e, Event::Grew { added: 3, files: 4, .. })), "{seen:?}");
    assert!(seen.iter().any(|e| matches!(e, Event::Adding { .. })), "{seen:?}");
    sending.stop.cancel();
    let _ = tokio::time::timeout(WAIT, sending.task).await;
}

/// Someone who already received everything gives the code again after
/// files were added: only the new ones travel.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_adding_a_finished_receiver_gets_only_the_new_files() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let added = more(&tmp.path().join("more"));
    let sender_home = Home::at(tmp.path().join("home-a")).unwrap();
    let receiver_home = Home::at(tmp.path().join("home-b")).unwrap();
    let dest = tmp.path().join("dest");
    let sending = start_growing(&sender_home, vec![source.clone()]).await;
    let (outcome, _) = receive_all(&receiver_home, &sending.code, &dest, false).await;
    outcome.expect("first receive");

    // Something already there under a new name is refused; nothing changes.
    sending.adds.add(vec![source.clone()], free());
    let started = std::time::Instant::now();
    while !sending.seen.lock().unwrap().iter().any(|e| matches!(e, Event::AddFailed { reason } if reason.contains("already in this send"))) {
        assert!(started.elapsed() < WAIT, "{:?}", sending.seen.lock().unwrap());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // That refusal is seen; what follows is waited for anew.
    sending.seen.lock().unwrap().clear();
    sending.adds.add(added, free());
    wait_grown(&sending.seen, 9).await;
    let (outcome, told) = receive_all(&receiver_home, &sending.code, &dest, false).await;
    outcome.expect("second receive");
    let told = told.lock().unwrap().clone();
    assert!(told.iter().any(|e| matches!(e, Event::AlreadyHave { files: 5, .. })), "the old files travelled again: {told:?}");
    let mut expected = snapshot(&tmp.path().join("source"));
    expected.extend(snapshot(&tmp.path().join("more")));
    expected.sort();
    assert_eq!(expected, snapshot(&dest), "nothing kept twice, nothing missing");
    sending.stop.cancel();
    let _ = tokio::time::timeout(WAIT, sending.task).await;
}

/// A send stopped before anyone took it (paused) takes more files, and is
/// offered with them when resumed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paused_send_takes_more_files() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let added = more(&tmp.path().join("more"));
    let sender_home = Home::at(tmp.path().join("home-a")).unwrap();
    let receiver_home = Home::at(tmp.path().join("home-b")).unwrap();
    let sending = start_growing(&sender_home, vec![source.clone()]).await;
    sending.stop.cancel();
    let outcome = tokio::time::timeout(WAIT, sending.task).await.unwrap().unwrap().unwrap();
    assert!(matches!(outcome, SendOutcome::Stopped { .. }), "{outcome:?}");
    let record = sender_home.list().unwrap().into_iter().find(|r| r.role == Role::Send).expect("the send's record");

    let (tx, rx) = events::channel();
    let seen = collect(rx);
    send::add_to_stopped(&sender_home, &record.id, added, tx, free()).await.expect("added while paused");
    assert!(seen.lock().unwrap().iter().any(|e| matches!(e, Event::Grew { files: 9, .. })), "{:?}", seen.lock().unwrap());
    let record = sender_home.load(&record.id).unwrap().unwrap();
    assert_eq!(record.files, 9);
    assert_eq!(record.sources.len(), 3);

    let (tx, mut rx) = events::channel();
    let stop = CancellationToken::new();
    let task = tokio::spawn({
        let (home, stop) = (sender_home.clone(), stop.clone());
        async move { send::resume_send(&home, record, None, None, None, tx, stop).await }
    });
    loop {
        match tokio::time::timeout(WAIT, rx.recv()).await.expect("ready again") {
            Some(Event::Ready { files: 9, .. }) => break,
            Some(_) => continue,
            None => panic!("the send ended: {:?}", task.await),
        }
    }
    let _seen = collect(rx);
    let dest = tmp.path().join("dest");
    let (outcome, _) = receive_all(&receiver_home, &sending.code, &dest, false).await;
    outcome.expect("received after resuming");
    let mut expected = snapshot(&tmp.path().join("source"));
    expected.extend(snapshot(&tmp.path().join("more")));
    expected.sort();
    assert_eq!(expected, snapshot(&dest));
    stop.cancel();
    let _ = tokio::time::timeout(WAIT, task).await;
}

/// An anonymous send, paused and offered again from its record: the receiver
/// gets everything directly, and nothing it keeps on disk names the sender's
/// computer or its address. The sender still knows who received.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_anonymous_send_leaves_no_name_or_address_even_after_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let sender_home = Home::at(tmp.path().join("home-a")).unwrap();
    let receiver_home = Home::at(tmp.path().join("home-b")).unwrap();
    let dest = tmp.path().join("dest");

    // Offered and stopped before anyone came.
    let (tx, mut rx) = events::channel();
    let stop = CancellationToken::new();
    let first = tokio::spawn({
        let (home, stop) = (sender_home.clone(), stop.clone());
        let opts = SendOptions { paths: vec![source], ticket: true, receivers: Some(1), net: offline(), turn: None, adds: None, anonymous: true, expires: Default::default(), approvals: None, unlocked: free() };
        async move { send::send(&home, opts, tx, stop).await }
    });
    while !matches!(tokio::time::timeout(WAIT, rx.recv()).await.unwrap().unwrap(), Event::Ready { .. }) {}
    stop.cancel();
    first.await.unwrap().unwrap();

    let record = sender_home.list().unwrap().remove(0);
    assert!(record.anonymous, "the record does not keep it");
    let (tx, mut rx) = events::channel();
    let again = tokio::spawn({
        let home = sender_home.clone();
        async move { send::resume_send(&home, record, None, None, None, tx, CancellationToken::new()).await }
    });
    let ticket = loop {
        if let Event::Ready { ticket: Some(ticket), .. } = tokio::time::timeout(WAIT, rx.recv()).await.unwrap().unwrap() {
            break ticket;
        }
    };
    let _seen = collect(rx);
    let (outcome, seen) = receive_all(&receiver_home, &ticket, &dest, false).await;
    assert!(matches!(outcome.unwrap(), ReceiveOutcome::Completed { files: 6, .. }));
    tokio::time::timeout(WAIT, again).await.unwrap().unwrap().unwrap();
    assert_eq!(snapshot(&tmp.path().join("source")), snapshot(&dest));

    let got = receiver_home.history();
    assert_eq!(got[0].with.as_deref(), Some(carrick_core::home::ANONYMOUS));
    assert_eq!((got[0].address.as_deref(), got[0].direct), (None, Some(true)));
    assert!(!seen.lock().unwrap().iter().any(|e| matches!(e, Event::SenderAddress { .. })));
    let kept = std::fs::read_to_string(receiver_home.root().join("history.json")).unwrap();
    let me = carrick_core::home::computer_name().unwrap();
    assert!(!kept.contains(&me), "{kept}");

    let sent = sender_home.history();
    assert_eq!(sent[0].with.as_deref(), Some(me.as_str()));
    assert!(sent[0].address.is_some());
}

/// Starts a send that expires, on the port chosen for that computer so that
/// its ticket still points at it after a restart.
fn start_expiring(home: &Home, source: &Path, expires: Expiry, stop: &CancellationToken) -> (JoinHandle<anyhow::Result<SendOutcome>>, EventRx) {
    let port = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let choices = Choices { port: Some(port), ..Default::default() };
    choices.write(home).unwrap();
    let (tx, rx) = events::channel();
    let opts = SendOptions {
        paths: vec![source.to_path_buf()],
        ticket: true,
        receivers: None,
        net: offline().with_choices(&choices),
        turn: None,
        adds: None,
        anonymous: false,
        expires,
        approvals: None,
        unlocked: free(),
    };
    let (home, stop) = (home.clone(), stop.clone());
    (tokio::spawn(async move { send::send(&home, opts, tx, stop).await }), rx)
}

async fn ticket_of(rx: &mut EventRx) -> String {
    loop {
        if let Event::Ready { ticket: Some(ticket), .. } = tokio::time::timeout(WAIT, rx.recv()).await.unwrap().unwrap() {
            return ticket;
        }
    }
}

/// Receives until some has arrived, and pauses there.
async fn receive_some(home: &Home, ticket: &str, dest: &Path) {
    let (tx, mut rx) = events::channel();
    let stop = CancellationToken::new();
    let opts = ReceiveOptions { key: ticket.into(), dest: dest.to_path_buf(), existing: Existing::KeepBoth, answers: None, seed: false, net: offline(), unlocked: free() };
    let task = tokio::spawn({
        let (home, stop) = (home.clone(), stop.clone());
        async move { recv::receive(&home, opts, tx, stop).await }
    });
    while let Some(event) = tokio::time::timeout(WAIT, rx.recv()).await.unwrap() {
        if matches!(event, Event::Progress { have, .. } if have > 0) {
            stop.cancel();
        }
    }
    let outcome = tokio::time::timeout(WAIT, task).await.unwrap().unwrap().unwrap();
    assert_eq!(outcome, ReceiveOutcome::Stopped, "it was too fast to be paused half way: the file is too small");
}

async fn resume_the_receive(home: &Home) -> anyhow::Result<ReceiveOutcome> {
    let record = home.list()?.into_iter().find(|r| r.state == State::Active).expect("an active record");
    let (tx, _rx) = events::channel();
    tokio::time::timeout(WAIT, recv::resume_receive(home, record, None, tx, CancellationToken::new())).await?
}

async fn refused(home: &Home, ticket: &str, dest: &Path) {
    let (outcome, _) = receive_all(home, ticket, dest, false).await;
    let why = outcome.expect_err("someone got in after it expired").to_string();
    assert!(why.contains("expired"), "{why}");
    assert!(snapshot(dest).is_empty());
}

/// After the first copy nobody else gets in, but whoever had started then
/// finishes, and only then the send ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_the_first_copy_only_those_who_had_started_finish() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source/video.bin");
    fill(&source, 256 * 1024 * 1024, 21);
    let at = |name: &str| (Home::at(tmp.path().join(format!("home-{name}"))).unwrap(), tmp.path().join(format!("dest-{name}")));
    let ((a, _), (b, b_dest), (c, c_dest), (d, d_dest)) = (at("a"), at("b"), at("c"), at("d"));

    let (task, mut rx) = start_expiring(&a, &source, Expiry::FirstCopy, &CancellationToken::new());
    let ticket = ticket_of(&mut rx).await;
    let seen = collect(rx);
    receive_some(&b, &ticket, &b_dest).await;
    let (outcome, _) = receive_all(&c, &ticket, &c_dest, false).await;
    assert!(matches!(outcome.unwrap(), ReceiveOutcome::Completed { .. }));

    refused(&d, &ticket, &d_dest).await;
    assert!(!task.is_finished(), "it ended with a copy half way");
    assert!(seen.lock().unwrap().iter().any(|e| matches!(e, Event::Expired { finishing: 1 })));
    let record = a.list().unwrap().remove(0);
    assert!(record.closed && record.started.len() == 2 && !record.is_spent(), "{record:?}");

    assert!(matches!(resume_the_receive(&b).await.unwrap(), ReceiveOutcome::Completed { .. }));
    assert_eq!(std::fs::read(&source).unwrap(), std::fs::read(b_dest.join("video.bin")).unwrap());
    let sent = tokio::time::timeout(WAIT, task).await.unwrap().unwrap().unwrap();
    assert_eq!(sent, SendOutcome::Completed { receivers: 2 });
    assert_eq!(a.list().unwrap()[0].state, State::Done);
    assert_eq!(a.history()[0].receivers, 2);
}

/// The moment a send expires at outlives a restart, and so does who had
/// started: they finish, and nobody else gets in.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_send_expires_at_its_moment_also_after_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source/video.bin");
    fill(&source, 256 * 1024 * 1024, 22);
    let at = |name: &str| (Home::at(tmp.path().join(format!("home-{name}"))).unwrap(), tmp.path().join(format!("dest-{name}")));
    let ((a, _), (b, b_dest), (c, c_dest)) = (at("a"), at("b"), at("c"));

    let stop = CancellationToken::new();
    let (task, mut rx) = start_expiring(&a, &source, Expiry::Hour, &stop);
    let ticket = ticket_of(&mut rx).await;
    receive_some(&b, &ticket, &b_dest).await;
    stop.cancel();
    assert_eq!(task.await.unwrap().unwrap(), SendOutcome::Stopped { receivers: 0 });
    let mut record = a.list().unwrap().remove(0);
    let left = record.expires_at.unwrap() - carrick_core::home::now_secs();
    assert!((3500..=3600).contains(&left), "{left} s left");
    assert_eq!(record.started.len(), 1);

    // It comes back with three seconds left, and they pass while it runs.
    record.expires_at = Some(carrick_core::home::now_secs() + 3);
    a.save(&mut record).unwrap();
    let (tx, mut rx) = events::channel();
    let task = tokio::spawn({
        let a = a.clone();
        async move { send::resume_send(&a, record, None, None, None, tx, CancellationToken::new()).await }
    });
    assert_eq!(ticket_of(&mut rx).await, ticket, "the port chosen for this computer was not used again");
    while !matches!(tokio::time::timeout(WAIT, rx.recv()).await.unwrap().unwrap(), Event::Expired { finishing: 1 }) {}
    let _seen = collect(rx);
    refused(&c, &ticket, &c_dest).await;
    assert!(matches!(resume_the_receive(&b).await.unwrap(), ReceiveOutcome::Completed { .. }));
    assert_eq!(std::fs::read(&source).unwrap(), std::fs::read(b_dest.join("video.bin")).unwrap());
    let sent = tokio::time::timeout(WAIT, task).await.unwrap().unwrap().unwrap();
    assert_eq!(sent, SendOutcome::Completed { receivers: 1 });
}

/// Nobody came: it ends at its moment, on the network or in line, and one
/// whose moment passed with Carrick closed is not resumed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_send_nobody_came_for_ends_when_it_expires() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let home = Home::at(tmp.path().join("home-a")).unwrap();
    let stop = CancellationToken::new();
    let (task, mut rx) = start_expiring(&home, &source, Expiry::Day, &stop);
    ticket_of(&mut rx).await;
    stop.cancel();
    task.await.unwrap().unwrap();
    let mut record = home.list().unwrap().remove(0);

    let (_hold, in_line) = tokio::sync::watch::channel(false);
    for turn in [None, Some(in_line)] {
        record.expires_at = Some(carrick_core::home::now_secs() + 2);
        record.state = State::Active;
        record.closed = false;
        home.save(&mut record).unwrap();
        // Its fingerprints go when it ends: a copy, for the next round.
        let kept = tmp.path().join("kept");
        let _ = std::fs::remove_dir_all(&kept);
        copy_tree(&record.store, &kept);
        let (tx, _rx) = events::channel();
        let outcome = tokio::time::timeout(Duration::from_secs(40), send::resume_send(&home, record.clone(), turn, None, None, tx, CancellationToken::new())).await;
        assert_eq!(outcome.expect("it never expired").unwrap(), SendOutcome::Expired);
        assert_eq!(home.list().unwrap()[0].state, State::Cancelled);
        assert!(!record.store.exists());
        copy_tree(&kept, &record.store);
    }
    assert!(home.history().is_empty(), "nobody received it");

    record.expires_at = Some(carrick_core::home::now_secs() - 1);
    record.state = State::Active;
    record.closed = false;
    home.save(&mut record).unwrap();
    assert!(send::add_to_stopped(&home, &record.id, vec![source], events::channel().0, free()).await.unwrap_err().to_string().contains("expired"));
    send::end_expired(&home);
    assert_eq!(home.list().unwrap()[0].state, State::Cancelled);
    assert!(!record.store.exists());
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Starts a send that asks before anyone receives.
fn start_asking(home: &Home, source: &Path, approvals: &Approvals, stop: &CancellationToken) -> (JoinHandle<anyhow::Result<SendOutcome>>, EventRx) {
    let port = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let choices = Choices { port: Some(port), ..Default::default() };
    choices.write(home).unwrap();
    let (tx, rx) = events::channel();
    let opts = SendOptions {
        paths: vec![source.to_path_buf()],
        ticket: true,
        receivers: None,
        net: offline().with_choices(&choices),
        turn: None,
        adds: None,
        anonymous: false,
        expires: Expiry::Never,
        approvals: Some(approvals.clone()),
        unlocked: free(),
    };
    let (home, stop) = (home.clone(), stop.clone());
    (tokio::spawn(async move { send::send(&home, opts, tx, stop).await }), rx)
}

async fn asked(rx: &mut EventRx) -> carrick_core::approval::Request {
    loop {
        match tokio::time::timeout(WAIT, rx.recv()).await.unwrap().unwrap() {
            Event::Asks(request) => return request,
            Event::ReceiverJoined { .. } => panic!("someone got in without being asked about"),
            _ => {}
        }
    }
}

/// Nothing goes to whoever has the code until the person says yes: neither
/// a byte nor the list of files. The yes outlives a cut and a restart, with
/// nobody there; anyone else is then refused, and so is whoever got a no.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nobody_receives_until_the_sender_says_yes() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source/video.bin");
    fill(&source, 256 * 1024 * 1024, 31);
    let at = |name: &str| (Home::at(tmp.path().join(format!("home-{name}"))).unwrap(), tmp.path().join(format!("dest-{name}")));
    let ((a, _), (b, b_dest), (c, c_dest), (d, d_dest)) = (at("a"), at("b"), at("c"), at("d"));

    let (approvals, stop) = (Approvals::asking(), CancellationToken::new());
    let (task, mut rx) = start_asking(&a, &source, &approvals, &stop);
    let ticket = ticket_of(&mut rx).await;
    let receiving = tokio::spawn({
        let (b, ticket, b_dest) = (b.clone(), ticket.clone(), b_dest.clone());
        async move { receive_some(&b, &ticket, &b_dest).await }
    });
    let request = asked(&mut rx).await;
    assert_eq!(request.name, carrick_core::home::computer_name());
    tokio::time::sleep(Duration::from_secs(2)).await;
    // It waits, and knows neither the name, nor the size, nor how many.
    assert!(!receiving.is_finished());
    let record = b.list().unwrap().remove(0);
    assert_eq!((record.name.as_str(), record.total_bytes, record.files), ("", 0, 0));
    assert!(snapshot(&b_dest).is_empty());
    assert!(approvals.answer(&request.receiver, true));
    receiving.await.unwrap();
    // That one got in, after the yes; from here on, nobody else may.
    while !matches!(tokio::time::timeout(WAIT, rx.recv()).await.unwrap().unwrap(), Event::ReceiverLeft { .. }) {}

    // Someone else gets a no, for good.
    let refused = tokio::spawn({
        let (c, ticket, c_dest) = (c.clone(), ticket.clone(), c_dest.clone());
        async move { receive_all(&c, &ticket, &c_dest, false).await.0 }
    });
    let request = asked(&mut rx).await;
    assert!(approvals.answer(&request.receiver, false));
    let why = refused.await.unwrap().unwrap_err().to_string();
    assert!(why.contains("did not allow"), "{why}");
    assert!(resume_the_receive(&c).await.is_err(), "a no was forgotten");
    let record = a.list().unwrap().remove(0);
    assert_eq!((record.approve, record.approved.len(), record.denied.len()), (true, 1, 1));

    // Resumed with nobody there, as at sign-in.
    stop.cancel();
    task.await.unwrap().unwrap();
    let record = a.list().unwrap().remove(0);
    let (tx, mut rx) = events::channel();
    let stop = CancellationToken::new();
    let task = tokio::spawn({
        let (a, stop) = (a.clone(), stop.clone());
        async move { send::resume_send(&a, record, None, None, None, tx, stop).await }
    });
    assert_eq!(ticket_of(&mut rx).await, ticket);
    let (outcome, _) = receive_all(&d, &ticket, &d_dest, false).await;
    assert!(outcome.unwrap_err().to_string().contains("did not allow"));
    assert!(matches!(resume_the_receive(&b).await.unwrap(), ReceiveOutcome::Completed { .. }));
    assert_eq!(std::fs::read(&source).unwrap(), std::fs::read(b_dest.join("video.bin")).unwrap());
    stop.cancel();
    assert_eq!(task.await.unwrap().unwrap(), SendOutcome::Completed { receivers: 1 });
}

/// An altered Carrick that asks for data while the person has not answered
/// gets none, however it asks; and one that leaves takes its question away.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn data_asked_for_before_the_yes_is_not_given() {
    use carrick_core::proto::{self, Hello, Reply};
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let home = Home::at(tmp.path().join("home-a")).unwrap();
    let (approvals, stop) = (Approvals::asking(), CancellationToken::new());
    let (task, mut rx) = start_asking(&home, &source, &approvals, &stop);
    let access = carrick_core::access::Access::parse(&ticket_of(&mut rx).await).unwrap();
    let root = iroh_blobs::Hash::from_bytes(access.root.unwrap());

    let (endpoint, _) = carrick_core::net::bind(iroh::SecretKey::from_bytes(&[77; 32]), &offline()).await.unwrap();
    let conn = endpoint.connect(access.endpoint_addr(), proto::ALPN).await.unwrap();
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    let hello = Hello {
        version: proto::VERSION,
        token: proto::auth_token(&access.auth_key, &endpoint.id(), &conn.remote_id()),
        serves: false,
        net: None,
        // A name made to look like something else in the question.
        computer: Some(format!("BOSS\u{202e}\nAllow{}", "x".repeat(500))),
        waits: true,
    };
    proto::write_frame(&mut send, &hello).await.unwrap();
    assert!(matches!(proto::read_reply(&mut recv).await.unwrap(), Reply::Pending));
    let name = asked(&mut rx).await.name.unwrap();
    assert!(name.chars().count() == 64 && name.starts_with("BOSSAllow"), "{name:?}");

    let store = iroh_blobs::store::mem::MemStore::new();
    let request = iroh_blobs::protocol::GetRequest::builder().root(iroh_blobs::protocol::ChunkRanges::all()).build(root);
    let got = tokio::time::timeout(Duration::from_secs(3), store.remote().execute_get(conn.clone(), request)).await;
    assert!(!matches!(got, Ok(Ok(_))), "it got data before the yes");
    assert!(!store.has(root).await.unwrap());

    conn.close(0u32.into(), b"bye");
    loop {
        if let Event::AskedNoMore { .. } = tokio::time::timeout(WAIT, rx.recv()).await.unwrap().unwrap() {
            break;
        }
    }
    stop.cancel();
    task.await.unwrap().unwrap();
    endpoint.close().await;
}
