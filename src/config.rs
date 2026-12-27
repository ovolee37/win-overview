//! Settings from `%APPDATA%\win-overview\config.toml`.

use crate::hook::Hotkey;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

const TEMPLATE: &str = r##"# win-overview: easiest to change through "Settings" in the tray menu.
# After editing this file: Settings > Advanced > Reload file.

# Shortcut: Win, Ctrl, Alt, Shift plus one key (A-Z, 0-9, F1-F24, Tab, Space)
hotkey = "Win+Tab"
# Second shortcut, "" turns it off
fallback_hotkey = "Win+W"
# Turn off the Alt+Tab of Windows while win-overview is running
block_alt_tab = false

# "per-monitor": every monitor shows its own windows
# "active":      all windows appear on the active monitor
monitor_mode = "per-monitor"

# "natural": as in KDE, large windows stay large and small ones small
# "grid":    even rows
layout = "natural"

# Show minimized windows too (with their last picture)
show_minimized = true

# Blurred background (acrylic) or plain dark
blur = true
# Dimming from 0.0 (none) to 1.0 (black)
dim = 0.55

# Gap between the windows (16 to 120)
gap = 56.0
# Icon and title above every window, font size 10 to 24
titles = true
title_size = 13.0
# Show the search box. Typing searches without it too.
search_bar = true
# Color of the search box and settings
accent = "#3DAEE9"

# Opening and closing: the windows glide for this many seconds, 0.0 turns it off
open_time = 0.25

# Hover effect: the window under the mouse grows. When selecting with Tab it always grows.
grow = true
# Size from 1.02 to 1.3, limited by the gap
grow_size = 1.1
# Duration in seconds, 0.0 to 1.0
grow_time = 0.3

# This many seconds after closing, the program releases the graphics memory (up to 600).
# The next opening then takes a little longer. 0 keeps it for good.
release_after = 60.0
# Keep pictures of open windows in memory and show them when Windows has none for a minimized one
snapshots = true
"##;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum MonitorMode {
    PerMonitor,
    Active,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum LayoutMode {
    Natural,
    Grid,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub hotkey: String,
    pub fallback_hotkey: String,
    pub block_alt_tab: bool,
    pub monitor_mode: MonitorMode,
    pub layout: LayoutMode,
    pub show_minimized: bool,
    pub blur: bool,
    pub dim: f32,
    pub gap: f32,
    pub titles: bool,
    pub title_size: f32,
    pub search_bar: bool,
    pub accent: String,
    pub open_time: f32,
    pub grow: bool,
    pub grow_size: f32,
    pub grow_time: f32,
    pub release_after: f32,
    pub snapshots: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            hotkey: "Win+Tab".into(),
            fallback_hotkey: "Win+W".into(),
            block_alt_tab: false,
            monitor_mode: MonitorMode::PerMonitor,
            layout: LayoutMode::Natural,
            show_minimized: true,
            blur: true,
            dim: 0.55,
            gap: 56.0,
            titles: true,
            title_size: 13.0,
            search_bar: true,
            accent: "#3DAEE9".into(),
            open_time: 0.25,
            grow: true,
            grow_size: 1.1,
            grow_time: 0.3,
            release_after: 60.0,
            snapshots: true,
        }
    }
}

fn parse_color(s: &str) -> Option<u32> {
    let hex = s.trim().strip_prefix('#')?;
    (hex.len() == 6).then(|| u32::from_str_radix(hex, 16).ok())?
}

impl Config {
    pub const DIM: (f32, f32) = (0.0, 1.0);
    pub const GAP: (f32, f32) = (16.0, 120.0);
    pub const TITLE_SIZE: (f32, f32) = (10.0, 24.0);
    pub const OPEN_TIME: (f32, f32) = (0.0, 1.0);
    pub const GROW_SIZE: (f32, f32) = (1.02, 1.3);
    pub const RELEASE: (f32, f32) = (0.0, 600.0);
    pub const GROW_TIME: (f32, f32) = (0.0, 1.0);

    pub fn accent(&self) -> u32 {
        parse_color(&self.accent).unwrap_or(0x3DAEE9)
    }

    pub fn set_accent(&mut self, rgb: u32) {
        self.accent = format!("#{rgb:06X}");
    }

    /// The template with its explanations, filled with the current values
    fn to_text(&self) -> Result<String, String> {
        let values = toml::Table::try_from(self).map_err(|e| e.to_string())?;
        let line = |l: &str| {
            let key = l.split(" = ").next().unwrap_or_default();
            match values.get(key) {
                // Via f32, otherwise it would read 0.550000011920929
                Some(toml::Value::Float(v)) => format!("{key} = {:?}\n", *v as f32),
                Some(v) => format!("{key} = {v}\n"),
                None => format!("{l}\n"),
            }
        };
        Ok(TEMPLATE.lines().map(line).collect())
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(path, self.to_text()?).map_err(|e| e.to_string())
    }

    pub fn path() -> PathBuf {
        let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default();
        base.join("win-overview").join("config.toml")
    }

    /// Loads the file and creates it with explanations on the first start.
    pub fn load() -> Result<Config, String> {
        let path = Self::path();
        match std::fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                }
                std::fs::write(&path, TEMPLATE).map_err(|e| e.to_string())?;
                Ok(Config::default())
            }
            Err(e) => Err(e.to_string()),
        }
    }

    fn parse(text: &str) -> Result<Config, String> {
        // Notepad may put a BOM in front.
        let text = text.trim_start_matches('\u{feff}');
        let mut c: Config = toml::from_str(text).map_err(|e| e.to_string())?;
        let d = Config::default();
        let limit = |v: &mut f32, (min, max): (f32, f32), or: f32| *v = if v.is_finite() { v.clamp(min, max) } else { or };
        limit(&mut c.dim, Self::DIM, d.dim);
        limit(&mut c.gap, Self::GAP, d.gap);
        limit(&mut c.title_size, Self::TITLE_SIZE, d.title_size);
        limit(&mut c.open_time, Self::OPEN_TIME, d.open_time);
        limit(&mut c.grow_size, Self::GROW_SIZE, d.grow_size);
        limit(&mut c.grow_time, Self::GROW_TIME, d.grow_time);
        limit(&mut c.release_after, Self::RELEASE, d.release_after);
        if parse_color(&c.accent).is_none() {
            return Err(format!("Color \"{}\" must look like \"#3DAEE9\"", c.accent));
        }
        c.hotkeys()?;
        Ok(c)
    }

    pub fn hotkeys(&self) -> Result<Vec<Hotkey>, String> {
        [&self.hotkey, &self.fallback_hotkey]
            .into_iter()
            .filter(|s| !s.trim().is_empty())
            .map(|s| Hotkey::parse(s))
            .collect()
    }
}

/// Size factors per application, set in the overlay with the mouse wheel and kept in `sizes.toml`
#[derive(Clone, Default, PartialEq)]
pub struct Sizes(BTreeMap<String, f32>);

impl Sizes {
    const RANGE: (f32, f32) = (0.4, 2.5);

    fn path() -> PathBuf {
        Config::path().with_file_name("sizes.toml")
    }

    pub fn load() -> Sizes {
        let text = std::fs::read_to_string(Self::path()).unwrap_or_default();
        let mut map: BTreeMap<String, f32> = toml::from_str(&text).unwrap_or_default();
        map.retain(|_, v| v.is_finite());
        map.values_mut().for_each(|v| *v = v.clamp(Self::RANGE.0, Self::RANGE.1));
        Sizes(map)
    }

    pub fn save(&self) {
        if let Ok(text) = toml::to_string(&self.0) {
            let _ = std::fs::write(Self::path(), text);
        }
    }

    pub fn get(&self, app: &str) -> f32 {
        self.0.get(app).copied().unwrap_or(1.0)
    }

    /// Changes by `steps` notches of 10 percent each.
    pub fn scale(&mut self, app: &str, steps: f32) {
        let v = (self.get(app) * 1.1f32.powf(steps)).clamp(Self::RANGE.0, Self::RANGE.1);
        if (v - 1.0).abs() < 0.03 {
            self.reset(app);
        } else {
            self.0.insert(app.to_string(), v);
        }
    }

    pub fn count(&self) -> usize {
        self.0.len()
    }

    pub fn reset(&mut self, app: &str) {
        self.0.remove(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_matches_defaults() {
        let c = Config::parse(TEMPLATE).unwrap();
        assert_eq!(format!("{c:?}"), format!("{:?}", Config::default()));
    }

    #[test]
    fn saved_text_keeps_values_and_comments() {
        assert_eq!(Config::default().to_text().unwrap(), TEMPLATE);
        let mut c = Config { fallback_hotkey: "".into(), layout: LayoutMode::Grid, dim: 0.3, grow: false, ..Config::default() };
        c.set_accent(0x0A0B0C);
        let text = c.to_text().unwrap();
        assert_eq!(Config::parse(&text).unwrap(), c);
        assert!(text.contains("accent = \"#0A0B0C\"") && text.contains("dim = 0.3\n") && text.contains("# Second"));
        assert!(Config::parse("accent = \"red\"").is_err());
    }

    #[test]
    fn sizes() {
        let mut s = Sizes::default();
        s.scale("a.b c", 3.0);
        assert!((s.get("a.b c") - 1.331).abs() < 0.001);
        let text = toml::to_string(&s.0).unwrap();
        assert!(Sizes(toml::from_str(&text).unwrap()) == s);
        s.scale("a.b c", 100.0);
        assert_eq!(s.get("a.b c"), 2.5);
        s.scale("x", 1.0);
        s.scale("x", -1.0);
        assert!(!s.0.contains_key("x"));
    }

    #[test]
    fn partial_and_invalid() {
        let c = Config::parse("\u{feff}monitor_mode = \"active\"\ndim = 7.0").unwrap();
        assert_eq!((c.monitor_mode, c.dim), (MonitorMode::Active, 1.0));
        assert!(Config::parse("hotkey = \"Tab\"").is_err());
        assert!(Config::parse("typo = 1").is_err());
        assert_eq!(Config::parse("fallback_hotkey = \"\"").unwrap().hotkeys().unwrap().len(), 1);
    }
}
