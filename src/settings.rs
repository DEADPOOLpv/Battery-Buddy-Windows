//! User settings, stored as simple `key=value` lines in %APPDATA%\BatteryBuddy\settings.ini,
//! plus the "start with Windows" switch which lives in the registry Run key.

use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopupPos {
    Bottom,
    Center,
    Top,
}

impl PopupPos {
    pub const ALL: [PopupPos; 3] = [PopupPos::Bottom, PopupPos::Center, PopupPos::Top];
    pub fn label(self) -> &'static str {
        match self {
            PopupPos::Bottom => "Bottom",
            PopupPos::Center => "Center",
            PopupPos::Top => "Top",
        }
    }
    fn key(self) -> &'static str {
        match self {
            PopupPos::Bottom => "bottom",
            PopupPos::Center => "center",
            PopupPos::Top => "top",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        PopupPos::ALL.into_iter().find(|p| p.key() == s)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corner {
    TopRight,
    TopLeft,
    BottomRight,
    BottomLeft,
}

impl Corner {
    pub const ALL: [Corner; 4] = [Corner::TopLeft, Corner::TopRight, Corner::BottomLeft, Corner::BottomRight];
    pub fn label(self) -> &'static str {
        match self {
            Corner::TopRight => "Top right",
            Corner::TopLeft => "Top left",
            Corner::BottomRight => "Bottom right",
            Corner::BottomLeft => "Bottom left",
        }
    }
    fn key(self) -> &'static str {
        match self {
            Corner::TopRight => "top-right",
            Corner::TopLeft => "top-left",
            Corner::BottomRight => "bottom-right",
            Corner::BottomLeft => "bottom-left",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        Corner::ALL.into_iter().find(|p| p.key() == s)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StripPos {
    NearTray,
    Left,
}

impl StripPos {
    pub const ALL: [StripPos; 2] = [StripPos::Left, StripPos::NearTray];
    pub fn label(self) -> &'static str {
        match self {
            StripPos::NearTray => "Next to the clock",
            StripPos::Left => "Left side",
        }
    }
    fn key(self) -> &'static str {
        match self {
            StripPos::NearTray => "near-clock",
            StripPos::Left => "left",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        StripPos::ALL.into_iter().find(|p| p.key() == s)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Battery readout drawn on the taskbar: device icon + battery glyph + percent.
    pub taskbar_strip: bool,
    pub strip_pos: StripPos,
    /// Which screen's taskbar to use (Windows display name like `\.\DISPLAY2`); empty = main screen.
    pub taskbar_monitor: String,
    pub low_battery_alert: bool,
    pub low_battery_level: u8,
    pub refresh_secs: u32,
    /// Caps Lock light inside the taskbar readout.
    pub caps_on_taskbar: bool,
    pub caps_taskbar_only_when_on: bool,
    /// Big on-screen popup when Caps Lock changes.
    pub caps_popup: bool,
    pub caps_popup_when_off: bool,
    pub popup_pos: PopupPos,
    /// Small badge that stays on screen while Caps Lock is on.
    pub caps_badge: bool,
    pub badge_corner: Corner,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            taskbar_strip: true,
            strip_pos: StripPos::Left,
            taskbar_monitor: String::new(),
            low_battery_alert: true,
            low_battery_level: 20,
            refresh_secs: 60,
            caps_on_taskbar: true,
            caps_taskbar_only_when_on: false,
            caps_popup: true,
            caps_popup_when_off: true,
            popup_pos: PopupPos::Bottom,
            caps_badge: true,
            badge_corner: Corner::TopRight,
        }
    }
}

fn settings_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(base).join("BatteryBuddy").join("settings.ini"))
}

fn parse_bool(v: &str) -> Option<bool> {
    match v {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

impl Settings {
    pub fn load() -> Self {
        let mut s = Settings::default();
        let Some(path) = settings_path() else { return s };
        let Ok(text) = std::fs::read_to_string(path) else { return s };
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "taskbar_strip" => s.taskbar_strip = parse_bool(v).unwrap_or(s.taskbar_strip),
                "taskbar_pos" => s.strip_pos = StripPos::parse(v).unwrap_or(s.strip_pos),
                "taskbar_monitor" => s.taskbar_monitor = v.to_string(),
                "low_battery_alert" => s.low_battery_alert = parse_bool(v).unwrap_or(s.low_battery_alert),
                "low_battery_level" => {
                    s.low_battery_level = v.parse::<u8>().map(|n| n.clamp(5, 50)).unwrap_or(s.low_battery_level)
                }
                "refresh_secs" => s.refresh_secs = v.parse::<u32>().map(|n| n.clamp(10, 3600)).unwrap_or(s.refresh_secs),
                "caps_on_taskbar" => s.caps_on_taskbar = parse_bool(v).unwrap_or(s.caps_on_taskbar),
                "caps_taskbar_only_when_on" => s.caps_taskbar_only_when_on = parse_bool(v).unwrap_or(s.caps_taskbar_only_when_on),
                "caps_popup" => s.caps_popup = parse_bool(v).unwrap_or(s.caps_popup),
                "caps_popup_when_off" => s.caps_popup_when_off = parse_bool(v).unwrap_or(s.caps_popup_when_off),
                "popup_pos" => s.popup_pos = PopupPos::parse(v).unwrap_or(s.popup_pos),
                "caps_badge" => s.caps_badge = parse_bool(v).unwrap_or(s.caps_badge),
                "badge_corner" => s.badge_corner = Corner::parse(v).unwrap_or(s.badge_corner),
                _ => {}
            }
        }
        s
    }

    pub fn save(&self) {
        let Some(path) = settings_path() else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let b = |v: bool| if v { "1" } else { "0" };
        let lines = [
            format!("taskbar_strip={}", b(self.taskbar_strip)),
            format!("taskbar_pos={}", self.strip_pos.key()),
            format!("taskbar_monitor={}", self.taskbar_monitor),
            format!("low_battery_alert={}", b(self.low_battery_alert)),
            format!("low_battery_level={}", self.low_battery_level),
            format!("refresh_secs={}", self.refresh_secs),
            format!("caps_on_taskbar={}", b(self.caps_on_taskbar)),
            format!("caps_taskbar_only_when_on={}", b(self.caps_taskbar_only_when_on)),
            format!("caps_popup={}", b(self.caps_popup)),
            format!("caps_popup_when_off={}", b(self.caps_popup_when_off)),
            format!("popup_pos={}", self.popup_pos.key()),
            format!("caps_badge={}", b(self.caps_badge)),
            format!("badge_corner={}", self.badge_corner.key()),
        ];
        let _ = std::fs::write(path, lines.join("\n") + "\n");
    }
}

// ---------------------------------------------------------------------------
// Start with Windows (HKCU\...\Run)

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::System::Registry::*;

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = w!("BatteryBuddy");

pub fn autostart_enabled() -> bool {
    unsafe {
        let mut size = 0u32;
        RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, RRF_RT_REG_SZ, None, None, Some(&mut size)).is_ok()
    }
}

pub fn set_autostart(on: bool) {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, 0, KEY_SET_VALUE, &mut key).is_err() {
            return;
        }
        if on {
            if let Ok(exe) = std::env::current_exe() {
                let cmd = HSTRING::from(format!("\"{}\"", exe.display()));
                let wide = cmd.as_wide();
                let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, (wide.len() + 1) * 2);
                let _ = RegSetValueExW(key, RUN_VALUE, 0, REG_SZ, Some(bytes));
            }
        } else {
            let _ = RegDeleteValueW(key, RUN_VALUE);
        }
        let _ = RegCloseKey(key);
    }
}

/// True when Windows uses the light theme for the taskbar / system UI.
pub fn system_light_theme() -> bool {
    unsafe {
        let mut val = 0u32;
        let mut size = 4u32;
        let r = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut val as *mut u32 as *mut _),
            Some(&mut size),
        );
        r.is_ok() && val != 0
    }
}

/// True when apps should use the light theme.
pub fn apps_light_theme() -> bool {
    unsafe {
        let mut val = 0u32;
        let mut size = 4u32;
        let r = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut val as *mut u32 as *mut _),
            Some(&mut size),
        );
        r.is_ok() && val != 0
    }
}
