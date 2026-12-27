//! The open overlay: one window per monitor, live DWM previews and Direct2D labels.

use crate::config::{LayoutMode, Config, MonitorMode, Sizes};
use crate::hook::MAGIC;
use crate::layout::{cycle, dock, grid, natural, navigate, Cell, Dir, Item, Rect};
use crate::windows_enum::{enumerate, process_id, visible_frame, Icon, WindowInfo};
use std::collections::HashMap;
use std::time::Instant;
use windows::core::{s, w, Result, BOOL, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::{Matrix3x2, Vector2};

pub const CLASS: PCWSTR = w!("win_overview_surface");

// Dimensions at 100 % scaling
const MARGIN: f32 = 48.0;
const SEARCH_H: f32 = 40.0;
const SEARCH_W: f32 = 420.0;

pub const WHITE: u32 = 0xFFFFFF;

/// Height of the title row at 100 % scaling
fn header(cfg: &Config) -> f32 {
    if cfg.titles { cfg.title_size + 23.0 } else { 0.0 }
}

/// Close button, on the right of the title row. It cannot go on the preview, because Windows
/// draws that on top of everything else.
fn close_button(c: &Cell, head: f32, scale: f32) -> Rect {
    let d = (26.0 * scale).min(head);
    Rect { x: c.thumb.x + c.thumb.w - d, y: c.cell.y + (head - d) / 2.0, w: d, h: d }
}

/// Asks a window to close. If the program asks back ("Save?"), it stays open.
fn close_window(h: HWND) {
    let _ = unsafe { PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)) };
}

/// What the application should do after an input
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    None,
    Cancel,
    Activate(HWND),
}

/// Direct2D and DirectWrite factories, they live as long as the process.
pub struct Graphics {
    pub d2d: ID2D1Factory,
    dw: IDWriteFactory,
}

impl Graphics {
    pub fn new() -> Result<Graphics> {
        unsafe {
            Ok(Graphics {
                d2d: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?,
                dw: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?,
            })
        }
    }

    pub unsafe fn layout(&self, s: &str, font: PCWSTR, size: f32, bold: bool, w: f32, h: f32) -> Result<IDWriteTextLayout> {
        let weight = if bold { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
        let f = self.dw.CreateTextFormat(
            font, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us"),
        )?;
        f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        let sign = self.dw.CreateEllipsisTrimmingSign(&f)?;
        let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
        f.SetTrimming(&trim, &sign)?;
        let text: Vec<u16> = s.encode_utf16().collect();
        self.dw.CreateTextLayout(&text, &f, w.max(0.0), h.max(0.0))
    }
}

/// Registered DWM preview, unregistered on drop.
struct Thumbnail(isize);

impl Thumbnail {
    fn new(dest: HWND, src: HWND) -> Option<Thumbnail> {
        unsafe { DwmRegisterThumbnail(dest, src).ok().map(Thumbnail) }
    }

    /// Size of the window picture without the invisible border. Windows keeps the last picture of
    /// minimized windows too. (0, 0) if there is none.
    fn source_size(&self) -> (f32, f32) {
        let s = unsafe { DwmQueryThumbnailSourceSize(self.0) }.unwrap_or_default();
        (s.cx as f32, s.cy as f32)
    }

    fn show(&self, (to, opacity): (Rect, f32)) {
        self.update(&DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
            rcDestination: RECT {
                left: to.x.round() as i32,
                top: to.y.round() as i32,
                right: (to.x + to.w).round() as i32,
                bottom: (to.y + to.h).round() as i32,
            },
            opacity: (opacity * 255.0).round() as u8,
            fVisible: true.into(),
            ..Default::default()
        });
    }

    fn hide(&self) {
        self.update(&DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_VISIBLE,
            fVisible: false.into(),
            ..Default::default()
        });
    }

    fn update(&self, p: &DWM_THUMBNAIL_PROPERTIES) {
        unsafe {
            let _ = DwmUpdateThumbnailProperties(self.0, p);
        }
    }
}

impl Drop for Thumbnail {
    fn drop(&mut self) {
        unsafe {
            let _ = DwmUnregisterThumbnail(self.0);
        }
    }
}

/// Pictures for the windows, by window handle
#[derive(Default)]
pub struct Images {
    pub icons: HashMap<isize, Icon>,
    /// Decoded pictures for windows that Windows has none of
    pub pictures: HashMap<isize, Icon>,
    /// Size of the windows that have a remembered picture
    pub remembered: HashMap<isize, (f32, f32)>,
}

/// Overlay window of one monitor, destroyed on drop.
struct Surface {
    hwnd: HWND,
    monitor: HMONITOR,
    rect: RECT,
    work: RECT,
    scale: f32,
    target: Option<ID2D1HwndRenderTarget>,
    icons: HashMap<isize, ID2D1Bitmap>,
    pictures: HashMap<isize, ID2D1Bitmap>,
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

pub unsafe fn set_attribute<T>(h: HWND, attr: DWMWINDOWATTRIBUTE, value: T) {
    let _ = DwmSetWindowAttribute(h, attr, &value as *const T as *const _, size_of::<T>() as u32);
}

/// Blur behind the window. For borderless windows DWMWA_SYSTEMBACKDROP_TYPE only shows a plain
/// area, so try the undocumented but widely used function from user32 first.
unsafe fn enable_blur(h: HWND) -> Result<()> {
    #[repr(C)]
    struct AccentPolicy {
        state: u32,
        flags: u32,
        color: u32,
        animation: u32,
    }
    #[repr(C)]
    struct CompositionData {
        attribute: u32,
        data: *mut AccentPolicy,
        size: usize,
    }
    const WCA_ACCENT_POLICY: u32 = 19;
    const ACRYLIC_BLUR_BEHIND: u32 = 4;
    type SetComposition = unsafe extern "system" fn(HWND, *mut CompositionData) -> BOOL;

    if let Some(f) = GetProcAddress(GetModuleHandleW(w!("user32.dll"))?, s!("SetWindowCompositionAttribute")) {
        let f: SetComposition = std::mem::transmute(f);
        // The color needs some opacity, otherwise Windows turns the effect off.
        let mut p = AccentPolicy { state: ACRYLIC_BLUR_BEHIND, flags: 0, color: 0x0100_0000, animation: 0 };
        let mut d = CompositionData { attribute: WCA_ACCENT_POLICY, data: &mut p, size: size_of::<AccentPolicy>() };
        if f(h, &mut d).as_bool() {
            return Ok(());
        }
    }
    let all = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
    DwmExtendFrameIntoClientArea(h, &all)?;
    set_attribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, BOOL(1));
    set_attribute(h, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_TRANSIENTWINDOW);
    Ok(())
}

impl Surface {
    unsafe fn new(monitor: HMONITOR, cfg: &Config) -> Result<Surface> {
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(monitor, &mut mi).ok()?;
        let r = mi.rcMonitor;
        let (mut dpi, mut dpi_y) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW, CLASS, w!("Window overview"), WS_POPUP,
            r.left, r.top, r.right - r.left, r.bottom - r.top, None, None, Some(inst), None,
        )?;
        let s = Surface {
            hwnd, monitor, rect: r, work: mi.rcWork, scale: dpi as f32 / 96.0, target: None, icons: HashMap::new(), pictures: HashMap::new(),
        };
        // Build it invisibly and only show it once it is fully drawn
        set_attribute(hwnd, DWMWA_CLOAK, BOOL(1));
        set_attribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, BOOL(1));
        if cfg.blur {
            enable_blur(hwnd)?;
        }
        Ok(s)
    }

    fn size(&self) -> (f32, f32) {
        ((self.rect.right - self.rect.left) as f32, (self.rect.bottom - self.rect.top) as f32)
    }

    unsafe fn target(&mut self, g: &Graphics) -> Result<ID2D1HwndRenderTarget> {
        if let Some(t) = &self.target {
            return Ok(t.clone());
        }
        let (w, h) = self.size();
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let window = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd: self.hwnd,
            pixelSize: D2D_SIZE_U { width: w as u32, height: h as u32 },
            presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
        };
        let t = g.d2d.CreateHwndRenderTarget(&props, &window)?;
        t.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        self.icons.clear();
        self.pictures.clear();
        self.target = Some(t.clone());
        Ok(t)
    }

    /// Area for the grid in window coordinates
    fn area(&self) -> Rect {
        let (m, top) = (MARGIN * self.scale, (MARGIN + SEARCH_H) * self.scale);
        let (wa, r) = (self.work, self.rect);
        Rect {
            x: (wa.left - r.left) as f32 + m,
            y: (wa.top - r.top) as f32 + top,
            w: (wa.right - wa.left) as f32 - 2.0 * m,
            h: (wa.bottom - wa.top) as f32 - top - m * 0.7,
        }
    }

    /// Tile at its current size, as it appears on the screen
    fn drawn(&self, t: &Tile, cfg: &Config) -> Option<Cell> {
        let c = t.cell?;
        if t.grow == 0.0 {
            return Some(c);
        }
        // To just below the search box and close to the edge
        let (a, s) = (self.area(), self.scale);
        let (side, top, bottom) = ((MARGIN - 6.0) * s, 22.0 * s, (MARGIN * 0.7 - 6.0) * s);
        let bounds = Rect { x: a.x - side, y: a.y - top, w: a.w + 2.0 * side, h: a.h + top + bottom };
        let eased = t.grow * t.grow * (3.0 - 2.0 * t.grow);
        Some(c.grown(1.0 + (cfg.grow_size - 1.0) * eased, bounds, cfg.gap * s))
    }

    /// Current position and opacity of the preview. While opening and closing (`e` below 1) it comes
    /// from the window's place on the desktop or, if it is minimized, from the taskbar.
    fn preview(&self, t: &Tile, cfg: &Config, e: f32) -> Option<(Rect, f32)> {
        let to = self.drawn(t, cfg)?.thumb;
        if e >= 1.0 {
            return Some((to, 1.0));
        }
        let local = |r: RECT| Rect {
            x: (r.left - self.rect.left) as f32,
            y: (r.top - self.rect.top) as f32,
            w: (r.right - r.left) as f32,
            h: (r.bottom - r.top) as f32,
        };
        Some(if t.win.minimized {
            (dock(local(self.rect), local(self.work), to, 40.0 * self.scale).toward(to, e), e)
        } else {
            (local(t.win.frame).toward(to, e), 1.0)
        })
    }
}

/// Windows always draws the grey placeholder with an icon at no more than 200 x 120 points.
fn is_placeholder(size: (f32, f32), place: (f32, f32), scale: f32) -> bool {
    size.0 <= 200.0 * scale + 2.0 && size.1 <= 120.0 * scale + 2.0 && place.0 > size.0 * 1.3
}

/// Fast start, gentle arrival
fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

struct Tile {
    win: WindowInfo,
    surface: usize,
    thumb: Option<Thumbnail>,
    /// Size of the remembered picture if there is one and Windows has none
    remembered: Option<(f32, f32)>,
    /// Position in the overlay window, None while hidden by the search
    cell: Option<Cell>,
    /// Progress of the hover effect from 0 (at rest) to 1 (fully grown)
    grow: f32,
}

impl Tile {
    fn aspect_size(&self, scale: f32) -> (f32, f32) {
        let f = self.win.frame;
        match &self.thumb {
            // For minimized windows the window rectangle is only a placeholder.
            Some(t) if self.win.minimized => t.source_size(),
            Some(_) => ((f.right - f.left) as f32, (f.bottom - f.top) as f32),
            None => self.remembered.unwrap_or((320.0 * scale, 200.0 * scale)),
        }
    }
}

pub struct Overlay {
    // The order matters: previews are unregistered before their target windows.
    tiles: Vec<Tile>,
    surfaces: Vec<Surface>,
    active: usize,
    previous: HWND,
    /// The focus has already been taken back once.
    reclaimed: bool,
    selected: Option<usize>,
    /// The keyboard decides which tile has grown, otherwise the mouse.
    show_selected: bool,
    pressed: Option<usize>,
    /// The pointer is on the X of the tile below it.
    over_close: bool,
    /// The press was on the X.
    pressed_close: bool,
    /// Window under the pointer, its tile grows
    hover: Option<HWND>,
    /// Progress of the animation: from 0 to 1 while opening, back while closing
    opened: f32,
    /// The windows are gliding back, input no longer counts.
    closing: bool,
    /// Window that is being switched to
    chosen: Option<HWND>,
    /// Time of the last animation step, None at rest
    stepped: Option<Instant>,
    cursor: POINT,
    search: String,
    /// Tile that the mouse wheel is changing, and where the pointer was
    zooming: Option<(HWND, POINT)>,
    remembered: HashMap<isize, (f32, f32)>,
    sizes: Sizes,
    cfg: Config,
}

unsafe extern "system" fn add_monitor(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
    (*(lp.0 as *mut Vec<HMONITOR>)).push(m);
    true.into()
}

pub fn color(rgb: u32, a: f32) -> D2D1_COLOR_F {
    let c = |s: u32| ((rgb >> s) & 255) as f32 / 255.0;
    D2D1_COLOR_F { r: c(16), g: c(8), b: c(0), a }
}

pub fn d2d(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h }
}

/// Brings a window to the front. Windows only allows this for the process with the last input,
/// so send an empty mouse movement first.
pub fn force_foreground(h: HWND) {
    unsafe {
        let nudge = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: MOUSEEVENTF_MOVE, dwExtraInfo: MAGIC, ..Default::default() } },
        };
        SendInput(&[nudge], size_of::<INPUT>() as i32);
        let _ = SetForegroundWindow(h);
        let fg = GetForegroundWindow();
        if fg == h || fg.is_invalid() || IsHungAppWindow(fg).as_bool() {
            return;
        }
        let (me, other) = (GetCurrentThreadId(), GetWindowThreadProcessId(fg, None));
        if AttachThreadInput(me, other, true).as_bool() {
            let _ = BringWindowToTop(h);
            let _ = SetForegroundWindow(h);
            let _ = AttachThreadInput(me, other, false);
        }
    }
}

/// Loads the graphics driver and fonts once in advance so that even the first opening is fast.
pub fn prewarm(g: &Graphics, cfg: &Config) -> Result<()> {
    unsafe {
        let mut s = Surface::new(MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY), cfg)?;
        let rt = s.target(g)?;
        let brush = rt.CreateSolidColorBrush(&color(WHITE, 1.0), None)?;
        rt.BeginDraw();
        for font in [w!("Segoe UI Variable Text"), w!("Segoe Fluent Icons")] {
            let l = g.layout("Overview \u{E721}", font, 14.0 * s.scale, false, 400.0, 40.0)?;
            rt.DrawTextLayout(Vector2::default(), &l, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        rt.EndDraw(None, None)
    }
}

impl Overlay {
    pub fn open(g: &Graphics, cfg: &Config, sizes: &Sizes, images: &Images) -> Result<Overlay> {
        unsafe {
            let previous = GetForegroundWindow();
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let current = if previous.is_invalid() {
                MonitorFromPoint(cursor, MONITOR_DEFAULTTOPRIMARY)
            } else {
                MonitorFromWindow(previous, MONITOR_DEFAULTTOPRIMARY)
            };
            let mut monitors: Vec<HMONITOR> = vec![];
            let _ = EnumDisplayMonitors(None, None, Some(add_monitor), LPARAM(&mut monitors as *mut _ as isize));
            let surfaces = monitors.iter().map(|&m| Surface::new(m, cfg)).collect::<Result<Vec<_>>>()?;
            if surfaces.is_empty() {
                return Err(E_FAIL.into());
            }
            let active = surfaces.iter().position(|s| s.monitor == current).unwrap_or(0);
            let mut o = Overlay {
                tiles: vec![],
                surfaces,
                active,
                previous,
                reclaimed: false,
                selected: None,
                show_selected: false,
                pressed: None,
                over_close: false,
                pressed_close: false,
                hover: None,
                opened: if cfg.open_time > 0.0 { 0.0 } else { 1.0 },
                closing: false,
                chosen: None,
                stepped: None,
                cursor,
                search: String::new(),
                zooming: None,
                remembered: images.remembered.clone(),
                sizes: sizes.clone(),
                cfg: cfg.clone(),
            };
            // Previews registered later are on top. Register from back to front so that the windows
            // overlap while opening just as on the desktop.
            o.tiles = enumerate(cfg.show_minimized).into_iter().rev().map(|w| o.tile(w)).collect();
            o.tiles.reverse();
            // As with Alt+Tab, the previously used window is preselected.
            let front = o.tiles.first().is_some_and(|t| t.win.hwnd == previous);
            o.selected = match o.tiles.len() {
                0 => None,
                1 => Some(0),
                _ => Some(front as usize),
            };
            o.arrange();
            for s in &o.surfaces {
                let _ = ShowWindow(s.hwnd, SW_SHOWNOACTIVATE);
            }
            o.draw(g, images);
            for s in &o.surfaces {
                set_attribute(s.hwnd, DWMWA_CLOAK, BOOL(0));
            }
            force_foreground(o.surfaces[active].hwnd);
            Ok(o)
        }
    }

    /// The same overview for changed monitors, with selection and search, without animation.
    /// Drop `self` only afterwards, otherwise the focus would go to another window in between.
    pub fn rebuilt(&self, g: &Graphics, images: &Images) -> Result<Overlay> {
        let still = Config { open_time: 0.0, ..self.cfg.clone() };
        let mut o = Overlay::open(g, &still, &self.sizes, images)?;
        o.cfg = self.cfg.clone();
        (o.previous, o.reclaimed) = (self.previous, self.reclaimed);
        o.search = self.search.clone();
        o.show_selected = self.show_selected;
        let selected = self.selected.and_then(|i| self.tiles.get(i)).map(|t| t.win.hwnd);
        o.selected = o.tiles.iter().position(|t| Some(t.win.hwnd) == selected).or(o.selected);
        o.arrange();
        o.draw(g, images);
        Ok(o)
    }

    fn tile(&self, win: WindowInfo) -> Tile {
        let surface = match self.cfg.monitor_mode {
            MonitorMode::Active => self.active,
            MonitorMode::PerMonitor => {
                self.surfaces.iter().position(|s| s.monitor == win.monitor).unwrap_or(self.active)
            }
        };
        // Windows that started minimized were never drawn, and Windows has discarded the picture of
        // some others. They show the remembered picture or a card with an icon.
        let o = win.outer;
        let icon_height = if win.minimized { (o.bottom - o.top) as f32 } else { 0.0 };
        let scale = self.surfaces[surface].scale;
        let place = ((win.place.right - win.place.left) as f32, (win.place.bottom - win.place.top) as f32);
        let thumb = Thumbnail::new(self.surfaces[surface].hwnd, win.hwnd).filter(|t| {
            let size = t.source_size();
            size.0 > 0.0 && size.1 > icon_height && !(win.minimized && is_placeholder(size, place, scale))
        });
        let remembered = self.remembered.get(&(win.hwnd.0 as isize)).copied().filter(|_| thumb.is_none());
        Tile { win, surface, thumb, remembered, cell: None, grow: 0.0 }
    }

    /// Windows without a picture from Windows that have a remembered one
    pub fn wanted(&self) -> Vec<isize> {
        self.tiles.iter().filter(|t| t.remembered.is_some()).map(|t| t.win.hwnd.0 as isize).collect()
    }

    pub fn owns(&self, h: HWND) -> bool {
        self.surfaces.iter().any(|s| s.hwnd == h)
    }

    pub fn sizes(&self) -> &Sizes {
        &self.sizes
    }

    /// Mouse wheel: enlarges or shrinks the application under the pointer.
    pub fn wheel(&mut self, p: POINT, steps: f32) {
        // Rearranging can move another tile under the pointer. As long as the pointer stays still,
        // the tile that was hit first is therefore the one that is meant.
        let same = self.zooming.filter(|z| z.1 == p).map(|z| z.0);
        let target = same.or_else(|| {
            let s = self.surfaces.iter().find(|s| {
                p.x >= s.rect.left && p.x < s.rect.right && p.y >= s.rect.top && p.y < s.rect.bottom
            })?;
            let tile = self.hit(s.hwnd, (p.x - s.rect.left) as f32, (p.y - s.rect.top) as f32);
            Some(self.tiles[tile?].win.hwnd)
        });
        let Some(i) = target.and_then(|h| self.tiles.iter().position(|t| t.win.hwnd == h)) else { return };
        self.zooming = Some((self.tiles[i].win.hwnd, p));
        self.selected = Some(i);
        self.sizes.scale(&self.tiles[i].win.app, steps);
        self.arrange();
    }

    pub fn previous(&self) -> HWND {
        self.previous
    }

    /// All windows with their program path, for loading the icons
    pub fn windows(&self) -> impl Iterator<Item = (HWND, &str)> {
        self.tiles.iter().map(|t| (t.win.hwnd, t.win.exe.as_str()))
    }

    fn arrange(&mut self) {
        for t in &mut self.tiles {
            t.cell = None;
        }
        for (i, s) in self.surfaces.iter().enumerate() {
            let shown: Vec<usize> = (0..self.tiles.len())
                .filter(|&t| self.tiles[t].surface == i && self.tiles[t].win.matches(&self.search))
                .collect();
            let items: Vec<_> = shown
                .iter()
                .map(|&t| {
                    let (w, h) = self.tiles[t].aspect_size(s.scale);
                    let win = &self.tiles[t].win;
                    let (p, r) = (win.place, s.rect);
                    let home = |a: i32, b: i32, from: i32, to: i32| {
                        ((a + b - from - to) as f32 / 2.0 / (to - from).max(1) as f32).clamp(-0.5, 0.5)
                    };
                    Item {
                        w,
                        h,
                        weight: self.sizes.get(&win.app),
                        home: (home(p.left, p.right, r.left, r.right), home(p.top, p.bottom, r.top, r.bottom)),
                        id: win.hwnd.0 as isize,
                    }
                })
                .collect();
            let arrange = match self.cfg.layout {
                LayoutMode::Natural => natural,
                LayoutMode::Grid => grid,
            };
            let cells = arrange(&items, s.area(), self.cfg.gap * s.scale, header(&self.cfg) * s.scale);
            for (&t, c) in shown.iter().zip(cells) {
                self.tiles[t].cell = Some(c);
            }
        }
        for t in &self.tiles {
            match (&t.thumb, self.surfaces[t.surface].preview(t, &self.cfg, self.eased())) {
                (Some(th), Some(p)) => th.show(p),
                (Some(th), None) => th.hide(),
                _ => {}
            }
        }
        if self.selected.is_none_or(|s| self.tiles.get(s).is_none_or(|t| t.cell.is_none())) {
            self.selected = self.tiles.iter().position(|t| t.cell.is_some());
        }
    }

    /// Regularly syncs with the open windows. Returns true if something has changed.
    pub fn refresh(&mut self) -> bool {
        let mut now = enumerate(self.cfg.show_minimized);
        let window = |i: Option<usize>| i.and_then(|i| self.tiles.get(i)).map(|t| t.win.hwnd);
        let marks = [window(self.selected), window(self.pressed)];
        let mut changed = false;
        let mut kept = vec![];
        for mut t in std::mem::take(&mut self.tiles) {
            let Some(i) = now.iter().position(|w| w.hwnd == t.win.hwnd) else {
                changed = true;
                continue;
            };
            let w = now.swap_remove(i);
            let same = w.minimized == t.win.minimized && w.frame == t.win.frame && w.monitor == t.win.monitor;
            if !same {
                changed = true;
                kept.push(Tile { grow: t.grow, ..self.tile(w) });
            } else {
                changed |= w.title != t.win.title;
                t.win = w;
                kept.push(t);
            }
        }
        changed |= !now.is_empty();
        kept.extend(now.into_iter().map(|w| self.tile(w)));
        self.tiles = kept;
        if changed {
            let find = |h: Option<HWND>| h.and_then(|h| self.tiles.iter().position(|t| t.win.hwnd == h));
            let before = self.selected;
            [self.selected, self.pressed] = marks.map(find);
            // The selected window is closed: go on with the one that took its place
            if self.show_selected && self.selected.is_none() && !self.tiles.is_empty() {
                self.selected = before.map(|i| i.min(self.tiles.len() - 1));
            }
            self.arrange();
        }
        changed
    }

    pub fn activate_selected(&self) -> Action {
        match self.selected.and_then(|s| self.tiles.get(s)) {
            Some(t) => Action::Activate(t.win.hwnd),
            None => Action::None,
        }
    }

    /// As with Alt+Tab: on to the next window, the most recently used first.
    pub fn next(&mut self, back: bool) -> Action {
        // The preselection was still invisible, the first press shows it.
        if std::mem::replace(&mut self.show_selected, true) {
            let shown: Vec<usize> = (0..self.tiles.len()).filter(|&i| self.tiles[i].cell.is_some()).collect();
            self.selected = cycle(&shown, self.selected, back);
        }
        Action::None
    }

    pub fn key(&mut self, vk: u16) -> Action {
        // Ctrl with plus, minus or 0 changes the size of the selected application.
        if unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0 {
            if let Some(app) = self.selected.and_then(|s| self.tiles.get(s)).map(|t| t.win.app.clone()) {
                let known = matches!(VIRTUAL_KEY(vk), VK_ADD | VK_OEM_PLUS | VK_SUBTRACT | VK_OEM_MINUS | VK_0 | VK_NUMPAD0);
                self.show_selected |= known;
                match VIRTUAL_KEY(vk) {
                    VK_ADD | VK_OEM_PLUS => self.sizes.scale(&app, 1.0),
                    VK_SUBTRACT | VK_OEM_MINUS => self.sizes.scale(&app, -1.0),
                    VK_0 | VK_NUMPAD0 => self.sizes.reset(&app),
                    _ => return Action::None,
                }
                self.arrange();
                return Action::None;
            }
        }
        let dir = match VIRTUAL_KEY(vk) {
            VK_ESCAPE => return Action::Cancel,
            VK_RETURN => return self.activate_selected(),
            VK_TAB => return self.next(unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0),
            VK_DELETE => {
                let hovered = self.tiles.iter().position(|t| Some(t.win.hwnd) == self.hover);
                match if self.show_selected { self.selected } else { hovered } {
                    Some(i) => close_window(self.tiles[i].win.hwnd),
                    // Nothing is highlighted: first show which window is meant
                    None => self.show_selected = true,
                }
                return Action::None;
            }
            VK_LEFT => Dir::Left,
            VK_RIGHT => Dir::Right,
            VK_UP => Dir::Up,
            VK_DOWN => Dir::Down,
            _ => return Action::None,
        };
        // The first arrow press only shows where the selection is.
        if !std::mem::replace(&mut self.show_selected, true) {
            return Action::None;
        }
        // Screen coordinates, so that the arrows can change monitors too
        let shown: Vec<(usize, Rect)> = self
            .tiles
            .iter()
            .enumerate()
            .filter_map(|(i, t)| {
                let (c, r) = (t.cell?.cell, self.surfaces[t.surface].rect);
                Some((i, Rect { x: c.x + r.left as f32, y: c.y + r.top as f32, ..c }))
            })
            .collect();
        let rects: Vec<Rect> = shown.iter().map(|s| s.1).collect();
        if let Some(from) = shown.iter().position(|s| Some(s.0) == self.selected) {
            self.selected = Some(shown[navigate(&rects, from, dir)].0);
        }
        Action::None
    }

    /// Characters for the live search
    pub fn char(&mut self, c: char) {
        match c {
            '\u{8}' => drop(self.search.pop()),
            '\u{7f}' => self.search.clear(), // Ctrl+Backspace
            c if !c.is_control() => self.search.push(c),
            _ => return,
        }
        (self.selected, self.pressed) = (None, None);
        self.show_selected = !self.search.is_empty();
        (self.hover, self.over_close) = (None, false);
        self.arrange();
    }

    fn hit(&self, h: HWND, x: f32, y: f32) -> Option<usize> {
        self.tiles.iter().position(|t| {
            let s = &self.surfaces[t.surface];
            s.hwnd == h && s.drawn(t, &self.cfg).is_some_and(|c| c.cell.contains(x, y))
        })
    }

    /// Is this tile showing the X right now?
    fn shows_close(&self, t: &Tile) -> bool {
        self.cfg.titles && !self.closing && !self.show_selected && self.hover == Some(t.win.hwnd)
    }

    /// Is the point on the visible X of the tile?
    fn on_close(&self, tile: Option<usize>, x: f32, y: f32) -> bool {
        let Some(t) = tile.map(|i| &self.tiles[i]).filter(|t| self.shows_close(t)) else { return false };
        let s = &self.surfaces[t.surface];
        let (Some(rest), Some(now)) = (t.cell, s.drawn(t, &self.cfg)) else { return false };
        // Convert back to the size at rest, in which it is drawn
        let k = now.cell.w / rest.cell.w.max(1.0);
        let (x, y) = (rest.cell.x + (x - now.cell.x) / k, rest.cell.y + (y - now.cell.y) / k);
        close_button(&rest, header(&self.cfg) * s.scale, s.scale).contains(x, y)
    }

    /// Remembers the tile under the pointer and ends the size display after using the mouse wheel.
    /// Returns true if a redraw is needed.
    pub fn mouse_move(&mut self, h: HWND, x: f32, y: f32) -> bool {
        if self.closing {
            return false;
        }
        // Windows sends a message without movement too when the overlay appears under the pointer.
        let mut p = POINT::default();
        let _ = unsafe { GetCursorPos(&mut p) };
        if p == self.cursor {
            return false;
        }
        // A bump against the desk should not cancel the keyboard selection.
        if self.show_selected && (p.x - self.cursor.x).abs().max((p.y - self.cursor.y).abs()) < 12 {
            return false;
        }
        self.cursor = p;
        let tile = self.hit(h, x, y);
        let before = (self.hover, self.over_close, self.show_selected);
        self.hover = tile.map(|i| self.tiles[i].win.hwnd);
        // The grown tile is always the one that Enter opens.
        if self.cfg.grow && tile.is_some() {
            self.selected = tile;
            self.show_selected = false;
        }
        // Without growing, the mouse still counts as soon as it is on a tile.
        self.show_selected &= tile.is_none();
        self.over_close = self.on_close(tile, x, y);
        self.zooming.take().is_some() | (before != (self.hover, self.over_close, self.show_selected))
    }

    /// How far the tiles are on their way from the desktop to the overview, 0 to 1
    fn eased(&self) -> f32 {
        if self.closing { self.opened.powi(3) } else { ease_out(self.opened) }
    }

    pub fn closing(&self) -> bool {
        self.closing
    }

    /// Lets the windows glide back, with `chosen` on top. The target window already has the focus
    /// by then. Returns false if the animation is turned off.
    pub fn start_closing(&mut self, chosen: Option<HWND>) -> bool {
        if self.cfg.open_time <= 0.0 {
            return false;
        }
        // Continue without a jump, even if the opening is still in progress
        (self.opened, self.closing) = (self.eased().cbrt(), true);
        (self.chosen, self.stepped) = (chosen, None);
        if let Some(i) = self.tiles.iter().position(|t| Some(t.win.hwnd) == chosen) {
            let e = self.eased();
            let t = &mut self.tiles[i];
            if t.win.minimized {
                (t.win.minimized, t.win.frame) = (false, t.win.place);
            }
            // Previews registered last are on top. Unregister the old one only afterwards.
            let s = &self.surfaces[t.surface];
            if let (Some(_), Some(p)) = (&t.thumb, s.preview(t, &self.cfg, e)) {
                if let Some(new) = Thumbnail::new(s.hwnd, t.win.hwnd) {
                    new.show(p);
                    t.thumb = Some(new);
                }
            }
        }
        true
    }

    /// Has the closing animation finished?
    pub fn closed(&self) -> bool {
        self.closing && self.opened <= 0.0
    }

    fn goal(&self, i: usize) -> f32 {
        if self.closing {
            return self.tiles[i].grow;
        }
        let big = if self.show_selected {
            self.selected == Some(i)
        } else {
            self.cfg.grow && self.hover == Some(self.tiles[i].win.hwnd)
        };
        if big { 1.0 } else { 0.0 }
    }

    /// Is a tile growing or shrinking right now?
    pub fn animating(&self) -> bool {
        self.closing || self.opened < 1.0 || (0..self.tiles.len()).any(|i| self.tiles[i].grow != self.goal(i))
    }

    /// One animation step: moves the tiles and redraws only the monitors affected.
    pub fn animate(&mut self, g: &Graphics, images: &Images) {
        let now = Instant::now();
        // After a hang, rather continue more slowly than with a jump
        let passed = self.stepped.map_or(0.0, |t| (now - t).as_secs_f32().min(0.05));
        let step = passed / self.cfg.grow_time.max(0.001);
        let moving = self.closing || self.opened < 1.0;
        let part = passed / self.cfg.open_time.max(0.001);
        self.opened = (self.opened + if self.closing { -part } else { part }).clamp(0.0, 1.0);
        if let Some(t) = self.tiles.iter_mut().find(|t| self.closing && Some(t.win.hwnd) == self.chosen) {
            // A minimized window only reaches its final place after it has been restored.
            if let Some(f) = visible_frame(t.win.hwnd) {
                t.win.frame = f;
            }
        }
        let mut dirty = vec![moving; self.surfaces.len()];
        for i in 0..self.tiles.len() {
            let goal = self.goal(i);
            let t = &mut self.tiles[i];
            if t.grow == goal && !moving {
                continue;
            }
            t.grow = if goal > t.grow { (t.grow + step).min(goal) } else { (t.grow - step).max(goal) };
            let t = &self.tiles[i];
            dirty[t.surface] = true;
            if let (Some(th), Some(p)) = (&t.thumb, self.surfaces[t.surface].preview(t, &self.cfg, self.eased())) {
                th.show(p);
            }
        }
        self.stepped = self.animating().then_some(now);
        for i in (0..dirty.len()).filter(|&i| dirty[i]) {
            self.draw_one(i, g, images);
        }
    }

    pub fn press(&mut self, h: HWND, x: f32, y: f32) {
        self.pressed = self.hit(h, x, y);
        self.pressed_close = self.on_close(self.pressed, x, y);
    }

    pub fn release(&mut self, h: HWND, x: f32, y: f32, middle: bool) -> Action {
        let tile = self.hit(h, x, y);
        if tile != self.pressed {
            return Action::None;
        }
        match tile {
            Some(i) if middle || (self.pressed_close && self.on_close(tile, x, y)) => {
                close_window(self.tiles[i].win.hwnd);
                Action::None
            }
            // Pressed on the X and released next to it: do not close after all
            Some(_) if self.pressed_close => Action::None,
            Some(i) => Action::Activate(self.tiles[i].win.hwnd),
            None if middle => Action::None,
            None => Action::Cancel,
        }
    }

    /// Games in exclusive fullscreen minimize themselves shortly after the overview opens, and Windows
    /// then gives the focus to some other window. In that case this takes it back once.
    pub fn reclaim_focus(&mut self) -> bool {
        if self.reclaimed || !unsafe { IsIconic(self.previous) }.as_bool() {
            return false;
        }
        self.reclaimed = true;
        force_foreground(self.surfaces[self.active].hwnd);
        self.has_focus()
    }

    /// Does one of our windows have the focus right now?
    pub fn has_focus(&self) -> bool {
        process_id(unsafe { GetForegroundWindow() }) == std::process::id()
    }

    pub fn draw(&mut self, g: &Graphics, images: &Images) {
        for i in 0..self.surfaces.len() {
            self.draw_one(i, g, images);
        }
    }

    fn draw_one(&mut self, i: usize, g: &Graphics, images: &Images) {
        if unsafe { self.draw_surface(i, g, images) }.is_err() {
            // Graphics device lost: retry once with a new target
            self.surfaces[i].target = None;
            let _ = unsafe { self.draw_surface(i, g, images) };
        }
    }

    unsafe fn draw_surface(&mut self, index: usize, g: &Graphics, images: &Images) -> Result<()> {
        let rt = self.surfaces[index].target(g)?;
        // The dimming and the titles fade in and out too.
        let fade = self.eased();
        let surface = &mut self.surfaces[index];
        let s = surface.scale;
        let brush = rt.CreateSolidColorBrush(&color(WHITE, 1.0), None)?;
        let paint = |rgb, a| {
            brush.SetColor(&color(rgb, a));
            &brush
        };
        let round = |r: Rect, radius: f32| D2D1_ROUNDED_RECT { rect: d2d(r), radiusX: radius * s, radiusY: radius * s };
        let font = w!("Segoe UI Variable Text");
        let symbols = w!("Segoe Fluent Icons");
        let accent = self.cfg.accent();

        rt.BeginDraw();
        rt.Clear(Some(&if self.cfg.blur { color(0, self.cfg.dim * fade) } else { color(0x15181B, 1.0) }));

        for t in &self.tiles {
            let (true, Some(Cell { cell, thumb })) = (t.surface == index, t.cell) else { continue };
            // Draw everything at its size at rest and map it to the current size as a whole
            let now = surface.drawn(t, &self.cfg).map_or(cell, |c| c.cell);
            let k = now.w / cell.w.max(1.0);
            rt.SetTransform(&Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: now.x - cell.x * k, M32: now.y - cell.y * k });
            let key = t.win.hwnd.0 as isize;
            let bitmap = |icon: &Icon| {
                let props = D2D1_BITMAP_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                    dpiX: 96.0,
                    dpiY: 96.0,
                };
                let size = D2D_SIZE_U { width: icon.width, height: icon.height };
                rt.CreateBitmap(size, Some(icon.pixels.as_ptr() as *const _), icon.width * 4, &props)
            };
            if let (None, Some(icon)) = (surface.icons.get(&key), images.icons.get(&key)) {
                surface.icons.insert(key, bitmap(icon)?);
            }
            if let (true, None, Some(p)) = (t.remembered.is_some(), surface.pictures.get(&key), images.pictures.get(&key)) {
                surface.pictures.insert(key, bitmap(p)?);
            }
            let icon = surface.icons.get(&key);
            let put_icon = |r: Rect, a: f32| {
                if let Some(b) = icon {
                    rt.DrawBitmap(b, Some(&d2d(r)), a, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                }
            };

            // Title row: icon and title centered together above the preview
            let (head, size, pad) = (header(&self.cfg) * s, (self.cfg.title_size + 7.0) * s, 8.0 * s);
            if self.cfg.titles {
                let zooming = self.zooming.is_some_and(|z| z.0 == t.win.hwnd);
                let room = cell.w - size - pad;
                let percent = (self.sizes.get(&t.win.app) * 100.0).round();
                let text = if zooming && percent != 100.0 {
                    format!("{percent}% · {}", t.win.title)
                } else {
                    t.win.title.clone()
                };
                let title = g.layout(&text, font, self.cfg.title_size * s, false, room, head)?;
                let mut m = DWRITE_TEXT_METRICS::default();
                title.GetMetrics(&mut m)?;
                let x = cell.x + (cell.w - size - pad - m.width.min(room)) / 2.0;
                put_icon(Rect { x, y: cell.y + (head - size) / 2.0, w: size, h: size }, fade);
                let at = Vector2 { X: x + size + pad, Y: cell.y };
                let button = (self.cfg.titles && !self.closing && !self.show_selected && self.hover == Some(t.win.hwnd))
                    .then(|| close_button(&Cell { cell, thumb }, head, s));
                if let Some(b) = button.filter(|b| at.X + m.width.min(room) > b.x - pad) {
                    title.SetMaxWidth((b.x - pad - at.X).max(0.0))?;
                }
                rt.DrawTextLayout(at, &title, paint(WHITE, 0.95 * fade), D2D1_DRAW_TEXT_OPTIONS_CLIP);
                if let Some(b) = button {
                    let back = if self.over_close { paint(0xC42B1C, fade) } else { paint(WHITE, 0.14 * fade) };
                    rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: d2d(b), radiusX: b.w / 2.0, radiusY: b.h / 2.0 }, back);
                    let x = g.layout("\u{E8BB}", symbols, b.w * 0.4, false, b.w, b.h)?;
                    x.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                    rt.DrawTextLayout(Vector2 { X: b.x, Y: b.y }, &x, paint(WHITE, fade), D2D1_DRAW_TEXT_OPTIONS_NONE);
                }
            }

            if t.thumb.is_none() {
                let (now, a) = surface.preview(t, &self.cfg, fade).unwrap_or((thumb, 1.0));
                let (kx, ky) = (now.w / thumb.w.max(1.0), now.h / thumb.h.max(1.0));
                rt.SetTransform(&Matrix3x2 { M11: kx, M12: 0.0, M21: 0.0, M22: ky, M31: now.x - thumb.x * kx, M32: now.y - thumb.y * ky });
                if let Some(b) = surface.pictures.get(&key).filter(|_| t.remembered.is_some()) {
                    rt.DrawBitmap(b, Some(&d2d(thumb)), a, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                } else {
                    rt.FillRoundedRectangle(&round(thumb, 6.0), paint(WHITE, 0.08 * a));
                    let k = (56.0 * s).min(thumb.h * 0.6);
                    let (cx, cy) = thumb.center();
                    put_icon(Rect { x: cx - k / 2.0, y: cy - k / 2.0, w: k, h: k }, a);
                }
            }
        }

        rt.SetTransform(&Matrix3x2::identity());
        let area = surface.area();
        if index == self.active && (self.cfg.search_bar || !self.search.is_empty()) {
            let w = (SEARCH_W * s).min(area.w);
            let top = (surface.work.top - surface.rect.top) as f32;
            let pill = Rect { x: area.x + (area.w - w) / 2.0, y: top + 20.0 * s, w, h: SEARCH_H * s };
            rt.FillRoundedRectangle(&round(pill, 20.0), paint(0, 0.45));
            let edge = if self.search.is_empty() { paint(WHITE, 0.2) } else { paint(accent, 1.0) };
            rt.DrawRoundedRectangle(&round(pill, 20.0), edge, 1.0 * s, None);
            let glyph = g.layout("\u{E721}", symbols, 14.0 * s, false, 20.0 * s, pill.h)?;
            rt.DrawTextLayout(Vector2 { X: pill.x + 16.0 * s, Y: pill.y }, &glyph, paint(WHITE, 0.7), D2D1_DRAW_TEXT_OPTIONS_NONE);
            let (text, alpha) = match self.search.as_str() {
                "" => ("Type to search windows", 0.55),
                s => (s, 1.0),
            };
            let l = g.layout(text, font, 14.0 * s, false, pill.w - 60.0 * s, pill.h)?;
            rt.DrawTextLayout(Vector2 { X: pill.x + 44.0 * s, Y: pill.y }, &l, paint(WHITE, alpha), D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
        if index == self.active && self.tiles.iter().all(|t| t.cell.is_none()) {
            let msg = if self.search.is_empty() { "No open windows" } else { "No matches" };
            let l = g.layout(msg, font, 22.0 * s, false, area.w, area.h)?;
            l.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            rt.DrawTextLayout(Vector2 { X: area.x, Y: area.y }, &l, paint(WHITE, 0.7), D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        rt.EndDraw(None, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_button_in_title_row() {
        let c = Cell { cell: Rect { x: 100.0, y: 50.0, w: 400.0, h: 300.0 }, thumb: Rect { x: 120.0, y: 104.0, w: 360.0, h: 246.0 } };
        let b = close_button(&c, 54.0, 1.5);
        assert_eq!((b.x + b.w, b.w, b.h), (480.0, 39.0, 39.0));
        assert!(b.y >= 50.0 && b.y + b.h <= 104.0);
        // With a small font it adapts to the row.
        assert_eq!(close_button(&c, 20.0, 1.5).h, 20.0);
    }

    #[test]
    fn placeholders() {
        assert!(is_placeholder((300.0, 163.0), (1800.0, 1000.0), 1.5));
        assert!(!is_placeholder((2564.0, 1487.0), (2564.0, 1487.0), 1.5));
        assert!(!is_placeholder((250.0, 150.0), (250.0, 150.0), 1.5));
    }
}
