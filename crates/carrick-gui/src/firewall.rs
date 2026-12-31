//! Whether Carrick takes connections in on networks marked as public, for the
//! switch under Settings, Network.
//!
//! The answer is in the rules of Windows Firewall, not in a file of ours:
//! `firewall.ps1`, which the installer leaves next to the programs, reads and
//! changes them (see its top). Reading needs no permission; changing asks for
//! an administrator, and whatever comes of it, the rules are read again, so
//! the switch always shows what they say. The copy of the Microsoft Store has
//! its rule in the package, which only Windows can change: no switch there.

use std::sync::{Arc, Mutex};

use eframe::egui;

type Ask = Arc<dyn Fn() -> bool + Send + Sync>;
type Change = Arc<dyn Fn(bool) -> std::io::Result<()> + Send + Sync>;

#[derive(Debug, Default, Clone)]
pub struct State {
    /// What the rules say; None until they are read.
    pub public: Option<bool>,
    /// The rules are being read or changed.
    pub busy: bool,
    /// They could not be changed: why, or that nobody agreed to.
    pub problem: Option<String>,
}

#[derive(Clone)]
pub struct Firewall {
    ask: Ask,
    change: Change,
    state: Arc<Mutex<State>>,
}

impl Firewall {
    /// `ask` reads the rules and `change` changes them; both may take seconds.
    pub fn new(ask: impl Fn() -> bool + Send + Sync + 'static, change: impl Fn(bool) -> std::io::Result<()> + Send + Sync + 'static) -> Self {
        Self { ask: Arc::new(ask), change: Arc::new(change), state: Arc::default() }
    }

    /// The firewall of this computer, for a copy that was installed with its
    /// rules; None for any other, and outside Windows.
    pub fn here() -> Option<Self> {
        #[cfg(all(windows, not(feature = "store")))]
        return windows::here();
        #[cfg(not(all(windows, not(feature = "store"))))]
        None
    }

    pub fn state(&self) -> State {
        self.state.lock().expect("lock").clone()
    }

    /// Reads the rules, in the background, unless they are known.
    pub fn look(&self, ctx: &egui::Context) {
        let mut state = self.state.lock().expect("lock");
        if state.busy || state.public.is_some() {
            return;
        }
        state.busy = true;
        drop(state);
        let (me, ctx) = (self.clone(), ctx.clone());
        std::thread::spawn(move || me.read(None, &ctx));
    }

    /// Takes connections in on public networks, or not. The switch moves
    /// only once the rules say so.
    pub fn set(&self, on: bool, ctx: &egui::Context) {
        let mut state = self.state.lock().expect("lock");
        if state.busy {
            return;
        }
        state.busy = true;
        state.problem = None;
        drop(state);
        let (me, ctx) = (self.clone(), ctx.clone());
        std::thread::spawn(move || {
            let problem = (me.change)(on).err().map(|e| e.to_string());
            me.read(problem, &ctx);
        });
    }

    fn read(&self, problem: Option<String>, ctx: &egui::Context) {
        let public = (self.ask)();
        *self.state.lock().expect("lock") = State { public: Some(public), busy: false, problem };
        ctx.request_repaint();
    }
}

#[cfg(all(windows, not(feature = "store")))]
mod windows {
    use std::{io, os::windows::process::CommandExt, path::Path, process::Command};

    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_CANCELLED},
        System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE},
        UI::{
            Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW},
            WindowsAndMessaging::SW_HIDE,
        },
    };

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    pub fn here() -> Option<super::Firewall> {
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?.to_path_buf();
        let script = dir.join("firewall.ps1");
        if !script.is_file() {
            return None;
        }
        let shell = Path::new(&std::env::var_os("SystemRoot")?).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        // Said as the installer says it. A folder's name cannot hold quotes.
        let line = move |action: &str| {
            format!(
                r#"-NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -File "{}" -Action {action} -Dir "{}""#,
                script.display(),
                dir.display()
            )
        };
        let (reads, reading) = (line.clone(), shell.clone());
        Some(super::Firewall::new(
            move || Command::new(&reading).raw_arg(reads("Public")).creation_flags(CREATE_NO_WINDOW).status().is_ok_and(|s| s.success()),
            move |on| elevated(&shell, &line(if on { "Open" } else { "Restrict" })),
        ))
    }

    /// Runs a program as administrator, with the question Windows asks, and
    /// waits for it. An error if nobody agreed or it did not do its work.
    fn elevated(program: &Path, line: &str) -> io::Result<()> {
        let wide = |s: &std::ffi::OsStr| -> Vec<u16> { std::os::windows::ffi::OsStrExt::encode_wide(s).chain([0]).collect() };
        let (verb, file, args) = (wide("runas".as_ref()), wide(program.as_os_str()), wide(line.as_ref()));
        // SAFETY: the structure is all zeros but for what is set, as the call
        // allows, and the texts outlive it; the handle it gives is closed here.
        unsafe {
            let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
            info.lpVerb = verb.as_ptr();
            info.lpFile = file.as_ptr();
            info.lpParameters = args.as_ptr();
            info.nShow = SW_HIDE;
            if ShellExecuteExW(&mut info) == 0 {
                let e = io::Error::last_os_error();
                return Err(if e.raw_os_error() == Some(ERROR_CANCELLED as i32) { io::Error::other(super::NOT_ALLOWED) } else { e });
            }
            if info.hProcess.is_null() {
                return Err(io::Error::other("Windows did not start it"));
            }
            WaitForSingleObject(info.hProcess, INFINITE);
            let mut code = 1;
            GetExitCodeProcess(info.hProcess, &mut code);
            CloseHandle(info.hProcess);
            if code == 0 {
                Ok(())
            } else {
                Err(io::Error::other("Windows Firewall did not take the change"))
            }
        }
    }
}

/// What is said when the administrator's question is answered no.
pub const NOT_ALLOWED: &str = crate::i18n::k("no administrator allowed it");

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn settled(f: &Firewall) -> State {
        for _ in 0..500 {
            if !f.state().busy {
                return f.state();
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("it never ended");
    }

    #[test]
    fn the_switch_moves_only_when_the_rules_do() {
        let ctx = egui::Context::default();
        let rules = Arc::new(AtomicBool::new(true));
        let agrees = Arc::new(AtomicBool::new(false));
        let (read, write, yes) = (rules.clone(), rules.clone(), agrees.clone());
        let f = Firewall::new(
            move || read.load(Ordering::SeqCst),
            move |on| {
                if !yes.load(Ordering::SeqCst) {
                    return Err(std::io::Error::other(NOT_ALLOWED));
                }
                write.store(on, Ordering::SeqCst);
                Ok(())
            },
        );
        assert_eq!(f.state().public, None);
        f.look(&ctx);
        assert_eq!(settled(&f).public, Some(true));
        // The administrator's question is answered no.
        f.set(false, &ctx);
        let state = settled(&f);
        assert_eq!((state.public, state.problem.as_deref()), (Some(true), Some(NOT_ALLOWED)));
        agrees.store(true, Ordering::SeqCst);
        f.set(false, &ctx);
        let state = settled(&f);
        assert_eq!((state.public, state.problem), (Some(false), None));
        f.set(true, &ctx);
        assert_eq!(settled(&f).public, Some(true));
    }
}
