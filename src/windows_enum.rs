//! Liste der offenen Anwendungsfenster und ihrer Icons.

use std::collections::HashMap;
use windows::core::{w, Interface, Result, BOOL, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Debug)]
pub struct WindowInfo {
    pub hwnd: HWND,
    pub title: String,
    /// Vollständiger Pfad des Programms, leer wenn nicht lesbar
    pub exe: String,
    /// Kennung der Anwendung. Web-Apps wie YouTube Music haben eine eigene, obwohl sie in Chrome laufen.
    pub app: String,
    pub minimized: bool,
    pub monitor: HMONITOR,
    /// Fensterrechteck samt unsichtbarem Rand und der sichtbare Rahmen darin
    pub outer: RECT,
    pub frame: RECT,
    /// Lage auf dem Desktop, bei minimierten Fenstern die nach dem Wiederherstellen
    pub place: RECT,
}

impl WindowInfo {
    pub fn process_name(&self) -> &str {
        let file = self.exe.rsplit('\\').next().unwrap_or("");
        file.strip_suffix(".exe").unwrap_or(file)
    }

    /// Jedes Suchwort muss im Titel oder Prozessnamen vorkommen.
    pub fn matches(&self, search: &str) -> bool {
        let text = format!("{} {}", self.title, self.process_name()).to_lowercase();
        search.to_lowercase().split_whitespace().all(|w| text.contains(w))
    }
}

pub fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(h, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n])
}

pub fn process_id(h: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}

fn exe_path(pid: u32) -> Option<String> {
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let r = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n);
        let _ = CloseHandle(p);
        r.ok().map(|_| String::from_utf16_lossy(&buf[..n as usize]))
    }
}

/// Store-Apps stecken in einem Rahmenfenster von ApplicationFrameHost; gesucht ist die App darin.
fn real_pid(h: HWND, class: &str) -> u32 {
    let host = process_id(h);
    if class != "ApplicationFrameWindow" {
        return host;
    }
    let child = unsafe { FindWindowExW(Some(h), None, w!("Windows.UI.Core.CoreWindow"), None) };
    child.map(process_id).unwrap_or(host)
}

unsafe fn is_app_window(h: HWND) -> bool {
    if !IsWindowVisible(h).as_bool() {
        return false;
    }
    let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
    let forced = ex & WS_EX_APPWINDOW.0 != 0;
    if ex & WS_EX_TOOLWINDOW.0 != 0 || (ex & WS_EX_NOACTIVATE.0 != 0 && !forced) {
        return false;
    }
    if !forced && GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
        return false;
    }
    // Angehaltene Store-Apps und Fenster anderer virtueller Desktops sind "cloaked".
    let mut cloaked = 0u32;
    let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
    cloaked == 0
}

unsafe fn app_id(h: HWND) -> Option<String> {
    let store: IPropertyStore = SHGetPropertyStoreForWindow(h).ok()?;
    let id = store.GetValue(&PKEY_AppUserModel_ID).ok()?.to_string();
    (!id.is_empty()).then_some(id)
}

/// Sichtbarer Rahmen eines Fensters, None wenn es minimiert ist
pub fn visible_frame(h: HWND) -> Option<RECT> {
    let mut f = RECT::default();
    let size = size_of::<RECT>() as u32;
    unsafe {
        if IsIconic(h).as_bool() {
            return None;
        }
        DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut f as *mut _ as *mut _, size).ok()?;
    }
    (f.right > f.left && f.bottom > f.top).then_some(f)
}

unsafe fn describe(h: HWND, exes: &mut HashMap<u32, String>) -> Option<WindowInfo> {
    let mut buf = [0u16; 512];
    let n = GetWindowTextW(h, &mut buf) as usize;
    let title = String::from_utf16_lossy(&buf[..n]).trim().to_string();
    let class = class_name(h);
    if title.is_empty() || ["Progman", "WorkerW", "Shell_TrayWnd"].contains(&class.as_str()) {
        return None;
    }
    let minimized = IsIconic(h).as_bool();
    let mut outer = RECT::default();
    GetWindowRect(h, &mut outer).ok()?;
    let mut frame = outer;
    let size = size_of::<RECT>() as u32;
    let _ = DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut frame as *mut _ as *mut _, size);
    if !minimized && (frame.right - frame.left < 2 || frame.bottom - frame.top < 2) {
        return None;
    }
    let mut place = frame;
    if minimized {
        let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        if GetWindowPlacement(h, &mut p).is_ok() {
            place = p.rcNormalPosition;
        }
    }
    let pid = real_pid(h, &class);
    let exe = exes.entry(pid).or_insert_with(|| exe_path(pid).unwrap_or_default()).clone();
    let monitor = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
    let file = exe.rsplit('\\').next().unwrap_or("").to_lowercase();
    let app = app_id(h).unwrap_or(file);
    Some(WindowInfo { hwnd: h, title, exe, app, minimized, monitor, outer, frame, place })
}

unsafe extern "system" fn collect(h: HWND, lp: LPARAM) -> BOOL {
    (*(lp.0 as *mut Vec<HWND>)).push(h);
    true.into()
}

/// Alle Anwendungsfenster, zuletzt benutzte zuerst (Z-Reihenfolge).
pub fn enumerate(show_minimized: bool) -> Vec<WindowInfo> {
    let mut all: Vec<HWND> = Vec::with_capacity(512);
    let me = std::process::id();
    let mut exes = HashMap::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut all as *mut _ as isize));
        all.into_iter()
            .filter(|&h| is_app_window(h) && process_id(h) != me)
            .filter_map(|h| describe(h, &mut exes))
            .filter(|w| show_minimized || !w.minimized)
            .collect()
    }
}

/// Icon als vormultipliziertes BGRA-Bild
pub struct Icon {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Lädt Icons über WIC. Gehört in einen Hintergrund-Thread mit initialisiertem COM,
/// denn Fenster und Shell antworten mitunter langsam.
pub struct IconLoader {
    pub wic: IWICImagingFactory,
}

impl IconLoader {
    pub fn new() -> Result<IconLoader> {
        let wic = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? };
        Ok(IconLoader { wic })
    }

    pub fn load(&self, h: HWND, exe: &str) -> Option<Icon> {
        unsafe {
            if class_name(h) == "ApplicationFrameWindow" {
                if let Ok(i) = self.from_app_id(h) {
                    return Some(i);
                }
            }
            if let Some(i) = window_icon(h).and_then(|i| self.from_hicon(i).ok()) {
                return Some(i);
            }
            self.from_shell(&HSTRING::from(exe)).ok()
        }
    }

    unsafe fn from_app_id(&self, h: HWND) -> Result<Icon> {
        let id = app_id(h).ok_or(E_FAIL)?;
        self.from_shell(&HSTRING::from(format!("shell:AppsFolder\\{id}")))
    }

    unsafe fn from_shell(&self, path: &HSTRING) -> Result<Icon> {
        let item: IShellItemImageFactory = SHCreateItemFromParsingName(path, None)?;
        let bmp = item.GetImage(SIZE { cx: 96, cy: 96 }, SIIGBF_ICONONLY)?;
        let r = self.wic.CreateBitmapFromHBITMAP(bmp, HPALETTE::default(), WICBitmapUsePremultipliedAlpha);
        let _ = DeleteObject(bmp.into());
        self.pixels(&r?.cast()?)
    }

    unsafe fn from_hicon(&self, i: HICON) -> Result<Icon> {
        self.pixels(&self.wic.CreateBitmapFromHICON(i)?.cast()?)
    }

    pub unsafe fn pixels(&self, src: &IWICBitmapSource) -> Result<Icon> {
        let c = self.wic.CreateFormatConverter()?;
        c.Initialize(src, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let (mut width, mut height) = (0, 0);
        c.GetSize(&mut width, &mut height)?;
        let mut pixels = vec![0; (width * height * 4) as usize];
        c.CopyPixels(std::ptr::null(), width * 4, &mut pixels)?;
        Ok(Icon { width, height, pixels })
    }
}

/// Das Icon gehört dem Fenster und darf nicht freigegeben werden.
unsafe fn window_icon(h: HWND) -> Option<HICON> {
    let ask = |kind: u32| {
        let mut r = 0usize;
        let ok = SendMessageTimeoutW(h, WM_GETICON, WPARAM(kind as usize), LPARAM(0), SMTO_ABORTIFHUNG, 100, Some(&mut r));
        (ok.0 != 0 && r != 0).then_some(HICON(r as *mut _))
    };
    let class = |i| {
        let r = GetClassLongPtrW(h, i);
        (r != 0).then_some(HICON(r as *mut _))
    };
    ask(ICON_BIG).or_else(|| class(GCLP_HICON)).or_else(|| ask(ICON_SMALL2)).or_else(|| class(GCLP_HICONSM))
}

/// UTF-16 mit Nullabschluss für Aufrufe, die einen PCWSTR brauchen
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn pcwstr(s: &[u16]) -> PCWSTR {
    debug_assert_eq!(s.last(), Some(&0));
    PCWSTR(s.as_ptr())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search() {
        let w = WindowInfo {
            hwnd: HWND::default(),
            title: "Überblick - Bericht".into(),
            exe: r"C:\Programme\Editor.exe".into(),
            app: String::new(),
            minimized: false,
            monitor: HMONITOR::default(),
            outer: RECT::default(),
            frame: RECT::default(),
            place: RECT::default(),
        };
        assert_eq!(w.process_name(), "Editor");
        for hit in ["", "über", "BERICHT edit", "  editor "] {
            assert!(w.matches(hit), "{hit}");
        }
        assert!(!w.matches("bericht firefox"));
    }
}
