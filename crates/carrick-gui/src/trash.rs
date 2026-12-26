//! Moving files and folders to the Recycle Bin (Windows) or the Trash, and
//! never deleting them for good: where there is no bin, as on a network
//! drive, nothing is touched and it says so.

use std::path::PathBuf;

/// Why something did not go to the bin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// That place has no bin: it would have been deleted for good.
    NoBin,
    Other(String),
}

/// Moves `paths` to the bin. It can take a while: not for the window's thread.
#[cfg(windows)]
pub fn move_to_bin(paths: &[PathBuf]) -> Result<(), Problem> {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    use windows::{
        core::{implement, Ref, Result as Win, HRESULT, HSTRING, PCWSTR},
        Win32::{
            Foundation::E_ABORT,
            System::Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
            },
            UI::Shell::{
                FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem,
                SHCreateItemFromParsingName, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO, FOF_NO_UI,
                TSF_DELETE_RECYCLE_IF_POSSIBLE,
            },
        },
    };

    /// Stops the operation at anything Windows is about to delete for good.
    /// Windows says it in the flags it hands over before each item.
    #[implement(IFileOperationProgressSink)]
    struct OnlyToTheBin {
        no_bin: Arc<AtomicBool>,
    }

    #[allow(non_snake_case)]
    impl IFileOperationProgressSink_Impl for OnlyToTheBin_Impl {
        fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> Win<()> {
            if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
                self.no_bin.store(true, Ordering::Relaxed);
                return Err(E_ABORT.into());
            }
            Ok(())
        }
        fn StartOperations(&self) -> Win<()> {
            Ok(())
        }
        fn FinishOperations(&self, _: HRESULT) -> Win<()> {
            Ok(())
        }
        fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Win<()> {
            Ok(())
        }
        fn PostRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> Win<()> {
            Ok(())
        }
        fn PreMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Win<()> {
            Ok(())
        }
        fn PostMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> Win<()> {
            Ok(())
        }
        fn PreCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Win<()> {
            Ok(())
        }
        fn PostCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> Win<()> {
            Ok(())
        }
        fn PostDeleteItem(&self, _: u32, _: Ref<IShellItem>, _: HRESULT, _: Ref<IShellItem>) -> Win<()> {
            Ok(())
        }
        fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Win<()> {
            Ok(())
        }
        fn PostNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: &PCWSTR, _: u32, _: HRESULT, _: Ref<IShellItem>) -> Win<()> {
            Ok(())
        }
        fn UpdateProgress(&self, _: u32, _: u32) -> Win<()> {
            Ok(())
        }
        fn ResetTimer(&self) -> Win<()> {
            Ok(())
        }
        fn PauseTimer(&self) -> Win<()> {
            Ok(())
        }
        fn ResumeTimer(&self) -> Win<()> {
            Ok(())
        }
    }

    /// Lets go of COM when everything that used it is gone.
    struct Com;
    impl Drop for Com {
        fn drop(&mut self) {
            // SAFETY: only made after CoInitializeEx went well on this thread.
            unsafe { CoUninitialize() };
        }
    }

    let no_bin = Arc::new(AtomicBool::new(false));
    // SAFETY: plain COM calls, on objects that live until the end of the block.
    let done = (|| -> Win<bool> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
            let _com = Com;
            let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            operation.SetOperationFlags(FOF_NO_UI | FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOFX_EARLYFAILURE)?;
            let sink: IFileOperationProgressSink = OnlyToTheBin { no_bin: no_bin.clone() }.into();
            for path in paths {
                let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None)?;
                operation.DeleteItem(&item, &sink)?;
            }
            operation.PerformOperations()?;
            Ok(!operation.GetAnyOperationsAborted()?.as_bool())
        }
    })();
    if no_bin.load(Ordering::Relaxed) {
        return Err(Problem::NoBin);
    }
    match done {
        Ok(true) => Ok(()),
        Ok(false) => Err(Problem::Other(windows::core::Error::from(E_ABORT).message())),
        Err(e) => Err(Problem::Other(e.message())),
    }
}

/// Moves `paths` to the Trash with `gio`, which comes with GLib and is what
/// the desktop's own file manager goes by. It fails, and deletes nothing,
/// where there is no Trash.
#[cfg(not(windows))]
pub fn move_to_bin(paths: &[PathBuf]) -> Result<(), Problem> {
    let out = std::process::Command::new("gio")
        .args(["trash", "--"])
        .args(paths)
        .output()
        .map_err(|e| Problem::Other(format!("gio: {e}")))?;
    if out.status.success() {
        return Ok(());
    }
    Err(Problem::Other(String::from_utf8_lossy(&out.stderr).trim().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With the real bin of this computer: `CARRICK_TRASH_IN` is a folder to
    /// make the file in, the home if unset, and `CARRICK_TRASH_NO_BIN` says it has no bin.
    #[test]
    #[ignore]
    fn goes_to_the_real_bin_or_stays() {
        let base = std::env::var_os("CARRICK_TRASH_IN").map(PathBuf::from).unwrap_or_else(|| {
            // Not the temporary folder: on Linux it may be in memory, with no Trash.
            directories::UserDirs::new().expect("a home").home_dir().to_path_buf()
        });
        let file = base.join(format!("carrick trash test {} ñ.txt", std::process::id()));
        let folder = base.join(format!("carrick trash test {}", std::process::id()));
        std::fs::write(&file, b"from Carrick's tests").unwrap();
        std::fs::create_dir_all(folder.join("inside")).unwrap();
        std::fs::write(folder.join("inside/one.txt"), b"x").unwrap();
        let result = move_to_bin(&[file.clone(), folder.clone()]);
        println!("{result:?}");
        if std::env::var_os("CARRICK_TRASH_NO_BIN").is_some() {
            assert!(result.is_err());
            assert!(file.exists() && folder.join("inside/one.txt").exists(), "deleted for good");
            std::fs::remove_file(file).unwrap();
            std::fs::remove_dir_all(folder).unwrap();
        } else {
            assert_eq!(result, Ok(()));
            assert!(!file.exists() && !folder.exists());
        }
    }
}
