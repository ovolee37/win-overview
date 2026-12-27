//! Einstellungsfenster, mit Direct2D gezeichnet. Es existiert nur, solange es offen ist.
//! Änderungen landen sofort in der Konfiguration und gelten beim nächsten Öffnen der Übersicht.

use crate::config::{Config, LayoutMode, MonitorMode, Sizes};
use crate::layout::Rect;
use crate::overlay::{color, d2d, set_attribute, Graphics, WHITE};
use windows::core::{w, Result, BOOL, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::Vector2;

pub const CLASS: PCWSTR = w!("win_overview_settings");

// Maße bei 100 % Skalierung
const W: f32 = 760.0;
const H: f32 = 520.0;
const SIDE: f32 = 190.0;
const PAD: f32 = 28.0;
const TOP: f32 = 76.0;
const ROW: f32 = 62.0;
const CONTROL: f32 = 230.0;
const TRACK: f32 = 165.0;
const SWATCH: f32 = 29.0;

const BACK: u32 = 0x15181B;
const SIDEBAR: u32 = 0x1C2024;
const COLORS: [u32; 7] = [0x3DAEE9, 0x7C6CF2, 0xE05CB0, 0xDA4453, 0xF08A3C, 0xE8C33A, 0x3FBF7F];

/// Was die Anwendung nach einer Eingabe tun soll
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    None,
    /// Wert geändert, aber der Regler wird noch gezogen
    Redraw,
    /// Konfiguration übernehmen und speichern
    Changed,
    Autostart(bool),
    /// Aufnahme eines Kürzels beginnen oder abbrechen
    Record(bool),
    PickColor,
    ResetSizes,
    OpenFile,
    Reload,
    Preview,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Id {
    Hotkey,
    Fallback,
    AltTab,
    Autostart,
    Monitors,
    Minimized,
    Layout,
    Gap,
    Titles,
    TitleSize,
    Search,
    Accent,
    Blur,
    Dim,
    OpenTime,
    Grow,
    GrowSize,
    GrowTime,
    Sizes,
    Defaults,
    File,
    Reload,
    Release,
    Snapshots,
}

const PAGES: [(&str, &str, &[Id]); 4] = [
    ("Allgemein", "\u{E713}", &[Id::Hotkey, Id::Fallback, Id::AltTab, Id::Autostart, Id::Monitors, Id::Minimized]),
    ("Aussehen", "\u{E790}", &[Id::Layout, Id::Gap, Id::Titles, Id::TitleSize, Id::Search, Id::Accent]),
    ("Effekte", "\u{E794}", &[Id::Blur, Id::Dim, Id::OpenTime, Id::Grow, Id::GrowSize, Id::GrowTime]),
    ("Erweitert", "\u{E90F}", &[Id::Release, Id::Snapshots, Id::Sizes, Id::Defaults, Id::File, Id::Reload]),
];

impl Id {
    fn text(self) -> (&'static str, &'static str) {
        match self {
            Id::Hotkey => ("Tastenkürzel", "Öffnet die Übersicht, Tab wählt weiter"),
            Id::Fallback => ("Zweites Kürzel", "Zusätzlich, darf leer bleiben"),
            Id::AltTab => ("Alt+Tab abschalten", "Den Fensterwechsel von Windows sperren"),
            Id::Autostart => ("Mit Windows starten", "Startet bei der Anmeldung"),
            Id::Monitors => ("Mehrere Monitore", "Wo die Fenster erscheinen"),
            Id::Minimized => ("Minimierte Fenster", "Mit ihrem letzten Bild anzeigen"),
            Id::Layout => ("Anordnung", "Echte Größen oder gleichmäßige Zeilen"),
            Id::Gap => ("Abstand", "Platz zwischen den Fenstern"),
            Id::Titles => ("Titel anzeigen", "Symbol und Name über jedem Fenster"),
            Id::TitleSize => ("Titelgröße", "Schriftgröße der Fenstertitel"),
            Id::Search => ("Suchfeld", "Tippen sucht auch, wenn es aus ist"),
            Id::Accent => ("Akzentfarbe", "Für Suchfeld und Einstellungen"),
            Id::Blur => ("Weichzeichner", "Unscharfer Hintergrund statt einfarbig"),
            Id::Dim => ("Abdunklung", "Wie dunkel der Hintergrund wird"),
            Id::OpenTime => ("Öffnen und Schließen", "Fenster gleiten hin und zurück"),
            Id::Grow => ("Vergrößern unter der Maus", "Hover-Effekt \u{201E}Grow\u{201C}"),
            Id::GrowSize => ("Stärke", "Für Maus und Tab, durch Abstand begrenzt"),
            Id::GrowTime => ("Dauer", "Zeit bis zur vollen Größe"),
            Id::Release => ("Speicher freigeben", "Nach so langer Pause, 0 = nie"),
            Id::Snapshots => ("Bilder merken", "Für minimierte Fenster, ohne Dateien"),
            Id::Sizes => ("Fenstergrößen", "Mit dem Mausrad geänderte Größen"),
            Id::Defaults => ("Standardwerte", "Setzt alle Einstellungen zurück"),
            Id::File => ("Konfigurationsdatei", "Im Editor öffnen"),
            Id::Reload => ("Datei neu laden", "Nach Änderungen im Editor"),
        }
    }

    fn toggle(self, c: &mut Config) -> Option<&mut bool> {
        Some(match self {
            Id::AltTab => &mut c.block_alt_tab,
            Id::Minimized => &mut c.show_minimized,
            Id::Titles => &mut c.titles,
            Id::Search => &mut c.search_bar,
            Id::Blur => &mut c.blur,
            Id::Grow => &mut c.grow,
            Id::Snapshots => &mut c.snapshots,
            _ => return None,
        })
    }

    /// Wert, Bereich und Schrittweite eines Reglers
    fn slider(self, c: &mut Config) -> Option<(&mut f32, (f32, f32), f32)> {
        Some(match self {
            Id::Gap => (&mut c.gap, Config::GAP, 4.0),
            Id::TitleSize => (&mut c.title_size, Config::TITLE_SIZE, 1.0),
            Id::Dim => (&mut c.dim, Config::DIM, 0.05),
            Id::OpenTime => (&mut c.open_time, Config::OPEN_TIME, 0.05),
            Id::Release => (&mut c.release_after, Config::RELEASE, 30.0),
            Id::GrowSize => (&mut c.grow_size, Config::GROW_SIZE, 0.01),
            Id::GrowTime => (&mut c.grow_time, Config::GROW_TIME, 0.05),
            _ => return None,
        })
    }

    fn choice(self, c: &Config) -> Option<([&'static str; 2], usize)> {
        match self {
            Id::Monitors => Some((["Je Monitor", "Nur aktiver"], (c.monitor_mode == MonitorMode::Active) as usize)),
            Id::Layout => Some((["Natürlich", "Raster"], (c.layout == LayoutMode::Grid) as usize)),
            _ => None,
        }
    }

    fn choose(self, c: &mut Config, i: usize) {
        match self {
            Id::Monitors => c.monitor_mode = if i == 0 { MonitorMode::PerMonitor } else { MonitorMode::Active },
            Id::Layout => c.layout = if i == 0 { LayoutMode::Natural } else { LayoutMode::Grid },
            _ => {}
        }
    }

    fn enabled(self, c: &Config) -> bool {
        match self {
            Id::TitleSize => c.titles,
            Id::Dim => c.blur,
            _ => true,
        }
    }

    fn format(self, v: f32) -> String {
        match self {
            Id::Dim | Id::GrowSize => format!("{:.0} %", v * 100.0),
            Id::Release if v == 0.0 => "Nie".into(),
            Id::Release if v < 60.0 => format!("{v:.0} s"),
            Id::Release => format!("{} min", v / 60.0).replace('.', ","),
            Id::OpenTime if v == 0.0 => "Aus".into(),
            Id::OpenTime | Id::GrowTime => format!("{v:.2} s").replace('.', ","),
            _ => format!("{v:.0} px"),
        }
    }
}

/// Rastet auf Schritte ein und bleibt im Bereich.
fn snap(v: f32, (min, max): (f32, f32), step: f32) -> f32 {
    let v = (min + ((v - min) / step).round() * step).clamp(min, max);
    (v * 1000.0).round() / 1000.0
}

/// Kürzel mit deutschen Tastennamen
fn key_label(s: &str) -> String {
    if s.trim().is_empty() {
        return "Keins".into();
    }
    let name = |p: &str| match p.trim().to_ascii_uppercase().as_str() {
        "CTRL" => "Strg".to_string(),
        "SHIFT" => "Umschalt".to_string(),
        "SPACE" => "Leertaste".to_string(),
        _ => p.trim().to_string(),
    };
    s.split('+').map(name).collect::<Vec<_>>().join(" + ")
}

#[derive(Clone, Copy, PartialEq)]
enum Hot {
    None,
    Page(usize),
    Row(usize),
    Preview,
}

pub struct Settings {
    pub hwnd: HWND,
    scale: f32,
    target: Option<ID2D1HwndRenderTarget>,
    page: usize,
    focus: usize,
    /// Der Fokusrahmen erscheint erst, wenn die Tastatur benutzt wird.
    show_focus: bool,
    hot: Hot,
    drag: Option<Id>,
    recording: Option<Id>,
    /// Knopf, der auf den bestätigenden zweiten Klick wartet
    confirm: Option<Id>,
    pub autostart: bool,
    /// Hinweis am unteren Rand, `true` bei Fehlern
    pub note: Option<(String, bool)>,
}

impl Drop for Settings {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl Settings {
    pub fn open(autostart: bool) -> Result<Settings> {
        unsafe {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let monitor = MonitorFromPoint(p, MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            GetMonitorInfoW(monitor, &mut mi).ok()?;
            let (mut dpi, mut dpi_y) = (96, 96);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
            let scale = dpi as f32 / 96.0;
            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
            let mut r = RECT { left: 0, top: 0, right: (W * scale) as i32, bottom: (H * scale) as i32 };
            AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), dpi)?;
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let a = mi.rcWork;
            let (x, y) = ((a.left + a.right - w) / 2, ((a.top + a.bottom - h) / 2).max(a.top));
            let inst: HINSTANCE = GetModuleHandleW(None)?.into();
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0), CLASS, w!("Fensterübersicht – Einstellungen"), style, x, y, w, h, None, None, Some(inst), None,
            )?;
            set_attribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, BOOL(1));
            // COLORREF ist 0x00BBGGRR
            set_attribute(hwnd, DWMWA_CAPTION_COLOR, (BACK & 0xFF) << 16 | BACK & 0xFF00 | BACK >> 16);
            Ok(Settings {
                hwnd,
                scale,
                target: None,
                page: 0,
                focus: 0,
                show_focus: false,
                hot: Hot::None,
                drag: None,
                recording: None,
                confirm: None,
                autostart,
                note: None,
            })
        }
    }

    pub fn redraw(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    pub fn dpi_changed(&mut self, dpi: u32, r: &RECT) {
        self.scale = dpi as f32 / 96.0;
        self.target = None;
        unsafe {
            let _ = SetWindowPos(
                self.hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        self.redraw();
    }

    fn rows(&self) -> &'static [Id] {
        PAGES[self.page].2
    }

    fn row(i: usize) -> Rect {
        Rect { x: SIDE + PAD, y: TOP + i as f32 * ROW, w: W - SIDE - 2.0 * PAD, h: ROW }
    }

    fn nav(i: usize) -> Rect {
        Rect { x: 10.0, y: 20.0 + i as f32 * 44.0, w: SIDE - 20.0, h: 38.0 }
    }

    fn preview() -> Rect {
        Rect { x: 10.0, y: H - 54.0, w: SIDE - 20.0, h: 36.0 }
    }

    /// Bedienelement von 32 Punkten Höhe am rechten Rand der Zeile
    fn control(i: usize, w: f32) -> Rect {
        let r = Self::row(i);
        Rect { x: r.x + r.w - w, y: r.y + (ROW - 32.0) / 2.0, w, h: 32.0 }
    }

    fn hit(&self, x: f32, y: f32) -> Hot {
        if Self::preview().contains(x, y) {
            return Hot::Preview;
        }
        if let Some(i) = (0..PAGES.len()).find(|&i| Self::nav(i).contains(x, y)) {
            return Hot::Page(i);
        }
        (0..self.rows().len()).find(|&i| Self::row(i).contains(x, y)).map_or(Hot::None, Hot::Row)
    }

    pub fn mouse_move(&mut self, x: f32, y: f32, c: &mut Config) -> Event {
        let (x, y) = (x / self.scale, y / self.scale);
        if let Some(id) = self.drag {
            return self.slide(id, x, c);
        }
        if self.hot == Hot::None {
            let mut t = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            let _ = unsafe { TrackMouseEvent(&mut t) };
        }
        let hot = self.hit(x, y);
        if std::mem::replace(&mut self.hot, hot) == hot { Event::None } else { Event::Redraw }
    }

    pub fn mouse_leave(&mut self) -> Event {
        self.hot = Hot::None;
        Event::Redraw
    }

    fn slide(&mut self, id: Id, x: f32, c: &mut Config) -> Event {
        let Some(i) = self.rows().iter().position(|&r| r == id) else { return Event::None };
        let Some((v, range, step)) = id.slider(c) else { return Event::None };
        let part = ((x - Self::control(i, CONTROL).x) / TRACK).clamp(0.0, 1.0);
        let new = snap(range.0 + part * (range.1 - range.0), range, step);
        if std::mem::replace(v, new) == new { Event::None } else { Event::Redraw }
    }

    pub fn press(&mut self, x: f32, y: f32, c: &mut Config) -> Event {
        let (x, y) = (x / self.scale, y / self.scale);
        self.show_focus = false;
        // Der Klick beendet nur die Aufnahme.
        if self.stop_recording() {
            return Event::Record(false);
        }
        let confirm = self.confirm.take();
        match self.hit(x, y) {
            Hot::Page(i) => {
                (self.page, self.focus, self.note) = (i, 0, None);
                Event::Redraw
            }
            Hot::Preview => Event::Preview,
            Hot::Row(i) => {
                self.focus = i;
                let id = self.rows()[i];
                if !id.enabled(c) {
                    return Event::Redraw;
                }
                let r = Self::control(i, CONTROL);
                if id.slider(c).is_some() {
                    if x < r.x - 10.0 || x > r.x + TRACK + 10.0 {
                        return Event::Redraw;
                    }
                    self.drag = Some(id);
                    unsafe { SetCapture(self.hwnd) };
                    self.slide(id, x, c);
                    return Event::Redraw;
                }
                if id.toggle(c).is_some() || id == Id::Autostart {
                    return self.activate(id, None, c);
                }
                if !r.contains(x, y) {
                    return Event::Redraw;
                }
                if id.choice(c).is_some() {
                    id.choose(c, (x >= r.x + r.w / 2.0) as usize);
                    return Event::Changed;
                }
                if id == Id::Accent {
                    let n = ((x - r.x) / SWATCH) as usize;
                    let Some(rgb) = COLORS.get(n) else { return Event::PickColor };
                    c.set_accent(*rgb);
                    return Event::Changed;
                }
                if id == Id::Fallback && !c.fallback_hotkey.is_empty() && x > r.x + r.w - 32.0 {
                    c.fallback_hotkey.clear();
                    return Event::Changed;
                }
                self.activate(id, confirm, c)
            }
            Hot::None => Event::Redraw,
        }
    }

    pub fn release(&mut self) -> Event {
        if self.drag.take().is_none() {
            return Event::None;
        }
        unsafe {
            let _ = ReleaseCapture();
        }
        Event::Changed
    }

    /// Klick, Leertaste oder Enter auf einer Zeile
    fn activate(&mut self, id: Id, confirm: Option<Id>, c: &mut Config) -> Event {
        if !id.enabled(c) {
            return Event::None;
        }
        if let Some(b) = id.toggle(c) {
            *b = !*b;
            return Event::Changed;
        }
        if let Some((_, i)) = id.choice(c) {
            id.choose(c, 1 - i);
            return Event::Changed;
        }
        match id {
            Id::Autostart => Event::Autostart(!self.autostart),
            Id::Hotkey | Id::Fallback => {
                self.recording = Some(id);
                self.note = Some(("Neues Kürzel drücken, Esc bricht ab.".into(), false));
                Event::Record(true)
            }
            Id::Accent => Event::PickColor,
            Id::Sizes | Id::Defaults if confirm != Some(id) => {
                self.confirm = Some(id);
                Event::Redraw
            }
            Id::Sizes => Event::ResetSizes,
            Id::Defaults => {
                *c = Config::default();
                Event::Changed
            }
            Id::File => Event::OpenFile,
            Id::Reload => Event::Reload,
            _ => Event::None,
        }
    }

    pub fn key(&mut self, vk: u16, c: &mut Config) -> Event {
        let n = self.rows().len();
        let id = self.rows()[self.focus];
        let confirm = self.confirm.take();
        let back = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        let vk = VIRTUAL_KEY(vk);
        match vk {
            VK_ESCAPE => return Event::Close,
            VK_DOWN => self.focus = (self.focus + 1) % n,
            VK_UP => self.focus = (self.focus + n - 1) % n,
            VK_TAB => self.focus = if back { (self.focus + n - 1) % n } else { (self.focus + 1) % n },
            VK_NEXT | VK_PRIOR => {
                let step = if vk == VK_NEXT { 1 } else { PAGES.len() - 1 };
                (self.page, self.focus, self.note) = ((self.page + step) % PAGES.len(), 0, None);
            }
            VK_SPACE | VK_RETURN => {
                self.show_focus = true;
                return self.activate(id, confirm, c);
            }
            VK_DELETE | VK_BACK if id == Id::Fallback => {
                c.fallback_hotkey.clear();
                return Event::Changed;
            }
            VK_LEFT | VK_RIGHT if id.enabled(c) => {
                self.show_focus = true;
                let dir = if vk == VK_RIGHT { 1.0 } else { -1.0 };
                if let Some((v, range, step)) = id.slider(c) {
                    *v = snap(*v + dir * step, range, step);
                    return Event::Changed;
                }
                if id.choice(c).is_some() {
                    id.choose(c, (dir > 0.0) as usize);
                    return Event::Changed;
                }
                if id == Id::Accent {
                    let len = COLORS.len();
                    let next = match COLORS.iter().position(|&x| x == c.accent()) {
                        Some(i) => (i + if dir > 0.0 { 1 } else { len - 1 }) % len,
                        None => 0,
                    };
                    c.set_accent(COLORS[next]);
                    return Event::Changed;
                }
            }
            _ => return Event::None,
        }
        self.show_focus = true;
        Event::Redraw
    }

    /// Gibt true zurück, wenn gerade aufgenommen wurde.
    pub fn stop_recording(&mut self) -> bool {
        let was = self.recording.take().is_some();
        if was {
            self.note = None;
        }
        was
    }

    /// Aufgenommenes Kürzel eintragen. None: abgebrochen.
    pub fn recorded(&mut self, key: Option<String>, c: &mut Config) -> Event {
        let id = self.recording.take();
        self.note = None;
        match (id, key) {
            (Some(Id::Hotkey), Some(k)) => c.hotkey = k,
            (Some(Id::Fallback), Some(k)) => c.fallback_hotkey = k,
            _ => return Event::Redraw,
        }
        Event::Changed
    }

    pub fn draw(&mut self, g: &Graphics, c: &Config, sizes: &Sizes) {
        if unsafe { self.paint(g, c, sizes) }.is_err() {
            // Grafikgerät verloren: einmal mit neuem Ziel wiederholen
            self.target = None;
            let _ = unsafe { self.paint(g, c, sizes) };
        }
    }

    unsafe fn target(&mut self, g: &Graphics) -> Result<ID2D1HwndRenderTarget> {
        if let Some(t) = &self.target {
            return Ok(t.clone());
        }
        let mut r = RECT::default();
        GetClientRect(self.hwnd, &mut r)?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
            dpiX: 96.0 * self.scale,
            dpiY: 96.0 * self.scale,
            ..Default::default()
        };
        let window = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd: self.hwnd,
            pixelSize: D2D_SIZE_U { width: r.right as u32, height: r.bottom as u32 },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let t = g.d2d.CreateHwndRenderTarget(&props, &window)?;
        self.target = Some(t.clone());
        Ok(t)
    }

    unsafe fn paint(&mut self, g: &Graphics, c: &Config, sizes: &Sizes) -> Result<()> {
        let rt = self.target(g)?;
        let brush = rt.CreateSolidColorBrush(&color(WHITE, 1.0), None)?;
        let paint = |rgb, a| {
            brush.SetColor(&color(rgb, a));
            &brush
        };
        let fill = |r: Rect, radius: f32, rgb: u32, a: f32| {
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: d2d(r), radiusX: radius, radiusY: radius }, paint(rgb, a));
        };
        let edge = |r: Rect, radius: f32, rgb: u32, a: f32, width: f32| {
            let r = D2D1_ROUNDED_RECT { rect: d2d(r), radiusX: radius, radiusY: radius };
            rt.DrawRoundedRectangle(&r, paint(rgb, a), width, None);
        };
        let dot = |x: f32, y: f32, r: f32, rgb: u32, a: f32| {
            let e = D2D1_ELLIPSE { point: Vector2 { X: x, Y: y }, radiusX: r, radiusY: r };
            rt.FillEllipse(&e, paint(rgb, a));
        };
        let (font, symbols) = (w!("Segoe UI Variable Text"), w!("Segoe Fluent Icons"));
        let text = |s: &str, font: PCWSTR, size: f32, bold: bool, r: Rect, align: DWRITE_TEXT_ALIGNMENT, rgb: u32, a: f32| -> Result<()> {
            let l = g.layout(s, font, size, bold, r.w, r.h)?;
            l.SetTextAlignment(align)?;
            rt.DrawTextLayout(Vector2 { X: r.x, Y: r.y }, &l, paint(rgb, a), D2D1_DRAW_TEXT_OPTIONS_CLIP);
            Ok(())
        };
        let (left, center, right) =
            (DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_TRAILING);
        let accent = c.accent();

        rt.BeginDraw();
        rt.Clear(Some(&color(BACK, 1.0)));
        fill(Rect { x: 0.0, y: 0.0, w: SIDE, h: H }, 0.0, SIDEBAR, 1.0);
        for (i, (name, glyph, _)) in PAGES.iter().enumerate() {
            let r = Self::nav(i);
            let on = i == self.page;
            if on || self.hot == Hot::Page(i) {
                fill(r, 7.0, WHITE, if on { 0.09 } else { 0.05 });
            }
            if on {
                fill(Rect { x: r.x, y: r.y + 11.0, w: 3.0, h: 16.0 }, 1.5, accent, 1.0);
            }
            text(glyph, symbols, 15.0, false, Rect { x: r.x + 14.0, w: 20.0, ..r }, left, WHITE, 0.85)?;
            text(name, font, 14.0, on, Rect { x: r.x + 44.0, w: r.w - 48.0, ..r }, left, WHITE, 0.95)?;
        }
        let r = Self::preview();
        fill(r, 7.0, WHITE, if self.hot == Hot::Preview { 0.14 } else { 0.08 });
        text("Übersicht ansehen", font, 13.0, false, r, center, WHITE, 0.95)?;

        text(PAGES[self.page].0, font, 22.0, true, Rect { x: SIDE + PAD, y: 22.0, w: 400.0, h: 40.0 }, left, WHITE, 1.0)?;
        // `slider` und `toggle` geben veränderliche Verweise zurück, daher eine Kopie
        let mut values = c.clone();
        for (i, &id) in self.rows().iter().enumerate() {
            let row = Self::row(i);
            let r = Self::control(i, CONTROL);
            let a = if id.enabled(c) { 1.0 } else { 0.35 };
            let back = Rect { x: row.x - 12.0, y: row.y + 3.0, w: row.w + 24.0, h: row.h - 6.0 };
            if self.hot == Hot::Row(i) {
                fill(back, 8.0, WHITE, 0.035);
            }
            if self.show_focus && self.focus == i {
                edge(back, 8.0, accent, 1.0, 1.5);
            }
            let (label, hint) = id.text();
            let w = row.w - CONTROL - 12.0;
            text(label, font, 14.0, false, Rect { x: row.x, y: row.y + 11.0, w, h: 20.0 }, left, WHITE, 0.95 * a)?;
            text(hint, font, 12.0, false, Rect { x: row.x, y: row.y + 31.0, w, h: 18.0 }, left, WHITE, 0.55 * a)?;

            let mid = r.y + r.h / 2.0;
            let on = if id == Id::Autostart { Some(self.autostart) } else { id.toggle(&mut values).map(|b| *b) };
            if let Some(on) = on {
                let t = Rect { x: r.x + r.w - 44.0, y: mid - 11.0, w: 44.0, h: 22.0 };
                if on {
                    fill(t, 11.0, accent, 1.0);
                } else {
                    edge(t, 11.0, WHITE, 0.45, 1.2);
                }
                dot(if on { t.x + 33.0 } else { t.x + 11.0 }, mid, 7.0, WHITE, if on { 1.0 } else { 0.7 });
            } else if let Some((v, (min, max), _)) = id.slider(&mut values) {
                let x = r.x + TRACK * (*v - min) / (max - min);
                fill(Rect { x: r.x, y: mid - 2.0, w: TRACK, h: 4.0 }, 2.0, WHITE, 0.2 * a);
                fill(Rect { x: r.x, y: mid - 2.0, w: x - r.x, h: 4.0 }, 2.0, accent, a);
                dot(x, mid, 8.0, if a == 1.0 { WHITE } else { 0x5A5D60 }, 1.0);
                let v = id.format(*v);
                text(&v, font, 13.0, false, Rect { x: r.x + TRACK + 8.0, w: r.w - TRACK - 8.0, ..r }, right, WHITE, 0.85 * a)?;
            } else if let Some((names, chosen)) = id.choice(c) {
                fill(r, 7.0, WHITE, 0.07);
                for (n, name) in names.iter().enumerate() {
                    let half = Rect { x: r.x + n as f32 * r.w / 2.0, w: r.w / 2.0, ..r };
                    if n == chosen {
                        let inner = Rect { x: half.x + 3.0, y: half.y + 3.0, w: half.w - 6.0, h: half.h - 6.0 };
                        fill(inner, 5.0, WHITE, 0.16);
                        fill(Rect { x: half.x + half.w / 2.0 - 9.0, y: r.y + r.h - 5.0, w: 18.0, h: 2.0 }, 1.0, accent, 1.0);
                    }
                    text(name, font, 13.0, false, half, center, WHITE, if n == chosen { 1.0 } else { 0.7 })?;
                }
            } else if id == Id::Accent {
                for (n, &rgb) in COLORS.iter().enumerate() {
                    let x = r.x + SWATCH * (n as f32 + 0.5);
                    dot(x, mid, 10.0, rgb, 1.0);
                    if rgb == accent {
                        edge(Rect { x: x - 13.0, y: mid - 13.0, w: 26.0, h: 26.0 }, 13.0, WHITE, 1.0, 1.5);
                    }
                }
                let x = r.x + SWATCH * (COLORS.len() as f32 + 0.5);
                let own = !COLORS.contains(&accent);
                dot(x, mid, 10.0, if own { accent } else { WHITE }, if own { 1.0 } else { 0.12 });
                if own {
                    edge(Rect { x: x - 13.0, y: mid - 13.0, w: 26.0, h: 26.0 }, 13.0, WHITE, 1.0, 1.5);
                }
                text("\u{E710}", symbols, 10.0, false, Rect { x: x - 10.0, w: 20.0, ..r }, center, WHITE, 1.0)?;
            } else {
                let recording = self.recording == Some(id);
                let label = match id {
                    _ if recording => "Kürzel drücken …".to_string(),
                    Id::Hotkey => key_label(&c.hotkey),
                    Id::Fallback => key_label(&c.fallback_hotkey),
                    _ if self.confirm == Some(id) => "Wirklich zurücksetzen?".to_string(),
                    Id::Sizes if sizes.count() == 0 => "Keine geändert".to_string(),
                    Id::Sizes => format!("Zurücksetzen ({})", sizes.count()),
                    Id::Defaults => "Zurücksetzen".to_string(),
                    Id::File => "Öffnen".to_string(),
                    _ => "Neu laden".to_string(),
                };
                fill(r, 7.0, WHITE, if self.hot == Hot::Row(i) { 0.13 } else { 0.08 });
                if recording || self.confirm == Some(id) {
                    edge(r, 7.0, accent, 1.0, 1.5);
                }
                text(&label, font, 13.0, false, r, center, WHITE, 0.95)?;
                if id == Id::Fallback && !c.fallback_hotkey.is_empty() && !recording {
                    text("\u{E711}", symbols, 10.0, false, Rect { x: r.x + r.w - 32.0, w: 32.0, ..r }, center, WHITE, 0.7)?;
                }
            }
        }
        if let Some((note, error)) = &self.note {
            let r = Rect { x: SIDE + PAD, y: H - 46.0, w: W - SIDE - 2.0 * PAD, h: 24.0 };
            text(note, font, 12.0, false, r, left, if *error { 0xFF7A7A } else { WHITE }, 0.85)?;
        }
        rt.EndDraw(None, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapping() {
        assert_eq!(snap(0.5732, (0.0, 1.0), 0.05), 0.55);
        assert_eq!(snap(9.0, (1.02, 1.3), 0.01), 1.3);
        assert_eq!(snap(57.0, (16.0, 120.0), 4.0), 56.0);
    }

    #[test]
    fn every_page_fits() {
        for (name, _, rows) in PAGES {
            assert!(TOP + rows.len() as f32 * ROW <= H - 46.0, "{name}");
        }
    }

    #[test]
    fn labels() {
        assert_eq!(key_label("Ctrl+Shift+Space"), "Strg + Umschalt + Leertaste");
        assert_eq!(key_label(""), "Keins");
    }
}
