//! Icon in the notification area with its context menu, and the autostart entry.

use crate::windows_enum::wide;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, PartialEq)]
pub enum MenuItem {
    Show = 1,
    Settings,
    Autostart,
    Quit,
}

pub struct Tray {
    data: NOTIFYICONDATAW,
}

impl Tray {
    /// Mouse events arrive at `hwnd` as `message`.
    pub fn new(hwnd: HWND, message: u32) -> Result<Tray> {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: message,
            hIcon: make_icon()?,
            ..Default::default()
        };
        for (d, s) in data.szTip.iter_mut().zip(wide("Window overview")) {
            *d = s;
        }
        let t = Tray { data };
        t.add();
        Ok(t)
    }

    /// Also call this after the taskbar has restarted ("TaskbarCreated").
    pub fn add(&self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &self.data);
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.data);
            let _ = DestroyIcon(self.data.hIcon);
        }
    }
}

/// Shows the menu at the mouse pointer. Must not hold a borrow of application data, because
/// Windows keeps processing messages in the meantime.
pub fn menu(hwnd: HWND) -> Option<MenuItem> {
    use MenuItem::*;
    unsafe {
        let m = CreatePopupMenu().ok()?;
        let item = |i: MenuItem, text: PCWSTR, flags| {
            let _ = AppendMenuW(m, MF_STRING | flags, i as usize, text);
        };
        let line = || {
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        };
        item(Show, w!("Show overview"), MF_STRING);
        line();
        item(Settings, w!("Settings"), MF_STRING);
        item(Autostart, w!("Start with Windows"), if autostart() { MF_CHECKED } else { MF_UNCHECKED });
        line();
        item(Quit, w!("Quit"), MF_STRING);
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        // Without a foreground window the menu does not close on a click next to it.
        let _ = SetForegroundWindow(hwnd);
        let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, None, hwnd, None).0;
        let _ = DestroyMenu(m);
        [Show, Settings, Autostart, Quit].into_iter().find(|i| *i as i32 == id)
    }
}

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const NAME: PCWSTR = w!("win-overview");
const TASK: &str = "win-overview";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Calls schtasks.exe without a console window. None if it fails.
fn schtasks(args: &[&str]) -> Option<String> {
    let o = Command::new(system32("schtasks.exe")).args(args).creation_flags(CREATE_NO_WINDOW).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

fn system32(file: &str) -> PathBuf {
    let mut buf = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    PathBuf::from(String::from_utf16_lossy(&buf[..n])).join(file)
}

/// State of the task created by install.ps1, None if there is none
fn task_enabled() -> Option<bool> {
    let xml = schtasks(&["/Query", "/TN", TASK, "/XML"])?;
    Some(!xml.contains("<Enabled>false</Enabled>"))
}

/// When set up with install.ps1, a task starts the program (as administrator),
/// otherwise an ordinary Run entry does.
pub fn autostart() -> bool {
    task_enabled().unwrap_or_else(run_entry)
}

fn run_entry() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, NAME, RRF_RT_REG_SZ, None, None, None).is_ok() }
}

pub fn set_autostart(on: bool) -> Result<()> {
    if task_enabled().is_some() {
        let state = if on { "/ENABLE" } else { "/DISABLE" };
        return schtasks(&["/Change", "/TN", TASK, state]).map(|_| ()).ok_or_else(|| E_ACCESSDENIED.into());
    }
    unsafe {
        if on {
            let exe = std::env::current_exe().map_err(|_| windows::core::Error::from(E_FAIL))?;
            let v = wide(&format!("\"{}\"", exe.display()));
            let bytes = (v.len() * 2) as u32;
            RegSetKeyValueW(HKEY_CURRENT_USER, RUN, NAME, REG_SZ.0, Some(v.as_ptr() as *const _), bytes).ok()
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME).ok()
        }
    }
}

pub fn open_config() {
    // Fixed path: a search for "notepad.exe" could be redirected to another program.
    let _ = Command::new(system32("notepad.exe")).arg(crate::config::Config::path()).spawn();
}

/// Four tiles, 32 x 32 pixels
fn make_icon() -> Result<HICON> {
    let mut px = vec![0u8; 32 * 32 * 4];
    for y in 0..32 {
        for x in 0..32 {
            let on = |v: usize| (3..15).contains(&v) || (17..29).contains(&v);
            if on(x) && on(y) {
                let bgra = if x < 16 && y < 16 { [0xE9, 0xAE, 0x3D, 255] } else { [0xF0, 0xF0, 0xF0, 255] };
                px[(y * 32 + x) * 4..][..4].copy_from_slice(&bgra);
            }
        }
    }
    let mask = [0u8; 32 * 4];
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        CreateIcon(Some(inst), 32, 32, 1, 32, mask.as_ptr(), px.as_ptr())
    }
}
