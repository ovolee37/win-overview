#![windows_subsystem = "windows"]
//! win-overview: Fensterübersicht für Windows 11 nach dem Vorbild von KDE Plasma.
//!
//! Aufruf ohne Argument startet das Programm oder öffnet die Übersicht der laufenden Instanz,
//! `--settings` öffnet die Einstellungen, `--quit` beendet die laufende Instanz.
//!
//! Hier steht der Wächter: ein kleiner Prozess ohne Grafik, der auf Tastenkürzel wartet. Die
//! Oberfläche (`ui`) startet er bei Bedarf mit `--ui` als zweiten Prozess und beendet sie nach
//! einer Pause wieder. Nur so gibt der Grafiktreiber seinen Speicher vollständig frei.

mod config;
mod hook;
mod ipc;
mod layout;
mod overlay;
mod settings;
mod snapshot;
mod tray;
mod ui;
mod windows_enum;

use config::Config;
use ipc::*;
use snapshot::Snapshot;
use std::cell::RefCell;
use std::collections::HashMap;
use std::os::windows::ffi::OsStrExt;
use tray::{MenuItem, Tray};
use windows::core::{w, Owned, Result, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_enum::{pcwstr, wide};

const WM_TRAY: u32 = WM_APP + 2;
const RELEASE_TIMER: usize = 1;

/// Der laufende Prozess der Oberfläche
struct Ui {
    process: Owned<HANDLE>,
    /// None, solange sie noch startet
    window: Option<HWND>,
    /// Nachrichten, die während des Starts anfielen
    waiting: Vec<(u32, usize, isize)>,
}

struct Guard {
    main: HWND,
    cfg: Config,
    tray: Tray,
    ui: Option<Ui>,
    /// Gemerkte Fensterbilder, sie überdauern die Oberfläche
    snapshots: HashMap<isize, Snapshot>,
}

thread_local! { static GUARD: RefCell<Option<Guard>> = const { RefCell::new(None) }; }

/// None, wenn der Wächter gerade beschäftigt ist: Windows ruft die Fensterprozedur auch mitten
/// aus eigenen API-Aufrufen heraus auf.
fn with<R>(f: impl FnOnce(&mut Guard) -> R) -> Option<R> {
    GUARD.with(|g| g.try_borrow_mut().ok()?.as_mut().map(f))
}

fn message_box(text: &str) {
    let t = wide(text);
    unsafe { MessageBoxW(None, pcwstr(&t), w!("win-overview"), MB_OK | MB_ICONWARNING) };
}

/// Startet dieses Programm als Oberfläche für den Wächter `main`.
fn spawn_ui(main: HWND) -> Result<Owned<HANDLE>> {
    let exe = std::env::current_exe().map_err(|_| windows::core::Error::from(E_FAIL))?;
    let path: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let mut line = wide(&format!("\"{}\" --ui {}", exe.display(), main.0 as isize));
    let start = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        // Sonst zeigt Windows beim Start kurz den Sanduhr-Zeiger.
        dwFlags: STARTF_FORCEOFFFEEDBACK,
        ..Default::default()
    };
    let mut p = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(
            PCWSTR(path.as_ptr()), Some(PWSTR(line.as_mut_ptr())), None, None, false, PROCESS_CREATION_FLAGS(0), None, None,
            &start, &mut p,
        )?;
        drop(Owned::new(p.hThread));
        let _ = AllowSetForegroundWindow(p.dwProcessId);
        Ok(Owned::new(p.hProcess))
    }
}

impl Guard {
    /// Vergisst eine abgestürzte Oberfläche.
    fn check(&mut self) {
        if self.ui.as_ref().is_some_and(|u| unsafe { WaitForSingleObject(*u.process, 0) } != WAIT_TIMEOUT) {
            self.ui = None;
            hook::set_open(false);
            hook::record(false);
        }
    }

    fn start(&mut self) -> bool {
        self.check();
        if self.ui.is_none() {
            self.ui = spawn_ui(self.main).ok().map(|process| Ui { process, window: None, waiting: vec![] });
        }
        self.ui.is_some()
    }

    fn send(&mut self, message: u32, wp: usize, lp: isize) {
        match &mut self.ui {
            Some(Ui { window: Some(h), .. }) => drop(post(*h, message, wp, lp)),
            Some(u) => u.waiting.push((message, wp, lp)),
            None => {}
        }
    }

    fn command(&mut self, mut code: usize) {
        self.check();
        if self.ui.is_none() {
            // War die Oberfläche eben noch offen und ist abgestürzt, öffnet Tab sie neu.
            if matches!(code, hook::CONFIRM | hook::CANCEL) {
                return;
            }
            code = 0;
        }
        self.stop_timer();
        if !self.start() {
            return;
        }
        if code == 0 && !hook::is_open() {
            // Schon jetzt, damit Tab und Loslassen auch während des Starts zählen
            hook::set_open(true);
        }
        self.send(WM_TOGGLE, code, 0);
    }

    fn settings(&mut self) {
        self.stop_timer();
        if self.start() {
            self.send(WM_SETTINGS, 0, 0);
        }
    }

    fn stop_timer(&self) {
        let _ = unsafe { KillTimer(Some(self.main), RELEASE_TIMER) };
    }

    fn is_current(&self, h: HWND) -> bool {
        self.ui.as_ref().is_some_and(|u| u.window == Some(h))
    }

    fn ready(&mut self, h: HWND) {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        let Some(u) = &mut self.ui else { return };
        if pid == 0 || pid != unsafe { GetProcessId(*u.process) } {
            return;
        }
        u.window = Some(h);
        self.snapshots.retain(|_, s| s.valid());
        for s in self.snapshots.values() {
            s.send(self.main, h);
        }
        for (message, wp, lp) in std::mem::take(&mut u.waiting) {
            post(h, message, wp, lp);
        }
    }

    fn state(&mut self, state: usize) {
        hook::set_open(state & OPEN != 0);
        self.stop_timer();
        if state == 0 {
            self.snapshots.retain(|_, s| s.valid());
        }
        if state == 0 && self.cfg.release_after > 0.0 {
            unsafe { SetTimer(Some(self.main), RELEASE_TIMER, (self.cfg.release_after * 1000.0) as u32, None) };
        }
    }

    /// Beendet die Oberfläche. Ein neuer Aufruf startet dann einfach die nächste.
    fn release(&mut self) {
        self.stop_timer();
        if let Some(Ui { window: Some(h), .. }) = self.ui.take() {
            post(h, WM_CLOSE, 0, 0);
        }
    }

    fn load_config(&mut self) -> std::result::Result<(), String> {
        let c = Config::load()?;
        hook::set_hotkeys(c.hotkeys()?);
        hook::block_alt_tab(c.block_alt_tab);
        if !c.snapshots {
            self.snapshots = HashMap::new();
        }
        self.cfg = c;
        Ok(())
    }
}

fn on_menu(hwnd: HWND) {
    match tray::menu(hwnd) {
        Some(MenuItem::Show) => {
            with(|g| g.command(0));
        }
        Some(MenuItem::Settings) => {
            with(Guard::settings);
        }
        Some(MenuItem::Autostart) => {
            if let Err(e) = tray::set_autostart(!tray::autostart()) {
                message_box(&format!("Autostart ließ sich nicht ändern: {e}"));
            }
        }
        Some(MenuItem::Quit) => unsafe {
            let _ = DestroyWindow(hwnd);
        },
        None => {}
    }
}

unsafe extern "system" fn main_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    thread_local! { static TASKBAR: u32 = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }; }
    let sender = HWND(lp.0 as *mut _);
    match msg {
        WM_TOGGLE => {
            with(|g| g.command(wp.0));
        }
        WM_SETTINGS => {
            with(Guard::settings);
        }
        hook::WM_RECORDED => {
            with(|g| g.send(hook::WM_RECORDED, wp.0, lp.0));
        }
        WM_READY => {
            with(|g| g.ready(sender));
        }
        WM_STATE | WM_RECORD | WM_CONFIG => {
            let error = with(|g| {
                if !g.is_current(sender) {
                    return Ok(());
                }
                match msg {
                    WM_STATE => g.state(wp.0),
                    WM_RECORD => hook::record(wp.0 != 0),
                    _ => return g.load_config(),
                }
                Ok(())
            });
            if let Some(Err(e)) = error {
                message_box(&format!("Die Konfiguration ist fehlerhaft, die bisherige gilt weiter.\n\n{e}"));
            }
        }
        WM_COPYDATA => {
            if let Some(s) = Snapshot::receive(lp) {
                with(|g| {
                    if g.cfg.snapshots && g.is_current(HWND(wp.0 as *mut _)) {
                        g.snapshots.insert(s.hwnd, s);
                    }
                });
                return LRESULT(1);
            }
        }
        WM_TIMER => {
            with(Guard::release);
        }
        WM_TRAY => match lp.0 as u32 {
            WM_LBUTTONUP => {
                with(|g| g.command(0));
            }
            WM_RBUTTONUP => on_menu(h),
            _ => {}
        },
        WM_DESTROY => PostQuitMessage(0),
        m if m == TASKBAR.with(|t| *t) => {
            with(|g| g.tray.add());
        }
        _ => return DefWindowProcW(h, msg, wp, lp),
    }
    LRESULT(0)
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--ui") {
        let guard = args.get(i + 1).and_then(|a| a.parse::<isize>().ok()).unwrap_or(0);
        return ui::run(HWND(guard as *mut _));
    }
    let quit = args.iter().any(|a| a == "--quit");
    let settings = args.iter().any(|a| a == "--settings");
    unsafe {
        // Läuft die andere Instanz mit Adminrechten, ist schon der Zugriff verboten.
        let mutex = CreateMutexW(None, false, w!("Local\\win-overview"));
        if mutex.is_err() || GetLastError() == ERROR_ALREADY_EXISTS || quit {
            if let Ok(h) = FindWindowW(CLASS, None) {
                post(h, if quit { WM_CLOSE } else if settings { WM_SETTINGS } else { WM_TOGGLE }, 0, 0);
            }
            return Ok(());
        }
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)?;
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(main_proc), hInstance: inst, lpszClassName: CLASS, ..Default::default() });
        let main = CreateWindowExW(
            WS_EX_TOOLWINDOW, CLASS, w!("win-overview"), WS_POPUP, 0, 0, 0, 0, None, None, Some(inst), None,
        )?;

        // Mit Adminrechten nähme das Fenster sonst keine Nachrichten normaler Programme an.
        // Öffnen und Beenden sind harmlos und sollen von überall gehen.
        for m in [WM_TOGGLE, WM_CLOSE, WM_SETTINGS] {
            let _ = ChangeWindowMessageFilterEx(main, m, MSGFLT_ALLOW, None);
        }

        let guard = Guard { main, cfg: Config::default(), tray: Tray::new(main, WM_TRAY)?, ui: None, snapshots: HashMap::new() };
        GUARD.with(|g| *g.borrow_mut() = Some(guard));
        if let Some(Err(e)) = with(Guard::load_config) {
            if let Ok(keys) = Config::default().hotkeys() {
                hook::set_hotkeys(keys);
            }
            message_box(&format!("Die Konfiguration ist fehlerhaft, es gelten die Standardwerte.\n\n{e}"));
        }
        let hook = hook::Hook::install(main, WM_TOGGLE)?;
        with(|g| {
            if settings {
                g.settings();
            } else if g.cfg.release_after <= 0.0 {
                // Soll sie ohnehin geladen bleiben, dann gleich, damit schon das erste Öffnen schnell ist.
                g.start();
            }
        });

        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        drop(hook);
        // Beendet auch die Oberfläche und entfernt das Tray-Symbol.
        if let Some(mut g) = GUARD.with(|g| g.borrow_mut().take()) {
            g.release();
        }
    }
    Ok(())
}
