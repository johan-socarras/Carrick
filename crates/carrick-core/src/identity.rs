//! Who uses this computer, as the system knows them: their folder, Windows
//! Hello, and proving who they are to set a forgotten password again.
//!
//! On Windows the proof is Windows Hello, or, where there is none, the
//! credentials window of Windows. What is typed there comes sealed for
//! Windows and goes back to it as it is: Carrick neither opens nor keeps it.
//! On Linux it is running `sudo carrick lock reset`.

/// Proof that the system says this is the user of this session.
#[derive(Debug)]
#[must_use]
pub struct Identity(());

impl Identity {
    /// A made-up one, for tests.
    #[doc(hidden)]
    pub fn for_tests() -> Self {
        Self(())
    }
}

pub use system::{hello, hello_available, prove, user_folder};

#[cfg(unix)]
pub use system::from_sudo;

#[cfg(windows)]
mod system {
    use std::{ffi::c_void, path::PathBuf};

    use anyhow::{bail, ensure, Context, Result};
    use windows::{
        core::{factory, w, HSTRING, PSTR},
        Security::Credentials::UI::{UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability},
        Win32::{
            Foundation::{CloseHandle, ERROR_CANCELLED, HANDLE, HWND, LUID, NTSTATUS},
            Security::{
                Authentication::Identity::{
                    LsaConnectUntrusted, LsaDeregisterLogonProcess, LsaFreeReturnBuffer, LsaLogonUser, SECURITY_LOGON_TYPE,
                },
                Credentials::{CredUIPromptForWindowsCredentialsW, CREDUIWIN_ENUMERATE_CURRENT_USER, CREDUI_INFOW},
                EqualSid, GetTokenInformation, TokenUser, QUOTA_LIMITS, TOKEN_QUERY, TOKEN_SOURCE, TOKEN_USER,
            },
            System::{
                Com::CoTaskMemFree,
                Threading::{GetCurrentProcess, OpenProcessToken},
                WinRT::IUserConsentVerifierInterop,
            },
            UI::{
                Shell::{FOLDERID_Profile, SHGetKnownFolderPath, KF_FLAG_DEFAULT},
                WindowsAndMessaging::GetForegroundWindow,
            },
        },
    };
    use windows_future::IAsyncOperation;

    use super::Identity;

    /// The user's own folder, by what the system says of them and not by any
    /// variable.
    pub fn user_folder() -> Option<PathBuf> {
        // SAFETY: the text Windows gives is copied, then freed as it asks.
        unsafe {
            let path = SHGetKnownFolderPath(&FOLDERID_Profile, KF_FLAG_DEFAULT, None).ok()?;
            let text = path.to_string().ok();
            CoTaskMemFree(Some(path.0 as *const c_void));
            text.map(PathBuf::from)
        }
    }

    /// Does what waits for Windows on a thread that may wait.
    fn apart<T: Send>(work: impl FnOnce() -> T + Send) -> T {
        std::thread::scope(|s| s.spawn(work).join().expect("the thread that asks Windows"))
    }

    /// Whether this user has Windows Hello (a PIN is enough).
    pub fn hello_available() -> bool {
        apart(|| UserConsentVerifier::CheckAvailabilityAsync().and_then(|a| a.join()).is_ok_and(|a| a == UserConsentVerifierAvailability::Available))
    }

    /// Windows asks, over the window the person has in front, whether it is
    /// them. An error for anything but a yes.
    pub fn hello(why: &str) -> Result<Identity> {
        // SAFETY: a plain call; a window that is gone only leaves the
        // question without one to sit on.
        let window = unsafe { GetForegroundWindow() }.0 as usize;
        let answer = apart(|| -> windows::core::Result<UserConsentVerificationResult> {
            let interop: IUserConsentVerifierInterop = factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
            // SAFETY: the text outlives the call, which is waited for here.
            let asked: IAsyncOperation<UserConsentVerificationResult> =
                unsafe { interop.RequestVerificationForWindowAsync(HWND(window as *mut c_void), &HSTRING::from(why))? };
            asked.join()
        })
        .context("Windows Hello could not ask")?;
        match answer {
            UserConsentVerificationResult::Verified => Ok(Identity(())),
            UserConsentVerificationResult::Canceled => bail!("cancelled"),
            UserConsentVerificationResult::RetriesExhausted => bail!("Windows Hello had too many wrong tries"),
            _ => bail!("Windows Hello is not available now"),
        }
    }

    /// Proves who this is: with Windows Hello, or else with the credentials
    /// of this user of Windows.
    pub fn prove() -> Result<Identity> {
        if hello_available() {
            return hello("To set a new password for Carrick");
        }
        credentials()?;
        Ok(Identity(()))
    }

    struct Handle(HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: a handle this module was given and nobody else closes.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    /// The user a token is of, in the buffer Windows wrote it to, which is
    /// aligned for it.
    fn user_of(token: HANDLE) -> Result<Vec<u64>> {
        // SAFETY: first asked for the size, then given a buffer of that size.
        unsafe {
            let mut len = 0;
            let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
            ensure!(len > 0, "Windows did not say whose session this is");
            let mut buffer = vec![0u64; (len as usize).div_ceil(8)];
            GetTokenInformation(token, TokenUser, Some(buffer.as_mut_ptr() as *mut c_void), len, &mut len)?;
            Ok(buffer)
        }
    }

    /// The credentials window of Windows, for the user of this session and no
    /// other. What it gives is handed to Windows unopened, and wiped.
    fn credentials() -> Result<()> {
        let sealed = |buffer: *mut c_void, len: u32| {
            // SAFETY: the buffer and the size are those Windows gave; wiped so
            // that the compiler cannot leave it out, and then freed.
            unsafe {
                for i in 0..len as usize {
                    std::ptr::write_volatile((buffer as *mut u8).add(i), 0);
                }
                CoTaskMemFree(Some(buffer));
            }
        };
        // SAFETY: every pointer is to a local that outlives its call, sizes
        // are those of what they point at, and what Windows gives is freed.
        unsafe {
            let info = CREDUI_INFOW {
                cbSize: std::mem::size_of::<CREDUI_INFOW>() as u32,
                hwndParent: GetForegroundWindow(),
                pszMessageText: w!("To set a new password for Carrick, sign in as the user of this Windows session."),
                pszCaptionText: w!("Carrick"),
                ..Default::default()
            };
            let (mut package, mut buffer, mut len) = (0u32, std::ptr::null_mut(), 0u32);
            let result = CredUIPromptForWindowsCredentialsW(Some(&info), 0, &mut package, None, 0, &mut buffer, &mut len, None, CREDUIWIN_ENUMERATE_CURRENT_USER);
            if result == ERROR_CANCELLED.0 {
                bail!("cancelled");
            }
            ensure!(result == 0, "Windows could not ask for the credentials (error {result})");

            let mut lsa = HANDLE::default();
            if let Err(e) = LsaConnectUntrusted(&mut lsa).ok() {
                sealed(buffer, len);
                return Err(e).context("Windows cannot check the credentials");
            }
            let mut origin = *b"Carrick\0";
            let origin = windows::Win32::Security::Authentication::Identity::LSA_STRING { Length: 7, MaximumLength: 8, Buffer: PSTR(origin.as_mut_ptr()) };
            let source = TOKEN_SOURCE { SourceName: b"Carrick\0".map(|b| b as i8), SourceIdentifier: LUID::default() };
            let (mut profile, mut profile_len, mut logon) = (std::ptr::null_mut(), 0u32, LUID::default());
            let (mut token, mut quotas, mut why) = (HANDLE::default(), QUOTA_LIMITS::default(), 0i32);
            const INTERACTIVE: SECURITY_LOGON_TYPE = SECURITY_LOGON_TYPE(2);
            let status: NTSTATUS = LsaLogonUser(
                lsa, &origin, INTERACTIVE, package, buffer, len, None, &source, &mut profile, &mut profile_len, &mut logon, &mut token, &mut quotas, &mut why,
            );
            sealed(buffer, len);
            if !profile.is_null() {
                let _ = LsaFreeReturnBuffer(profile);
            }
            let _ = LsaDeregisterLogonProcess(lsa);
            ensure!(status.is_ok(), "Windows did not accept those credentials");
            let theirs = Handle(token);
            let mut mine = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut mine)?;
            let mine = Handle(mine);
            let (theirs, mine) = (user_of(theirs.0)?, user_of(mine.0)?);
            let sid = |b: &Vec<u64>| (*(b.as_ptr() as *const TOKEN_USER)).User.Sid;
            ensure!(EqualSid(sid(&theirs), sid(&mine)).is_ok(), "those are the credentials of another user");
            Ok(())
        }
    }
}

#[cfg(unix)]
mod system {
    use std::{ffi::CStr, os::unix::ffi::OsStrExt, path::PathBuf};

    use anyhow::{bail, ensure, Context, Result};

    use super::Identity;

    /// The folder of a user, by the system's list of users and not by $HOME;
    /// with their group and name.
    fn user(uid: libc::uid_t) -> Option<(PathBuf, libc::gid_t, std::ffi::CString)> {
        let mut buffer = vec![0 as libc::c_char; 16 * 1024];
        // SAFETY: the buffer is as long as the call is told, and what it
        // points at is copied while it lives.
        unsafe {
            let mut entry: libc::passwd = std::mem::zeroed();
            let mut found = std::ptr::null_mut();
            if libc::getpwuid_r(uid, &mut entry, buffer.as_mut_ptr(), buffer.len(), &mut found) != 0 || found.is_null() || entry.pw_dir.is_null() {
                return None;
            }
            let folder = PathBuf::from(std::ffi::OsStr::from_bytes(CStr::from_ptr(entry.pw_dir).to_bytes()));
            folder.is_absolute().then(|| (folder, entry.pw_gid, CStr::from_ptr(entry.pw_name).to_owned()))
        }
    }

    pub fn user_folder() -> Option<PathBuf> {
        // SAFETY: a call that cannot fail.
        user(unsafe { libc::geteuid() }).map(|(folder, ..)| folder)
    }

    pub fn hello_available() -> bool {
        false
    }

    pub fn hello(_why: &str) -> Result<Identity> {
        bail!("Windows Hello is only on Windows")
    }

    pub fn prove() -> Result<Identity> {
        bail!("to set a forgotten password again, run in a terminal: sudo carrick lock reset")
    }

    /// For `sudo carrick lock reset`: takes the word of sudo, and at once
    /// becomes the user who ran it, for good, so that nothing in their folder
    /// is written as root.
    pub fn from_sudo() -> Result<Identity> {
        const HOW: &str = "run it with sudo: sudo carrick lock reset";
        // SAFETY: plain calls, with a name that outlives them.
        unsafe {
            ensure!(libc::geteuid() == 0, HOW);
            // Anyone can be "root" of a space of their own; that is not sudo.
            if let Ok(map) = std::fs::read_to_string("/proc/self/uid_map") {
                ensure!(map.split_whitespace().collect::<Vec<_>>() == ["0", "0", "4294967295"], HOW);
            }
            let uid: libc::uid_t = std::env::var("SUDO_UID").ok().and_then(|v| v.parse().ok()).context(HOW)?;
            if uid != 0 {
                let (_, gid, name) = user(uid).context("the system does not know the user who ran sudo")?;
                ensure!(
                    libc::initgroups(name.as_ptr(), gid as _) == 0 && libc::setgid(gid) == 0 && libc::setuid(uid) == 0,
                    "could not go back to the user who ran sudo"
                );
                ensure!(libc::geteuid() == uid && libc::setuid(0) != 0, "could not go back to the user who ran sudo");
            }
        }
        Ok(Identity(()))
    }
}
