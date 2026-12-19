//! The title bars of Carrick's windows on Windows, in the theme chosen.
//!
//! winit tells Windows the theme through an old, undocumented call, and the
//! title bar stays as it was drawn until the window's activation changes: a
//! window opened in light mode on a dark system kept a dark bar until the
//! person clicked outside it. Here every window of Carrick that is on screen
//! also gets the documented attribute (`DWMWA_USE_IMMERSIVE_DARK_MODE`) and
//! has its frame drawn again at once, as an activation change would: when it
//! is first seen, again when the window says it told winit the theme (winit
//! does it after the frame, so after the first time), half a second later in
//! case anything else drew it meanwhile, and whenever the theme changes.
//! Elsewhere this does nothing.

use std::time::Duration;

/// How long after a window is first seen its title bar is drawn once more.
#[cfg(windows)]
const AGAIN_AFTER: Duration = Duration::from_millis(500);

/// Makes the title bar of every window of this program that is on screen
/// dark or light, as `dark` says. `again` draws every one once more, for
/// when winit was just told the theme. Returns when it wants to be called
/// again, if it does.
#[cfg(windows)]
pub fn keep(dark: bool, again: bool) -> Option<Duration> {
    use std::{
        collections::HashMap,
        sync::{Mutex, OnceLock},
        time::Instant,
    };

    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM},
        Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE},
        System::Threading::GetCurrentProcessId,
        UI::WindowsAndMessaging::{
            DefWindowProcW, EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible,
            SetWindowPos, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
            WM_NCACTIVATE,
        },
    };

    /// The class winit registers its windows with.
    const WINIT_CLASS: &str = "Window Class";

    /// What each window was last drawn as, when it was first seen, and
    /// whether it had its second drawing.
    struct Painted {
        dark: bool,
        seen: Instant,
        redrawn: bool,
    }
    static PAINTED: OnceLock<Mutex<HashMap<isize, Painted>>> = OnceLock::new();

    unsafe extern "system" fn found(hwnd: HWND, list: LPARAM) -> windows_sys::core::BOOL {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == unsafe { GetCurrentProcessId() } && unsafe { IsWindowVisible(hwnd) } != 0 {
            let mut name = [0u16; 64];
            let len = unsafe { GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32) };
            if String::from_utf16_lossy(&name[..len.max(0) as usize]) == WINIT_CLASS {
                let list = unsafe { &mut *(list as *mut Vec<isize>) };
                list.push(hwnd as isize);
            }
        }
        1
    }

    fn draw(hwnd: isize, dark: bool) {
        let hwnd = hwnd as HWND;
        let value: windows_sys::core::BOOL = dark.into();
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                &value as *const _ as *const core::ffi::c_void,
                size_of::<windows_sys::core::BOOL>() as u32,
            );
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE,
            );
            // An active window keeps the caption it drew until its activation
            // changes: draw it once as the other state and back. Straight to
            // Windows' own handling, so winit sees no change of focus.
            let active = GetForegroundWindow() == hwnd;
            DefWindowProcW(hwnd, WM_NCACTIVATE, (!active) as usize, 0);
            DefWindowProcW(hwnd, WM_NCACTIVATE, active as usize, 0);
        }
    }

    let mut windows: Vec<isize> = Vec::new();
    unsafe { EnumWindows(Some(found), &mut windows as *mut Vec<isize> as LPARAM) };

    let now = Instant::now();
    let mut painted = PAINTED.get_or_init(Default::default).lock().expect("title bars");
    // Windows closed since: their handles may be given to other windows.
    painted.retain(|hwnd, _| windows.contains(hwnd));
    let mut next: Option<Duration> = None;
    for hwnd in windows {
        match painted.get_mut(&hwnd) {
            Some(p) if p.dark == dark && !again => {
                if !p.redrawn {
                    let since = now.duration_since(p.seen);
                    if since >= AGAIN_AFTER {
                        draw(hwnd, dark);
                        p.redrawn = true;
                    } else {
                        let left = AGAIN_AFTER - since;
                        next = Some(next.map_or(left, |n| n.min(left)));
                    }
                }
            }
            Some(p) => {
                draw(hwnd, dark);
                p.dark = dark;
            }
            None => {
                draw(hwnd, dark);
                painted.insert(hwnd, Painted { dark, seen: now, redrawn: false });
                next = Some(next.map_or(AGAIN_AFTER, |n| n.min(AGAIN_AFTER)));
            }
        }
    }
    next
}

#[cfg(not(windows))]
pub fn keep(_dark: bool, _again: bool) -> Option<Duration> {
    None
}

/// What a window does each frame: keeps the title bars, redrawing them all
/// the frame after `told_last_frame` (when winit was told the theme), and
/// asks for the frames that needs.
pub fn keep_in(ctx: &eframe::egui::Context, told_last_frame: bool) {
    let dark = ctx.theme() == eframe::egui::Theme::Dark;
    if let Some(wait) = keep(dark, told_last_frame) {
        ctx.request_repaint_after(wait);
    }
}
