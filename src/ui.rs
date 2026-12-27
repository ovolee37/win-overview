//! The UI process: overview and settings. It ends when the guard says so or is no longer running
//! itself.

use crate::config::{Config, Sizes};
use crate::ipc::*;
use crate::overlay::{Images, force_foreground, Action, Graphics, Overlay};
use crate::settings::{Event, Settings};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{channel, Sender};
use std::time::Instant;
use crate::{hook, overlay, settings, tray};
use windows::core::{w, Owned, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::ValidateRect;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentThread, OpenProcess, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL, INFINITE, PROCESS_SYNCHRONIZE};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_DELETE;
use windows::Win32::UI::WindowsAndMessaging::*;
use crate::snapshot::{self, Snapshot};
use crate::windows_enum::{Icon, IconLoader};

const WM_ICON: u32 = WM_APP + 3;
const WM_FOCUS_LOST: u32 = WM_APP + 4;
const TIMER: usize = 1;
const WM_PICTURE: u32 = WM_APP + 6;
const WM_SNAPSHOT: u32 = WM_APP + 7;
/// How long a remembered picture counts as fresh.
const FRESH_SECS: u64 = 30;
const REBUILD_TIMER: usize = 2;
/// Changing the resolution sends several messages in quick succession.
const REBUILD_MS: u32 = 150;

struct App {
    main: HWND,
    guard: HWND,
    /// Last reported state
    reported: Option<usize>,
    cfg: Config,
    sizes: Sizes,
    graphics: Graphics,
    overlay: Option<Overlay>,
    settings: Option<Settings>,
    images: Images,
    snapshots: HashMap<isize, Snapshot>,
    /// Last picture taken per window
    taken: HashMap<isize, Instant>,
    snapper: Sender<Job>,
    /// Windows whose icon has already been requested
    requested: HashSet<isize>,
    loader: Sender<(isize, String)>,
}

thread_local! { static APP: RefCell<Option<App>> = const { RefCell::new(None) }; }

/// Runs `f` with the application. None if it is busy: Windows also calls the window procedure
/// from within our own API calls.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

/// For measuring: if WIN_OVERVIEW_TIMING is set, the opening time is appended to that file.
/// Only in debug builds, because the installed program runs as administrator and should not
/// write files whose path another program can choose.
fn log_timing(start: Instant) {
    use std::io::Write;
    if !cfg!(debug_assertions) {
        return;
    }
    if let Some(p) = std::env::var_os("WIN_OVERVIEW_TIMING") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{:.1} ms", start.elapsed().as_secs_f64() * 1000.0);
        }
    }
}

impl App {
    fn tell(&self, message: u32, wp: usize) {
        post(self.guard, message, wp, self.main.0 as isize);
    }

    /// Tells the guard whether the overview needs keys and whether anything is still visible.
    fn report(&mut self) {
        let open = self.overlay.as_ref().is_some_and(|o| !o.closing());
        let busy = self.overlay.is_some() || self.settings.is_some();
        let state = if open { OPEN } else { 0 } | if busy { BUSY } else { 0 };
        if self.reported != Some(state) {
            self.reported = Some(state);
            self.tell(WM_STATE, state);
        }
    }

    fn toggle(&mut self) {
        match &self.overlay {
            // Still gliding back: open again at once
            Some(o) if o.closing() => self.overlay = None,
            Some(_) => return self.close(true, None),
            None => {}
        }
        let start = Instant::now();
        self.snapshots.retain(|_, s| s.valid());
        self.images.remembered = self.snapshots.iter().map(|(&h, s)| (h, (s.width as f32, s.height as f32))).collect();
        let Ok(o) = Overlay::open(&self.graphics, &self.cfg, &self.sizes, &self.images) else { return };
        log_timing(start);
        // Forget the icons of closed windows, because Windows reuses window handles.
        let open: HashSet<isize> = o.windows().map(|(h, _)| h.0 as isize).collect();
        self.images.icons.retain(|h, _| open.contains(h));
        self.requested.retain(|h| open.contains(h));
        self.overlay = Some(o);
        self.request_icons();
        unsafe { SetTimer(Some(self.main), TIMER, 250, None) };
    }

    /// Drops the closed overview and then takes pictures of the open windows.
    fn finish(&mut self) {
        let Some(o) = self.overlay.take() else { return };
        self.images.pictures.clear();
        if !self.cfg.snapshots {
            return;
        }
        for (h, _) in o.windows() {
            let key = h.0 as isize;
            let fresh = self.taken.get(&key).is_some_and(|t| t.elapsed().as_secs() < FRESH_SECS);
            if !fresh && !unsafe { IsIconic(h) }.as_bool() {
                self.taken.insert(key, Instant::now());
                let _ = self.snapper.send(Job::Take(key));
            }
        }
    }

    /// Load icons and decode remembered pictures
    fn request_icons(&mut self) {
        let Some(o) = &self.overlay else { return };
        for h in o.wanted() {
            if let (false, Some(s)) = (self.images.pictures.contains_key(&h), self.snapshots.get(&h)) {
                let _ = self.snapper.send(Job::Decode(s.clone()));
            }
        }
        for (h, exe) in o.windows() {
            if self.requested.insert(h.0 as isize) {
                let _ = self.loader.send((h.0 as isize, exe.to_string()));
            }
        }
    }

    /// Gives up the focus at once, the windows still glide back afterwards.
    fn close(&mut self, restore_focus: bool, chosen: Option<HWND>) {
        let Some(o) = self.overlay.as_mut().filter(|o| !o.closing()) else { return };
        if *o.sizes() != self.sizes {
            self.sizes = o.sizes().clone();
            self.sizes.save();
        }
        unsafe {
            let _ = KillTimer(Some(self.main), TIMER);
            if restore_focus && IsWindow(Some(o.previous())).as_bool() {
                // A game may have minimized itself when the overview opened.
                if IsIconic(o.previous()).as_bool() {
                    let _ = ShowWindowAsync(o.previous(), SW_RESTORE);
                }
                let _ = SetForegroundWindow(o.previous());
            }
        }
        if !o.start_closing(chosen) {
            self.finish();
        }
    }

    fn act(&mut self, a: Action) {
        match a {
            Action::None => self.draw(),
            Action::Cancel => self.close(true, None),
            Action::Activate(h) => {
                unsafe {
                    if IsIconic(h).as_bool() {
                        let _ = ShowWindowAsync(h, SW_RESTORE);
                    }
                }
                // As long as the overlay has the focus, it may pass it on.
                force_foreground(h);
                self.close(false, Some(h));
            }
        }
    }

    fn draw(&mut self) {
        if let Some(o) = &mut self.overlay {
            o.draw(&self.graphics, &self.images);
        }
    }

    fn open_settings(&mut self) {
        self.close(false, None);
        self.overlay = None;
        if self.settings.is_none() {
            self.settings = Settings::open(tray::autostart()).ok();
        }
        if let Some(s) = &self.settings {
            unsafe {
                let _ = ShowWindow(s.hwnd, SW_SHOWNORMAL);
            }
            force_foreground(s.hwnd);
        }
    }

    fn note(&mut self, r: std::result::Result<(), String>, ok: Option<&str>) {
        if let Some(s) = &mut self.settings {
            s.note = match r {
                Ok(()) => ok.map(|t| (t.to_string(), false)),
                Err(e) => Some((e.replace('\n', " "), true)),
            };
        }
    }

    fn on_settings(&mut self, e: Event) {
        match e {
            Event::None | Event::PickColor => return,
            Event::Redraw => {}
            Event::Changed => {
                let r = self.cfg.hotkeys().and_then(|_| self.cfg.save());
                if !self.cfg.snapshots {
                    self.snapshots.clear();
                    self.taken.clear();
                }
                if r.is_ok() {
                    self.tell(WM_CONFIG, 0);
                }
                self.note(r.map_err(|e| format!("Not saved: {e}")), None);
            }
            Event::Autostart(on) => {
                let r = tray::set_autostart(on).map_err(|e| format!("Could not change the autostart: {e}"));
                if let (Ok(()), Some(s)) = (&r, &mut self.settings) {
                    s.autostart = on;
                }
                self.note(r, None);
            }
            Event::Record(on) => self.tell(WM_RECORD, on as usize),
            Event::ResetSizes => {
                self.sizes = Sizes::default();
                self.sizes.save();
            }
            Event::OpenFile => tray::open_config(),
            Event::Reload => {
                let r = self.load_config();
                if r.is_ok() {
                    self.tell(WM_CONFIG, 0);
                }
                self.note(r, Some("Reloaded."));
            }
            Event::Preview => return self.toggle(),
            Event::Close => {
                self.tell(WM_RECORD, 0);
                self.settings = None;
                return;
            }
        }
        if let Some(s) = &self.settings {
            s.redraw();
        }
    }

    fn animate(&mut self) {
        if self.overlay.as_ref().is_some_and(|o| o.closed()) {
            self.finish();
        }
        if let Some(o) = &mut self.overlay {
            let start = Instant::now();
            o.animate(&self.graphics, &self.images);
            log_timing(start);
        }
    }

    fn load_config(&mut self) -> std::result::Result<(), String> {
        let c = Config::load()?;
        c.hotkeys()?;
        self.cfg = c;
        Ok(())
    }
}

enum Job {
    Take(isize),
    Decode(Snapshot),
}

/// Takes and decodes window pictures, at a lower priority than everything else.
fn start_snapper(main: HWND) -> Sender<Job> {
    let (tx, rx) = channel::<Job>();
    let main = main.0 as isize;
    std::thread::spawn(move || unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(loader) = IconLoader::new() else { return };
        // Pointers stay within our own process.
        fn hand_over<T>(main: isize, message: u32, h: isize, value: T) {
            let p = Box::into_raw(Box::new(value));
            if !post(HWND(main as *mut _), message, h as usize, p as isize) {
                drop(unsafe { Box::from_raw(p) });
            }
        }
        for job in rx {
            match job {
                Job::Take(h) => {
                    if let Some(s) = snapshot::take(HWND(h as *mut _), &loader) {
                        hand_over(main, WM_SNAPSHOT, h, s);
                    }
                }
                Job::Decode(s) => {
                    if let Some(p) = s.decode(&loader) {
                        hand_over(main, WM_PICTURE, s.hwnd, p);
                    }
                }
            }
        }
    });
    tx
}

/// Loads icons in the background and reports them as WM_ICON.
fn start_icon_loader(main: HWND) -> Sender<(isize, String)> {
    let (tx, rx) = channel::<(isize, String)>();
    let main = main.0 as isize;
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(loader) = IconLoader::new() else { return };
        for (h, exe) in rx {
            let Some(icon) = loader.load(HWND(h as *mut _), &exe) else { continue };
            let p = Box::into_raw(Box::new(icon));
            if PostMessageW(Some(HWND(main as *mut _)), WM_ICON, WPARAM(h as usize), LPARAM(p as isize)).is_err() {
                drop(Box::from_raw(p));
            }
        }
    });
    tx
}

unsafe extern "system" fn main_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TOGGLE => {
            with(|a| {
                let act = match (wp.0, &mut a.overlay) {
                    (0, _) => return a.toggle(),
                    (_, Some(o)) if o.closing() => return,
                    (hook::CANCEL, Some(_)) => Action::Cancel,
                    (hook::CONFIRM, Some(o)) => o.activate_selected(),
                    (code, Some(o)) => o.next(code == hook::PREVIOUS),
                    _ => return,
                };
                a.act(act);
            });
        }
        WM_SETTINGS => {
            with(App::open_settings);
        }
        hook::WM_RECORDED => {
            let key = (wp.0 == 2).then(|| hook::Hotkey::from_bits(lp.0).to_string());
            with(|a| {
                let Some(s) = &mut a.settings else { return };
                let e = if wp.0 == 1 {
                    s.note = Some(("Please use Win, Ctrl or Alt with A–Z, 0–9, F1–F24, Tab or Space.".into(), true));
                    Event::Redraw
                } else {
                    s.recorded(key, &mut a.cfg)
                };
                a.on_settings(e);
            });
        }
        WM_PICTURE => {
            let p = Box::from_raw(lp.0 as *mut Icon);
            with(|a| {
                a.images.pictures.insert(wp.0 as isize, *p);
                a.draw();
            });
        }
        WM_SNAPSHOT => {
            let s = *Box::from_raw(lp.0 as *mut Snapshot);
            let guard = with(|a| a.cfg.snapshots.then(|| {
                a.snapshots.insert(s.hwnd, s.clone());
                a.guard
            }));
            if let Some(Some(guard)) = guard {
                s.send(h, guard);
            }
        }
        // At the start the guard sends the pictures it has kept.
        WM_COPYDATA => {
            if let Some(s) = Snapshot::receive(lp) {
                with(|a| {
                    if wp.0 == a.guard.0 as usize {
                        a.snapshots.insert(s.hwnd, s);
                    }
                });
                return LRESULT(1);
            }
        }
        WM_ICON => {
            let icon = Box::from_raw(lp.0 as *mut Icon);
            with(|a| {
                a.images.icons.insert(wp.0 as isize, *icon);
                a.draw();
            });
        }
        WM_TIMER if wp.0 == REBUILD_TIMER => {
            let _ = KillTimer(Some(h), REBUILD_TIMER);
            with(|a| {
                let Some(old) = a.overlay.as_ref().filter(|o| !o.closing()) else { return };
                match old.rebuilt(&a.graphics, &a.images) {
                    Ok(new) => a.overlay = Some(new),
                    Err(_) => a.close(false, None),
                }
            });
        }
        WM_TIMER => {
            with(|a| {
                if a.overlay.as_mut().is_some_and(|o| o.refresh()) {
                    a.request_icons();
                    a.draw();
                }
            });
        }
        WM_FOCUS_LOST => {
            with(|a| {
                if a.overlay.as_mut().is_some_and(|o| !o.closing() && !o.has_focus() && !o.reclaim_focus()) {
                    a.close(false, None);
                }
            });
        }
        // Monitors changed: the arrangement is no longer right. Do not close, because that would give
        // the focus back to a game in exclusive fullscreen that changes the resolution when left.
        WM_DISPLAYCHANGE => {
            with(|a| match &a.overlay {
                Some(o) if o.closing() => a.overlay = None,
                Some(_) => {
                    SetTimer(Some(h), REBUILD_TIMER, REBUILD_MS, None);
                }
                None => {}
            });
        }
        WM_DESTROY => PostQuitMessage(0),
        _ => return DefWindowProcW(h, msg, wp, lp),
    }
    LRESULT(0)
}

/// Color picker of Windows. It is modal, so it must not hold a borrow of application data.
unsafe fn pick_color(owner: HWND, rgb: u32) -> Option<u32> {
    use windows::Win32::UI::Controls::Dialogs::*;
    let swap = |c: u32| (c & 0xFF) << 16 | c & 0xFF00 | c >> 16 & 0xFF;
    let mut custom = [COLORREF(0xFFFFFF); 16];
    let mut c = CHOOSECOLORW {
        lStructSize: size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: owner,
        rgbResult: COLORREF(swap(rgb)),
        lpCustColors: custom.as_mut_ptr(),
        Flags: CC_RGBINIT | CC_FULLOPEN,
        ..Default::default()
    };
    ChooseColorW(&mut c).as_bool().then(|| swap(c.rgbResult.0))
}

unsafe extern "system" fn settings_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp.0 & 0xFFFF) as i16 as f32, ((lp.0 >> 16) & 0xFFFF) as i16 as f32);
    let input = |f: &mut dyn FnMut(&mut Settings, &mut Config) -> Event| {
        let e = with(|a| {
            let e = a.settings.as_mut().map_or(Event::None, |s| f(s, &mut a.cfg));
            a.on_settings(e);
            e
        });
        if e == Some(Event::PickColor) {
            if let Some(rgb) = with(|a| a.cfg.accent()).and_then(|c| pick_color(h, c)) {
                with(|a| {
                    a.cfg.set_accent(rgb);
                    a.on_settings(Event::Changed);
                });
            }
        }
    };
    match msg {
        WM_PAINT => {
            with(|a| {
                if let Some(s) = &mut a.settings {
                    s.draw(&a.graphics, &a.cfg, &a.sizes);
                }
                let _ = ValidateRect(Some(h), None);
            });
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_MOUSEMOVE => input(&mut |s, c| s.mouse_move(x, y, c)),
        WM_MOUSELEAVE => input(&mut |s, _| s.mouse_leave()),
        WM_LBUTTONDOWN => input(&mut |s, c| s.press(x, y, c)),
        // Even if Windows cancels the drag, the value reached is saved.
        WM_LBUTTONUP | WM_CAPTURECHANGED => input(&mut |s, _| s.release()),
        WM_KEYDOWN => input(&mut |s, c| s.key(wp.0 as u16, c)),
        WM_ACTIVATE => {
            if wp.0 & 0xFFFF == WA_INACTIVE as usize {
                input(&mut |s, _| {
                    if s.stop_recording() { Event::Record(false) } else { Event::Redraw }
                });
            }
            return DefWindowProcW(h, msg, wp, lp);
        }
        WM_DPICHANGED => {
            let r = *(lp.0 as *const RECT);
            with(|a| a.settings.as_mut().map(|s| s.dpi_changed((wp.0 & 0xFFFF) as u32, &r)));
        }
        WM_CLOSE => input(&mut |_, _| Event::Close),
        _ => return DefWindowProcW(h, msg, wp, lp),
    }
    LRESULT(0)
}

unsafe extern "system" fn surface_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp.0 & 0xFFFF) as i16 as f32, ((lp.0 >> 16) & 0xFFFF) as i16 as f32);
    let overlay = |f: &mut dyn FnMut(&mut Overlay) -> Action| {
        with(|a| {
            if let Some(act) = a.overlay.as_mut().filter(|o| !o.closing()).map(f) {
                a.act(act);
            }
        });
    };
    match msg {
        // With Alt held, Del arrives as WM_SYSKEYDOWN. Holding it down (bit 30) should not close one
        // window after another.
        WM_KEYDOWN | WM_SYSKEYDOWN if wp.0 == VK_DELETE.0 as usize => {
            if lp.0 & (1 << 30) == 0 {
                overlay(&mut |o| o.key(VK_DELETE.0));
            }
        }
        WM_KEYDOWN => overlay(&mut |o| o.key(wp.0 as u16)),
        WM_CHAR => {
            if let Some(c) = char::from_u32(wp.0 as u32) {
                overlay(&mut |o| {
                    o.char(c);
                    Action::None
                });
            }
        }
        WM_MOUSEWHEEL => {
            // These are screen coordinates.
            let p = POINT { x: x as i32, y: y as i32 };
            let steps = ((wp.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
            overlay(&mut |o| {
                o.wheel(p, steps);
                Action::None
            })
        }
        WM_MOUSEMOVE => {
            with(|a| {
                if a.overlay.as_mut().is_some_and(|o| o.mouse_move(h, x, y)) {
                    a.draw();
                }
            });
        }
        WM_LBUTTONDOWN | WM_MBUTTONDOWN => {
            with(|a| a.overlay.as_mut().map(|o| o.press(h, x, y)));
        }
        WM_LBUTTONUP => overlay(&mut |o| o.release(h, x, y, false)),
        WM_MBUTTONUP => overlay(&mut |o| o.release(h, x, y, true)),
        WM_ACTIVATE if wp.0 & 0xFFFF == WA_INACTIVE as usize => {
            // Only check after the change whether the focus just went to another monitor.
            with(|a| {
                if a.overlay.as_ref().is_some_and(|o| o.owns(h)) {
                    let _ = PostMessageW(Some(a.main), WM_FOCUS_LOST, WPARAM(0), LPARAM(0));
                }
            });
        }
        WM_CLOSE => {
            with(|a| a.close(true, None));
        }
        WM_ERASEBKGND => return LRESULT(1),
        _ => return DefWindowProcW(h, msg, wp, lp),
    }
    LRESULT(0)
}

/// Runs the UI for the guard with the window `guard`.
pub fn run(guard: HWND) -> Result<()> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(guard, Some(&mut pid));
        let guard_process = Owned::new(OpenProcess(PROCESS_SYNCHRONIZE, false, pid)?);
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)?;
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = |name, proc| WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: inst,
            lpszClassName: name,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&class(UI_CLASS, main_proc as unsafe extern "system" fn(_, _, _, _) -> _));
        RegisterClassW(&class(overlay::CLASS, surface_proc));
        RegisterClassW(&class(settings::CLASS, settings_proc));
        let main = CreateWindowExW(
            WS_EX_TOOLWINDOW, UI_CLASS, w!("win-overview"), WS_POPUP, 0, 0, 0, 0, None, None, Some(inst), None,
        )?;
        let app = App {
            main,
            guard,
            reported: None,
            // The guard has already reported errors in the file.
            cfg: Config::load().unwrap_or_default(),
            sizes: Sizes::load(),
            graphics: Graphics::new()?,
            overlay: None,
            settings: None,
            images: Images::default(),
            snapshots: HashMap::new(),
            taken: HashMap::new(),
            snapper: start_snapper(main),
            requested: HashSet::new(),
            loader: start_icon_loader(main),
        };
        app.tell(WM_READY, 0);
        APP.with(|a| *a.borrow_mut() = Some(app));

        let mut m = MSG::default();
        // A job is usually waiting at the start. Only load in advance without one.
        let mut prewarmed = false;
        'run: loop {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                if m.message == WM_QUIT {
                    break 'run;
                }
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
                with(App::report);
            }
            // During an animation continue frame by frame, input goes first. Otherwise sleep.
            if with(|a| a.overlay.as_ref().is_some_and(|o| o.animating())) == Some(true) {
                prewarmed = true;
                with(App::animate);
                with(App::report);
                // Waits for the next frame. If that fails, do not run on unthrottled.
                if DwmFlush().is_err() {
                    std::thread::sleep(std::time::Duration::from_millis(8));
                }
                continue;
            }
            let wait = if prewarmed { INFINITE } else { 200 };
            match MsgWaitForMultipleObjectsEx(Some(&[*guard_process]), wait, QS_ALLINPUT, MWMO_INPUTAVAILABLE) {
                WAIT_OBJECT_0 | WAIT_FAILED => break,
                WAIT_TIMEOUT => {
                    prewarmed = true;
                    with(|a| {
                        if a.overlay.is_none() && a.settings.is_none() {
                            let _ = overlay::prewarm(&a.graphics, &a.cfg);
                        }
                        a.report();
                    });
                }
                _ => {}
            }
        }
        // Cleans up previews and overlay windows.
        let app = APP.with(|a| a.borrow_mut().take());
        drop(app);
    }
    Ok(())
}
