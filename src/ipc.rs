//! Absprache zwischen den beiden Prozessen. Der Wächter hält Tastenkürzel und Tray-Symbol und
//! läuft immer. Die Oberfläche lädt den Grafiktreiber und läuft nur bei Bedarf. Beide schicken
//! sich nur Fensternachrichten mit Zahlen, nie Zeiger.

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Fensterklasse des Wächters und der Oberfläche
pub const CLASS: PCWSTR = w!("win_overview_main");
pub const UI_CLASS: PCWSTR = w!("win_overview_ui");

// An beide: WPARAM wie in `hook` (0 öffnen oder schließen, sonst blättern, bestätigen, abbrechen)
pub const WM_TOGGLE: u32 = WM_APP + 1;
pub const WM_SETTINGS: u32 = WM_APP + 5;

// Von der Oberfläche an den Wächter, LPARAM ist immer ihr Fenster
/// Bereit für Nachrichten
pub const WM_READY: u32 = WM_APP + 10;
/// WPARAM: `OPEN` und `BUSY`
pub const WM_STATE: u32 = WM_APP + 11;
/// WPARAM 1 beginnt die Aufnahme eines Kürzels, 0 bricht sie ab.
pub const WM_RECORD: u32 = WM_APP + 12;
/// Die Konfiguration wurde gespeichert.
pub const WM_CONFIG: u32 = WM_APP + 13;

/// Die Übersicht ist offen und nimmt Tasten an.
pub const OPEN: usize = 1;
/// Irgendein Fenster der Oberfläche ist noch zu sehen.
pub const BUSY: usize = 2;

pub fn post(to: HWND, message: u32, wp: usize, lp: isize) -> bool {
    unsafe { PostMessageW(Some(to), message, WPARAM(wp), LPARAM(lp)).is_ok() }
}
