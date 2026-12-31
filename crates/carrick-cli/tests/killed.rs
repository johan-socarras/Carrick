//! A receiver whose process dies half way (Johan, 2026-12-13: killing it
//! stands for a power cut or a restart) is noticed by the sender soon, and
//! is not shown as going on through a relay.

use std::{
    path::Path,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use carrick_core::{
    events::{self, Event},
    home::Home,
    net::{NetOptions, RelayChoice},
    send::{self, SendOptions},
    CancellationToken,
};

/// No lock in sight: what these tests start needs no password.
fn free() -> carrick_core::lock::Unlocked {
    carrick_core::lock::Lock::at("no-such-folder/lock.json", None).pass_if_off().unwrap()
}

/// Repeatable bytes that do not compress.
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

/// How soon a vanished receiver must be noticed: `net::GONE_AFTER`, or three
/// times the round trip if that is longer, as it gets under a full-speed
/// copy (about 15 s here, against 35 s before the limit was lowered).
const NOTICED_WITHIN: Duration = Duration::from_secs(20);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_receiver_that_dies_half_way_is_noticed() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source/video.bin");
    fill(&source, 512 * 1024 * 1024, 11);
    let home = Home::at(tmp.path().join("home-a")).unwrap();
    let (tx, mut rx) = events::channel();
    let stop = CancellationToken::new();
    let net = NetOptions { relay: RelayChoice::Disabled, ..Default::default() };
    let sending = tokio::spawn({
        let (home, stop) = (home.clone(), stop.clone());
        let opts = SendOptions { paths: vec![source.clone()], ticket: true, receivers: None, net, turn: None, adds: None, anonymous: false, expires: Default::default(), approvals: None, unlocked: free() };
        async move { send::send(&home, opts, tx, stop).await }
    });
    let ticket = loop {
        match tokio::time::timeout(Duration::from_secs(120), rx.recv()).await.unwrap() {
            Some(Event::Ready { ticket: Some(t), .. }) => break t,
            Some(_) => {}
            None => panic!("the sender ended: {:?}", sending.await),
        }
    };
    let seen: Arc<Mutex<Vec<(Instant, Event)>>> = Arc::default();
    tokio::spawn({
        let seen = seen.clone();
        async move {
            while let Some(e) = rx.recv().await {
                seen.lock().unwrap().push((Instant::now(), e));
            }
        }
    });

    let mut child = Command::new(env!("CARGO_BIN_EXE_carrick"))
        .args(["receive", &ticket, "--keep-both", "--relay", "disabled", "--out"])
        .arg(tmp.path().join("dest"))
        .env("CARRICK_HOME", tmp.path().join("home-b"))
        .env("CARRICK_NO_NOTIFY", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let half_way = seen.lock().unwrap().iter().any(|(_, e)| matches!(e, Event::ReceiverProgress { have, .. } if *have > 16 * 1024 * 1024));
        if half_way {
            break;
        }
        assert!(Instant::now() < deadline, "no progress from the receiver");
        assert!(child.try_wait().unwrap().is_none(), "the receiver ended before it could be killed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Killed: no goodbye, as with a power cut.
    child.kill().unwrap();
    let killed = Instant::now();
    let _ = child.wait();

    let left = loop {
        let left = seen.lock().unwrap().iter().find(|(t, e)| *t >= killed && matches!(e, Event::ReceiverLeft { .. })).map(|(t, _)| *t);
        if let Some(at) = left {
            break at.duration_since(killed);
        }
        if killed.elapsed() > Duration::from_secs(90) {
            let after: Vec<_> = seen.lock().unwrap().iter().filter(|(t, _)| *t >= killed).map(|(t, e)| (t.duration_since(killed), e.clone())).collect();
            panic!("the sender never noticed in 90 s; it saw: {after:?}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let after: Vec<_> = seen.lock().unwrap().iter().filter(|(t, _)| *t >= killed).map(|(t, e)| (t.duration_since(killed), e.clone())).collect();
    eprintln!("noticed after {left:?}; after the kill: {after:?}");
    assert!(left <= NOTICED_WITHIN, "noticed only after {left:?}");
    stop.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(20), sending).await;
}
