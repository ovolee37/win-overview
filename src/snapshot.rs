//! Gemerkte Fensterbilder. Von minimierten Fenstern hat Windows manchmal kein Bild mehr und
//! liefert nur einen grauen Platzhalter. Dann zeigt die Übersicht das zuletzt gemerkte.
//!
//! Die Oberfläche nimmt die Bilder nach dem Schließen im Hintergrund auf. Aufbewahrt werden sie
//! als JPEG im Speicher des Wächters, weil sich die Oberfläche zwischendurch beendet. Es
//! entstehen keine Dateien.

use crate::windows_enum::{process_id, visible_frame, Icon, IconLoader};
use windows::core::Result;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::Com::StructuredStorage::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Längste Kante der gemerkten Bilder
const LONGEST: u32 = 1280;
const LARGEST_JPEG: usize = 4 << 20;
/// Kennung in WM_COPYDATA
const KIND: usize = 0x534E_4150;
const HEAD: usize = 20;

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub hwnd: isize,
    /// Windows vergibt Fensternummern neu, erst mit dem Prozess ist es eindeutig.
    pid: u32,
    /// Größe des Fensters bei der Aufnahme
    pub width: u32,
    pub height: u32,
    jpeg: Vec<u8>,
}

impl Snapshot {
    /// Gibt es das Fenster noch?
    pub fn valid(&self) -> bool {
        let h = HWND(self.hwnd as *mut _);
        unsafe { IsWindow(Some(h)).as_bool() && process_id(h) == self.pid }
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(HEAD + self.jpeg.len());
        b.extend((self.hwnd as i64).to_le_bytes());
        for v in [self.pid, self.width, self.height] {
            b.extend(v.to_le_bytes());
        }
        b.extend(&self.jpeg);
        b
    }

    fn from_bytes(b: &[u8]) -> Option<Snapshot> {
        let (head, jpeg) = b.split_at_checked(HEAD)?;
        let int = |at: usize| u32::from_le_bytes(head[at..at + 4].try_into().unwrap());
        let hwnd = i64::from_le_bytes(head[..8].try_into().unwrap()) as isize;
        let s = Snapshot { hwnd, pid: int(8), width: int(12), height: int(16), jpeg: jpeg.to_vec() };
        let size = 1..=65535;
        (size.contains(&s.width) && size.contains(&s.height) && !jpeg.is_empty() && jpeg.len() <= LARGEST_JPEG).then_some(s)
    }

    /// Schickt das Bild an den anderen Prozess, Windows kopiert es dabei.
    pub fn send(&self, from: HWND, to: HWND) {
        let b = self.to_bytes();
        let c = COPYDATASTRUCT { dwData: KIND, cbData: b.len() as u32, lpData: b.as_ptr() as *mut _ };
        let (wp, lp) = (WPARAM(from.0 as usize), LPARAM(&c as *const _ as isize));
        unsafe {
            SendMessageTimeoutW(to, WM_COPYDATA, wp, lp, SMTO_ABORTIFHUNG, 500, None);
        }
    }

    /// Liest eine WM_COPYDATA-Nachricht.
    pub unsafe fn receive(lp: LPARAM) -> Option<Snapshot> {
        let c = (lp.0 as *const COPYDATASTRUCT).as_ref()?;
        if c.dwData != KIND || c.lpData.is_null() {
            return None;
        }
        Snapshot::from_bytes(std::slice::from_raw_parts(c.lpData as *const u8, c.cbData as usize))
    }

    pub fn decode(&self, loader: &IconLoader) -> Option<Icon> {
        unsafe {
            let stream = loader.wic.CreateStream().ok()?;
            stream.InitializeFromMemory(&self.jpeg).ok()?;
            let d = loader.wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
            let frame = d.GetFrame(0).ok()?;
            let (mut w, mut h) = (0, 0);
            frame.GetSize(&mut w, &mut h).ok()?;
            (w <= LONGEST && h <= LONGEST).then_some(())?;
            loader.pixels(&windows::core::Interface::cast(&frame).ok()?).ok()
        }
    }
}

/// Nimmt ein offenes Fenster auf, auch wenn andere es verdecken. None bei minimierten Fenstern,
/// Vollbild (Spiele sollen dabei nicht stocken) und solchen, die sich nicht aufnehmen lassen.
pub fn take(h: HWND, loader: &IconLoader) -> Option<Snapshot> {
    unsafe {
        let frame = visible_frame(h)?;
        if IsHungAppWindow(h).as_bool() {
            return None;
        }
        let monitor = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(monitor, &mut mi).ok().ok()?;
        let m = mi.rcMonitor;
        if frame.left <= m.left && frame.top <= m.top && frame.right >= m.right && frame.bottom >= m.bottom {
            return None;
        }
        let mut outer = RECT::default();
        GetWindowRect(h, &mut outer).ok()?;
        let (w, t) = (outer.right - outer.left, outer.bottom - outer.top);
        if w <= 0 || t <= 0 || w > 16384 || t > 16384 {
            return None;
        }
        // Programme ohne eigene Skalierung malen kleiner, erst Windows vergrößert ihr Bild.
        let (mut dpi, mut dpi_y) = (96, 96);
        let _ = windows::Win32::UI::HiDpi::GetDpiForMonitor(
            monitor, windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y,
        );
        let k = (GetDpiForWindow(h) as f32 / dpi as f32).clamp(0.1, 1.0);
        let inside = |v: i32, from: i32, max: i32| (((v - from) as f32 * k).round() as i32).clamp(0, max);
        let (left, right) = (inside(frame.left, outer.left, w), inside(frame.right, outer.left, w));
        let (top, bottom) = (inside(frame.top, outer.top, t), inside(frame.bottom, outer.top, t));
        let part = WICRect { X: left, Y: top, Width: right - left, Height: bottom - top };
        if part.Width < 2 || part.Height < 2 {
            return None;
        }

        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, t);
        ReleaseDC(None, screen);
        let old = SelectObject(dc, bmp.into());
        const RENDER_FULL_CONTENT: u32 = 2;
        let ok = PrintWindow(h, dc, PRINT_WINDOW_FLAGS(RENDER_FULL_CONTENT)).as_bool();
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        let jpeg = if ok { encode(bmp, part, loader).ok().flatten() } else { None };
        let _ = DeleteObject(bmp.into());
        let (width, height) = ((frame.right - frame.left) as u32, (frame.bottom - frame.top) as u32);
        Some(Snapshot { hwnd: h.0 as isize, pid: process_id(h), width, height, jpeg: jpeg? })
    }
}

/// None, wenn das Bild einfarbig ist, etwa schwarz bei geschützten Inhalten.
unsafe fn encode(bmp: HBITMAP, part: WICRect, loader: &IconLoader) -> Result<Option<Vec<u8>>> {
    let wic = &loader.wic;
    let source = wic.CreateBitmapFromHBITMAP(bmp, HPALETTE::default(), WICBitmapIgnoreAlpha)?;
    let clip = wic.CreateBitmapClipper()?;
    clip.Initialize(&source, &part)?;
    let (w, h) = (part.Width as u32, part.Height as u32);
    let k = (LONGEST as f32 / w.max(h) as f32).min(1.0);
    let size = |v: u32| ((v as f32 * k) as u32).max(1);
    let (w, h) = (size(w), size(h));
    let scaler = wic.CreateBitmapScaler()?;
    scaler.Initialize(&clip, w, h, WICBitmapInterpolationModeFant)?;
    let rgb = wic.CreateFormatConverter()?;
    rgb.Initialize(&scaler, &GUID_WICPixelFormat24bppBGR, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
    let stride = (w * 3 + 3) & !3;
    let mut pixels = vec![0u8; (stride * h) as usize];
    rgb.CopyPixels(std::ptr::null(), stride, &mut pixels)?;
    if plain(&pixels, w as usize, stride as usize) {
        return Ok(None);
    }

    let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
    let encoder = wic.CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())?;
    encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
    let mut frame = None;
    encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
    let frame = frame.ok_or(E_FAIL)?;
    frame.Initialize(None)?;
    frame.SetSize(w, h)?;
    let mut format = GUID_WICPixelFormat24bppBGR;
    frame.SetPixelFormat(&mut format)?;
    frame.WritePixels(h, stride, &pixels)?;
    frame.Commit()?;
    encoder.Commit()?;

    let mut stat = STATSTG::default();
    stream.Stat(&mut stat, STATFLAG_NONAME)?;
    let len = stat.cbSize as usize;
    if len == 0 || len > LARGEST_JPEG {
        return Ok(None);
    }
    let mut jpeg = vec![0u8; len];
    stream.Seek(0, STREAM_SEEK_SET, None)?;
    let mut read = 0;
    stream.Read(jpeg.as_mut_ptr() as *mut _, len as u32, Some(&mut read)).ok()?;
    jpeg.truncate(read as usize);
    Ok(Some(jpeg))
}

fn plain(pixels: &[u8], width: usize, stride: usize) -> bool {
    let first = &pixels[..3];
    pixels.chunks(stride).all(|row| row[..width * 3].chunks(3).all(|p| p == first))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes() {
        let s = Snapshot { hwnd: 0x1234_5678, pid: 42, width: 1920, height: 1080, jpeg: vec![1, 2, 3] };
        let b = s.to_bytes();
        assert_eq!(Snapshot::from_bytes(&b), Some(s));
        assert_eq!(Snapshot::from_bytes(&b[..HEAD]), None);
        assert_eq!(Snapshot::from_bytes(&b[..5]), None);
        let mut bad = b.clone();
        bad[12..16].fill(0);
        assert_eq!(Snapshot::from_bytes(&bad), None);
    }

    #[test]
    fn plain_images() {
        // Zwei Pixel je Zeile, zwei Füllbytes
        assert!(plain(&[7, 7, 7, 7, 7, 7, 0, 1, 7, 7, 7, 7, 7, 7, 2, 3], 2, 8));
        assert!(!plain(&[7, 7, 7, 7, 7, 8, 0, 0, 7, 7, 7, 7, 7, 7, 0, 0], 2, 8));
    }
}
