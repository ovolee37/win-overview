//! What the two processes agree on. The guard owns the shortcuts and the tray icon and always
//! runs. The UI loads the graphics driver and runs only when needed. They only send each other
//! window messages with numbers, never pointers. Window pictures travel by WM_COPYDATA.

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Window class of the guard and of the UI
pub const CLASS: PCWSTR = w!("win_overview_main");
pub const UI_CLASS: PCWSTR = w!("win_overview_ui");

// To both: WPARAM as in `hook` (0 open or close, otherwise step, confirm, cancel)
pub const WM_TOGGLE: u32 = WM_APP + 1;
pub const WM_SETTINGS: u32 = WM_APP + 5;

// From the UI to the guard, LPARAM is always the UI's window
/// Ready for messages
pub const WM_READY: u32 = WM_APP + 10;
/// WPARAM: `OPEN` and `BUSY`
pub const WM_STATE: u32 = WM_APP + 11;
/// WPARAM 1 starts recording a shortcut, 0 cancels it.
pub const WM_RECORD: u32 = WM_APP + 12;
/// The configuration was saved.
pub const WM_CONFIG: u32 = WM_APP + 13;

/// The overview is open and accepts keys.
pub const OPEN: usize = 1;
/// Some window of the UI is still visible.
pub const BUSY: usize = 2;

pub fn post(to: HWND, message: u32, wp: usize, lp: isize) -> bool {
    unsafe { PostMessageW(Some(to), message, WPARAM(wp), LPARAM(lp)).is_ok() }
}
