//! What the person chose under Settings, kept between runs, and starting
//! Carrick with the computer.
//!
//! The choices live in `carrick-gui.settings` in Carrick's data folder, one
//! `name=on` or `name=off` per line, `history-shows=<n>`, `style=classic` or
//! `style=terminal`, and `language=<code>` (none: as the system is). Starting with the computer is not kept
//! there: it is whatever the system says (the Run key of the user on Windows,
//! an autostart entry on Linux), so turning it off elsewhere shows here too.

use std::path::PathBuf;

use carrick_core::home::Home;

use crate::i18n::Lang;

/// The argument the system starts Carrick with when the person logs in.
pub const BACKGROUND: &str = "--background";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prefs {
    /// Resume what was interrupted as soon as Carrick opens, without asking.
    pub resume_by_itself: bool,
    /// System notifications when a transfer ends, fails or needs an answer.
    pub notify: bool,
    /// Open the folder of a receive as soon as it finishes.
    pub open_when_received: bool,
    /// Ask before closing the window while something is copying.
    pub ask_before_closing: bool,
    /// How many finished transfers History shows, from 1 to HISTORY_KEEPS.
    pub history_shows: usize,
    /// The Terminal style instead of the Classic one.
    pub terminal: bool,
    /// The language chosen; None: as the system is.
    pub language: Option<Lang>,
}

/// What History shows unless Settings says otherwise.
pub const HISTORY_SHOWS: usize = 3;

impl Default for Prefs {
    fn default() -> Self {
        Self { resume_by_itself: false, notify: true, open_when_received: false, ask_before_closing: true, history_shows: HISTORY_SHOWS, terminal: false, language: None }
    }
}

impl Prefs {
    fn file(home: &Home) -> PathBuf {
        home.root().join("carrick-gui.settings")
    }

    pub fn read(home: &Home) -> Self {
        let mut prefs = Self::default();
        let Ok(text) = std::fs::read_to_string(Self::file(home)) else { return prefs };
        for line in text.lines() {
            let Some((name, value)) = line.split_once('=') else { continue };
            let on = value.trim() == "on";
            match name.trim() {
                "resume-by-itself" => prefs.resume_by_itself = on,
                "notify" => prefs.notify = on,
                "open-when-received" => prefs.open_when_received = on,
                "ask-before-closing" => prefs.ask_before_closing = on,
                "style" => prefs.terminal = value.trim() == "terminal",
                "language" => prefs.language = Lang::from_code(value.trim()),
                "history-shows" => {
                    if let Ok(n) = value.trim().parse::<usize>() {
                        prefs.history_shows = n.clamp(1, carrick_core::running::HISTORY_KEEPS);
                    }
                }
                _ => {}
            }
        }
        prefs
    }

    pub fn write(&self, home: &Home) -> std::io::Result<()> {
        let word = |on: bool| if on { "on" } else { "off" };
        let text = format!(
            "resume-by-itself={}\nnotify={}\nopen-when-received={}\nask-before-closing={}\nhistory-shows={}\nstyle={}\nlanguage={}\n",
            word(self.resume_by_itself),
            word(self.notify),
            word(self.open_when_received),
            word(self.ask_before_closing),
            self.history_shows,
            if self.terminal { "terminal" } else { "classic" },
            self.language.map(Lang::code).unwrap_or("system")
        );
        std::fs::write(Self::file(home), text)
    }
}

/// Whether the transfers recorded here include some that nothing runs and
/// that did not end: what a power cut or a closed window leaves.
pub fn anything_interrupted(home: &Home) -> bool {
    home.list()
        .map(|records| records.iter().any(|r| r.state == carrick_core::home::State::Active && !r.is_spent() && !home.is_running(&r.id)))
        .unwrap_or(false)
}

/// How the system calls starting with it, for the Settings screen.
pub fn start_label() -> &'static str {
    if cfg!(windows) {
        crate::i18n::k("Start with Windows")
    } else {
        crate::i18n::k("Start when I log in")
    }
}

/// Whether the system starts Carrick when the person logs in.
pub fn starts_with_system() -> bool {
    #[cfg(all(windows, feature = "store"))]
    {
        carrick_core::package::starts_at_sign_in().unwrap_or(false)
    }
    #[cfg(all(windows, not(feature = "store")))]
    {
        hidden(std::process::Command::new("reg").args(["query", RUN_KEY, "/v", "Carrick"]))
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(windows))]
    {
        autostart_file().is_some_and(|f| f.is_file())
    }
}

/// Makes the system start Carrick when the person logs in, or stop doing it.
/// It starts with `--background`: it only stays open when there is
/// something interrupted to resume or tell about.
pub fn set_start_with_system(on: bool) -> std::io::Result<()> {
    #[cfg(all(windows, feature = "store"))]
    {
        carrick_core::package::start_at_sign_in(on).map_err(|e| std::io::Error::other(format!("{e:#}")))
    }
    #[cfg(not(all(windows, feature = "store")))]
    let exe = std::env::current_exe()?;
    #[cfg(all(windows, not(feature = "store")))]
    {
        let mut command = std::process::Command::new("reg");
        if on {
            let value = format!("\"{}\" {BACKGROUND}", exe.display());
            command.args(["add", RUN_KEY, "/v", "Carrick", "/t", "REG_SZ", "/d", &value, "/f"]);
        } else {
            command.args(["delete", RUN_KEY, "/v", "Carrick", "/f"]);
        }
        let status = hidden(&mut command).status()?;
        if !status.success() && on {
            return Err(std::io::Error::other(format!("reg.exe ended with {status}")));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let Some(file) = autostart_file() else {
            return Err(std::io::Error::other("no folder for programs that start at login"));
        };
        if on {
            std::fs::create_dir_all(file.parent().expect("a parent folder"))?;
            std::fs::write(&file, desktop_entry(&exe))
        } else {
            match std::fs::remove_file(&file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        }
    }
}

#[cfg(all(windows, not(feature = "store")))]
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// Runs a console program without flashing a console window.
#[cfg(all(windows, not(feature = "store")))]
fn hidden(command: &mut std::process::Command) -> &mut std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
}

#[cfg(not(windows))]
fn autostart_file() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| directories::BaseDirs::new().map(|d| d.home_dir().join(".config")))?;
    Some(config.join("autostart").join("carrick.desktop"))
}

#[cfg(not(windows))]
fn desktop_entry(exe: &std::path::Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=Carrick\nComment=Resumes transfers cut short by a restart\nExec=\"{}\" {BACKGROUND}\nIcon=carrick\nX-GNOME-Autostart-enabled=true\nNoDisplay=true\n",
        exe.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_are_kept_between_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let home = Home::at(tmp.path()).unwrap();
        assert_eq!(Prefs::read(&home), Prefs::default());
        assert_eq!(Prefs::read(&home).history_shows, 3);
        let chosen = Prefs { resume_by_itself: true, notify: false, open_when_received: true, ask_before_closing: false, history_shows: 12, terminal: true, language: Some(crate::i18n::Lang::Ja) };
        chosen.write(&home).unwrap();
        assert_eq!(Prefs::read(&home), chosen);
    }

    #[test]
    fn history_shows_stays_within_what_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let home = Home::at(tmp.path()).unwrap();
        std::fs::write(Prefs::file(&home), "history-shows=0\n").unwrap();
        assert_eq!(Prefs::read(&home).history_shows, 1);
        std::fs::write(Prefs::file(&home), "history-shows=5000\n").unwrap();
        assert_eq!(Prefs::read(&home).history_shows, carrick_core::running::HISTORY_KEEPS);
    }
}
