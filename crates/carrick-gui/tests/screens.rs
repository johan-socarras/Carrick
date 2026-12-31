//! Draws every screen of the window to a PNG, from real transfers between
//! windows in this process, so they can be looked at without opening the
//! window on anyone's desktop.
//!
//! Ignored by default: it needs a graphics adapter (wgpu picks a software
//! one when there is one), writes about 1.5 GB of temporary files and
//! leaves PNGs behind.
//!
//! `CARRICK_SCREENS=<folder> cargo test -p carrick-gui --test screens -- --ignored`

mod common;

use std::path::{Path, PathBuf};

use common::*;
use eframe::egui;
use egui_kittest::{kittest::Queryable, Harness};
use carrick_core::home::Home;
use carrick_gui::{explorer::Look, job::Phase, App, Settings};

fn folder() -> PathBuf {
    let dir = std::env::var_os("CARRICK_SCREENS")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("carrick-screens"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// CARRICK_SCREENS_SCALE=2 draws them at twice the size, as the Microsoft
/// Store wants its own.
fn scale() -> f32 {
    std::env::var("CARRICK_SCREENS_SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(1.0)
}

/// A window that can be drawn, in the given theme.
fn drawable(home: &Path, theme: egui::Theme) -> Window {
    let home = Home::at(home).unwrap();
    // The window starts with the theme it last saved: this one.
    let word = if theme == egui::Theme::Dark { "dark" } else { "light" };
    std::fs::write(home.root().join("carrick-gui.theme"), word).unwrap();
    // CARRICK_SCREENS_STYLE=terminal draws them all in the Terminal style.
    if std::env::var("CARRICK_SCREENS_STYLE").is_ok_and(|s| s == "terminal") && !home.root().join("carrick-gui.settings").exists() {
        std::fs::write(home.root().join("carrick-gui.settings"), "style=terminal\n").unwrap();
    }
    let settings = Settings {
        lock: lock_of(&home),
        home,
        net: offline(),
        notify: false,
        default_dest: None,
        threads: 2,
        updates: false,
        system: false,
        background: false,
    };
    Harness::builder()
        .with_pixels_per_point(scale())
        // The harness keeps 8 points around the window; they are cut below.
        .with_size(egui::vec2(1000.0 + 16.0, 700.0 + 16.0))
        .with_theme(theme)
        .with_context_setup(carrick_gui::install)
        .wgpu()
        .build_ui_state(|ui, app: &mut App| app.show(ui), App::new(settings))
}

fn shoot(w: &mut Window, name: &str) {
    settle(w);
    let image = w.render().expect("draw the window");
    let edge = (8.0 * scale()) as u32;
    let image = image::imageops::crop_imm(&image, edge, edge, image.width() - 2 * edge, image.height() - 2 * edge).to_image();
    let path = folder().join(format!("{name}.png"));
    image.save(&path).unwrap();
    println!("wrote {}", path.display());
}

/// These images are published: History shows an address for documentation
/// instead of the one of the computer that draws them.
fn example_address(w: &mut Window) {
    for finished in &mut w.state_mut().history {
        assert!(finished.address.is_some(), "no address in the history");
        finished.address = Some("203.0.113.45".into());
    }
}

#[test]
#[ignore]
fn every_screen_to_an_image() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    // One big file, so the progress can be caught half way.
    let video = tmp.path().join("source/holiday.mov");
    fill(&video, 512 * 1024 * 1024, 7);
    let dest = tmp.path().join("Downloads");
    std::fs::create_dir_all(&dest).unwrap();

    // Send: empty, then with a folder and a file dropped on it.
    let mut a = drawable(&tmp.path().join("home-a"), egui::Theme::Light);
    shoot(&mut a, "01-send");
    drop_on(&mut a, &[source.clone(), video.clone()]);
    shoot(&mut a, "02-send-chosen");
    // A long name from a long folder, as from a network share: cut short,
    // with "Now" left where it was.
    let deep = tmp.path().join("videos").join("LMMM").join("VIDEOS-2026").join("HOU#60_12-12-2026 to 12-13-2026");
    std::fs::create_dir_all(&deep).unwrap();
    let long = deep.join("Camera30_HOU60_HOU60_20261212035000_20261212040959_88621.mp4");
    std::fs::write(&long, b"x").unwrap();
    let mut l = drawable(&tmp.path().join("home-l"), egui::Theme::Light);
    drop_on(&mut l, &[long]);
    shoot(&mut l, "02b-send-long-name");

    // A four-word code, in both themes. Without a relay nothing reaches it
    // from outside, but the code is real and so is the screen.
    let mut c = drawable(&tmp.path().join("home-c"), egui::Theme::Light);
    drop_on(&mut c, std::slice::from_ref(&source));
    button(&mut c, "Start sending");
    wait(&mut c, "the code", |app| sending(app).code.is_some());
    shoot(&mut c, "03-send-code");
    let code = sending(c.state()).code.unwrap();
    let mut d = drawable(&tmp.path().join("home-d"), egui::Theme::Dark);
    drop_on(&mut d, std::slice::from_ref(&source));
    button(&mut d, "Start sending");
    wait(&mut d, "the code", |app| sending(app).code.is_some());
    shoot(&mut d, "04-send-code-dark");

    // Receive: empty, then filled in with that code.
    let mut b = drawable(&tmp.path().join("home-b"), egui::Theme::Light);
    tab(&mut b, "Receive");
    shoot(&mut b, "05-receive");
    type_into(&mut b, "Code", &code);
    type_into(&mut b, "Save to", &dest.display().to_string());
    shoot(&mut b, "06-receive-filled");
    // Folders used before are offered from the arrow (shown with made-up
    // paths, so no folder of the computer that draws them appears).
    b.state_mut().receive.dest = r"C:\Users\you\Downloads".into();
    b.state_mut().receive.recent = vec![
        PathBuf::from(r"C:\Users\you\Downloads"),
        PathBuf::from(r"\\fileserver\shared\videos"),
        PathBuf::from(r"D:\Projects\2026"),
    ];
    button(&mut b, "⏷");
    shoot(&mut b, "06b-receive-recent-folders");
    b.key_press(egui::Key::Escape);
    settle(&mut b);

    // What was chosen first goes by ticket, and is caught half way.
    a.state_mut().send.ticket = true;
    button(&mut a, "Start sending");
    wait(&mut a, "the ticket", |app| sending(app).ticket.is_some());
    shoot(&mut a, "07-send-ticket");
    let ticket = sending(a.state()).ticket.unwrap();
    let mut r = drawable(&tmp.path().join("home-r"), egui::Theme::Light);
    tab(&mut r, "Receive");
    type_into(&mut r, "Code", &ticket);
    type_into(&mut r, "Save to", &dest.display().to_string());
    button(&mut r, "Start receiving");
    wait_both(&mut a, &mut r, "a third of the files", |_, r| {
        let v = receiving(r);
        v.phase.is_over() || (v.phase == Phase::Receiving && v.fraction().unwrap_or(0.0) > 0.3)
    });
    shoot(&mut r, "08-receive-progress");
    tab(&mut a, "Transfers");
    // Receivers report to the sender once a second.
    wait_both(&mut r, &mut a, "the sender to see progress", |_, a| sending(a).receivers.iter().any(|x| x.have > 0));
    shoot(&mut a, "09-transfers-sending");
    wait_both(&mut a, &mut r, "the files to arrive", |_, r| receiving(r).phase.is_over());
    assert_eq!(receiving(r.state()).phase, Phase::Done);
    shoot(&mut r, "10-receive-done");
    wait_both(&mut r, &mut a, "the sender to see it", |_, a| sending(a).receivers.iter().any(|x| x.done));
    shoot(&mut a, "11-transfers-received");

    // A second receiver whose folder already holds a different file asks.
    let dest2 = tmp.path().join("dest2");
    std::fs::create_dir_all(&dest2).unwrap();
    std::fs::write(dest2.join("holiday.mov"), b"another film").unwrap();
    let mut q = drawable(&tmp.path().join("home-q"), egui::Theme::Light);
    tab(&mut q, "Receive");
    type_into(&mut q, "Code", &ticket);
    type_into(&mut q, "Save to", &dest2.display().to_string());
    shoot(&mut q, "14-receive-existing-choice");
    button(&mut q, "Start receiving");
    wait_both(&mut a, &mut q, "the question", |_, q| receiving(q).asking.is_some() || receiving(q).phase.is_over());
    shoot(&mut q, "15-receive-asking");
    button(&mut q, "Keep both");
    wait_both(&mut a, &mut q, "the files to arrive", |_, q| receiving(q).phase.is_over());
    shoot(&mut q, "16-receive-kept-both");

    // Settings, one tab after another, in light; General in dark too.
    tab(&mut q, "Settings");
    shoot(&mut q, "17-settings");
    q.get_by_label(&format!("{} Dark", egui::ThemePreference::Dark.icon())).click_accesskit();
    shoot(&mut q, "18-settings-dark");
    q.get_by_label(&format!("{} Light", egui::ThemePreference::Light.icon())).click_accesskit();
    for (n, name) in ["Transfers", "History", "Updates", "About"].iter().enumerate() {
        if q.query_by_label(&format!("Settings: {name}")).is_some() {
            tab(&mut q, &format!("Settings: {name}"));
            shoot(&mut q, &format!("17{}-settings-{}", (b'a' + n as u8) as char, name.to_lowercase()));
        }
    }
    tab(&mut q, "Settings: General");

    // Someone has it all: stopped, the send ends and goes to the history.
    button(&mut a, "Stop offering");
    wait(&mut a, "the send to stop", |app| sending(app).phase.is_over());
    a.state_mut().scan();
    tab(&mut a, "History");
    example_address(&mut a);
    shoot(&mut a, "12-transfers-history");
    tab(&mut r, "Transfers");
    tab(&mut r, "History");
    example_address(&mut r);
    shoot(&mut r, "13-transfers-receiver-history");

    // A second send while one is on offer waits in line; then it goes first.
    tab(&mut c, "Send");
    drop_on(&mut c, std::slice::from_ref(&video));
    button(&mut c, "Start sending");
    wait(&mut c, "the second send to be in line", |app| sending(app).phase == Phase::Queued);
    shoot(&mut c, "19-send-queued");
    tab(&mut c, "Transfers");
    shoot(&mut c, "20-transfers-line");
    button(&mut c, "Send this first");
    wait(&mut c, "the second to go and the first to pause", |app| {
        let phase = |i: usize| app.jobs[i].view.lock().unwrap().phase.clone();
        phase(0) == Phase::Offering && phase(1) == Phase::Paused
    });
    shoot(&mut c, "21-transfers-first");
    // Closing while they run asks first.
    c.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
    c.step();
    shoot(&mut c, "21b-close-question");
    button(&mut c, "Don't close");

    // A receive that a terminal runs, seen from the window.
    let t_home = tmp.path().join("home-t");
    let mut t = drawable(&t_home, egui::Theme::Light);
    let held = terminal_receive(&Home::at(&t_home).unwrap(), &dest);
    tab(&mut t, "Transfers");
    shoot(&mut t, "22-transfers-terminal");
    drop(held);

    for w in [&mut c, &mut d] {
        w.state().jobs.iter().for_each(|j| j.stop());
        wait(w, "the sends to stop", |app| app.jobs.iter().all(|j| !j.is_running()));
    }
}

/// What a terminal holds and writes while it receives: the lock that says
/// it runs, and where it stands.
fn terminal_receive(home: &Home, dest: &Path) -> carrick_core::running::Claim {
    use carrick_core::{
        home::{now_secs, Record, Role, State},
        running::{Progress, Stage},
    };
    let gib = 1024 * 1024 * 1024;
    let mut record = Record {
        id: "r0123456789abcde".into(),
        role: Role::Receive,
        state: State::Active,
        created: now_secs(),
        updated: 0,
        code: None,
        key: Some("ck1example".into()),
        endpoint_secret: "00".repeat(32),
        auth_key: "00".repeat(32),
        root: None,
        name: "holiday-videos-2026".into(),
        total_bytes: 9 * gib,
        files: 21,
        sources: Vec::new(),
        dest: Some(dest.to_path_buf()),
        store: dest.join(".carrick-r0123456789abcde"),
        relay: None,
        receivers_wanted: None,
        finished_receivers: Vec::new(),
        overwrite: false,
        existing: None,
        saved: Vec::new(),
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
    let held = home.claim(&record.id).unwrap();
    home.write_progress(
        &record.id,
        &Progress {
            program: "carrick".into(),
            stage: Stage::Receiving,
            name: record.name.clone(),
            files: 21,
            have: 3 * gib,
            total: 9 * gib,
            direct: Some(true),
            speed: Some(2.5 * 1024.0 * 1024.0),
            since: Some(now_secs() - 1200),
            since_have: 0,
            receivers: Vec::new(),
            updated: now_secs(),
        },
    );
    held
}


/// "Choose in PC", with a folder and a file ticked, on made-up folders: as in
/// Windows and as in Ubuntu, in icons and in lines, and what it asks.
#[test]
#[ignore]
fn choose_in_pc_to_an_image() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Desktop");
    std::fs::create_dir_all(root.join("Store reports")).unwrap();
    std::fs::create_dir_all(root.join("Scans")).unwrap();
    std::fs::write(root.join("Store reports/week 49.pdf"), vec![0; 1_200_000]).unwrap();
    for (name, size) in [
        ("Inventory December.xlsx", 420_000),
        ("Budget 2027.xlsx", 88_000),
        ("Meeting notes with a name too long for two lines of an icon.docx", 24_000),
        ("Store tour.mp4", 7_340_032),
        ("Notes.txt", 5),
    ] {
        std::fs::write(root.join(name), vec![0; size]).unwrap();
    }
    for look in [Look::Windows, Look::Ubuntu] {
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let mut w = drawable(&tmp.path().join(format!("home-{look:?}-{theme:?}")), theme);
            let mut browser = carrick_gui::browser::Browser::new(Some(root.clone()));
            browser.look = look;
            browser.set_picked(&root.join("Store reports"), true, true, &w.ctx);
            browser.set_picked(&root.join("Inventory December.xlsx"), false, true, &w.ctx);
            w.state_mut().browser = Some(browser);
            std::thread::sleep(std::time::Duration::from_millis(300));
            let named = |w: &mut Window, what: &str| {
                shoot(w, &format!("20-choose-in-pc-{look:?}-{theme:?}{what}").to_lowercase());
            };
            named(&mut w, "");
            if look == Look::Ubuntu {
                button(&mut w, "More");
                named(&mut w, "-menu");
                button(&mut w, "Refresh");
                button(&mut w, "List");
                named(&mut w, "-list");
            } else {
                button(&mut w, "Delete");
                named(&mut w, "-delete");
            }
        }
    }
}

/// The red note beside "Start sending" pressed with nothing chosen.
#[test]
#[ignore]
fn empty_start_note_to_an_image() {
    let tmp = tempfile::tempdir().unwrap();
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        let mut w = drawable(&tmp.path().join(format!("home-{theme:?}")), theme);
        settle(&mut w);
        w.get_by_label("Start sending").click();
        shoot(&mut w, &format!("21-start-note-{theme:?}").to_lowercase());
    }
}

/// The Terminal style in light and dark, and the window in other languages,
/// in both styles: the main screens, drawn with a send waiting for its code.
#[test]
#[ignore]
fn styles_and_languages_to_images() {
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    let cases: &[(&str, &str, egui::Theme)] = &[
        ("terminal", "en", egui::Theme::Dark),
        ("terminal", "en", egui::Theme::Light),
        ("classic", "es", egui::Theme::Light),
        ("terminal", "es", egui::Theme::Dark),
        ("classic", "de", egui::Theme::Light),
        ("classic", "ru", egui::Theme::Light),
        ("terminal", "zh", egui::Theme::Dark),
        ("classic", "ja", egui::Theme::Light),
    ];
    for (n, (style, lang, theme)) in cases.iter().enumerate() {
        let home = tmp.path().join(format!("home-{n}"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("carrick-gui.settings"), format!("style={style}\nlanguage={lang}\n")).unwrap();
        let mut w = drawable(&home, *theme);
        let name = format!("30-{style}-{lang}-{}", if *theme == egui::Theme::Dark { "dark" } else { "light" });
        drop_on(&mut w, std::slice::from_ref(&source));
        w.state_mut().send.ticket = false;
        let start = match *lang {
            "es" => "Empezar a enviar",
            "de" => "Senden starten",
            "ru" => "Начать отправку",
            "zh" => "开始发送",
            "ja" => "送信を開始",
            _ => "Start sending",
        };
        button(&mut w, start);
        wait(&mut w, "the code", |app| sending(app).code.is_some());
        shoot(&mut w, &format!("{name}-send"));
        tab(&mut w, "Settings");
        shoot(&mut w, &format!("{name}-settings"));
        tab(&mut w, "History");
        shoot(&mut w, &format!("{name}-history"));
        w.state().jobs.iter().for_each(|j| j.stop());
        wait(&mut w, "the send to stop", |app| app.jobs.iter().all(|j| !j.is_running()));
    }
}

/// A send that goes through a relay, with its report ready to save, in the
/// narrow window where the tag used to be written over; and the choice.
#[test]
#[ignore]
fn relay_report_to_images() {
    use carrick_core::events::{Event, Route};
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    for (lang, start) in [("en", "Start sending"), ("es", "Empezar a enviar")] {
        let home = tmp.path().join(lang);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("carrick-gui.settings"), format!("language={lang}\n")).unwrap();
        let mut w = drawable(&home, egui::Theme::Light);
        w.set_size(egui::vec2(832.0, 1000.0));
        drop_on(&mut w, std::slice::from_ref(&source));
        button(&mut w, start);
        wait(&mut w, "the code", |app| sending(app).code.is_some());
        {
            let view = w.state().jobs[0].view.clone();
            let mut view = view.lock().unwrap();
            let now = std::time::Instant::now();
            for (id, route, have) in [("28279b070d", Route::Relay, 22_963_814), ("bf5b723557", Route::Direct, 556_793_856)] {
                view.apply(Event::ReceiverJoined { receiver: id.into() }, now);
                view.apply(Event::ReceiverRoute { receiver: id.into(), route }, now);
                view.apply(Event::ReceiverProgress { receiver: id.into(), have, total: 1_352_914_698 }, now);
            }
            view.apply(Event::RelayReport { receiver: Some("28279b070d".into()), path: "report.txt".into() }, now);
        }
        shoot(&mut w, &format!("40-relay-report-{lang}"));
        tab(&mut w, "Settings");
        tab(&mut w, "Settings: Transfers");
        shoot(&mut w, &format!("41-relay-report-setting-{lang}"));
    }
}

/// The question when the date of this computer is wrong.
#[test]
#[ignore]
fn wrong_date_to_images() {
    use carrick_core::events::Event;
    use std::time::{Duration, Instant, SystemTime};
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    for (lang, start) in [("en", "Start sending"), ("es", "Empezar a enviar")] {
        let home = tmp.path().join(lang);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("carrick-gui.settings"), format!("language={lang}\n")).unwrap();
        let mut w = drawable(&home, egui::Theme::Light);
        drop_on(&mut w, std::slice::from_ref(&source));
        button(&mut w, start);
        wait(&mut w, "the code", |app| sending(app).code.is_some());
        let a_year_ago = SystemTime::now() - Duration::from_secs(365 * 86_400);
        w.state().jobs[0].view.lock().unwrap().apply(Event::WrongDate { today: a_year_ago }, Instant::now());
        shoot(&mut w, &format!("42-wrong-date-{lang}"));
    }
}

/// Settings, Security and Network, and what a send's card says of them. The
/// firewall is a made-up one: no rule of this computer is read or changed.
#[test]
#[ignore]
fn protections_to_images() {
    use carrick_core::{choices::{Choices, Expiry}, events::Event};
    use std::time::{Duration, Instant};
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    for (lang, style, theme, width) in [
        ("en", "classic", egui::Theme::Light, 1000.0),
        ("es", "classic", egui::Theme::Dark, 1000.0),
        ("es", "terminal", egui::Theme::Dark, 1000.0),
        ("de", "classic", egui::Theme::Light, 640.0),
        ("ja", "classic", egui::Theme::Light, 1000.0),
    ] {
        let name = format!("{lang}-{style}");
        let path = tmp.path().join(&name);
        let home = Home::at(&path).unwrap();
        std::fs::write(path.join("carrick-gui.settings"), format!("style={style}\nlanguage={lang}\n")).unwrap();
        let mut w = drawable(&path, theme);
        w.set_size(egui::vec2(width + 16.0, 716.0));
        w.state_mut().firewall = cfg!(not(feature = "store")).then(|| carrick_gui::firewall::Firewall::new(|| true, |_| Ok(())));
        tab(&mut w, "Settings");
        tab(&mut w, "Settings: Security");
        shoot(&mut w, &format!("50-security-{name}"));
        tab(&mut w, "Settings: Network");
        wait(&mut w, "the made-up rules", |app| app.firewall.as_ref().is_none_or(|f| f.state().public.is_some()));
        shoot(&mut w, &format!("51-network-{name}"));
        // Everything away from how it comes.
        Choices { port: Some(47820), upnp: false, expires: Expiry::Hour, approve: false }.write(&home).unwrap();
        let mut w = drawable(&path, theme);
        w.set_size(egui::vec2(width + 16.0, 716.0));
        w.state_mut().firewall = cfg!(not(feature = "store")).then(|| carrick_gui::firewall::Firewall::new(|| false, |_| Ok(())));
        tab(&mut w, "Settings");
        tab(&mut w, "Settings: Network");
        wait(&mut w, "the made-up rules", |app| app.firewall.as_ref().is_none_or(|f| f.state().public.is_some()));
        shoot(&mut w, &format!("52-network-changed-{name}"));
        tab(&mut w, "Transfers");
        w.state_mut().choose(vec![source.clone()]);
        settle(&mut w);
        w.state_mut().choices.port = None;
        let start = match lang {
            "es" => "Empezar a enviar",
            "de" => "Senden starten",
            "ja" => "送信を開始",
            _ => "Start sending",
        };
        button(&mut w, start);
        wait(&mut w, "the code", |app| sending(app).code.is_some());
        let view = w.state().jobs[0].view.clone();
        view.lock().unwrap().apply(Event::Port { wanted: 47820, used: 47820 }, Instant::now());
        shoot(&mut w, &format!("53-send-expires-{name}"));
        view.lock().unwrap().apply(Event::Port { wanted: 47820, used: 53012 }, Instant::now());
        shoot(&mut w, &format!("54-port-taken-{name}"));
        {
            let mut view = view.lock().unwrap();
            let now = Instant::now();
            view.apply(Event::ReceiverJoined { receiver: "28279b070d".into() }, now);
            view.apply(Event::ReceiverProgress { receiver: "28279b070d".into(), have: 4_000_000, total: 9_741_600 }, now);
            view.apply(Event::Expired { finishing: 1 }, now + Duration::from_secs(1));
        }
        shoot(&mut w, &format!("55-expired-{name}"));
        w.state().jobs.iter().for_each(|j| j.stop());
        wait(&mut w, "the send to stop", |app| app.jobs.iter().all(|j| !j.is_running()));
    }
}

/// The lock and the question about who may receive. The lock is one of the
/// test's own, and Windows Hello a made-up one.
#[test]
#[ignore]
fn lock_and_approval_to_images() {
    use carrick_core::{approval::Request, events::{Event, Route}, identity::Identity, lock::{Remember, Session}};
    use std::sync::Arc;
    let tmp = tempfile::tempdir().unwrap();
    let source = sample_tree(&tmp.path().join("source"));
    for (lang, style, theme, width, send, start) in [
        ("en", "classic", egui::Theme::Light, 1000.0, "Transfers", "Start sending"),
        ("es", "classic", egui::Theme::Dark, 1000.0, "Transfers", "Empezar a enviar"),
        ("de", "terminal", egui::Theme::Dark, 640.0, "Transfers", "Senden starten"),
    ] {
        let name = format!("{lang}-{style}");
        let path = tmp.path().join(&name);
        let home = Home::at(&path).unwrap();
        std::fs::write(path.join("carrick-gui.settings"), format!("style={style}\nlanguage={lang}\n")).unwrap();
        let mut w = drawable(&path, theme);
        w.set_size(egui::vec2(width + 16.0, 716.0));
        w.state_mut().asks.hello_available = Arc::new(|| true);
        w.state_mut().asks.hello = Arc::new(|_| Err(anyhow::anyhow!("Windows Hello had too many wrong tries")));
        w.state_mut().asks.prove = Arc::new(|| Ok(Identity::for_tests()));
        let frames = |w: &mut Window| {
            for _ in 0..40 {
                w.step();
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
        };
        tab(&mut w, "Settings");
        tab(&mut w, "Settings: Security");
        frames(&mut w);
        shoot(&mut w, &format!("60-security-{name}"));
        let lock = lock_of(&home);
        lock.set_password(&lock.pass_if_off().unwrap(), "an example of one", Remember::Five).unwrap();
        frames(&mut w);
        shoot(&mut w, &format!("61-security-on-{name}"));
        button(&mut w, "Unlock: hello");
        frames(&mut w);
        shoot(&mut w, &format!("62-hello-{name}"));
        w.key_press(egui::Key::Escape);
        settle(&mut w);
        button(&mut w, "Unlock: password");
        shoot(&mut w, &format!("63-new-password-{name}"));
        w.key_press(egui::Key::Escape);
        settle(&mut w);
        tab(&mut w, send);
        tab(&mut w, "Settings");
        shoot(&mut w, &format!("64-security-locked-{name}"));
        tab(&mut w, send);
        drop_on(&mut w, std::slice::from_ref(&source));
        button(&mut w, start);
        shoot(&mut w, &format!("65-unlock-{name}"));
        w.key_press(egui::Key::Escape);
        settle(&mut w);
        let by = lock.try_password("an example of one").unwrap();
        let mut session = Session::new(lock);
        session.opened(&by);
        w.state_mut().session = session;
        w.state_mut().choices.approve = true;
        button(&mut w, start);
        wait(&mut w, "the code", |app| sending(app).code.is_some());
        shoot(&mut w, &format!("66-unlocked-send-{name}"));
        let view = w.state().jobs[0].view.clone();
        view.lock().unwrap().apply(
            Event::Asks(Request { receiver: "28279b070d".into(), name: Some("LIVING-ROOM-PC".into()), address: Some("192.0.2.34".parse().unwrap()), route: Some(Route::Direct) }),
            std::time::Instant::now(),
        );
        settle(&mut w);
        std::thread::sleep(std::time::Duration::from_millis(800));
        shoot(&mut w, &format!("67-approve-{name}"));
        {
            let mut view = view.lock().unwrap();
            view.requests.clear();
            view.kind = carrick_gui::job::Kind::Receive;
            view.name.clear();
            (view.files, view.total) = (0, 0);
            view.apply(Event::WaitingApproval, std::time::Instant::now());
        }
        shoot(&mut w, &format!("68-waiting-{name}"));
        w.state().jobs.iter().for_each(|j| j.stop());
        wait(&mut w, "the send to stop", |app| app.jobs.iter().all(|j| !j.is_running()));
    }
}
