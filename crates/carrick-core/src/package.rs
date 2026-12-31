//! The copy of the Microsoft Store: what Windows knows of a program that
//! came in a package.
//!
//! Windows gives a packaged program its own view of AppData and of the
//! registry: what it writes there, no other program sees, and a folder of the
//! same name left by another copy shows through. So this copy keeps its data
//! in the folder Windows sets apart for the package, which nothing else
//! writes to and which goes away with it, and it starts with the computer
//! through the package's own startup task, not through the registry.

use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use windows::{
    core::HSTRING,
    ApplicationModel::{Activation::ActivationKind, AppInstance, StartupTask, StartupTaskState},
    Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, WIN32_ERROR},
        Storage::Packaging::Appx::{GetCurrentApplicationUserModelId, GetCurrentPackageFamilyName},
    },
};

/// The name of the startup task in `packaging/msix/AppxManifest.xml`.
const STARTUP_TASK: &str = "CarrickStartup";

/// Reads one of the names Windows has for this package; None when this
/// program did not come in one, as while it is being developed.
fn name(read: impl Fn(&mut u32, Option<windows::core::PWSTR>) -> WIN32_ERROR) -> Option<String> {
    let mut len = 0;
    if read(&mut len, None) != ERROR_INSUFFICIENT_BUFFER {
        return None;
    }
    let mut buffer = vec![0u16; len as usize];
    if read(&mut len, Some(windows::core::PWSTR(buffer.as_mut_ptr()))).is_err() {
        return None;
    }
    String::from_utf16(&buffer).ok().map(|s| s.trim_end_matches('\0').to_string())
}

/// `JohanSocarras.Carrick_abc123…`: the package, whatever its version.
pub fn family() -> Option<String> {
    // SAFETY: the buffer, when there is one, is as long as the call is told.
    name(|len, buffer| unsafe { GetCurrentPackageFamilyName(len, buffer) })
}

/// What Windows shows this program's notifications under.
pub fn app_id() -> Option<String> {
    // SAFETY: as above.
    name(|len, buffer| unsafe { GetCurrentApplicationUserModelId(len, buffer) })
}

/// The folder Windows sets apart for this package's data.
pub fn data_folder() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(local).join("Packages").join(family()?).join("LocalState"))
}

/// Whether Windows started this program because the person signed in. Only
/// the first process of the window is told.
pub fn started_at_sign_in() -> bool {
    AppInstance::GetActivatedEventArgs().and_then(|args| args.Kind()).is_ok_and(|kind| kind == ActivationKind::StartupTask)
}

/// Does something with the startup task, on a thread that may wait for it.
fn with_task<T: Send>(work: impl FnOnce(StartupTask) -> Result<T> + Send) -> Result<T> {
    std::thread::scope(|s| {
        s.spawn(|| {
            let task = StartupTask::GetAsync(&HSTRING::from(STARTUP_TASK)).and_then(|t| t.join()).context("Windows does not know Carrick's startup task")?;
            work(task)
        })
        .join()
        .expect("the thread of the startup task")
    })
}

pub fn starts_at_sign_in() -> Result<bool> {
    with_task(|task| Ok(matches!(task.State()?, StartupTaskState::Enabled | StartupTaskState::EnabledByPolicy)))
}

pub fn start_at_sign_in(on: bool) -> Result<()> {
    with_task(|task| {
        if !on {
            return Ok(task.Disable()?);
        }
        match task.RequestEnableAsync()?.join()? {
            StartupTaskState::Enabled | StartupTaskState::EnabledByPolicy => Ok(()),
            StartupTaskState::DisabledByUser => bail!("it was turned off in Windows: turn it on in Settings, Apps, Startup"),
            _ => bail!("Windows does not allow it on this computer"),
        }
    })
}
