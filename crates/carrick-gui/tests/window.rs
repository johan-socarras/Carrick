//! Whole transfers made only through the window: two windows in this
//! process, each with its own data folder, pressed from code.
//!
//! They use no relay, so they need no server and no Internet: the first goes
//! with a four-word code, found on this network; the others with a ticket,
//! which the terminal still offers. The one test that takes a code through
//! the Internet is ignored by default.

mod common;

use std::path::{Path, PathBuf};

use common::*;
use eframe::egui::{self, Role};
use egui_kittest::kittest::{by, NodeT, Queryable};
use carrick_core::{
    events::{Event, Route},
    home::{now_secs, Home, Record, Role as Way, State},
    net::NetOptions,
    running::{Progress, Stage},
};
use carrick_gui::{
    app::{Mode, OPEN_FOLDER},
    browser::Browser,
    explorer::Look,
    job::Phase,
    App, Screen,
};

/// No lock in sight.
fn free() -> carrick_core::lock::Unlocked {
    carrick_core::lock::Lock::at("no-such-folder/lock.json", None).pass_if_off().unwrap()
}

#[test]
fn a_folder_goes_from_one_window_to_another() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let dest = tmp.path().join("dest");
    std::fs::create_dir_all(&dest).unwrap();
    let mut sender = window(&tmp.path().join("home-a"), offline());
    let mut receiver = window(&tmp.path().join("home-b"), offline());

    // Sender: the folder is dropped on the window, and four words given.
    assert_eq!(sender.state().screen, Screen::Home);
    assert!(shows(&sender, "Drop files or a folder here"));
    assert!(shows(&sender, "Nothing is being copied right now."));
    assert!(sender.get_by_role_and_label(Role::Button, "Start sending").accesskit_node().is_disabled());
    drop_on(&mut sender, std::slice::from_ref(&source));
    assert_eq!(sender.state().send.paths, vec![source.clone()]);
    assert!(shows(&sender, "photos"));
    assert!(!shows(&sender, "long code"), "no choice of a long code any more");
    button(&mut sender, "Start sending");
    // The form is ready for another send; this one is on the right, with its code.
    assert!(sender.state().send.paths.is_empty());
    wait(&mut sender, "the code", |app| sending(app).code.is_some());
    let ticket = copy_with(&mut sender, carrick_gui::app::COPY_CODE);
    assert_eq!(Some(ticket.clone()), sending(sender.state()).code);
    assert_eq!(ticket.split('-').count(), 4, "{ticket}");
    assert!(shows(&sender, &ticket));
    assert!(shows(&sender, "Drop files or a folder here"), "the form went away: {:?}", painted(&sender));
    settle(&mut sender);
    assert!(shows(&sender, "✔ Copied"));
    // And the whole command, for a terminal, shown in full above its button.
    assert!(shows(&sender, &format!("carrick receive {ticket}")));
    assert_eq!(copy_with(&mut sender, carrick_gui::app::COPY_COMMAND), format!("carrick receive {ticket}"));
    settle(&mut sender);
    assert!(shows(&sender, "✔ Copied"));

    // Receiver: the code is typed and a folder too; it finds the sender by
    // asking this network, as there is no Internet in the test.
    tab(&mut receiver, "Receive");
    assert_eq!(receiver.state().mode, Mode::Receive);
    type_into(&mut receiver, "Code", &ticket);
    type_into(&mut receiver, "Save to", &dest.display().to_string());
    button(&mut receiver, "Start receiving");
    // It is followed on the right, on the same screen, and the form is ready
    // for another code.
    assert_eq!(receiver.state().screen, Screen::Home);
    assert!(receiver.state().receive.code.is_empty());
    assert!(shows(&receiver, "Start receiving"));
    wait_both(&mut sender, &mut receiver, "the files to arrive", |_, b| receiving(b).phase.is_over());
    let view = receiving(receiver.state());
    assert_eq!(view.phase, Phase::Done, "{view:?}");
    assert_eq!(view.name, "photos");
    assert_eq!(view.files, 5);
    assert!(shows(&receiver, "Done: saved in"));
    assert_eq!(snapshot(&tmp.path().join("source")), snapshot(&dest));
    assert!(dest.join("photos/empty-folder").is_dir());
    // It stays under Finished, with a button that opens the folder it was saved in.
    assert!(shows(&receiver, "Finished"));
    button(&mut receiver, OPEN_FOLDER);
    assert_eq!(receiver.state().opened.as_deref(), Some(dest.as_path()));
    assert!(!shows(&sender, OPEN_FOLDER), "a send has nothing to open");

    // The sender saw the receiver connect directly and get everything.
    wait_both(&mut receiver, &mut sender, "the sender to see it arrive", |_, a| {
        sending(a).receivers.iter().any(|r| r.done)
    });
    let view = sending(sender.state());
    assert_eq!(view.receivers.len(), 1);
    assert_eq!(view.receivers[0].route, Some(Route::Direct));
    assert_eq!(view.phase, Phase::Offering, "stays on offer until stopped");
    assert!(shows(&sender, "has everything"));

    // The receive has ended: nothing is being copied there, and it is in the history.
    assert!(shows(&receiver, "Nothing is being copied right now."), "{:?}", painted(&receiver));
    tab(&mut receiver, "History");
    assert_eq!(receiver.state().history.len(), 1);
    // What happened is a tag of its own before the name; then the ten facts,
    // the other computer's name among them, and Show files.
    let me = carrick_core::home::computer_name().expect("this computer has a name");
    for text in [
        "RECEIVED", "photos", "Started", "Ended", "Took", "Average · peak", "Size", "5 files", "Travelled", "With", &me,
        "Route · IP", "Direct · ", "Saved in", "Interruptions", "None", "Show files",
    ] {
        assert!(shows(&receiver, text), "{text} is not in the history: {:?}", painted(&receiver));
    }
    // Show files opens the folder the files went to.
    receiver.state_mut().opened = None;
    button(&mut receiver, "Show files");
    assert_eq!(receiver.state().opened.as_deref(), Some(dest.as_path()));
    tab(&mut receiver, "Transfers");
    assert_eq!(receiver.state().screen, Screen::Home);

    // Someone has everything: stopping ends the send, and it is not left
    // under Interrupted to be offered again.
    button(&mut sender, "Stop offering");
    wait(&mut sender, "the send to end", |app| sending(app).phase.is_over());
    assert_eq!(sending(sender.state()).phase, Phase::Done);
    assert!(shows(&sender, "Finished"));
    assert!(shows(&sender, "Done: 1 receiver has everything."), "{:?}", painted(&sender));
    assert!(!shows(&sender, &ticket), "an ended send still shows its code");
    button(&mut sender, "Clear");
    assert!(!shows(&sender, "Finished"));
    sender.state_mut().scan();
    settle(&mut sender);
    assert!(sender.state().unfinished.is_empty(), "a finished send is listed as unfinished");
    assert!(!shows(&sender, "Interrupted"));
    let home = Home::at(tmp.path().join("home-a")).unwrap();
    assert!(home.list().unwrap().iter().all(|r| r.state == State::Done));
    tab(&mut sender, "History");
    assert!(shows(&sender, "SENT") && shows(&sender, "photos"), "{:?}", painted(&sender));
    assert!(shows(&sender, "Receivers") && shows(&sender, "1 got everything"), "{:?}", painted(&sender));
    assert!(shows(&sender, &me), "the receiver's computer is not named: {:?}", painted(&sender));
    // Show files opens the folder of what was sent.
    button(&mut sender, "Show files");
    assert_eq!(sender.state().opened.as_deref(), Some(source.as_path()));
}

/// "Send anonymously" goes with one send, whose card says so, and is off
/// again for the next; History shows no address for what came that way.
#[test]
fn a_send_can_be_anonymous() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let home_dir = tmp.path().join("home");
    let mut w = window(&home_dir, offline());
    w.state_mut().send.paths = vec![source];
    w.state_mut().send.ticket = true;
    settle(&mut w);
    assert!(!w.state().send.anonymous, "off unless asked");
    w.query_all_by_label(carrick_gui::app::SEND_ANONYMOUSLY).next().unwrap().click();
    settle(&mut w);
    assert!(w.state().send.anonymous);
    button(&mut w, "Start sending");
    assert!(!w.state().send.anonymous, "it stayed on for the next send");
    wait(&mut w, "the send to be offered", |app| sending(app).phase == Phase::Offering);
    settle(&mut w);
    assert!(shows(&w, "Anonymous: this computer's name is not sent."), "{:?}", painted(&w));
    assert!(Home::at(&home_dir).unwrap().list().unwrap()[0].anonymous);
}

/// History shows old entries, kept by 0.4.0, with a dash where nothing was
/// kept, and Show files says so when the folder is gone.
#[test]
fn history_says_what_it_does_not_know_and_what_is_gone() {
    let tmp = tempfile::tempdir().unwrap();
    let home_dir = tmp.path().join("home");
    let home = Home::at(&home_dir).unwrap();
    let gone = tmp.path().join("deleted");
    let entry = |name: &str, role, dest: Option<std::path::PathBuf>| carrick_core::running::Finished {
        role,
        name: name.into(),
        files: 10,
        bytes: 2_000_000,
        moved: 2_000_000,
        started: 1_797_390_000,
        ended: 1_797_390_100,
        dest,
        receivers: 2,
        direct: Some(false),
        sources: Vec::new(),
        with: None,
        address: None,
        peak: None,
        interruptions: None,
    };
    home.remember(entry("old-send", Way::Send, None));
    home.remember(entry("gone-receive", Way::Receive, Some(gone.clone())));
    let mut w = window(&home_dir, offline());
    w.set_size(egui::vec2(1200.0, 900.0));
    tab(&mut w, "History");
    for text in ["1 min 40 s", "Relay", "2 got everything", "19.5 KiB/s · —", "—"] {
        assert!(shows(&w, text), "{text}: {:?}", painted(&w));
    }
    // A peak measured under the average (whole seconds make a short copy's
    // average look higher) is shown as the average, never below it.
    let mut quick = entry("quick", Way::Receive, None);
    quick.peak = Some(10_000);
    let other = tmp.path().join("other-home");
    Home::at(&other).unwrap().remember(quick);
    let mut q = window(&other, offline());
    q.set_size(egui::vec2(1200.0, 900.0));
    tab(&mut q, "History");
    assert!(shows(&q, "19.5 KiB/s · 19.5 KiB/s"), "{:?}", painted(&q));
    // The newest first: the receive, whose folder was deleted.
    w.query_all_by_label("Show files").next().unwrap().click();
    settle(&mut w);
    assert_eq!(w.state().opened, None);
    assert!(shows(&w, &format!("This folder no longer exists: {}", gone.display())), "{:?}", painted(&w));
    // The send from 0.4.0 did not keep where its files were.
    w.query_all_by_label("Show files").nth(1).unwrap().click();
    settle(&mut w);
    assert!(shows(&w, "Carrick 0.4.0 did not keep where these files were."), "{:?}", painted(&w));
    assert!(!shows(&w, "This folder no longer exists"), "only the last one is said");
}

/// A second send while one is on offer waits in line, and "Send this first"
/// lets it go ahead: the first one pauses, and carries on when it is stopped.
#[test]
fn a_second_send_waits_in_line_and_can_go_first() {
    let tmp = tempfile::tempdir().unwrap();
    let first = sample_tree(&tmp.path().join("a"));
    let second = tmp.path().join("b/notes.txt");
    std::fs::create_dir_all(second.parent().unwrap()).unwrap();
    std::fs::write(&second, "hola").unwrap();
    let mut w = window(&tmp.path().join("home"), offline());
    drop_on(&mut w, &[first]);
    w.state_mut().send.ticket = true;
    button(&mut w, "Start sending");
    wait(&mut w, "the first ticket", |app| sending(app).ticket.is_some());

    drop_on(&mut w, &[second]);
    button(&mut w, "Start sending");
    wait(&mut w, "the second send to be in line", |app| sending(app).phase == Phase::Queued);
    assert!(shows(&w, "In line: it starts by itself"), "{:?}", painted(&w));
    assert!(sending(w.state()).ticket.is_none(), "a send in line has no ticket yet");

    tab(&mut w, "Transfers");
    // Two cards, the first with its code and its terminal command: a taller
    // window shows both whole.
    w.set_size(egui::vec2(1000.0, 1100.0));
    assert!(shows(&w, "In line: it starts by itself"));
    button(&mut w, "Send this first");
    let phase = |app: &carrick_gui::App, i: usize| app.jobs[i].view.lock().unwrap().phase.clone();
    wait(&mut w, "the second to go and the first to pause", |app| phase(app, 0) == Phase::Offering && phase(app, 1) == Phase::Paused);
    assert!(shows(&w, "Paused: another send goes first."));

    // Stopping the one in front lets the paused one carry on.
    w.state().jobs[0].stop();
    wait(&mut w, "the first to carry on", |app| phase(app, 1) == Phase::Offering);
    w.state().jobs[1].stop();
    wait(&mut w, "the first to stop", |app| phase(app, 1).is_over());
}

/// Pause stops a send for now and keeps its card, with Resume; Resume offers
/// it again with the same code; Cancel asks first, then forgets it.
#[test]
fn a_send_can_be_paused_resumed_and_cancelled() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let home_dir = tmp.path().join("home");
    let mut sender = window(&home_dir, offline());
    drop_on(&mut sender, &[source]);
    button(&mut sender, "Start sending");
    wait(&mut sender, "the code", |app| sending(app).code.is_some());
    let code = sending(sender.state()).code.unwrap();

    // Paused: the card stays under Now, with Resume, and not twice as interrupted.
    button(&mut sender, "⏸ Pause");
    wait(&mut sender, "the send to pause", |app| sending(app).phase == Phase::Stopped);
    sender.state_mut().scan();
    settle(&mut sender);
    assert!(shows(&sender, "⏸ Paused"), "{:?}", painted(&sender));
    assert!(sender.state().unfinished.is_empty(), "a paused send is also listed as interrupted");
    assert!(!shows(&sender, "Interrupted"));
    assert_eq!(sender.state().jobs.len(), 1);

    // Resumed: on offer again, with the same code, in the same card.
    button(&mut sender, "▶ Resume");
    wait(&mut sender, "the send to be on offer again", |app| sending(app).phase == Phase::Offering);
    assert_eq!(sending(sender.state()).code.as_deref(), Some(code.as_str()));
    assert_eq!(sender.state().jobs.len(), 1, "the resumed send is a second card");
    assert!(sender.state().unfinished.is_empty(), "a transfer running here is listed as interrupted");
    assert!(sender.state().elsewhere.is_empty(), "a transfer this window runs is listed as running elsewhere");

    // Cancel asks first; Keep it leaves it running.
    button(&mut sender, "Cancel");
    assert!(shows(&sender, "Cancel it?"));
    button(&mut sender, "Keep it");
    assert!(!shows(&sender, "Cancel it?"));
    assert_eq!(sending(sender.state()).phase, Phase::Offering);

    // Cancelled: it stops, its record goes, and so does its card.
    button(&mut sender, "Cancel");
    button(&mut sender, "Cancel it");
    wait(&mut sender, "the card to go", |app| app.jobs.is_empty());
    let home = Home::at(&home_dir).unwrap();
    assert!(home.list().unwrap().is_empty(), "a cancelled send is still recorded");
    assert!(shows(&sender, "Nothing is being copied right now."));
}

/// Pausing on the receiving side (Johan, 2026-12-13): the sender is told at
/// once and where, its clock stops, and Resume on the receiver carries on
/// to the end from there.
#[test]
fn a_receive_paused_on_its_side_is_told_and_resumes() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source/video.bin");
    fill(&source, 192 * 1024 * 1024, 9);
    let dest = tmp.path().join("dest");
    std::fs::create_dir_all(&dest).unwrap();
    let mut sender = window(&tmp.path().join("home-a"), offline());
    let mut receiver = window(&tmp.path().join("home-b"), offline());
    drop_on(&mut sender, std::slice::from_ref(&source));
    button(&mut sender, "Start sending");
    wait(&mut sender, "the code", |app| sending(app).code.is_some());
    let code = sending(sender.state()).code.unwrap();
    tab(&mut receiver, "Receive");
    type_into(&mut receiver, "Code", &code);
    type_into(&mut receiver, "Save to", &dest.display().to_string());
    button(&mut receiver, "Start receiving");
    wait_both(&mut sender, &mut receiver, "some of it to arrive", |_, b| {
        let v = receiving(b);
        v.have > 8 * 1024 * 1024 || v.phase.is_over()
    });
    if receiving(receiver.state()).phase.is_over() {
        return; // Too fast to pause half way on this machine.
    }

    button(&mut receiver, "⏸ Pause");
    wait_both(&mut sender, &mut receiver, "the sender to be told", |a, b| {
        receiving(b).phase == Phase::Stopped && sending(a).receivers.iter().any(|r| r.paused)
    });
    let told = sending(sender.state()).receivers[0].clone();
    assert!(told.have > 8 * 1024 * 1024, "told it paused at {}", told.have);
    assert!(shows(&sender, "paused there at"), "{:?}", painted(&sender));
    assert!(shows(&sender, "The receiver paused the copy on their side"), "{:?}", painted(&sender));
    assert!(!shows(&sender, "left"), "the sender still counts down: {:?}", painted(&sender));

    // Resume on the receiver: it carries on, and the sender sees it back.
    button(&mut receiver, "▶ Resume");
    assert!(receiver.state().problem.is_none(), "{:?}", receiver.state().problem);
    wait_both(&mut sender, &mut receiver, "the copy to go on", |_, b| !receiving(b).phase.is_over());
    wait_both(&mut sender, &mut receiver, "the copy to end", |_, b| receiving(b).phase.is_over());
    assert_eq!(receiving(receiver.state()).phase, Phase::Done, "{:?}", receiving(receiver.state()));
    assert_eq!(std::fs::read(&source).unwrap(), std::fs::read(dest.join("video.bin")).unwrap());
    wait_both(&mut receiver, &mut sender, "the sender to see it arrive", |_, a| sending(a).receivers.iter().any(|r| r.done && !r.paused));
}

/// Closing the window while something is copying asks first, and a send
/// nobody is copying is told as an offer; Pause and close leaves it
/// resumable, and the window closes.
#[test]
fn closing_while_copying_asks_first() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let home_dir = tmp.path().join("home");
    let mut w = window(&home_dir, offline());
    // Nothing running: it closes without a question.
    close(&mut w);
    assert!(!w.state().asking_to_close);
    assert!(!cancelled_close(&w));

    drop_on(&mut w, &[source]);
    button(&mut w, "Start sending");
    wait(&mut w, "the code", |app| sending(app).code.is_some());
    close(&mut w);
    assert!(cancelled_close(&w), "the window closed with a send running");
    settle(&mut w);
    assert!(w.state().asking_to_close);
    // Nobody is copying it: an offer, not a transfer running.
    assert!(shows(&w, "1 send is still on offer"), "{:?}", painted(&w));
    assert!(shows(&w, "Stop offering and close"), "{:?}", painted(&w));
    assert!(!shows(&w, "still running"), "{:?}", painted(&w));
    button(&mut w, "Don't close");
    assert!(!w.state().asking_to_close);
    assert_eq!(sending(w.state()).phase, Phase::Offering, "Don't close stopped the send");

    // Someone copying it: a transfer running, paused on closing.
    w.state().jobs[0].view.lock().unwrap().receivers.push(carrick_gui::job::Receiver {
        id: "r1".into(),
        have: 1,
        total: 10,
        done: false,
        connected: true,
        paused: false,
        route: None,
        why: None,
    });
    close(&mut w);
    settle(&mut w);
    assert!(shows(&w, "1 transfer is still running"), "{:?}", painted(&w));
    button(&mut w, "Pause and close");
    wait(&mut w, "the send to pause", |app| sending(app).phase == Phase::Stopped);
    // Resumable: the next window finds it, and says so.
    let next = window(&home_dir, offline());
    assert_eq!(next.state().interrupted, Some(1));
}

/// With Carrick's icon next to the clock, keeping on copying hides the
/// window instead of minimizing it, the transfer carries on, and the icon
/// brings it back. Quitting from the icon pauses what runs, resumable.
#[test]
fn with_the_icon_next_to_the_clock_the_window_hides_and_comes_back() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let home_dir = tmp.path().join("home");
    let mut w = window(&home_dir, offline());
    w.state_mut().tray = true;
    drop_on(&mut w, &[source]);
    button(&mut w, "Start sending");
    wait(&mut w, "the code", |app| sending(app).code.is_some());
    close(&mut w);
    settle(&mut w);
    assert!(!shows(&w, "Keep offering, minimized"));
    w.get_by_label("Keep offering in the background").click();
    w.step();
    assert!(sent(&w, |c| matches!(c, egui::ViewportCommand::Visible(false))), "the window did not hide");
    assert!(w.state().hidden);
    assert_eq!(sending(w.state()).phase, Phase::Offering, "hiding stopped the send");

    let ctx = w.ctx.clone();
    w.state_mut().bring_back(&ctx);
    w.step();
    assert!(sent(&w, |c| matches!(c, egui::ViewportCommand::Visible(true))), "the window did not come back");
    assert!(!w.state().hidden);

    w.state_mut().quit(&ctx);
    wait(&mut w, "the send to pause", |app| sending(app).phase == Phase::Stopped);
    let next = window(&home_dir, offline());
    assert_eq!(next.state().interrupted, Some(1));
}

/// Whether the window asked the system for something in its last frame.
fn sent(w: &Window, what: impl Fn(&egui::ViewportCommand) -> bool) -> bool {
    w.output().viewport_output.get(&egui::ViewportId::ROOT).is_some_and(|v| v.commands.iter().any(what))
}

/// Settings are kept between runs. Resuming by itself picks up what was
/// interrupted as soon as the window opens, with no notice to answer; not
/// asking before closing pauses what runs and closes.
#[test]
fn settings_are_kept_and_change_what_the_window_does() {
    let tmp = tempfile::tempdir().unwrap();
    let home_dir = tmp.path().join("home");
    let mut w = window(&home_dir, offline());
    tab(&mut w, "Settings");
    // Settings opens on General: the look, and nothing about the system here.
    assert!(shows(&w, "Appearance"));
    assert!(!shows(&w, "Start with"), "tests must not offer to change the system");
    tab(&mut w, "Settings: History");
    assert!(shows(&w, "Transfers shown in History"));
    assert_eq!(w.state().prefs.history_shows, 3);
    tab(&mut w, "Settings: Transfers");
    assert!(shows(&w, "Resume interrupted transfers by themselves"));
    tick(&mut w, "Resume interrupted transfers by themselves");
    tick(&mut w, "Ask before closing while something is copying");
    tick(&mut w, "Open the folder when a receive finishes");
    let chosen = w.state().prefs;
    assert!(chosen.resume_by_itself && !chosen.ask_before_closing && chosen.open_when_received);

    // A receive left half way, found by the next window: resumed at once.
    let home = Home::at(&home_dir).unwrap();
    let mut record = receive_record("0123456789", "holiday-videos-2026", &tmp.path().join("dest"));
    home.save(&mut record).unwrap();
    let mut next = window(&home_dir, offline());
    settle(&mut next);
    assert_eq!(next.state().prefs, chosen, "the settings were not kept");
    assert_eq!(next.state().interrupted, None, "resumed by itself, yet a notice asks");
    assert_eq!(next.state().jobs.len(), 1, "the interrupted receive was not resumed");

    // Closing without asking: what runs is paused, and nothing asks.
    let source = sample_tree(&tmp.path().join("source"));
    drop_on(&mut next, &[source]);
    button(&mut next, "Start sending");
    wait(&mut next, "the code", |app| sending(app).code.is_some());
    close(&mut next);
    settle(&mut next);
    assert!(!next.state().asking_to_close);
    wait(&mut next, "the send to pause", |app| sending(app).phase == Phase::Stopped);
}

/// Relay reports are off until the person turns them on, and a transfer with
/// one offers to save it; where it went is said on its card.
#[test]
fn relay_reports_are_off_until_chosen_and_can_be_saved() {
    let tmp = tempfile::tempdir().unwrap();
    let home_dir = tmp.path().join("home");
    let home = Home::at(&home_dir).unwrap();
    let mut w = window(&home_dir, offline());
    assert!(!carrick_core::report::enabled(&home));
    tab(&mut w, "Settings");
    tab(&mut w, "Settings: Transfers");
    assert!(shows(&w, "Carrick does not send it to anyone"));
    tick(&mut w, carrick_gui::app::KEEP_REPORTS);
    assert!(carrick_core::report::enabled(&home));
    tick(&mut w, carrick_gui::app::KEEP_REPORTS);
    assert!(!carrick_core::report::enabled(&home));

    tab(&mut w, "Transfers");
    drop_on(&mut w, &[sample_tree(&tmp.path().join("source"))]);
    button(&mut w, "Start sending");
    wait(&mut w, "the code", |app| sending(app).code.is_some());
    assert!(!shows(&w, "Save report"), "nothing to save yet");
    let report = tmp.path().join("report.txt");
    std::fs::write(&report, "why").unwrap();
    let view = w.state().jobs[0].view.clone();
    view.lock().unwrap().reports.push(report);
    settle(&mut w);
    assert!(shows(&w, "It was not sent to anyone."));
    assert!(w.query_by_role_and_label(Role::Button, carrick_gui::app::SAVE_REPORT).is_some());
    // The system's dialog is not opened here: what follows it is.
    let to = tmp.path().join("to-share.txt");
    w.state_mut().save_report_of(&view, &to);
    settle(&mut w);
    assert_eq!(std::fs::read_to_string(&to).unwrap(), "why");
    assert!(shows(&w, "Report saved:"));
}

/// How much a receiver has is never written over the tag of its route,
/// however narrow the card (seen on 2026-12-21 with "through a relay").
#[test]
fn how_much_a_receiver_has_is_not_written_over_its_route() {
    let tmp = tempfile::tempdir().unwrap();
    let mut w = window(&tmp.path().join("home"), offline());
    drop_on(&mut w, &[sample_tree(&tmp.path().join("source"))]);
    button(&mut w, "Start sending");
    wait(&mut w, "the code", |app| sending(app).code.is_some());
    {
        let view = w.state().jobs[0].view.clone();
        let mut view = view.lock().unwrap();
        let now = std::time::Instant::now();
        let receiver = "28279b070d".to_string();
        view.apply(Event::ReceiverJoined { receiver: receiver.clone() }, now);
        view.apply(Event::ReceiverRoute { receiver: receiver.clone(), route: Route::Relay }, now);
        view.apply(Event::ReceiverProgress { receiver, have: 22_963_814, total: 1_352_914_698 }, now);
    }
    for width in [400.0, 560.0, 780.0, 816.0, 900.0, 1000.0, 1400.0] {
        w.set_size(egui::vec2(width, 1400.0));
        settle(&mut w);
        let tag = w.get_by_label("through a relay").rect();
        let amount = w.get_by_label_contains(" of 1.26 GiB").rect();
        assert!(!tag.intersects(amount), "at {width}: {tag:?} and {amount:?}");
    }
}

/// A long name from a long folder stays in the left column: Remove is still
/// there, and the column does not grow over "Now".
#[test]
fn a_long_name_to_send_does_not_push_now_away() {
    let tmp = tempfile::tempdir().unwrap();
    let deep = tmp.path().join("videos").join("LMMM").join("VIDEOS-2026").join("HOU#60_12-12-2026 to 12-13-2026");
    std::fs::create_dir_all(&deep).unwrap();
    let long = deep.join("Camera30_HOU60_HOU60_20261212035000_20261212040959_88621.mp4");
    std::fs::write(&long, b"x").unwrap();
    let mut w = window(&tmp.path().join("home"), offline());
    let before = w.get_by_role_and_label(Role::Button, "Choose in PC…").rect();
    drop_on(&mut w, &[long]);
    let remove = w.get_by_role_and_label(Role::Button, "Remove").rect();
    let after = w.get_by_role_and_label(Role::Button, "Choose in PC…").rect();
    // Centred in the column: it would move right if the column grew.
    assert_eq!(before.center().x, after.center().x, "the left column grew");
    // The window is 1000 wide and the columns share it: Remove ends in the left half.
    assert!(remove.max.x < 560.0, "Remove ends at {}", remove.max.x);
}

/// Presses the cross of the window.
fn close(w: &mut Window) {
    w.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
    w.step();
}

/// Whether the window refused to close in its last frame.
fn cancelled_close(w: &Window) -> bool {
    w.output()
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .is_some_and(|v| v.commands.iter().any(|c| matches!(c, egui::ViewportCommand::CancelClose)))
}

/// A receive the terminal runs, seen from the window on the same computer:
/// shown with where it stands, and never offered to continue while it runs.
#[test]
fn a_transfer_running_in_a_terminal_is_shown_and_not_offered_to_continue() {
    let tmp = tempfile::tempdir().unwrap();
    let home_dir = tmp.path().join("home");
    let home = Home::at(&home_dir).unwrap();
    let dest = tmp.path().join("dest");
    let mut record = receive_record("0123456789", "holiday-videos-2026", &dest);
    home.save(&mut record).unwrap();

    // What a terminal holds and writes while it receives.
    let held = home.claim(&record.id).unwrap();
    let gib = 1024 * 1024 * 1024;
    home.write_progress(
        &record.id,
        &Progress {
            program: "carrick".into(),
            stage: Stage::Receiving,
            name: "holiday-videos-2026".into(),
            files: 21,
            have: 3 * gib,
            total: 9 * gib,
            direct: Some(true),
            speed: Some(2.5 * 1024.0 * 1024.0),
            since: Some(now_secs() - 600),
            since_have: 0,
            receivers: Vec::new(),
            updated: now_secs(),
        },
    );

    let mut w = window(&home_dir, offline());
    tab(&mut w, "Transfers");
    assert_eq!(w.state().elsewhere.len(), 1);
    assert!(w.state().unfinished.is_empty(), "a running transfer is listed as unfinished");
    for text in ["Now", "RECEIVING", "holiday-videos-2026", "In a terminal on this computer", "3.00 GiB of 9.00 GiB", "Direct, computer to computer", "Now 2.50 MiB/s"] {
        assert!(shows(&w, text), "{text} is not shown: {:?}", painted(&w));
    }
    assert!(!shows(&w, "Interrupted"));
    assert!(!shows(&w, "was interrupted"), "a running transfer is announced as interrupted");
    assert!(w.query_by_role_and_label(Role::Button, "▶ Resume").is_none(), "Resume offered on a running transfer");
    assert!(w.query_by_role_and_label(Role::Button, "Cancel").is_none());

    // The terminal ends (closed, or cut short): now it is unfinished. The
    // window looks again every second, as it does for real. On Linux a
    // process another test starts at that moment can keep the lock for an
    // instant (a new process holds copies of the open files until it runs
    // its program), so one look right away is not enough.
    drop(held);
    wait(&mut w, "the window to see the terminal gone", |app| app.elsewhere.is_empty());
    assert_eq!(w.state().unfinished.len(), 1);
    assert!(shows(&w, "Interrupted"));
    assert!(w.query_by_role_and_label(Role::Button, "▶ Resume").is_some());
}

/// The record of a receive left half way, as the core writes it.
fn receive_record(id: &str, name: &str, dest: &std::path::Path) -> Record {
    Record {
        id: id.into(),
        role: Way::Receive,
        state: State::Active,
        created: now_secs(),
        updated: 0,
        code: None,
        key: Some("ck1example".into()),
        endpoint_secret: "00".repeat(32),
        auth_key: "00".repeat(32),
        root: None,
        name: name.into(),
        total_bytes: 114 * 1024 * 1024 * 1024,
        files: 123,
        sources: Vec::new(),
        dest: Some(dest.to_path_buf()),
        store: dest.join(format!(".carrick-{id}")),
        relay: None,
        receivers_wanted: None,
        finished_receivers: Vec::new(),
        overwrite: false,
        existing: None,
        saved: vec![0],
        anonymous: false,
        expires_at: None,
        first_copy: false,
        closed: false,
        started: Vec::new(),
        approve: false,
        approved: Vec::new(),
        denied: Vec::new(),
    }
}

#[test]
fn a_mistyped_code_is_explained() {
    let tmp = tempfile::tempdir().unwrap();
    let mut w = window(&tmp.path().join("home"), offline());
    tab(&mut w, "Receive");
    assert!(w.get_by_role_and_label(Role::Button, "Start receiving").accesskit_node().is_disabled());
    type_into(&mut w, "Code", "apple river stone");
    type_into(&mut w, "Save to", &tmp.path().display().to_string());
    button(&mut w, "Start receiving");
    wait(&mut w, "the refusal", |app| receiving(app).phase.is_over());
    assert!(matches!(receiving(w.state()).phase, Phase::Failed(_)));
    assert!(shows(&w, "Failed: a code has 4 words"));
}

/// "Save to" opens with the folder used last time, also in a new window, and
/// offers the last five, newest first; the cross takes one off the list.
#[test]
fn save_to_remembers_the_recent_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let folders: Vec<std::path::PathBuf> = (1..=7).map(|n| tmp.path().join(format!("folder {n}"))).collect();
    let mut w = window(&home, offline());
    tab(&mut w, "Receive");
    for folder in &folders {
        w.state_mut().receive.dest = folder.display().to_string();
        w.state_mut().receive.code = "apple river stone".into();
        settle(&mut w);
        button(&mut w, "Start receiving");
        wait(&mut w, "the refusal", |app| receiving(app).phase.is_over());
        tab(&mut w, "Receive");
    }
    // The same folder again moves to the front instead of repeating.
    w.state_mut().receive.dest = folders[4].display().to_string();
    w.state_mut().receive.code = "apple river stone".into();
    settle(&mut w);
    button(&mut w, "Start receiving");
    wait(&mut w, "the refusal", |app| receiving(app).phase.is_over());

    // A new window, as after closing Carrick or a restart.
    let mut again = window(&home, offline());
    tab(&mut again, "Receive");
    let recent = again.state().receive.recent.clone();
    assert_eq!(recent.len(), 5, "{recent:?}");
    assert_eq!(again.state().receive.dest, folders[4].display().to_string());
    assert_eq!(recent[0], folders[4]);
    assert_eq!(recent[1..], [folders[6].clone(), folders[5].clone(), folders[3].clone(), folders[2].clone()]);

    // Picked from the list.
    button(&mut again, "⏷");
    assert!(shows(&again, "Recent folders"), "{:?}", painted(&again));
    again.get_by_label(&folders[3].display().to_string()).click();
    settle(&mut again);
    assert_eq!(again.state().receive.dest, folders[3].display().to_string());

    // Taken off the list: the first cross is the newest folder's.
    button(&mut again, "⏷");
    again.query_all_by_label("🗙").next().expect("a cross for each folder").click();
    settle(&mut again);
    assert_eq!(again.state().receive.recent.len(), 4);
    assert_eq!(window(&home, offline()).state().receive.recent.len(), 4, "the removal is kept");
}

#[test]
fn dropping_files_on_another_screen_goes_to_send() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("notes.txt");
    std::fs::write(&file, "hola").unwrap();
    let mut w = window(&tmp.path().join("home"), offline());
    // The window's name is in its title bar, not again next to the tabs.
    assert!(painted(&w).iter().all(|t| t != "Carrick"), "{:?}", painted(&w));
    tab(&mut w, "History");
    assert!(shows(&w, "No transfer has ended on this computer yet."));
    drop_on(&mut w, &[file.clone(), file.clone()]);
    assert_eq!(w.state().screen, Screen::Home);
    assert_eq!(w.state().mode, Mode::Send);
    assert_eq!(w.state().send.paths, vec![file], "the same file is listed once");
    button(&mut w, "Remove");
    assert!(w.state().send.paths.is_empty());
}

/// The real thing: a four-word code, found through n0's lookup service.
/// Needs Internet: `cargo test -p carrick-gui --test window -- --ignored`.
#[test]
#[ignore]
fn a_four_word_code_works_over_the_internet() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let dest = tmp.path().join("dest");
    std::fs::create_dir_all(&dest).unwrap();
    let net = NetOptions::default();
    let mut sender = window(&tmp.path().join("home-a"), net.clone());
    let mut receiver = window(&tmp.path().join("home-b"), net);

    drop_on(&mut sender, &[source]);
    button(&mut sender, "Start sending");
    wait(&mut sender, "the code", |app| sending(app).code.is_some());
    let code = copy_with(&mut sender, carrick_gui::app::COPY_CODE);
    assert_eq!(code.split('-').count(), 4, "{code}");
    assert!(shows(&sender, &code));

    tab(&mut receiver, "Receive");
    type_into(&mut receiver, "Code", &code);
    type_into(&mut receiver, "Save to", &dest.display().to_string());
    button(&mut receiver, "Start receiving");
    wait_both(&mut sender, &mut receiver, "the files to arrive", |_, b| receiving(b).phase.is_over());
    let view = receiving(receiver.state());
    assert_eq!(view.phase, Phase::Done, "{view:?}");
    assert_eq!(snapshot(&tmp.path().join("source")), snapshot(&dest));
    println!("route seen by the receiver: {:?}", view.route);

    wait_both(&mut receiver, &mut sender, "the sender to see it arrive", |_, a| {
        sending(a).receivers.iter().any(|r| r.done)
    });
    println!("route seen by the sender: {:?}", sending(sender.state()).receivers[0].route);
    tab(&mut sender, "Transfers");
    button(&mut sender, "Stop offering");
    wait(&mut sender, "the send to stop", |app| sending(app).phase == Phase::Stopped);
}

#[test]
fn an_unfinished_transfer_with_a_long_name_fits_and_can_be_forgotten() {
    let tmp = tempfile::tempdir().unwrap();
    let home_dir = tmp.path().join("home");
    let home = Home::at(&home_dir).unwrap();
    let dest = tmp.path().join("dest");
    let store = dest.join(".carrick-0123456789");
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(dest.join("already-here.bin"), b"a file that arrived whole").unwrap();
    let long = "Camera 59_EA15_EA15_20261121150959_20261121153144_6580762 and more words that cannot fit in one line.mp4";
    let mut record = Record {
        id: "0123456789".into(),
        role: Way::Receive,
        state: State::Active,
        created: now_secs(),
        updated: 0,
        code: None,
        key: Some("ck1example".into()),
        endpoint_secret: "00".repeat(32),
        auth_key: "00".repeat(32),
        root: None,
        name: long.into(),
        total_bytes: 114 * 1024 * 1024 * 1024,
        files: 123,
        sources: Vec::new(),
        dest: Some(dest.clone()),
        store: store.clone(),
        relay: None,
        receivers_wanted: None,
        finished_receivers: Vec::new(),
        overwrite: false,
        existing: None,
        saved: vec![0],
        anonymous: false,
        expires_at: None,
        first_copy: false,
        closed: false,
        started: Vec::new(),
        approve: false,
        approved: Vec::new(),
        denied: Vec::new(),
    };
    home.save(&mut record).unwrap();

    // Found when the window opens: said at once, above everything.
    let mut w = window(&home_dir, offline());
    settle(&mut w);
    assert_eq!(w.state().interrupted, Some(1));
    assert!(shows(&w, "1 transfer was interrupted"), "{:?}", painted(&w));
    assert!(shows(&w, "Interrupted"));
    button(&mut w, "Not now");
    assert!(!shows(&w, "1 transfer was interrupted"));
    assert!(shows(&w, "Interrupted"), "Not now took it off the list");
    // Nothing of the card goes past the window: the name is cut short.
    let width = 1000.0;
    for name in ["▶ Resume", "Cancel"] {
        let right = w.get_by_role_and_label(Role::Button, name).rect().right();
        assert!(right <= width, "{name} ends at {right}, past the window ({width})");
    }

    // Cancel asks first; Keep it leaves it as it was.
    button(&mut w, "Cancel");
    assert!(shows(&w, "Cancel it?"));
    button(&mut w, "Keep it");
    assert!(!shows(&w, "Cancel it?"));
    assert!(home.load("0123456789").unwrap().is_some());

    // Cancelled: the record and the loose pieces go; what had arrived
    // whole stays in the destination.
    button(&mut w, "Cancel");
    button(&mut w, "Cancel it");
    assert!(home.load("0123456789").unwrap().is_none());
    assert!(!store.exists(), "the pieces were not deleted");
    assert!(dest.join("already-here.bin").exists(), "a finished file was deleted");
    assert!(!shows(&w, "Interrupted"));
}

#[test]
fn the_window_asks_about_files_that_already_exist() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let dest = tmp.path().join("dest");
    // A different file where one of the incoming ones goes.
    std::fs::create_dir_all(dest.join("photos")).unwrap();
    std::fs::write(dest.join("photos/big.bin"), b"a different file that must stay").unwrap();
    let mut sender = window(&tmp.path().join("home-a"), offline());
    let mut receiver = window(&tmp.path().join("home-b"), offline());

    drop_on(&mut sender, std::slice::from_ref(&source));
    sender.state_mut().send.ticket = true;
    button(&mut sender, "Start sending");
    wait(&mut sender, "the ticket", |app| sending(app).ticket.is_some());
    let ticket = copy_with(&mut sender, carrick_gui::app::COPY_LONG_CODE);

    tab(&mut receiver, "Receive");
    assert!(shows(&receiver, "If a file already exists:"));
    assert!(shows(&receiver, "Ask me"), "asking is the default");
    type_into(&mut receiver, "Code", &ticket);
    type_into(&mut receiver, "Save to", &dest.display().to_string());
    button(&mut receiver, "Start receiving");
    wait_both(&mut sender, &mut receiver, "the question", |_, b| receiving(b).asking.is_some());
    assert!(shows(&receiver, "1 file already exists here with different content"), "{:?}", painted(&receiver));
    assert!(shows(&receiver, "The copy waits until you choose."));

    button(&mut receiver, "Skip them");
    wait_both(&mut sender, &mut receiver, "the files to arrive", |_, b| receiving(b).phase.is_over());
    let view = receiving(receiver.state());
    assert_eq!(view.phase, Phase::Done, "{view:?}");
    assert!(view.asking.is_none());
    assert_eq!(std::fs::read(dest.join("photos/big.bin")).unwrap(), b"a different file that must stay");
    assert_eq!(std::fs::read(dest.join("photos/nested/other.bin")).unwrap(), std::fs::read(source.join("nested/other.bin")).unwrap());
}

#[test]
fn light_or_dark_is_remembered_and_about_shows_the_licence() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let mut w = window(&home, offline());
    settle(&mut w);
    // The look is chosen in Settings, under Appearance.
    tab(&mut w, "Settings");
    for (theme, word) in [(egui::ThemePreference::Light, "light"), (egui::ThemePreference::Dark, "dark")] {
        let text = if theme == egui::ThemePreference::Light { "Light" } else { "Dark" };
        w.get_by_label(&format!("{} {text}", theme.icon())).click_accesskit();
        settle(&mut w);
        assert_eq!(w.ctx.options(|o| o.theme_preference), theme);
        assert_eq!(std::fs::read_to_string(home.join("carrick-gui.theme")).unwrap(), word);
    }
    // A new window starts as the last one was left.
    let mut again = window(&home, offline());
    settle(&mut again);
    assert_eq!(again.ctx.options(|o| o.theme_preference), egui::ThemePreference::Dark);

    // About is the last tab of Settings; a tall window shows all of it.
    again.set_size(egui::vec2(640.0, 2600.0));
    tab(&mut again, "Settings");
    tab(&mut again, "Settings: About");
    assert!(shows(&again, &format!("Version {}", carrick_core::VERSION)));
    assert!(shows(&again, "licensed under the MIT licence or the Apache License 2.0"), "{:?}", painted(&again));
    // The copy of the Microsoft Store does not point at GitHub.
    assert_eq!(shows(&again, "github.com/johan-socarras/Carrick"), cfg!(not(feature = "store")));
    assert_eq!(painted(&again).iter().any(|t| t.contains("GitHub")), cfg!(not(feature = "store")), "{:?}", painted(&again));
    assert!(shows(&again, "THIRD-PARTY-LICENSES.txt"));
    assert!(shows(&again, "EFF Large Wordlist for Passphrases"));
    assert!(shows(&again, "CC BY 3.0 US"));

    // The links ask the system to open them (eframe's "links" feature then
    // hands the address to the browser; without it a click did nothing).
    for (label, url) in [
        ("eff.org/dice", "https://www.eff.org/dice"),
        ("CC BY 3.0 US", "https://creativecommons.org/licenses/by/3.0/us/"),
        #[cfg(not(feature = "store"))]
        ("github.com/johan-socarras/Carrick", "https://github.com/johan-socarras/Carrick"),
    ] {
        again.get_by_label(label).click();
        again.step();
        let opened: Vec<String> = again
            .output()
            .platform_output
            .commands
            .iter()
            .filter_map(|c| match c {
                egui::OutputCommand::OpenUrl(open) => Some(open.url.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(opened, [url], "clicking {label}");
    }
}
#[cfg(not(feature = "store"))]
#[test]
fn a_new_version_is_only_announced_until_the_person_chooses() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("home");
    let mut w = window(&path, offline());
    // Looking by itself off, so the test asks no one; then as if one was found.
    let home = Home::at(&path).unwrap();
    carrick_core::update::set_enabled(&home, false).unwrap();
    let mut updater = carrick_gui::updater::Updater::new(&home);
    updater.pretend_found("9.9.9", true);
    w.state_mut().updater = Some(updater);
    settle(&mut w);

    // The notice under the tabs: Update now or Later, and nothing downloaded.
    assert!(shows(&w, "Carrick 9.9.9 is out."), "{:?}", painted(&w));
    assert!(shows(&w, "Update now"));
    assert!(!home.root().join("updates").exists(), "nothing is downloaded before the person chooses");
    // Updates have a tab of their own in Settings.
    w.set_size(egui::vec2(640.0, 2600.0));
    tab(&mut w, "Settings");
    tab(&mut w, "Settings: Updates");
    assert!(shows(&w, "Look for new versions"), "{:?}", painted(&w));
    assert!(shows(&w, "Update now downloads it"), "{:?}", painted(&w));
    // Installing by itself is offered where this copy can install, and off
    // until the person turns it on.
    assert_eq!(shows(&w, "Install new versions by themselves"), carrick_core::update::can_install());
    assert!(!carrick_core::update::installs_by_itself(&home));
    if carrick_core::update::can_install() {
        tick(&mut w, "Install new versions by themselves");
        assert!(carrick_core::update::installs_by_itself(&home), "the choice was not saved");
        assert!(w.state().updater.as_ref().unwrap().by_itself);
        tick(&mut w, "Install new versions by themselves");
        assert!(!carrick_core::update::installs_by_itself(&home));
    }
    // No earlier version is kept yet: no Go back.
    assert!(!painted(&w).iter().any(|t| t.starts_with("Go back")));

    // Later hides the notice; Settings still offers it.
    button(&mut w, "Later");
    let texts = painted(&w);
    assert!(!texts.iter().any(|t| t == "Later" || t == "Carrick 9.9.9 is out" || t == "Carrick 9.9.9 is out."), "{texts:?}");
    assert!(shows(&w, "Update now downloads it"));

    // A copy that cannot install it shows where to get it instead.
    let mut updater = carrick_gui::updater::Updater::new(&home);
    updater.pretend_found("9.9.9", false);
    w.state_mut().updater = Some(updater);
    settle(&mut w);
    assert!(shows(&w, "Get it"));
    assert!(shows(&w, "This copy cannot install it by itself"));
}


#[test]
fn choose_in_pc_picks_files_and_folders_together() {
    // The same in lines, as in Windows, and in icons, as in Ubuntu.
    for look in [Look::Windows, Look::Ubuntu] {
        picks_files_and_folders_together(look);
    }
}

fn picks_files_and_folders_together(look: Look) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("pc");
    std::fs::create_dir_all(root.join("Store reports/old")).unwrap();
    std::fs::write(root.join("Store reports/week 49.pdf"), b"report").unwrap();
    std::fs::write(root.join("inventory.xlsx"), b"numbers").unwrap();
    let mut w = window(&tmp.path().join("home"), offline());

    // One button opens Carrick's own browser.
    assert!(shows(&w, "Choose in PC…"));
    button(&mut w, "Choose in PC…");
    assert!(w.state().browser.is_some());
    // Shown on a folder of the test, not on this computer's Desktop.
    w.state_mut().browser = Some(browser_as(look, &root));
    settle(&mut w);
    assert!(shows(&w, "Choose what to send"));
    assert!(shows(&w, "inventory.xlsx"));

    // Add to send with nothing selected says why nothing happens.
    mouse_press(&mut w, "Add to send");
    assert!(w.state().browser.is_some());
    assert!(shows(&w, "Please select files or folders first."), "{:?}", painted(&w));

    // Into a folder with a double click, as in File Explorer, and back up.
    // The click before it does not leave the folder selected.
    double_click(&mut w, "Store reports");
    assert_eq!(w.state().browser.as_ref().unwrap().cwd(), root.join("Store reports"));
    assert!(w.state().browser.as_ref().unwrap().chosen().is_empty());
    assert!(shows(&w, "week 49.pdf"));
    button(&mut w, "Up one folder");
    assert_eq!(w.state().browser.as_ref().unwrap().cwd(), root);

    // Clicks select as in File Explorer: one alone, Ctrl adds, Shift a range.
    let ctrl = egui::Modifiers::COMMAND;
    line_click(&mut w, "inventory.xlsx", egui::Modifiers::NONE);
    assert_eq!(w.state().browser.as_ref().unwrap().chosen(), vec![root.join("inventory.xlsx")]);
    line_click(&mut w, "Store reports", egui::Modifiers::NONE);
    assert_eq!(w.state().browser.as_ref().unwrap().chosen(), vec![root.join("Store reports")]);
    line_click(&mut w, "inventory.xlsx", ctrl);
    assert!(shows(&w, "2 selected — 1 file, 1 folder"));
    line_click(&mut w, "inventory.xlsx", ctrl);
    assert_eq!(w.state().browser.as_ref().unwrap().chosen(), vec![root.join("Store reports")]);
    // Shift selects from the line clicked before to this one.
    line_click(&mut w, "Store reports", egui::Modifiers::NONE);
    line_click(&mut w, "inventory.xlsx", egui::Modifiers::SHIFT);
    // A folder and a file selected together go to the send list.
    assert!(shows(&w, "2 selected — 1 file, 1 folder"));
    button(&mut w, "Add to send");
    assert!(w.state().browser.is_none());
    assert_eq!(w.state().send.paths, vec![root.join("Store reports"), root.join("inventory.xlsx")]);

    // Next time it opens where it was; Cancel adds nothing.
    button(&mut w, "Choose in PC…");
    assert_eq!(w.state().browser.as_ref().unwrap().cwd(), root);
    button(&mut w, "Cancel");
    assert!(w.state().browser.is_none());
    assert_eq!(w.state().send.paths.len(), 2);
}

/// Carrick's browser on `dir`, in the look of one system. What it deletes
/// goes to a folder of the test, not to the bin of this computer.
fn browser_as(look: Look, dir: &Path) -> Browser {
    let mut browser = Browser::new(Some(dir.to_path_buf()));
    browser.look = look;
    browser.to_bin = |paths| {
        for path in paths {
            let bin = path.parent().unwrap().parent().unwrap().join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::rename(path, bin.join(path.file_name().unwrap())).unwrap();
        }
        Ok(())
    };
    browser
}

fn chosen(w: &Window) -> Vec<PathBuf> {
    w.state().browser.as_ref().unwrap().chosen()
}

/// Right click on a line of the browser.
fn right_click(w: &mut Window, name: &str) {
    w.get_by_role_and_label(egui::Role::ListItem, name).click_secondary();
    settle(w);
}

/// Types a name in the question on screen, over the one it offers.
fn answer(w: &mut Window, name: &str, yes: &str) {
    let field = w.get_all_by_role(egui::Role::TextInput).last().unwrap();
    field.type_text(name);
    settle(w);
    // The last button with these words is the one of the question.
    w.get_all_by_role_and_label(egui::Role::Button, yes).last().unwrap().click_accesskit();
    settle(w);
}

fn wait_for_the_bin(w: &mut Window) {
    wait(w, "the bin", |app| !app.browser.as_ref().unwrap().is_moving());
}

#[test]
fn the_browser_makes_folders_renames_and_deletes_as_in_windows() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("pc");
    std::fs::create_dir_all(root.join("Scans/2025")).unwrap();
    std::fs::write(root.join("a.txt"), b"a").unwrap();
    std::fs::write(root.join("b.txt"), b"b").unwrap();
    let mut w = window(&tmp.path().join("home"), offline());
    w.state_mut().browser = Some(browser_as(Look::Windows, &root));
    settle(&mut w);

    // A new folder; a name already taken is refused and nothing is lost.
    button(&mut w, "New folder");
    answer(&mut w, "Scans", "Create");
    assert!(shows(&w, "There is already something with that name here."), "{:?}", painted(&w));
    answer(&mut w, "Reports", "Create");
    assert!(root.join("Reports").is_dir());
    assert!(shows(&w, "Reports"));

    // Renaming keeps the ending of a file and what was ticked, and never
    // writes over another file.
    line_click(&mut w, "a.txt", egui::Modifiers::NONE);
    button(&mut w, "Rename");
    answer(&mut w, "b", "Rename");
    assert!(shows(&w, "There is already something with that name here."), "{:?}", painted(&w));
    assert_eq!(std::fs::read(root.join("b.txt")).unwrap(), b"b");
    answer(&mut w, "a/b", "Rename");
    assert!(shows(&w, "That name cannot be used."), "{:?}", painted(&w));
    answer(&mut w, "notes", "Rename");
    assert!(root.join("notes.txt").is_file() && !root.join("a.txt").exists());
    assert_eq!(chosen(&w), vec![root.join("notes.txt")]);

    // Deleting asks first. Escape leaves the question, not the browser.
    line_click(&mut w, "Scans", egui::Modifiers::COMMAND);
    button(&mut w, "Delete");
    assert!(shows(&w, "Move 2 items to the Recycle Bin?"), "{:?}", painted(&w));
    w.key_press(egui::Key::Escape);
    settle(&mut w);
    assert!(!shows(&w, "Move 2 items"));
    assert!(w.state().browser.is_some());
    assert!(root.join("Scans").is_dir() && root.join("notes.txt").is_file());
    button(&mut w, "Delete");
    button(&mut w, "Move");
    wait_for_the_bin(&mut w);
    assert!(!root.join("Scans").exists() && !root.join("notes.txt").exists());
    assert!(tmp.path().join("bin/Scans/2025").is_dir());
    assert!(chosen(&w).is_empty(), "what was deleted stayed ticked");
    assert!(shows(&w, "b.txt") && !shows(&w, "notes.txt"));
}

/// Delete takes only what is ticked on screen: not what was ticked in
/// another folder, nor what the search hides.
#[test]
fn the_browser_deletes_only_what_is_on_screen() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("pc");
    std::fs::create_dir_all(root.join("Other")).unwrap();
    for name in ["Other/far.txt", "one.txt", "two.txt"] {
        std::fs::write(root.join(name), b"x").unwrap();
    }
    let mut w = window(&tmp.path().join("home"), offline());
    w.state_mut().browser = Some(browser_as(Look::Windows, &root));
    let ctx = w.ctx.clone();
    let browser = w.state_mut().browser.as_mut().unwrap();
    for name in ["Other/far.txt", "one.txt", "two.txt"] {
        browser.set_picked(&root.join(name), false, true, &ctx);
    }
    settle(&mut w);
    w.get_by_role(egui::Role::TextInput).focus();
    w.step();
    w.get_by_role(egui::Role::TextInput).type_text("one");
    settle(&mut w);
    assert!(!shows(&w, "two.txt"));
    button(&mut w, "Delete");
    assert!(shows(&w, "Move “one.txt” to the Recycle Bin?"), "{:?}", painted(&w));
    button(&mut w, "Move");
    wait_for_the_bin(&mut w);
    assert!(!root.join("one.txt").exists());
    assert!(root.join("two.txt").exists() && root.join("Other/far.txt").exists());
    assert_eq!(chosen(&w).len(), 2);
}

/// Where there is no bin nothing is deleted, and it says so.
#[test]
fn the_browser_says_when_there_is_no_bin() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("pc");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("one.txt"), b"x").unwrap();
    let mut w = window(&tmp.path().join("home"), offline());
    let mut browser = browser_as(Look::Windows, &root);
    browser.to_bin = |_| Err(carrick_gui::trash::Problem::NoBin);
    w.state_mut().browser = Some(browser);
    settle(&mut w);
    line_click(&mut w, "one.txt", egui::Modifiers::NONE);
    button(&mut w, "Delete");
    button(&mut w, "Move");
    wait_for_the_bin(&mut w);
    assert!(shows(&w, "This place has no Recycle Bin, so it was not deleted."), "{:?}", painted(&w));
    assert!(root.join("one.txt").exists() && shows(&w, "one.txt"));
}

#[test]
fn the_browser_orders_and_changes_view_as_in_ubuntu() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("pc");
    std::fs::create_dir_all(root.join("Scans")).unwrap();
    std::fs::write(root.join("big.pdf"), vec![0; 9000]).unwrap();
    std::fs::write(root.join("small.txt"), b"x").unwrap();
    let mut w = window(&tmp.path().join("home"), offline());
    w.state_mut().browser = Some(browser_as(Look::Ubuntu, &root));
    settle(&mut w);
    let names = |w: &Window| w.state().browser.as_ref().unwrap().entries().iter().map(|e| e.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&w), ["Scans", "big.pdf", "small.txt"]);
    assert!(!shows(&w, "Date modified"));

    // In lines, with the date, the type and the size; the columns order.
    button(&mut w, "List");
    assert!(shows(&w, "Date modified") && shows(&w, "PDF file") && shows(&w, "8.79 KiB"), "{:?}", painted(&w));
    press(&mut w, egui::Role::ColumnHeader, "Size");
    assert_eq!(names(&w), ["Scans", "small.txt", "big.pdf"]);
    press(&mut w, egui::Role::ColumnHeader, "Size");
    assert_eq!(names(&w), ["Scans", "big.pdf", "small.txt"]);
    button(&mut w, "Icons");

    // The menu: Select all, and a new folder.
    button(&mut w, "More");
    button(&mut w, "Select all");
    assert_eq!(chosen(&w).len(), 3);
    button(&mut w, "Clear");
    button(&mut w, "More");
    button(&mut w, "New folder");
    answer(&mut w, "Letters", "Create");
    assert!(root.join("Letters").is_dir());

    // The right button ticks what is under it, and its menu is about that.
    line_click(&mut w, "Scans", egui::Modifiers::NONE);
    right_click(&mut w, "small.txt");
    assert_eq!(chosen(&w), vec![root.join("small.txt")]);
    button(&mut w, "Move to Trash");
    assert!(shows(&w, "Move “small.txt” to the Trash?"), "{:?}", painted(&w));
    button(&mut w, "Move");
    wait_for_the_bin(&mut w);
    assert!(!root.join("small.txt").exists() && root.join("Scans").is_dir());
    right_click(&mut w, "Scans");
    button(&mut w, "Open");
    assert_eq!(w.state().browser.as_ref().unwrap().cwd(), root.join("Scans"));
    assert!(chosen(&w).is_empty());
}

#[test]
fn pressing_start_with_nothing_chosen_says_what_is_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let mut w = window(&tmp.path().join("home"), offline());
    // Still disabled, but a press says why instead of doing nothing.
    assert!(w.get_by_role_and_label(Role::Button, "Start sending").accesskit_node().is_disabled());
    assert!(!shows(&w, "Choose files or a folder to send first."));
    w.get_by_role_and_label(Role::Button, "Start sending").click();
    settle(&mut w);
    assert!(shows(&w, "Choose files or a folder to send first."));
    // Once something is chosen, the note goes.
    drop_on(&mut w, &[tmp.path().to_path_buf()]);
    assert!(!shows(&w, "Choose files or a folder to send first."));

    // Nothing on the left moves the column on the right: not the Receive
    // form with its long folder, not the note beside its button.
    let before = w.get_by_label("Now").rect().left();
    tab(&mut w, "Receive");
    assert_eq!(w.get_by_label("Now").rect().left(), before, "the Receive form pushed the right column");
    w.get_by_role_and_label(Role::Button, "Start receiving").click();
    settle(&mut w);
    assert!(shows(&w, "Type the code from the other computer first."));
    assert_eq!(w.get_by_label("Now").rect().left(), before, "the note pushed the right column");
}
/// More files are added to a send from its card, with the same code: while
/// it is offered through Carrick's browser, and while it is paused. A window
/// that receives the code afterwards gets everything.
#[test]
fn files_can_be_added_to_a_send_from_its_card() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let more = tmp.path().join("more");
    fill(&more.join("notes/a.bin"), 70_000, 11);
    fill(&more.join("notes/b.bin"), 5_000, 12);
    fill(&more.join("extra.bin"), 300_000, 13);
    let later = tmp.path().join("later");
    fill(&later.join("last.bin"), 40_000, 14);
    let dest = tmp.path().join("dest");
    let mut sender = window(&tmp.path().join("home-a"), offline());
    let mut receiver = window(&tmp.path().join("home-b"), offline());

    drop_on(&mut sender, &[source]);
    button(&mut sender, "Start sending");
    wait(&mut sender, "the code", |app| sending(app).code.is_some());
    let code = sending(sender.state()).code.unwrap();

    // From the card, Carrick's browser, titled for this send.
    button(&mut sender, carrick_gui::app::ADD_FILES);
    assert!(sender.state().browser.is_some());
    assert!(shows(&sender, "Add to photos"), "{:?}", painted(&sender));
    // Shown on a folder of the test, as the other browser test does.
    sender.state_mut().browser = Some(carrick_gui::browser::Browser::new(Some(more.clone())));
    let ctx = sender.ctx.clone();
    let browser = sender.state_mut().browser.as_mut().unwrap();
    browser.set_picked(&more.join("notes"), true, true, &ctx);
    browser.set_picked(&more.join("extra.bin"), false, true, &ctx);
    settle(&mut sender);
    button(&mut sender, "Add to send");
    assert!(sender.state().send.paths.is_empty(), "it went to the form, not to the send");
    wait(&mut sender, "the send to grow", |app| sending(app).files == 8);
    assert!(shows(&sender, "3 items added: whoever has the code gets them too."), "{:?}", painted(&sender));
    assert_eq!(sending(sender.state()).code.as_deref(), Some(code.as_str()), "the code changed");

    // Paused, it takes more too, and is offered with them when resumed.
    button(&mut sender, "⏸ Pause");
    wait(&mut sender, "the pause", |app| sending(app).phase == Phase::Stopped);
    assert!(shows(&sender, carrick_gui::app::ADD_FILES));
    let view = sender.state().send.current.clone().unwrap();
    let ctx = sender.ctx.clone();
    sender.state_mut().add_to(&ctx, &view, vec![later.join("last.bin")], free());
    wait(&mut sender, "the paused send to grow", |app| sending(app).files == 9);
    button(&mut sender, "▶ Resume");
    // Stops early if the send ends instead, so a failure says how it ended.
    wait(&mut sender, "it to be offered again", |app| {
        matches!(sending(app).phase, Phase::Offering | Phase::Done | Phase::Failed(_))
    });
    assert_eq!(sending(sender.state()).phase, Phase::Offering, "{:?}", sending(sender.state()));
    assert_eq!(sending(sender.state()).files, 9);

    tab(&mut receiver, "Receive");
    type_into(&mut receiver, "Code", &code);
    type_into(&mut receiver, "Save to", &dest.display().to_string());
    button(&mut receiver, "Start receiving");
    wait_both(&mut sender, &mut receiver, "the files to arrive", |_, b| receiving(b).phase.is_over());
    assert_eq!(receiving(receiver.state()).phase, Phase::Done, "{:?}", receiving(receiver.state()));
    let mut expected = snapshot(&tmp.path().join("source"));
    expected.extend(snapshot(&more));
    expected.extend(snapshot(&later));
    expected.sort();
    assert_eq!(expected, snapshot(&dest));
}

/// The date of this computer is wrong: the card says so and asks. "Don't
/// copy" leaves it resumable, "Copy anyway" goes on, and a date put right
/// takes the question away.
#[test]
fn a_wrong_date_asks_whether_to_copy_anyway() {
    use carrick_core::events::Event;
    use std::time::{Instant, SystemTime};
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let mut w = window(&tmp.path().join("home"), offline());
    drop_on(&mut w, &[source]);
    button(&mut w, "Start sending");
    wait(&mut w, "the code", |app| sending(app).code.is_some());
    let tell = |w: &mut Window, event| {
        w.state().jobs[0].view.lock().unwrap().apply(event, Instant::now());
        settle(w);
    };
    assert!(!shows(&w, "Copy anyway"));
    tell(&mut w, Event::WrongDate { today: SystemTime::now() });
    assert!(shows(&w, "The date of this computer looks wrong"), "{:?}", painted(&w));
    tell(&mut w, Event::DateSettled);
    assert!(!shows(&w, "Copy anyway"), "it still asks with the date put right");

    tell(&mut w, Event::WrongDate { today: SystemTime::now() });
    button(&mut w, "Copy anyway");
    assert_eq!(sending(w.state()).phase, Phase::Offering, "Copy anyway stopped the send");
    // The core says it is settled, once it has gone on.
    tell(&mut w, Event::DateSettled);

    tell(&mut w, Event::WrongDate { today: SystemTime::now() });
    button(&mut w, "Don't copy");
    wait(&mut w, "the send to pause", |app| sending(app).phase == Phase::Stopped);
    settle(&mut w);
    assert!(!shows(&w, "Copy anyway"));
    assert!(shows(&w, "Resume"));
}

/// The port, UPnP and when a send expires are chosen in Settings, kept, and
/// followed by the sends started after; a port that is taken is said on the
/// card, not only in the log.
#[test]
fn the_port_and_the_end_of_a_send_are_chosen_and_followed() {
    use carrick_core::choices::{Choices, Expiry};
    let tmp = tempfile::tempdir().unwrap();
    let home_dir = tmp.path().join("home");
    let home = Home::at(&home_dir).unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let port = std::net::UdpSocket::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port();
    let mut w = window(&home_dir, offline());

    // Out of the box: as always, and nothing written.
    tab(&mut w, "Settings");
    tab(&mut w, "Settings: Network");
    assert_eq!(w.state().choices, Choices::default());
    assert!(!shows(&w, "Between 1024 and 65535") && !shows(&w, "On some networks"), "{:?}", painted(&w));
    assert!(!shows(&w, "Accept connections on public networks"), "tests must not touch the firewall");
    button(&mut w, "Port: manual");
    assert_eq!(w.state().choices.port, Some(47820));
    w.get(by().label("Port (UDP)").role(Role::TextInput)).focus();
    w.step();
    w.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    w.step();
    w.get(by().label("Port (UDP)").role(Role::TextInput)).type_text("80");
    settle(&mut w);
    assert_eq!(Choices::read(&home).port, Some(47820), "80 is not a port that can be chosen");
    w.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    w.step();
    w.get(by().label("Port (UDP)").role(Role::TextInput)).type_text(&port.to_string());
    settle(&mut w);
    tick(&mut w, "Ask the router to open the port (UPnP)");
    assert!(shows(&w, "On some networks the copy will go through the relay"));
    tab(&mut w, "Settings: Security");
    button(&mut w, "Expires: first-copy");
    assert_eq!(Choices::read(&home), Choices { port: Some(port), upnp: false, expires: Expiry::FirstCopy, approve: false });

    // Another window of this computer follows them.
    let mut a = window(&home_dir, offline());
    a.state_mut().send.ticket = true;
    drop_on(&mut a, std::slice::from_ref(&source));
    button(&mut a, "Start sending");
    wait(&mut a, "the ticket", |app| sending(app).ticket.is_some());
    assert!(shows(&a, &format!("Expires after the first copy · port {port}")), "{:?}", painted(&a));

    // Someone receives it all: it ends by itself.
    let dest = tmp.path().join("dest");
    let ticket = sending(a.state()).ticket.unwrap();
    let mut b = window(&tmp.path().join("home-b"), offline());
    tab(&mut b, "Receive");
    type_into(&mut b, "Code", &ticket);
    type_into(&mut b, "Save to", &dest.display().to_string());
    button(&mut b, "Start receiving");
    wait_both(&mut b, &mut a, "the send to end by itself", |_, a| sending(a).phase.is_over());
    assert_eq!(sending(a.state()).phase, Phase::Done);
    wait_both(&mut a, &mut b, "the files to arrive", |_, b| receiving(b).phase.is_over());
    assert_eq!(snapshot(&tmp.path().join("source")), snapshot(&dest));

    // The port is taken: another is used, and the card says so.
    let _taken = std::net::UdpSocket::bind(("0.0.0.0", port)).unwrap();
    drop_on(&mut a, &[source]);
    button(&mut a, "Start sending");
    wait(&mut a, "the code", |app| sending(app).code.is_some() || sending(app).ticket.is_some());
    wait(&mut a, "the port", |app| sending(app).port.is_some());
    let (wanted, used) = sending(a.state()).port.unwrap();
    assert!(wanted == port && used != port);
    assert!(shows(&a, &format!("Port {port} is in use by another program or transfer, so this one uses port {used}")), "{:?}", painted(&a));
    a.state().jobs.iter().for_each(|j| j.stop());
    wait(&mut a, "the send to stop", |app| app.jobs.iter().all(|j| !j.is_running()));
}

/// A send that expired while Carrick was closed is not offered to resume; one
/// that expires on screen says so, hides its code and takes no more files.
#[test]
fn an_expired_send_says_so_and_is_not_resumed() {
    use carrick_core::events::Event;
    let tmp = tempfile::tempdir().unwrap();
    let home_dir = tmp.path().join("home");
    let home = Home::at(&home_dir).unwrap();
    let mut record = receive_record("0123456789", "photos", tmp.path());
    record.role = carrick_core::home::Role::Send;
    record.expires_at = Some(carrick_core::home::now_secs() - 5);
    home.save(&mut record).unwrap();
    assert!(!carrick_gui::prefs::anything_interrupted(&home), "it would open the window at sign-in for nothing");
    let mut w = window(&home_dir, offline());
    settle(&mut w);
    assert!(w.state().unfinished.is_empty() && w.state().interrupted.is_none());

    let source = sample_tree(&tmp.path().join("source"));
    drop_on(&mut w, &[source]);
    button(&mut w, "Start sending");
    wait(&mut w, "the code", |app| sending(app).code.is_some());
    let view = w.state().jobs[0].view.clone();
    let now = std::time::Instant::now();
    view.lock().unwrap().apply(Event::Closes { at: Some(carrick_core::home::now_secs() + 59 * 60), first_copy: false }, now);
    settle(&mut w);
    assert!(shows(&w, "Expires in 59 min"), "{:?}", painted(&w));
    assert!(shows(&w, "Copy code") && shows(&w, "+ Add files…"));
    view.lock().unwrap().apply(Event::Expired { finishing: 1 }, now);
    settle(&mut w);
    assert!(shows(&w, "Expired: nobody else can receive it"), "{:?}", painted(&w));
    assert!(!shows(&w, "Copy code") && !shows(&w, "+ Add files…") && !shows(&w, "Expires in"));
    view.lock().unwrap().finish(Ok(carrick_gui::job::Finish::Sent(carrick_core::send::SendOutcome::Expired)));
    settle(&mut w);
    assert!(shows(&w, "Expired: nobody had received everything"), "{:?}", painted(&w));
}

/// The switch for public networks shows what the firewall's rules say: when
/// the administrator's question is answered no, it stays where it was.
#[test]
fn public_networks_follow_the_rules_of_the_firewall() {
    use std::sync::{atomic::{AtomicBool, Ordering}, Arc};
    const TITLE: &str = "Accept connections on public networks";
    let tmp = tempfile::tempdir().unwrap();
    let mut w = window(&tmp.path().join("home"), offline());
    let (rules, agrees) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicBool::new(false)));
    let (read, write, yes) = (rules.clone(), rules.clone(), agrees.clone());
    w.state_mut().firewall = Some(carrick_gui::firewall::Firewall::new(
        move || read.load(Ordering::SeqCst),
        move |on| {
            if !yes.load(Ordering::SeqCst) {
                return Err(std::io::Error::other(carrick_gui::firewall::NOT_ALLOWED));
            }
            write.store(on, Ordering::SeqCst);
            Ok(())
        },
    ));
    let known = |app: &App| app.firewall.as_ref().is_some_and(|f| !f.state().busy && f.state().public.is_some());
    tab(&mut w, "Settings");
    tab(&mut w, "Settings: Network");
    wait(&mut w, "the rules to be read", known);
    assert!(shows(&w, TITLE) && !shows(&w, "On a network marked as public"));
    tick(&mut w, TITLE);
    wait(&mut w, "the answer no", known);
    assert!(shows(&w, "It was not changed: no administrator allowed it"), "{:?}", painted(&w));
    assert!(!shows(&w, "On a network marked as public"), "the switch moved without permission");
    agrees.store(true, Ordering::SeqCst);
    tick(&mut w, TITLE);
    wait(&mut w, "the change", known);
    assert!(shows(&w, "On a network marked as public, copies may go through the relay."), "{:?}", painted(&w));
    assert!(!shows(&w, "It was not changed"));
    assert!(!rules.load(Ordering::SeqCst));
}

/// The copy of the Microsoft Store has nothing about updates anywhere.
#[test]
fn only_the_github_copy_talks_about_updates() {
    let tmp = tempfile::tempdir().unwrap();
    let mut w = window(&tmp.path().join("home"), offline());
    #[cfg(not(feature = "store"))]
    {
        let home = Home::at(tmp.path().join("home")).unwrap();
        carrick_core::update::set_enabled(&home, false).unwrap();
        w.state_mut().updater = Some(carrick_gui::updater::Updater::new(&home));
    }
    tab(&mut w, "Settings");
    assert_eq!(shows(&w, "Updates"), cfg!(not(feature = "store")), "{:?}", painted(&w));
}

fn say(w: &mut Window, name: &str, text: &str) {
    w.get(by().label(name).role(Role::PasswordInput)).focus();
    w.step();
    w.get(by().label(name).role(Role::PasswordInput)).type_text(text);
    settle(w);
}

/// Windows Hello as this test wants it: there or not, and saying yes or no.
fn hello(w: &mut Window, there: bool, yes: &std::sync::Arc<std::sync::atomic::AtomicBool>) {
    use carrick_core::identity::Identity;
    use std::sync::{atomic::Ordering, Arc};
    let (a, b) = (yes.clone(), yes.clone());
    let answer = |yes: bool| if yes { Ok(Identity::for_tests()) } else { Err(anyhow::anyhow!("cancelled")) };
    w.state_mut().asks = carrick_gui::unlock::Asks {
        hello_available: Arc::new(move || there),
        hello: Arc::new(move |_| answer(a.load(Ordering::SeqCst))),
        prove: Arc::new(move || answer(b.load(Ordering::SeqCst))),
    };
}

/// A few frames, with time for what is worked out apart.
fn breathe(w: &mut Window) {
    for _ in 0..60 {
        w.step();
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
}

/// With the lock on, nothing starts without the password: not a send, nor a
/// receive, nor an addition, nor a change in Security, in this window or in
/// another. What runs goes on, and what was interrupted is resumed.
#[test]
fn with_the_lock_on_nothing_starts_without_the_password() {
    use carrick_core::lock::{Method, Remember, Status};
    let tmp = tempfile::tempdir().unwrap();
    let home_dir = tmp.path().join("home");
    let home = Home::at(&home_dir).unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let yes = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let mut w = window(&home_dir, offline());
    hello(&mut w, false, &yes);
    tab(&mut w, "Settings");
    tab(&mut w, "Settings: Security");
    breathe(&mut w);
    assert!(!shows(&w, "How to unlock"));
    tick(&mut w, "Lock Send and Receive");
    say(&mut w, "Password", "short");
    say(&mut w, "Repeat it", "short");
    button(&mut w, "Save");
    assert!(shows(&w, "It needs 8 characters or more."), "{:?}", painted(&w));
    say(&mut w, "Password", " and longer");
    button(&mut w, "Save");
    assert!(shows(&w, "They are not the same."));
    assert_eq!(lock_of(&home).status(), Status::Off);
    say(&mut w, "Repeat it", " and longer");
    button(&mut w, "Save");
    let Status::On(config) = lock_of(&home).status() else { panic!("the lock is not on") };
    assert_eq!((config.method, config.remember), (Method::Password, Remember::Five));
    assert!(shows(&w, "How to unlock") && !shows(&w, "Windows Hello"), "{:?}", painted(&w));
    button(&mut w, "Stay: no");

    // Send: asked, refused with a wrong one, and nothing starts meanwhile.
    tab(&mut w, "Transfers");
    drop_on(&mut w, std::slice::from_ref(&source));
    button(&mut w, "Start sending");
    assert!(shows(&w, "Unlock Carrick") && w.state().jobs.is_empty());
    say(&mut w, "Password", "not this one");
    button(&mut w, "Unlock");
    breathe(&mut w);
    assert!(shows(&w, "Wrong password. 4 more"), "{:?}", painted(&w));
    assert!(w.state().jobs.is_empty());
    button(&mut w, "Cancel");
    assert!(!shows(&w, "Unlock Carrick") && w.state().jobs.is_empty());
    button(&mut w, "Start sending");
    say(&mut w, "Password", "short and longer");
    button(&mut w, "Unlock");
    wait(&mut w, "the send to start", |app| app.jobs.len() == 1 && sending(app).code.is_some());

    // Remembering nothing, each thing asks again: adding, and Security.
    button(&mut w, "+ Add files…");
    assert!(shows(&w, "Unlock Carrick") && w.state().browser.is_none());
    w.key_press(egui::Key::Escape);
    settle(&mut w);
    assert!(!shows(&w, "Unlock Carrick") && w.state().browser.is_none());
    tab(&mut w, "Settings");
    assert!(shows(&w, "Unlock it to see and change what is here."), "{:?}", painted(&w));
    assert!(!shows(&w, "The send expires") && !shows(&w, "Stay unlocked"));
    button(&mut w, "Unlock");
    say(&mut w, "Password", "short and longer");
    w.key_press(egui::Key::Enter);
    wait(&mut w, "Security to open", |_| true);
    breathe(&mut w);
    assert!(shows(&w, "The send expires"), "{:?}", painted(&w));
    button(&mut w, "Stay: 5");

    // Another window, or one pointed at another data folder, asks too.
    let elsewhere = tmp.path().join("elsewhere");
    let mut other = window(&elsewhere, offline());
    let lock = carrick_core::lock::Lock::at(home_dir.join("user/lock.json"), Some(&Home::at(&elsewhere).unwrap()));
    other.state_mut().session = carrick_core::lock::Session::new(lock);
    tab(&mut other, "Receive");
    type_into(&mut other, "Code", "payday-launch-limping-expenses");
    type_into(&mut other, "Save to", &tmp.path().join("dest").display().to_string());
    button(&mut other, "Start receiving");
    assert!(shows(&other, "Unlock Carrick") && other.state().jobs.is_empty());
    say(&mut other, "Password", "short and longer");
    button(&mut other, "Unlock");
    wait(&mut other, "the receive to start", |app| app.jobs.len() == 1);
    // This one was told to remember: it says so, and does not ask again.
    assert!(shows(&other, "Unlocked, 5 min"), "{:?}", painted(&other));
    tab(&mut other, "Send");
    drop_on(&mut other, std::slice::from_ref(&source));
    button(&mut other, "Start sending");
    assert_eq!(other.state().jobs.len(), 2);

    // What was cut short carries on without asking.
    for w in [&mut w, &mut other] {
        w.state().jobs.iter().for_each(|j| j.stop());
        wait(w, "them to stop", |app| app.jobs.iter().all(|j| !j.is_running()));
    }
    drop(w);
    let mut again = window(&home_dir, offline());
    settle(&mut again);
    button(&mut again, "Resume all");
    assert_eq!(again.state().jobs.len(), 1);
    assert!(!shows(&again, "Unlock Carrick"));
    again.state().jobs[0].stop();
    wait(&mut again, "it to stop", |app| !app.jobs[0].is_running());
}

/// Windows Hello turns it on and opens it only when it says yes; and proving
/// who one is sets another password, with the lock on all along.
#[test]
fn windows_hello_opens_the_lock_and_a_forgotten_password_is_set_again() {
    use carrick_core::lock::{Method, Status};
    use std::sync::{atomic::{AtomicBool, Ordering}, Arc};
    let method = |home: &Home| match lock_of(home).status() {
        Status::On(config) => Some(config.method),
        _ => None,
    };
    let tmp = tempfile::tempdir().unwrap();
    let home_dir = tmp.path().join("home");
    let home = Home::at(&home_dir).unwrap();
    let yes = Arc::new(AtomicBool::new(false));
    let mut w = window(&home_dir, offline());
    hello(&mut w, true, &yes);
    tab(&mut w, "Settings");
    tab(&mut w, "Settings: Security");
    breathe(&mut w);
    tick(&mut w, "Lock Send and Receive");
    breathe(&mut w);
    assert_eq!(method(&home), None, "it turned on though Hello said no");
    yes.store(true, Ordering::SeqCst);
    tick(&mut w, "Lock Send and Receive");
    breathe(&mut w);
    assert_eq!(method(&home), Some(Method::Hello));

    let source = sample_tree(&tmp.path().join("source"));
    drop_on(&mut w, &[source]);
    yes.store(false, Ordering::SeqCst);
    button(&mut w, "Start sending");
    breathe(&mut w);
    assert!(w.state().jobs.is_empty(), "it sent though Hello said no");
    yes.store(true, Ordering::SeqCst);
    button(&mut w, "Start sending");
    wait(&mut w, "the send to start", |app| app.jobs.len() == 1);
    w.state().jobs[0].stop();
    wait(&mut w, "it to stop", |app| !app.jobs[0].is_running());

    // Changed to a password, forgotten, and set again.
    tab(&mut w, "Settings");
    tab(&mut w, "Settings: Security");
    settle(&mut w);
    button(&mut w, "Unlock: password");
    say(&mut w, "Password", "the first one");
    say(&mut w, "Repeat it", "the first one");
    button(&mut w, "Save");
    assert_eq!(method(&home), Some(Method::Password));
    if cfg!(windows) {
        let mut w = window(&home_dir, offline());
        hello(&mut w, true, &yes);
        tab(&mut w, "Settings");
        tab(&mut w, "Settings: Security");
        button(&mut w, "Unlock");
        press(&mut w, Role::Link, "I forgot it");
        breathe(&mut w);
        say(&mut w, "Password", "the second one");
        say(&mut w, "Repeat it", "the second one");
        button(&mut w, "Save");
        assert!(!shows(&w, "The send expires"), "a new password is not a way in by itself");
        assert!(lock_of(&home).try_password("the first one").is_err());
        assert!(lock_of(&home).try_password("the second one").is_ok());
    }
}

/// The person who sends is asked, sees who it is, and nothing goes until they
/// allow it; the other side sees that it waits. Refused, it ends there.
#[test]
fn a_receiver_waits_until_it_is_allowed() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let home_a = tmp.path().join("home-a");
    let mut a = window(&home_a, offline());
    tab(&mut a, "Settings");
    tab(&mut a, "Settings: Security");
    tick(&mut a, "Ask me before anyone receives");
    assert!(carrick_core::choices::Choices::read(&Home::at(&home_a).unwrap()).approve);
    a.state_mut().send.ticket = true;
    drop_on(&mut a, std::slice::from_ref(&source));
    button(&mut a, "Start sending");
    wait(&mut a, "the ticket", |app| sending(app).ticket.is_some());
    assert!(shows(&a, "asks you before anyone receives"), "{:?}", painted(&a));
    let ticket = sending(a.state()).ticket.unwrap();

    let receive = |name: &str| {
        let mut b = window(&tmp.path().join(format!("home-{name}")), offline());
        tab(&mut b, "Receive");
        type_into(&mut b, "Code", &ticket);
        type_into(&mut b, "Save to", &tmp.path().join(format!("dest-{name}")).display().to_string());
        button(&mut b, "Start receiving");
        b
    };
    let mut b = receive("b");
    wait_both(&mut a, &mut b, "the question", |a, b| !sending(a).requests.is_empty() && receiving(b).phase == Phase::Awaiting);
    let me = carrick_core::home::computer_name().unwrap();
    assert!(shows(&a, "Let it receive?") && shows(&a, &format!("{me} entered the code of photos")), "{:?}", painted(&a));
    assert!(shows(&a, "direct connection"));
    assert!(shows(&b, "Waiting for the other computer to allow it…"), "{:?}", painted(&b));
    assert!(!shows(&b, "photos"), "it knows the name before the yes");
    // A click that was already on its way when the question appeared.
    std::thread::sleep(std::time::Duration::from_millis(800));
    settle(&mut a);
    button(&mut a, "Allow");
    wait_both(&mut a, &mut b, "the files to arrive", |_, b| receiving(b).phase.is_over());
    assert_eq!(receiving(b.state()).phase, Phase::Done);
    assert_eq!(snapshot(&tmp.path().join("source")), snapshot(&tmp.path().join("dest-b")));

    let mut c = receive("c");
    wait_both(&mut a, &mut c, "the second question", |a, _| !sending(a).requests.is_empty());
    std::thread::sleep(std::time::Duration::from_millis(800));
    settle(&mut a);
    button(&mut a, "Refuse");
    wait_both(&mut a, &mut c, "the refusal", |_, c| receiving(c).phase.is_over());
    assert!(matches!(receiving(c.state()).phase, Phase::Failed(why) if why.contains("did not allow")));
    assert!(snapshot(&tmp.path().join("dest-c")).is_empty());
    a.state().jobs.iter().for_each(|j| j.stop());
    wait(&mut a, "the send to stop", |app| app.jobs.iter().all(|j| !j.is_running()));
}
