//! Globale Tastenkürzel über einen Low-Level-Keyboard-Hook. Er läuft in einem eigenen Thread,
//! damit das Zeichnen des Overlays nie die Tastatureingabe des Systems verzögert.
//!
//! Windows ruft den zuletzt installierten Hook zuerst auf. Andere Programme (etwa die Leiste von
//! WinRust) melden ihren Hook zwischendurch neu an und bekämen Win+Tab dann vor uns. Deshalb
//! stellt sich unserer bei jedem Druck auf eine Zusatztaste und jede Sekunde wieder nach vorn.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::channel;
use std::sync::RwLock;
use std::thread::JoinHandle;
use windows::core::Result;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Kennzeichnet von uns selbst erzeugte Eingaben.
pub const MAGIC: usize = 0x574F_5657;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hotkey {
    win: bool,
    ctrl: bool,
    alt: bool,
    shift: bool,
    vk: u16,
}

impl Hotkey {
    pub fn parse(s: &str) -> std::result::Result<Hotkey, String> {
        let mut h = Hotkey { win: false, ctrl: false, alt: false, shift: false, vk: 0 };
        for part in s.split('+').map(|p| p.trim().to_ascii_uppercase()) {
            let vk = match part.as_str() {
                "WIN" => { h.win = true; continue }
                "CTRL" | "STRG" => { h.ctrl = true; continue }
                "ALT" => { h.alt = true; continue }
                "SHIFT" | "UMSCHALT" => { h.shift = true; continue }
                "TAB" => VK_TAB.0,
                "SPACE" | "LEERTASTE" => VK_SPACE.0,
                p if p.len() == 1 && p.as_bytes()[0].is_ascii_alphanumeric() => p.as_bytes()[0] as u16,
                p => match p.strip_prefix('F').and_then(|n| n.parse::<u16>().ok()) {
                    Some(n @ 1..=24) => VK_F1.0 + n - 1,
                    _ => return Err(format!("Unbekannte Taste \"{p}\" im Kürzel \"{s}\"")),
                },
            };
            if h.vk != 0 {
                return Err(format!("Mehr als eine Taste im Kürzel \"{s}\""));
            }
            h.vk = vk;
        }
        if h.vk == 0 || !(h.win || h.ctrl || h.alt) {
            return Err(format!("Kürzel \"{s}\" braucht Win, Ctrl oder Alt und eine Taste"));
        }
        Ok(h)
    }

    /// Kürzel aus der gedrückten Taste und den gehaltenen Zusatztasten. None, wenn nicht erlaubt.
    fn pressed(vk: u16) -> Option<Hotkey> {
        let h = Hotkey {
            win: down(VK_LWIN) || down(VK_RWIN),
            ctrl: down(VK_CONTROL),
            alt: down(VK_MENU),
            shift: down(VK_SHIFT),
            vk,
        };
        (h.win || h.ctrl || h.alt).then_some(())?;
        key_name(vk).map(|_| h)
    }

    /// Als Zahl, um sie an den anderen Prozess zu schicken
    fn bits(self) -> isize {
        let flag = |on: bool, bit: u32| (on as isize) << bit;
        self.vk as isize | flag(self.win, 16) | flag(self.ctrl, 17) | flag(self.alt, 18) | flag(self.shift, 19)
    }

    pub fn from_bits(b: isize) -> Hotkey {
        let flag = |bit: u32| b >> bit & 1 != 0;
        Hotkey { win: flag(16), ctrl: flag(17), alt: flag(18), shift: flag(19), vk: b as u16 }
    }
}

fn key_name(vk: u16) -> Option<String> {
    Some(match VIRTUAL_KEY(vk) {
        VK_TAB => "Tab".into(),
        VK_SPACE => "Space".into(),
        v if (VK_F1.0..=VK_F24.0).contains(&v.0) => format!("F{}", v.0 - VK_F1.0 + 1),
        v if v.0 < 128 && ((v.0 as u8).is_ascii_digit() || (v.0 as u8).is_ascii_uppercase()) => (v.0 as u8 as char).into(),
        _ => return None,
    })
}

/// Schreibweise der Konfiguration, `parse` liest sie wieder ein.
impl std::fmt::Display for Hotkey {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        for (on, name) in [(self.win, "Win"), (self.ctrl, "Ctrl"), (self.alt, "Alt"), (self.shift, "Shift")] {
            if on {
                write!(f, "{name}+")?;
            }
        }
        f.write_str(&key_name(self.vk).unwrap_or_default())
    }
}

/// Ergebnis der Aufnahme an das Zielfenster. WPARAM: 0 abgebrochen, 1 ungültig, 2 aufgenommen
/// (dann steht es in LPARAM, siehe `Hotkey::from_bits`).
pub const WM_RECORDED: u32 = WM_APP + 101;
static RECORDING: AtomicBool = AtomicBool::new(false);

/// Aufnahme: Der nächste Tastendruck löst nichts aus, sondern wird als Kürzel gemeldet.
/// Nur so lassen sich auch Kombinationen mit der Windows-Taste aufnehmen.
pub fn record(on: bool) {
    RECORDING.store(on, Relaxed);
}

fn report_recorded(vk: VIRTUAL_KEY) {
    let (code, key) = match (vk, Hotkey::pressed(vk.0)) {
        (VK_ESCAPE, _) => (0, None),
        (_, None) => (1, None),
        (_, Some(k)) => (2, Some(k)),
    };
    if code != 1 {
        record(false);
    }
    let target = HWND(TARGET.load(Relaxed) as *mut _);
    crate::ipc::post(target, WM_RECORDED, code, key.map_or(0, Hotkey::bits));
}

/// Bedeutung eines Tastendrucks, steht im WPARAM der Nachricht. 0 heißt öffnen oder schließen.
pub const NEXT: usize = 1;
pub const PREVIOUS: usize = 2;
pub const CONFIRM: usize = 3;
pub const CANCEL: usize = 4;

/// Ist die Übersicht offen? Dann blättert Tab, solange die Zusatztasten noch gehalten werden.
static OPEN: AtomicBool = AtomicBool::new(false);
/// Es wurde schon weitergeblättert, das Loslassen der Zusatztaste bestätigt dann die Auswahl.
static CYCLED: AtomicBool = AtomicBool::new(false);

pub fn set_open(on: bool) {
    // Nur bei einer Änderung, sonst ginge ein schon getanes Weiterblättern verloren.
    if OPEN.swap(on, Relaxed) != on {
        CYCLED.store(false, Relaxed);
    }
}

pub fn is_open() -> bool {
    OPEN.load(Relaxed)
}

static HOTKEYS: RwLock<Vec<Hotkey>> = RwLock::new(Vec::new());
static TARGET: AtomicIsize = AtomicIsize::new(0);
static MESSAGE: AtomicU32 = AtomicU32::new(0);
/// Geschluckte Taste und Zeitpunkt ihres letzten Ereignisses, gegen Auslösen durch Tastenwiederholung
static HELD: AtomicU32 = AtomicU32::new(0);
static HELD_AT: AtomicU32 = AtomicU32::new(0);

/// Nachricht an den Hook-Thread: Hook neu installieren
const WM_REHOOK: u32 = WM_APP + 100;
const REHOOK_MS: u32 = 1000;

static BLOCK_ALT_TAB: AtomicBool = AtomicBool::new(false);

/// Schluckt Alt+Tab, sofern es nicht selbst als Kürzel eingestellt ist.
pub fn block_alt_tab(on: bool) {
    BLOCK_ALT_TAB.store(on, Relaxed);
}

pub fn set_hotkeys(keys: Vec<Hotkey>) {
    *HOTKEYS.write().unwrap() = keys;
}

fn down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(vk.0 as i32) < 0 }
}

/// Unbelegte Taste senden: Ohne sie hielte Windows das folgende Loslassen von Win
/// für einen einzelnen Druck und öffnete das Startmenü.
fn mask_win_key() {
    let key = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0xE8), dwFlags: flags, dwExtraInfo: MAGIC, ..Default::default() },
        },
    };
    let input = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
    unsafe { SendInput(&input, size_of::<INPUT>() as i32) };
}

fn post(code: usize) {
    let target = HWND(TARGET.load(Relaxed) as *mut _);
    unsafe {
        let _ = PostMessageW(Some(target), MESSAGE.load(Relaxed), WPARAM(code), LPARAM(0));
    }
}

/// Gibt true zurück, wenn die Taste geschluckt werden soll.
fn handle(k: &KBDLLHOOKSTRUCT, up: bool) -> bool {
    if k.dwExtraInfo == MAGIC {
        return false;
    }
    let held = HELD.load(Relaxed);
    if held == k.vkCode {
        if up {
            HELD.store(0, Relaxed);
            return true;
        }
        // Nach langer Pause fehlte das Loslassen (z. B. Sperrbildschirm), dann neu bewerten.
        if k.time.wrapping_sub(HELD_AT.load(Relaxed)) < 1100 {
            HELD_AT.store(k.time, Relaxed);
            return true;
        }
        HELD.store(0, Relaxed);
    }
    let vk = VIRTUAL_KEY(k.vkCode as u16);
    let modifier = matches!(vk, VK_LWIN | VK_RWIN | VK_LCONTROL | VK_RCONTROL | VK_LMENU | VK_RMENU);
    if up {
        if modifier && OPEN.load(Relaxed) && CYCLED.swap(false, Relaxed) {
            post(CONFIRM);
        }
        return false;
    }
    // Nur beim ersten Druck, nicht bei der Tastenwiederholung
    if modifier && !down(vk) {
        unsafe {
            let _ = PostThreadMessageW(GetCurrentThreadId(), WM_REHOOK, WPARAM(0), LPARAM(0));
        }
    }
    if RECORDING.load(Relaxed) && !modifier && !matches!(vk, VK_LSHIFT | VK_RSHIFT | VK_SHIFT) {
        HELD.store(k.vkCode, Relaxed);
        HELD_AT.store(k.time, Relaxed);
        mask_win_key();
        report_recorded(vk);
        return true;
    }
    let shift = down(VK_SHIFT);
    let open = OPEN.load(Relaxed);
    let hit = HOTKEYS.read().ok().and_then(|l| {
        let held = |h: &&Hotkey| {
            h.win == (down(VK_LWIN) || down(VK_RWIN)) && h.ctrl == down(VK_CONTROL) && h.alt == down(VK_MENU)
        };
        l.iter().filter(held).find_map(|h| match vk {
            VK_TAB if open && h.vk == vk.0 => Some(if shift != h.shift { PREVIOUS } else { NEXT }),
            VK_RETURN if open => Some(CONFIRM),
            VK_ESCAPE if open => Some(CANCEL),
            _ => (h.vk == vk.0 && h.shift == shift).then_some(0),
        })
    });
    if hit.is_none() && vk == VK_TAB && down(VK_MENU) && BLOCK_ALT_TAB.load(Relaxed) {
        HELD.store(k.vkCode, Relaxed);
        HELD_AT.store(k.time, Relaxed);
        // Sonst hielte das Programm davor Alt für einzeln gedrückt und öffnete sein Menü.
        mask_win_key();
        return true;
    }
    if let Some(code) = hit {
        HELD.store(k.vkCode, Relaxed);
        HELD_AT.store(k.time, Relaxed);
        mask_win_key();
        if matches!(code, NEXT | PREVIOUS) {
            CYCLED.store(true, Relaxed);
        }
        post(code);
    }
    hit.is_some()
}

unsafe extern "system" fn proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
        if handle(k, matches!(wp.0 as u32, WM_KEYUP | WM_SYSKEYUP)) {
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

/// Aktiver Hook; beim Verwerfen wird er entfernt und der Thread beendet.
pub struct Hook {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl Hook {
    /// Schickt bei jedem Kürzel `message` an `target`.
    pub fn install(target: HWND, message: u32) -> Result<Hook> {
        TARGET.store(target.0 as isize, Relaxed);
        MESSAGE.store(message, Relaxed);
        let (tx, rx) = channel();
        let thread = std::thread::spawn(move || unsafe {
            let set = || {
                GetModuleHandleW(None).and_then(|m| SetWindowsHookExW(WH_KEYBOARD_LL, Some(proc), Some(m.into()), 0))
            };
            let mut hook = match set() {
                Ok(h) => h,
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
            };
            // Antwortet der Hook unter Last zu spät, übergeht ihn Windows.
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
            let mut m = MSG::default();
            // Legt die Nachrichtenschlange an, bevor jemand WM_QUIT schicken kann.
            let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE);
            let _ = tx.send(Ok(GetCurrentThreadId()));
            let timer = SetTimer(None, 0, REHOOK_MS, None);
            while GetMessageW(&mut m, None, 0, 0).0 > 0 {
                if m.message == WM_REHOOK || m.message == WM_TIMER {
                    // Erst den neuen setzen, dann den alten entfernen, damit keine Taste durchrutscht
                    if let Ok(new) = set() {
                        // Wartet gerade eine Taste auf den alten Hook, wird sie hierbei noch bearbeitet.
                        // Ohne das ginge sie beim Abmelden an uns vorbei an Windows.
                        let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE);
                        let _ = UnhookWindowsHookEx(hook);
                        hook = new;
                    }
                }
            }
            let _ = KillTimer(None, timer);
            let _ = UnhookWindowsHookEx(hook);
        });
        let thread_id = rx.recv().unwrap_or_else(|_| Err(E_FAIL.into()))?;
        Ok(Hook { thread_id, thread: Some(thread) })
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse() {
        let h = Hotkey::parse("win + Tab").unwrap();
        assert!(h.win && !h.ctrl && h.vk == VK_TAB.0);
        let h = Hotkey::parse("Strg+Alt+F12").unwrap();
        assert!(h.ctrl && h.alt && h.vk == VK_F12.0);
        for s in ["Win+Tab", "Ctrl+Alt+Shift+F24", "Alt+Space", "Win+7"] {
            let h = Hotkey::parse(s).unwrap();
            assert_eq!(Hotkey::from_bits(h.bits()).to_string(), s);
        }
        for bad in ["", "Tab", "Win", "Win+A+B", "Win+F25", "Win+Ö", "Shift+A"] {
            assert!(Hotkey::parse(bad).is_err(), "{bad}");
        }
    }
}
