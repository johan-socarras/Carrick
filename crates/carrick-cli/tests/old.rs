//! A send that asks before anyone receives, with 0.8.1 at the other side,
//! which knows nothing of waiting: it tries again until it is let in, or is
//! refused. Ignored by default: it needs that version's program.
//!
//! `CARRICK_OLD=<carrick 0.8.1> cargo test -p carrick --test old -- --ignored`

use std::{
    process::{Command, Stdio},
    time::Duration,
};

use carrick_core::{
    approval::Approvals,
    events::{self, Event},
    home::Home,
    lock::Lock,
    net::{NetOptions, RelayChoice},
    send::{self, SendOptions},
    CancellationToken,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn an_older_carrick_gets_in_only_after_the_yes() {
    let old = std::env::var_os("CARRICK_OLD").expect("CARRICK_OLD names an older carrick");
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("a.bin");
    std::fs::write(&source, vec![7u8; 3_000_000]).unwrap();
    let home = Home::at(tmp.path().join("home-a")).unwrap();
    let (approvals, stop) = (Approvals::asking(), CancellationToken::new());
    let (tx, mut rx) = events::channel();
    let task = tokio::spawn({
        let (home, approvals, stop, source) = (home.clone(), approvals.clone(), stop.clone(), source.clone());
        let opts = SendOptions {
            paths: vec![source],
            ticket: true,
            receivers: None,
            net: NetOptions { relay: RelayChoice::Disabled, ..Default::default() },
            turn: None,
            adds: None,
            anonymous: false,
            expires: Default::default(),
            approvals: Some(approvals),
            unlocked: Lock::at("no-such-folder/lock.json", None).pass_if_off().unwrap(),
        };
        async move { send::send(&home, opts, tx, stop).await }
    });
    let ticket = loop {
        if let Event::Ready { ticket: Some(t), .. } = rx.recv().await.unwrap() {
            break t;
        }
    };
    for (name, yes) in [("b", true), ("c", false)] {
        let dest = tmp.path().join(format!("dest-{name}"));
        let mut child = Command::new(&old)
            .args(["receive", &ticket, "--keep-both", "--relay", "disabled", "--plain", "--out"])
            .arg(&dest)
            .env("CARRICK_HOME", tmp.path().join(format!("home-{name}")))
            .env("CARRICK_NO_NOTIFY", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let request = loop {
            if let Event::Asks(request) = tokio::time::timeout(Duration::from_secs(60), rx.recv()).await.unwrap().unwrap() {
                break request;
            }
        };
        // Longer than it waits for an answer: it goes, and comes back.
        tokio::time::sleep(Duration::from_secs(30)).await;
        assert!(child.try_wait().unwrap().is_none(), "it gave up");
        assert!(!dest.join("a.bin").exists(), "it got the file before the yes");
        while let Ok(event) = rx.try_recv() {
            assert!(!matches!(event, Event::AskedNoMore { .. }), "the question went away between two tries");
        }
        assert!(approvals.answer(&request.receiver, yes));
        let output = tokio::task::spawn_blocking(move || child.wait_with_output()).await.unwrap().unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.success(), yes, "{said}");
        assert_eq!(dest.join("a.bin").exists(), yes);
        assert_eq!(said.contains("did not allow"), !yes, "{said}");
    }
    stop.cancel();
    task.await.unwrap().unwrap();
}
