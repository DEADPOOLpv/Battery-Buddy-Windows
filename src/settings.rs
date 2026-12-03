//! User settings, stored as simple `key=value` lines in %APPDATA%\BatteryBuddy\settings.ini,
//! plus the "start with Windows" switch which lives in the registry Run key.
//!
//! Parsing and writing are pure (`Settings::from_ini` / `Settings::to_ini`) so they are
//! unit-tested; only `load`/`save` touch the disk. Every value read from the file is
//! range-checked, so a hand-edited or corrupted file can't push the app into a bad state.

use std::path::PathBuf;

use crate::theme::{Backdrop, Rgb, ThemeMode, DEFAULT_ACCENT};

/// Bumped when a default changes in a way existing files must be migrated for.
/// 2: the taskbar readout moved from "left side" to "next to the clock" by default, because
///    on taskbars with left-aligned icons the left side sits under the Start button.
pub const SETTINGS_VERSION: u32 = 2;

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

/// Where the readout sits on the taskbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StripPos {
    /// Just left of the clock / notification area (default).
    NearTray,
    /// At the far left of the taskbar.
    Left,
    /// Anywhere along the taskbar: dragged there, or set with the slider.
    Custom,
}

impl StripPos {
    pub const ALL: [StripPos; 3] = [StripPos::NearTray, StripPos::Left, StripPos::Custom];
    pub fn label(self) -> &'static str {
        match self {
            StripPos::NearTray => "Next to the clock",
            StripPos::Left => "Left side",
            StripPos::Custom => "Custom",
        }
    }
    fn key(self) -> &'static str {
        match self {
            StripPos::NearTray => "near-clock",
            StripPos::Left => "left",
            StripPos::Custom => "custom",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        StripPos::ALL.into_iter().find(|p| p.key() == s)
    }
}

/// A percentage kept inside a fixed range (scales, opacity).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Percent<const MIN: u16, const MAX: u16>(u16);

impl<const MIN: u16, const MAX: u16> Percent<MIN, MAX> {
    pub const fn new(v: u16) -> Self {
        Self(if v < MIN { MIN } else if v > MAX { MAX } else { v })
    }
    pub const fn get(self) -> u16 {
        self.0
    }
    pub fn factor(self) -> f32 {
        self.0 as f32 / 100.0
    }
    pub const MIN: u16 = MIN;
    pub const MAX: u16 = MAX;
}

/// Size of the panel, 70–150 %.
pub type PanelScale = Percent<70, 150>;
/// Size of the Caps Lock popup, badge and hover card, 70–200 %.
pub type PopupScale = Percent<70, 200>;
/// Background opacity for translucent / blurred styles, 10–100 %.
pub type Opacity = Percent<10, 100>;

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Battery readout drawn on the taskbar: device icon + battery glyph + percent.
    pub taskbar_strip: bool,
    pub strip_pos: StripPos,
    /// Custom position along the taskbar, 0 (left end) ..= 1000 (right end).
    pub strip_offset_permille: u16,
    /// Show the "%" numbers in the readout (off = icons and battery bars only).
    pub strip_show_pct: bool,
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

    // Look
    pub theme_mode: ThemeMode,
    pub accent: Rgb,
    /// Tint the greys with the theme colour.
    pub tint: bool,
    pub backdrop: Backdrop,
    pub opacity: Opacity,
    pub rounded: bool,
    /// Fit the panel to the screen automatically (otherwise `panel_scale` is used).
    pub panel_scale_auto: bool,
    pub panel_scale: PanelScale,
    pub popup_scale: PopupScale,

    // Updates
    pub auto_update: bool,
    /// Unix seconds of the last successful update check.
    pub update_last_check: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            taskbar_strip: true,
            strip_pos: StripPos::NearTray,
            strip_offset_permille: 500,
            strip_show_pct: true,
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
            theme_mode: ThemeMode::System,
            accent: DEFAULT_ACCENT,
            tint: true,
            backdrop: Backdrop::Solid,
            opacity: Opacity::new(80),
            rounded: true,
            panel_scale_auto: true,
            panel_scale: PanelScale::new(100),
            popup_scale: PopupScale::new(100),
            auto_update: true,
            update_last_check: 0,
        }
    }
}

fn settings_path() -> Option<PathBuf> {
    let base = PathBuf::from(std::env::var_os("APPDATA")?);
    // %APPDATA% comes from the environment; only accept an absolute path so a planted
    // relative value can't redirect the file into the working directory.
    base.is_absolute().then(|| base.join("BatteryBuddy").join("settings.ini"))
}

fn parse_bool(v: &str) -> Option<bool> {
    match v {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// Longest settings file read; anything bigger isn't ours.
const MAX_FILE_BYTES: u64 = 64 * 1024;

impl Settings {
    /// Reads settings text. Unknown keys and bad values are ignored (defaults kept), and
    /// files from older versions are migrated.
    pub fn from_ini(text: &str) -> Self {
        let mut s = Settings::default();
        let mut version = 1u32;
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            let num = |v: &str| v.parse::<u32>().ok();
            match k {
                "settings_version" => version = num(v).unwrap_or(1),
                "taskbar_strip" => s.taskbar_strip = parse_bool(v).unwrap_or(s.taskbar_strip),
                "taskbar_pos" => s.strip_pos = StripPos::parse(v).unwrap_or(s.strip_pos),
                "taskbar_offset" => s.strip_offset_permille = num(v).map_or(s.strip_offset_permille, |n| n.min(1000) as u16),
                "taskbar_show_pct" => s.strip_show_pct = parse_bool(v).unwrap_or(s.strip_show_pct),
                // Display names look like \\.\DISPLAY1; cap the length and drop control characters.
                "taskbar_monitor" => s.taskbar_monitor = v.chars().filter(|c| !c.is_control()).take(64).collect(),
                "low_battery_alert" => s.low_battery_alert = parse_bool(v).unwrap_or(s.low_battery_alert),
                "low_battery_level" => s.low_battery_level = num(v).map_or(s.low_battery_level, |n| n.clamp(5, 50) as u8),
                "refresh_secs" => s.refresh_secs = num(v).map_or(s.refresh_secs, |n| n.clamp(10, 3600)),
                "caps_on_taskbar" => s.caps_on_taskbar = parse_bool(v).unwrap_or(s.caps_on_taskbar),
                "caps_taskbar_only_when_on" => s.caps_taskbar_only_when_on = parse_bool(v).unwrap_or(s.caps_taskbar_only_when_on),
                "caps_popup" => s.caps_popup = parse_bool(v).unwrap_or(s.caps_popup),
                "caps_popup_when_off" => s.caps_popup_when_off = parse_bool(v).unwrap_or(s.caps_popup_when_off),
                "popup_pos" => s.popup_pos = PopupPos::parse(v).unwrap_or(s.popup_pos),
                "caps_badge" => s.caps_badge = parse_bool(v).unwrap_or(s.caps_badge),
                "badge_corner" => s.badge_corner = Corner::parse(v).unwrap_or(s.badge_corner),
                "theme_mode" => s.theme_mode = ThemeMode::parse(v).unwrap_or(s.theme_mode),
                "accent" => s.accent = Rgb::parse(v).unwrap_or(s.accent),
                "tint" => s.tint = parse_bool(v).unwrap_or(s.tint),
                "backdrop" => s.backdrop = Backdrop::parse(v).unwrap_or(s.backdrop),
                "opacity" => s.opacity = num(v).map_or(s.opacity, |n| Opacity::new(n.min(u16::MAX as u32) as u16)),
                "rounded" => s.rounded = parse_bool(v).unwrap_or(s.rounded),
                "panel_scale_auto" => s.panel_scale_auto = parse_bool(v).unwrap_or(s.panel_scale_auto),
                "panel_scale" => s.panel_scale = num(v).map_or(s.panel_scale, |n| PanelScale::new(n.min(u16::MAX as u32) as u16)),
                "popup_scale" => s.popup_scale = num(v).map_or(s.popup_scale, |n| PopupScale::new(n.min(u16::MAX as u32) as u16)),
                "auto_update" => s.auto_update = parse_bool(v).unwrap_or(s.auto_update),
                "update_last_check" => s.update_last_check = v.parse::<u64>().unwrap_or(0),
                _ => {}
            }
        }
        if version < 2 && s.strip_pos == StripPos::Left {
            s.strip_pos = StripPos::NearTray;
        }
        s
    }

    /// The settings as file text (always the current version).
    pub fn to_ini(&self) -> String {
        let b = |v: bool| if v { "1" } else { "0" };
        let lines = [
            format!("settings_version={SETTINGS_VERSION}"),
            format!("taskbar_strip={}", b(self.taskbar_strip)),
            format!("taskbar_pos={}", self.strip_pos.key()),
            format!("taskbar_offset={}", self.strip_offset_permille.min(1000)),
            format!("taskbar_show_pct={}", b(self.strip_show_pct)),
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
            format!("theme_mode={}", self.theme_mode.key()),
            format!("accent={}", self.accent.to_hex()),
            format!("tint={}", b(self.tint)),
            format!("backdrop={}", self.backdrop.key()),
            format!("opacity={}", self.opacity.get()),
            format!("rounded={}", b(self.rounded)),
            format!("panel_scale_auto={}", b(self.panel_scale_auto)),
            format!("panel_scale={}", self.panel_scale.get()),
            format!("popup_scale={}", self.popup_scale.get()),
            format!("auto_update={}", b(self.auto_update)),
            format!("update_last_check={}", self.update_last_check),
        ];
        lines.join("\n") + "\n"
    }

    pub fn load() -> Self {
        let Some(path) = settings_path() else { return Settings::default() };
        let too_big = std::fs::metadata(&path).map(|m| m.len() > MAX_FILE_BYTES).unwrap_or(true);
        if too_big {
            return Settings::default();
        }
        match std::fs::read_to_string(&path) {
            Ok(text) => Settings::from_ini(&text),
            Err(_) => Settings::default(),
        }
    }

    /// Writes the file atomically (temp file + rename) so a crash mid-write can't leave a
    /// half-written settings file behind.
    pub fn save(&self) {
        let Some(path) = settings_path() else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("ini.tmp");
        if std::fs::write(&tmp, self.to_ini()).is_ok() && std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

// ---------------------------------------------------------------------------
// Start with Windows (HKCU\...\Run)

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::System::Registry::*;

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = w!("BatteryBuddy");

pub fn autostart_enabled() -> bool {
    // SAFETY: constant, NUL-terminated key/value names; no output buffer, only the size.
    unsafe {
        let mut size = 0u32;
        RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, RRF_RT_REG_SZ, None, None, Some(&mut size)).is_ok()
    }
}

pub fn set_autostart(on: bool) {
    // SAFETY: the key handle is closed on every path; the value buffer is the UTF-16 string
    // including its NUL terminator, which HSTRING guarantees is present after `as_wide()`.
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

fn personalize_dword(name: PCWSTR) -> Option<u32> {
    // SAFETY: `val` is a 4-byte buffer and `size` says so; RRF_RT_REG_DWORD limits the type.
    unsafe {
        let mut val = 0u32;
        let mut size = 4u32;
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            name,
            RRF_RT_REG_DWORD,
            None,
            Some(&mut val as *mut u32 as *mut _),
            Some(&mut size),
        )
        .ok()
        .ok()?;
        Some(val)
    }
}

/// True when Windows uses the light theme for the taskbar / system UI.
pub fn system_light_theme() -> bool {
    personalize_dword(w!("SystemUsesLightTheme")).is_some_and(|v| v != 0)
}

/// True when apps should use the light theme.
pub fn apps_light_theme() -> bool {
    personalize_dword(w!("AppsUseLightTheme")).is_some_and(|v| v != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_keeps_everything() {
        let mut s = Settings::default();
        s.strip_pos = StripPos::Custom;
        s.strip_offset_permille = 321;
        s.accent = Rgb::from_u32(0x8b5cf6);
        s.backdrop = Backdrop::Blur;
        s.opacity = Opacity::new(55);
        s.theme_mode = ThemeMode::Light;
        s.panel_scale_auto = false;
        s.panel_scale = PanelScale::new(125);
        s.popup_scale = PopupScale::new(150);
        s.update_last_check = 1_700_000_000;
        assert_eq!(Settings::from_ini(&s.to_ini()), s);
    }

    #[test]
    fn old_files_move_readout_next_to_clock() {
        let s = Settings::from_ini("taskbar_pos=left\n");
        assert_eq!(s.strip_pos, StripPos::NearTray);
    }

    #[test]
    fn new_files_keep_left_choice() {
        let s = Settings::from_ini("settings_version=2\ntaskbar_pos=left\n");
        assert_eq!(s.strip_pos, StripPos::Left);
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        let s = Settings::from_ini("settings_version=2\nlow_battery_level=99\nrefresh_secs=1\nopacity=0\npanel_scale=999\npopup_scale=99999999\ntaskbar_offset=5000\n");
        assert_eq!(s.low_battery_level, 50);
        assert_eq!(s.refresh_secs, 10);
        assert_eq!(s.opacity.get(), Opacity::MIN);
        assert_eq!(s.panel_scale.get(), PanelScale::MAX);
        assert_eq!(s.popup_scale.get(), PopupScale::MAX);
        assert_eq!(s.strip_offset_permille, 1000);
    }

    #[test]
    fn garbage_is_ignored() {
        let s = Settings::from_ini("accent=#nothex\nbackdrop=glass\nnot a line\n=\nrounded=maybe\n");
        let d = Settings::default();
        assert_eq!(s.accent, d.accent);
        assert_eq!(s.backdrop, d.backdrop);
        assert_eq!(s.rounded, d.rounded);
    }

    #[test]
    fn monitor_name_is_sanitised() {
        let long = "A".repeat(500);
        let s = Settings::from_ini(&format!("taskbar_monitor={long}\u{7}\n"));
        assert_eq!(s.taskbar_monitor.len(), 64);
        assert!(!s.taskbar_monitor.chars().any(char::is_control));
    }
}
