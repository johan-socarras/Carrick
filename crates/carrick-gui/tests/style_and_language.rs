//! The style and the language chosen under Settings. Apart from the other
//! window tests: both are the program's own, not one window's, and the tests
//! of a file run side by side in one program.

mod common;

use common::*;
use eframe::egui::Role;
use egui_kittest::kittest::Queryable;
use carrick_gui::{i18n::Lang, prefs::Prefs};

#[test]
fn terminal_and_a_language_are_chosen_and_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let home_dir = tmp.path().join("home");
    let mut w = window(&home_dir, offline());
    tab(&mut w, "Settings");
    assert!(shows(&w, "Style"));
    assert!(!w.state().prefs.terminal, "Classic is the style until one is chosen");

    // Terminal, at once: the buttons read like a terminal's.
    w.get_by_role_and_label(Role::Button, "Style: Terminal").click();
    settle(&mut w);
    assert!(w.state().prefs.terminal);
    tab(&mut w, "Transfers");
    assert!(shows(&w, "[ start sending ]"), "the main button is not drawn as in a terminal");

    // Spanish: the words change, the names tests and screen readers use for
    // the tabs do not.
    w.state_mut().prefs.language = Some(Lang::Es);
    settle(&mut w);
    assert!(shows(&w, "[ empezar a enviar ]"));
    tab(&mut w, "Settings");
    assert!(shows(&w, "Apariencia") && shows(&w, "Idioma"));

    // Both kept for the next time.
    w.state_mut().prefs.write(&carrick_core::home::Home::at(&home_dir).unwrap()).unwrap();
    let kept = Prefs::read(&carrick_core::home::Home::at(&home_dir).unwrap());
    assert!(kept.terminal);
    assert_eq!(kept.language, Some(Lang::Es));
    let mut next = window(&home_dir, offline());
    settle(&mut next);
    assert!(next.state().prefs.terminal && next.state().prefs.language == Some(Lang::Es));
    assert!(shows(&next, "Suelta aquí archivos o una carpeta"));

    // And back to Classic in English.
    next.state_mut().prefs.terminal = false;
    next.state_mut().prefs.language = Some(Lang::En);
    settle(&mut next);
    assert!(shows(&next, "Drop files or a folder here"));
    assert!(!shows(&next, "[ start sending ]"));
}
