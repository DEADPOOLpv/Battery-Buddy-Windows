//! The taskbar side of the app, on its own thread with a Win32 message loop. No tray icons:
//! - a readout drawn on the taskbar of the chosen screen: device icon + battery + percent,
//!   plus a Caps Lock light; click it to open the panel, right-click for a menu,
//!   point at it for a card with the details,
//! - the on-screen Caps Lock popup and the small badge that stays while Caps Lock is on,
//! - low-battery alerts (the card pops up above the readout).

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::time::Instant;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_CAPITAL};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::bluetooth::{BtDevice, DeviceKind};
use crate::canvas::{self, Canvas, Rgba};
use crate::settings::{self, Corner, PopupPos, Settings, StripPos};
use crate::shared::{self, shared, WM_APP_PREVIEW, WM_APP_REFRESH, WM_APP_SHOW_PANEL};

const TIMER_TICK: usize = 1;
const TIMER_POPUP: usize = 2;
const TIMER_ALERT: usize = 3;
const WM_MOUSELEAVE: u32 = 0x02A3;

/// The app's theme colour (#FE5000). On light backgrounds text uses a deeper shade so it stays readable.
pub const ACCENT_DARK: u32 = 0xfe5000;
pub const ACCENT_LIGHT: u32 = 0xfe5000;
pub const ACCENT_TEXT_LIGHT: u32 = 0xc93f00;
/// White text on the orange theme colour.
pub const ON_ACCENT: u32 = 0xffffff;

struct Overlay {
    hwnd: HWND,
    visible: bool,
    pixels: Vec<u8>,
    w: i32,
    h: i32,
    x: i32,
    y: i32,
}

struct Tray {
    hwnd: HWND,
    taskbar_created: u32,
    caps_prev: Option<bool>,
    popup: Overlay,
    popup_started: Option<Instant>,
    badge: Overlay,
    alerted: HashSet<String>,
    panel_had_focus: bool,
    strip: Overlay,
    card: Overlay,
    card_is_alert: bool,
    strip_hover: bool,
    strip_sig: String,
    tick: u32,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

fn with_tray<R>(f: impl FnOnce(&mut Tray) -> R) -> Option<R> {
    TRAY.with(|t| t.try_borrow_mut().ok().and_then(|mut t| t.as_mut().map(f)))
}

// ---------------------------------------------------------------------------
// Colours

pub fn level_color(p: u8) -> u32 {
    if p > 50 {
        0x5fcf6b
    } else if p > 20 {
        0xf7b23a
    } else {
        0xef4444
    }
}

fn fg(light: bool) -> u32 {
    if light { 0x1b1b1b } else { 0xffffff }
}

pub fn accent(light: bool) -> u32 {
    if light { ACCENT_LIGHT } else { ACCENT_DARK }
}

/// Colour of a percentage label: normal text when fine, amber when getting low, red when low.
pub fn pct_color(p: u8, low_level: u8, light: bool) -> u32 {
    if p <= low_level {
        if light { 0xc42b1c } else { 0xef4444 }
    } else if p <= 50 {
        if light { 0x9d5d00 } else { 0xf7b23a }
    } else {
        fg(light)
    }
}

/// Fill colour of the little battery glyph.
fn fill_color(p: u8, low_level: u8, light: bool) -> u32 {
    if p > 50 { 0x5fcf6b } else { pct_color(p, low_level, light) }
}

fn gold(light: bool) -> u32 {
    if light { ACCENT_TEXT_LIGHT } else { ACCENT_DARK }
}

/// Theme colour for text (deeper on light backgrounds).
pub fn accent_text(light: bool) -> u32 {
    if light { ACCENT_TEXT_LIGHT } else { ACCENT_DARK }
}

pub fn kind_glyph(kind: DeviceKind) -> char {
    match kind {
        DeviceKind::Headphones => '\u{E7F6}',
        DeviceKind::Speaker => '\u{E7F5}',
        DeviceKind::Mouse => '\u{E962}',
        DeviceKind::Keyboard => '\u{E765}',
        DeviceKind::Gamepad => '\u{E7FC}',
        DeviceKind::Phone => '\u{E8EA}',
        DeviceKind::Other => '\u{E702}',
    }
}

fn kind_letter(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Headphones => "H",
        DeviceKind::Speaker => "S",
        DeviceKind::Mouse => "M",
        DeviceKind::Keyboard => "K",
        DeviceKind::Gamepad => "G",
        DeviceKind::Phone => "P",
        DeviceKind::Other => "B",
    }
}

fn draw_glyph(c: &mut Canvas, kind: DeviceKind, x: i32, y: i32, w: i32, h: i32, px: i32, col: Rgba) {
    match canvas::icon_face() {
        Some(face) => c.text(&kind_glyph(kind).to_string(), x, y, w, h, px, 400, face, col, false),
        None => c.text(kind_letter(kind), x, y, w, h, px, 700, "Segoe UI", col, false),
    }
}

/// A small "A" key cap: filled orange when Caps Lock is on, an outline when off.
fn draw_keycap(c: &mut Canvas, x: f32, y: f32, s: f32, on: bool, light: bool, scale: f32) {
    let r = s * 0.24;
    if on {
        c.fill_rrect(x, y, s, s, r, Rgba::hex(accent(light), 1.0));
        let t = ON_ACCENT;
        c.text("A", x as i32, y as i32, s as i32 + 1, s as i32 + 1, (s * 0.72) as i32, 800, "Segoe UI", Rgba::hex(t, 1.0), false);
    } else {
        c.stroke_rrect(x, y, s, s, r, (1.1 * scale).max(1.0), Rgba::hex(fg(light), 0.5));
        c.text("A", x as i32, y as i32, s as i32 + 1, s as i32 + 1, (s * 0.66) as i32, 600, "Segoe UI", Rgba::hex(fg(light), 0.55), false);
    }
}

// ---------------------------------------------------------------------------
// Caps Lock popup and badge drawings

/// The on-screen popup shown when Caps Lock changes.
pub fn draw_popup(scale: f32, on: bool, light: bool) -> Canvas {
    let w = (300.0 * scale).round() as i32;
    let h = (72.0 * scale).round() as i32;
    let (wf, hf) = (w as f32, h as f32);
    let mut c = Canvas::new(w, h);
    let (bg, border, text, sub) = if light {
        (0xfbf7f4, 0xf0c3a8, 0x1b1b1b, 0x6b5d53)
    } else {
        (0x17110d, 0xb8461a, 0xf6efe9, 0xb5a69b)
    };
    c.fill_rrect(0.0, 0.0, wf, hf, 12.0 * scale, Rgba::hex(bg, 0.97));
    c.stroke_rrect(0.0, 0.0, wf, hf, 12.0 * scale, scale.max(1.0), Rgba::hex(border, 0.9));
    let k = 44.0 * scale;
    let kx = 14.0 * scale;
    let ky = (hf - k) * 0.5;
    if on {
        c.fill_rrect(kx, ky, k, k, 9.0 * scale, Rgba::hex(accent(light), 1.0));
        let ktext = ON_ACCENT;
        c.text("A", kx as i32, ky as i32, k as i32, k as i32, (28.0 * scale) as i32, 800, "Segoe UI", Rgba::hex(ktext, 1.0), false);
    } else {
        c.stroke_rrect(kx, ky, k, k, 9.0 * scale, (1.5 * scale).max(1.0), Rgba::hex(text, 0.45));
        c.text("a", kx as i32, ky as i32, k as i32, k as i32, (26.0 * scale) as i32, 600, "Segoe UI", Rgba::hex(text, 0.6), false);
    }
    let tx = (72.0 * scale) as i32;
    let tw = w - tx - (56.0 * scale) as i32;
    c.text("Caps Lock", tx, (13.0 * scale) as i32, tw, (24.0 * scale) as i32, (17.0 * scale) as i32, 600, "Segoe UI", Rgba::hex(text, 1.0), true);
    let line2 = if on { "ON  \u{2014}  typing in capitals" } else { "Off" };
    c.text(line2, tx, (37.0 * scale) as i32, tw, (22.0 * scale) as i32, (13.0 * scale) as i32, 400, "Segoe UI", Rgba::hex(sub, 1.0), true);
    let lx = wf - 30.0 * scale;
    if on {
        c.fill_circle(lx, hf * 0.5, 9.0 * scale, Rgba::hex(accent(light), 0.25));
        c.fill_circle(lx, hf * 0.5, 5.5 * scale, Rgba::hex(accent(light), 1.0));
    } else {
        c.fill_circle(lx, hf * 0.5, 5.5 * scale, Rgba::hex(text, 0.25));
    }
    c
}

/// The small badge that stays on screen while Caps Lock is on.
pub fn draw_badge(scale: f32, light: bool) -> Canvas {
    let s = (40.0 * scale).round() as i32;
    let sf = s as f32;
    let mut c = Canvas::new(s, s);
    c.fill_rrect(0.0, 0.0, sf, sf, 10.0 * scale, Rgba::hex(accent(light), 0.92));
    let ktext = ON_ACCENT;
    c.text("A", 0, (-2.0 * scale) as i32, s, s, (24.0 * scale) as i32, 800, "Segoe UI", Rgba::hex(ktext, 1.0), false);
    c.fill_rrect(sf * 0.3, sf * 0.78, sf * 0.4, (2.5 * scale).max(1.5), 1.5 * scale, Rgba::hex(ktext, 0.85));
    c
}

// ---------------------------------------------------------------------------
// Taskbars and screens

#[derive(Clone)]
pub struct TaskbarGeo {
    bar: RECT,
    notify: Option<RECT>,
    monitor: RECT,
    work: RECT,
    scale: f32,
    device: String,
    primary: bool,
}

fn monitor_info(mon: HMONITOR) -> (RECT, RECT, String) {
    unsafe {
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        let _ = GetMonitorInfoW(mon, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO);
        let end = mi.szDevice.iter().position(|&c| c == 0).unwrap_or(mi.szDevice.len());
        (mi.monitorInfo.rcMonitor, mi.monitorInfo.rcWork, String::from_utf16_lossy(&mi.szDevice[..end]))
    }
}

fn geo_of(tb: HWND, primary: bool) -> Option<TaskbarGeo> {
    unsafe {
        let mut bar = RECT::default();
        GetWindowRect(tb, &mut bar).ok()?;
        let notify = if primary {
            FindWindowExW(tb, HWND::default(), w!("TrayNotifyWnd"), PCWSTR::null()).ok().and_then(|n| {
                let mut r = RECT::default();
                GetWindowRect(n, &mut r).ok().map(|_| r)
            })
        } else {
            None
        };
        let mon = MonitorFromWindow(tb, MONITOR_DEFAULTTONEAREST);
        let (monitor, work, device) = monitor_info(mon);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        Some(TaskbarGeo { bar, notify, monitor, work, scale: dx.max(96) as f32 / 96.0, device, primary })
    }
}

/// Every taskbar: the main one first, then one per extra screen.
fn all_taskbars() -> Vec<TaskbarGeo> {
    let mut out = Vec::new();
    unsafe {
        if let Ok(tb) = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) {
            if let Some(g) = geo_of(tb, true) {
                out.push(g);
            }
        }
        let mut prev = HWND::default();
        for _ in 0..16 {
            match FindWindowExW(HWND::default(), prev, w!("Shell_SecondaryTrayWnd"), PCWSTR::null()) {
                Ok(h) if !h.0.is_null() => {
                    if let Some(g) = geo_of(h, false) {
                        out.push(g);
                    }
                    prev = h;
                }
                _ => break,
            }
        }
    }
    out
}

fn chosen_taskbar(settings: &Settings) -> Option<TaskbarGeo> {
    let all = all_taskbars();
    let pick = all.iter().find(|g| !settings.taskbar_monitor.is_empty() && g.device == settings.taskbar_monitor);
    pick.or_else(|| all.iter().find(|g| g.primary)).or(all.first()).cloned()
}

/// A screen the person can put the taskbar readout on.
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenChoice {
    /// Windows display name, e.g. `\\.\DISPLAY2`.
    pub device: String,
    pub label: String,
    pub primary: bool,
}

/// Screens that have a taskbar, numbered left to right.
pub fn screen_choices() -> Vec<ScreenChoice> {
    let mut all = all_taskbars();
    all.sort_by_key(|g| (g.monitor.left, g.monitor.top));
    all.iter()
        .enumerate()
        .map(|(i, g)| {
            let size = format!("{}\u{00D7}{}", g.monitor.right - g.monitor.left, g.monitor.bottom - g.monitor.top);
            let label = if g.primary { format!("Screen {} \u{00B7} main ({size})", i + 1) } else { format!("Screen {} ({size})", i + 1) };
            ScreenChoice { device: g.device.clone(), label, primary: g.primary }
        })
        .collect()
}

/// True when the foreground window covers the given monitor (games, videos).
fn fullscreen_app_on(monitor: &RECT) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(fg, &mut cls) as usize;
        let cls = String::from_utf16_lossy(&cls[..n]);
        if matches!(cls.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(fg, &mut r).is_err() {
            return false;
        }
        r.left <= monitor.left && r.top <= monitor.top && r.right >= monitor.right && r.bottom >= monitor.bottom
    }
}

// ---------------------------------------------------------------------------
// The taskbar readout

#[derive(Clone, Debug, PartialEq)]
pub enum StripItem {
    Device { kind: DeviceKind, pct: u8 },
    Caps { on: bool },
    /// Nothing to show: an empty battery so the readout can still be clicked.
    Idle,
}

fn strip_devices(devices: &[BtDevice]) -> Vec<&BtDevice> {
    devices.iter().filter(|d| d.connected && d.battery.is_some()).take(4).collect()
}

fn strip_items(devices: &[BtDevice], settings: &Settings, caps_on: bool) -> Vec<StripItem> {
    let mut items: Vec<StripItem> = strip_devices(devices)
        .into_iter()
        .map(|d| StripItem::Device { kind: d.kind, pct: d.battery.unwrap_or(0) })
        .collect();
    if items.is_empty() {
        items.push(StripItem::Idle);
    }
    if settings.caps_on_taskbar && (caps_on || !settings.caps_taskbar_only_when_on) {
        items.push(StripItem::Caps { on: caps_on });
    }
    items
}

/// Draws the taskbar readout at the taskbar's height.
pub fn draw_strip(items: &[StripItem], height: i32, sc: f32, low_level: u8, hover: bool, light: bool) -> Canvas {
    let text_px = (12.5 * sc).round() as i32;
    let glyph_px = (14.0 * sc).round() as i32;
    let glyph_w = (16.0 * sc).round() as i32;
    let batt_w = 19.0 * sc;
    let batt_h = 9.0 * sc;
    let key = (15.0 * sc).round();
    let gap = (4.0 * sc).round() as i32;
    let item_gap = (12.0 * sc).round() as i32;
    let pad = (8.0 * sc).round() as i32;
    let label = |it: &StripItem| match it {
        StripItem::Device { pct, .. } => format!("{pct}%"),
        StripItem::Idle => "\u{2013}".to_string(),
        StripItem::Caps { .. } => String::new(),
    };
    let text_ws: Vec<i32> = items.iter().map(|it| canvas::measure(&label(it), text_px, 400, "Segoe UI") + 2).collect();
    let item_w = |i: usize, it: &StripItem| match it {
        StripItem::Device { .. } => glyph_w + gap + batt_w.ceil() as i32 + gap + text_ws[i],
        StripItem::Idle => batt_w.ceil() as i32 + gap + text_ws[i],
        StripItem::Caps { .. } => key as i32,
    };
    let mut width = pad * 2;
    for (i, it) in items.iter().enumerate() {
        if i > 0 {
            width += item_gap;
        }
        width += item_w(i, it);
    }
    let mut c = Canvas::new(width, height);
    // Nearly-invisible background so the whole readout reacts to the mouse.
    c.fill_rrect(0.0, 0.0, width as f32, height as f32, 0.0, Rgba(0.0, 0.0, 0.0, 0.004));
    if hover {
        let m = 4.0 * sc;
        c.fill_rrect(0.0, m, width as f32, height as f32 - m * 2.0, 5.0 * sc, Rgba::hex(fg(light), 0.08));
    }
    let cy = height as f32 / 2.0;
    let mut x = pad;
    for (i, it) in items.iter().enumerate() {
        if i > 0 {
            x += item_gap;
        }
        match it {
            StripItem::Device { kind, pct } => {
                draw_glyph(&mut c, *kind, x, 0, glyph_w, height, glyph_px, Rgba::hex(gold(light), 1.0));
                x += glyph_w + gap;
                c.battery(x as f32, cy - batt_h / 2.0, batt_w, batt_h, Some(*pct), Rgba::hex(0xd9cdc4, 0.95).min_light(light), Rgba::hex(fill_color(*pct, low_level, light), 1.0), sc);
                x += batt_w.ceil() as i32 + gap;
                c.text(&label(it), x, 0, text_ws[i], height, text_px, 400, "Segoe UI", Rgba::hex(pct_color(*pct, low_level, light), 1.0), true);
                x += text_ws[i];
            }
            StripItem::Idle => {
                c.battery(x as f32, cy - batt_h / 2.0, batt_w, batt_h, None, Rgba::hex(fg(light), 0.6), Rgba::hex(fg(light), 0.6), sc);
                x += batt_w.ceil() as i32 + gap;
                c.text(&label(it), x, 0, text_ws[i], height, text_px, 400, "Segoe UI", Rgba::hex(fg(light), 0.6), true);
                x += text_ws[i];
            }
            StripItem::Caps { on } => {
                draw_keycap(&mut c, x as f32, cy - key / 2.0, key, *on, light, sc);
                x += key as i32;
            }
        }
    }
    c
}

trait LightOutline {
    fn min_light(self, light: bool) -> Rgba;
}
impl LightOutline for Rgba {
    /// The beige outline reads poorly on a light taskbar; use dark grey there.
    fn min_light(self, light: bool) -> Rgba {
        if light { Rgba::hex(0x3a3a3a, 0.9) } else { self }
    }
}

fn update_strip(t: &mut Tray) {
    let settings = shared().settings.lock().unwrap().clone();
    let devices = shared().devices.lock().unwrap().clone();
    let caps_on = shared().caps_on.load(Ordering::SeqCst);
    let geo = if settings.taskbar_strip { chosen_taskbar(&settings) } else { None };
    let Some(geo) = geo.filter(|g| g.bar.right - g.bar.left > g.bar.bottom - g.bar.top) else {
        hide_overlay(&mut t.strip);
        if !t.card_is_alert {
            hide_overlay(&mut t.card);
        }
        t.strip_sig.clear();
        return;
    };
    // Taskbar auto-hidden or a full-screen app in front: get out of the way.
    let bar_h = geo.bar.bottom - geo.bar.top;
    let visible_h = geo.bar.bottom.min(geo.monitor.bottom) - geo.bar.top.max(geo.monitor.top);
    if visible_h < bar_h / 2 || fullscreen_app_on(&geo.monitor) {
        hide_overlay(&mut t.strip);
        hide_overlay(&mut t.card);
        t.strip_sig.clear();
        return;
    }
    let light = settings::system_light_theme();
    let items = strip_items(&devices, &settings, caps_on);
    let sig = format!(
        "{:?}|{:?}|{:?}|{}|{}|{:?}|{}|{}",
        items,
        (geo.bar.left, geo.bar.top, geo.bar.right, geo.bar.bottom),
        geo.notify.map(|r| r.left),
        t.strip_hover,
        light,
        settings.strip_pos,
        settings.low_battery_level,
        geo.scale,
    );
    if sig == t.strip_sig && t.strip.visible {
        unsafe {
            let _ = SetWindowPos(t.strip.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        return;
    }
    t.strip_sig = sig;

    let sc = geo.scale;
    let c = draw_strip(&items, bar_h, sc, settings.low_battery_level, t.strip_hover, light);
    let width = c.w;
    let margin = (6.0 * sc).round() as i32;
    let sx = match (settings.strip_pos, geo.notify) {
        (StripPos::NearTray, Some(n)) if n.left > geo.bar.left + width => n.left - width - margin,
        // Extra screens have no notification area; their clock sits at the right end
        // (width estimated).
        (StripPos::NearTray, _) => geo.bar.right - width - (if geo.primary { 330.0 } else { 140.0 } * sc) as i32,
        (StripPos::Left, _) => geo.bar.left + (12.0 * sc) as i32,
    };
    t.strip.pixels = c.bgra_premul();
    t.strip.w = width;
    t.strip.h = bar_h;
    t.strip.x = sx;
    t.strip.y = geo.bar.top;
    push_overlay(&mut t.strip, 255);
    unsafe {
        let _ = SetWindowPos(t.strip.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
    if t.card.visible && !t.card_is_alert {
        show_card(t, None);
    }
}

// ---------------------------------------------------------------------------
// Hover card

pub enum CardIcon {
    Device(DeviceKind),
    Keycap(bool),
}

pub struct CardRow {
    pub icon: CardIcon,
    pub icon_color: u32,
    pub title: String,
    /// Coloured lead text (e.g. "8%") and its colour.
    pub lead: Option<(String, u32)>,
    pub rest: String,
}

fn device_row(d: &BtDevice, low_level: u8, light: bool) -> CardRow {
    let p = d.battery.unwrap_or(0);
    let pcol = pct_color(p, low_level, light);
    let state = if d.charging { "Charging" } else { "Connected" };
    CardRow {
        icon: CardIcon::Device(d.kind),
        icon_color: if p <= low_level { pcol } else { gold(light) },
        title: d.name.clone(),
        lead: Some((format!("{p}%"), pcol)),
        rest: format!(" \u{00B7} {state} \u{00B7} {}", d.link.label()),
    }
}

/// The hover card: one row per device ("8% · Connected · 2.4 GHz"), plus Caps Lock.
pub fn draw_card(rows: &[CardRow], scale: f32, warn: bool, light: bool) -> Canvas {
    let sc = scale;
    let name_px = (15.0 * sc).round() as i32;
    let sub_px = (13.0 * sc).round() as i32;
    let row_h = (54.0 * sc).round() as i32;
    let text_x = (50.0 * sc).round() as i32;
    let mut content_w = 0;
    for r in rows {
        let nw = canvas::measure(&r.title, name_px, 600, "Segoe UI");
        let lw = r.lead.as_ref().map_or(0, |(t, _)| canvas::measure(t, sub_px, 400, "Segoe UI"));
        let sw = canvas::measure(&r.rest, sub_px, 400, "Segoe UI");
        content_w = content_w.max(nw).max(lw + sw);
    }
    let w = (text_x + content_w + (18.0 * sc) as i32).clamp((200.0 * sc) as i32, (420.0 * sc) as i32);
    let h = row_h * rows.len().max(1) as i32 + (8.0 * sc) as i32;
    let mut c = Canvas::new(w, h);
    let (bg, border) = match (warn, light) {
        (true, false) => (Rgba::hex(0x24170f, 0.97), Rgba::hex(0xfe5000, 1.0)),
        (true, true) => (Rgba::hex(0xfff1e8, 0.98), Rgba::hex(0xfe5000, 1.0)),
        (false, false) => (Rgba::hex(0x17110d, 0.97), Rgba::hex(0x5a3420, 1.0)),
        (false, true) => (Rgba::hex(0xfbf7f4, 0.98), Rgba::hex(0xecd3c3, 1.0)),
    };
    let r = 8.0 * sc;
    c.fill_rrect(0.0, 0.0, w as f32, h as f32, r, bg);
    c.stroke_rrect(0.0, 0.0, w as f32, h as f32, r, (1.5 * sc).max(1.0), border);
    let sub_col = if light { 0x6b5d53 } else { 0xd9cdc4 };
    for (i, row) in rows.iter().enumerate() {
        let top = (4.0 * sc) as i32 + row_h * i as i32;
        let gx = (12.0 * sc) as i32;
        let gw = (28.0 * sc) as i32;
        match row.icon {
            CardIcon::Device(kind) => draw_glyph(&mut c, kind, gx, top, gw, row_h, (22.0 * sc) as i32, Rgba::hex(row.icon_color, 1.0)),
            CardIcon::Keycap(on) => {
                let k = 22.0 * sc;
                draw_keycap(&mut c, gx as f32 + (gw as f32 - k) / 2.0, top as f32 + (row_h as f32 - k) / 2.0, k, on, light, sc)
            }
        }
        let avail = w - text_x - (12.0 * sc) as i32;
        c.text(&row.title, text_x, top + (7.0 * sc) as i32, avail, (22.0 * sc) as i32, name_px, 600, "Segoe UI", Rgba::hex(fg(light), 1.0), true);
        let sy = top + (29.0 * sc) as i32;
        let sh = (20.0 * sc) as i32;
        let mut x = text_x;
        if let Some((lead, col)) = &row.lead {
            let lw = canvas::measure(lead, sub_px, 400, "Segoe UI");
            c.text(lead, x, sy, lw + 2, sh, sub_px, 400, "Segoe UI", Rgba::hex(*col, 1.0), true);
            x += lw;
        }
        c.text(&row.rest, x, sy, (avail - (x - text_x)).max(1), sh, sub_px, 400, "Segoe UI", Rgba::hex(sub_col, 1.0), true);
    }
    c
}

/// Shows the card above the readout: all devices, or just `only` (low-battery alert).
fn show_card(t: &mut Tray, only: Option<&BtDevice>) {
    let settings = shared().settings.lock().unwrap().clone();
    let devices = shared().devices.lock().unwrap().clone();
    let caps_on = shared().caps_on.load(Ordering::SeqCst);
    let light = settings::system_light_theme();
    let low = settings.low_battery_level;
    let mut rows: Vec<CardRow> = match only {
        Some(d) => vec![device_row(d, low, light)],
        None => strip_devices(&devices).into_iter().map(|d| device_row(d, low, light)).collect(),
    };
    if only.is_none() {
        if rows.is_empty() {
            rows.push(CardRow {
                icon: CardIcon::Device(DeviceKind::Other),
                icon_color: if light { 0x6b5d53 } else { 0xb5a69b },
                title: "No devices connected".into(),
                lead: None,
                rest: "Click to open Battery Buddy".into(),
            });
        }
        if settings.caps_on_taskbar && (caps_on || !settings.caps_taskbar_only_when_on) {
            rows.push(CardRow {
                icon: CardIcon::Keycap(caps_on),
                icon_color: 0,
                title: "Caps Lock".into(),
                lead: caps_on.then(|| ("On".to_string(), accent_text(light))),
                rest: if caps_on { " \u{00B7} typing in capitals".into() } else { "Off".into() },
            });
        }
    }
    let warn = only.is_some() || strip_devices(&devices).iter().any(|d| d.battery.is_some_and(|p| p <= low));
    let geo = chosen_taskbar(&settings);
    let scale = geo.as_ref().map_or(1.0, |g| g.scale);
    let c = draw_card(&rows, scale, warn, light);
    let m = (8.0 * scale) as i32;
    let (x, y) = match (&geo, t.strip.visible) {
        (Some(g), true) => {
            let mut x = t.strip.x;
            if x + c.w > g.monitor.right - m {
                x = g.monitor.right - m - c.w;
            }
            x = x.max(g.monitor.left + m);
            let y = if g.bar.top > g.monitor.top { g.bar.top - c.h - m } else { g.bar.bottom + m };
            (x, y)
        }
        (Some(g), false) => (g.work.right - c.w - m, g.work.bottom - c.h - m),
        (None, _) => {
            let (work, _) = primary_work_area();
            (work.right - c.w - m, work.bottom - c.h - m)
        }
    };
    t.card.pixels = c.bgra_premul();
    t.card.w = c.w;
    t.card.h = c.h;
    t.card.x = x;
    t.card.y = y;
    push_overlay(&mut t.card, 255);
}

// ---------------------------------------------------------------------------
// Refresh

fn refresh_all(t: &mut Tray) {
    let settings = shared().settings.lock().unwrap().clone();
    let devices = shared().devices.lock().unwrap().clone();
    let light = settings::system_light_theme();
    refresh_caps(t, &settings, light);
    t.strip_sig.clear();
    update_strip(t);

    // Low battery warnings (once per device until it charges again).
    if settings.low_battery_alert {
        for d in strip_devices(&devices) {
            let p = d.battery.unwrap_or(100);
            if p <= settings.low_battery_level && !d.charging {
                if t.alerted.insert(d.id.clone()) {
                    show_card(t, Some(d));
                    t.card_is_alert = true;
                    unsafe {
                        SetTimer(t.hwnd, TIMER_ALERT, 6000, None);
                    }
                }
            } else if p > settings.low_battery_level + 5 {
                t.alerted.remove(&d.id);
            }
        }
    }
}

fn refresh_caps(t: &mut Tray, settings: &Settings, light: bool) {
    let on = shared().caps_on.load(Ordering::SeqCst);
    if settings.caps_badge && on {
        show_badge(t, settings, light);
    } else {
        hide_overlay(&mut t.badge);
    }
}

// ---------------------------------------------------------------------------
// Overlay windows

fn work_area_at_cursor() -> (RECT, f32) {
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let (_, work, _) = monitor_info(mon);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (work, dx as f32 / 96.0)
    }
}

fn primary_work_area() -> (RECT, f32) {
    unsafe {
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let (_, work, _) = monitor_info(mon);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (work, dx as f32 / 96.0)
    }
}

fn push_overlay(o: &mut Overlay, alpha: u8) {
    unsafe {
        let screen = GetDC(HWND::default());
        let mem = CreateCompatibleDC(screen);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: o.w,
                biHeight: -o.h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        if let Ok(bmp) = CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, HANDLE::default(), 0) {
            std::ptr::copy_nonoverlapping(o.pixels.as_ptr(), bits as *mut u8, o.pixels.len().min((o.w * o.h * 4) as usize));
            let old = SelectObject(mem, bmp);
            let dst = POINT { x: o.x, y: o.y };
            let size = SIZE { cx: o.w, cy: o.h };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: alpha, AlphaFormat: AC_SRC_ALPHA as u8 };
            let _ = UpdateLayeredWindow(o.hwnd, screen, Some(&dst), Some(&size), mem, Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA);
            SelectObject(mem, old);
            let _ = DeleteObject(bmp);
        }
        let _ = DeleteDC(mem);
        ReleaseDC(HWND::default(), screen);
        if !o.visible {
            let _ = SetWindowPos(o.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            o.visible = true;
        }
    }
}

fn hide_overlay(o: &mut Overlay) {
    if o.visible {
        unsafe {
            let _ = ShowWindow(o.hwnd, SW_HIDE);
        }
        o.visible = false;
    }
}

fn show_popup(t: &mut Tray, on: bool) {
    let settings = shared().settings.lock().unwrap().clone();
    let light = settings::system_light_theme();
    let (work, scale) = work_area_at_cursor();
    let c = draw_popup(scale, on, light);
    let margin = (56.0 * scale) as i32;
    let x = work.left + (work.right - work.left - c.w) / 2;
    let y = match settings.popup_pos {
        PopupPos::Bottom => work.bottom - c.h - margin,
        PopupPos::Center => work.top + (work.bottom - work.top - c.h) / 2,
        PopupPos::Top => work.top + margin,
    };
    t.popup.pixels = c.bgra_premul();
    t.popup.w = c.w;
    t.popup.h = c.h;
    t.popup.x = x;
    t.popup.y = y;
    push_overlay(&mut t.popup, 0);
    t.popup_started = Some(Instant::now());
    unsafe {
        SetTimer(t.hwnd, TIMER_POPUP, 15, None);
    }
}

const POPUP_IN_MS: f32 = 120.0;
const POPUP_HOLD_MS: f32 = 1500.0;
const POPUP_OUT_MS: f32 = 350.0;

fn animate_popup(t: &mut Tray) {
    let Some(start) = t.popup_started else { return };
    let ms = start.elapsed().as_secs_f32() * 1000.0;
    let alpha = if ms < POPUP_IN_MS {
        ms / POPUP_IN_MS
    } else if ms < POPUP_IN_MS + POPUP_HOLD_MS {
        1.0
    } else {
        1.0 - (ms - POPUP_IN_MS - POPUP_HOLD_MS) / POPUP_OUT_MS
    };
    if alpha <= 0.0 {
        hide_overlay(&mut t.popup);
        t.popup_started = None;
        unsafe {
            let _ = KillTimer(t.hwnd, TIMER_POPUP);
        }
        return;
    }
    push_overlay(&mut t.popup, (alpha.clamp(0.0, 1.0) * 255.0) as u8);
}

/// The badge sits in a corner of the screen chosen for the taskbar readout.
fn show_badge(t: &mut Tray, settings: &Settings, light: bool) {
    let (work, scale) = match chosen_taskbar(settings) {
        Some(g) => (g.work, g.scale),
        None => primary_work_area(),
    };
    let c = draw_badge(scale, light);
    let m = (16.0 * scale) as i32;
    let (x, y) = match settings.badge_corner {
        Corner::TopLeft => (work.left + m, work.top + m),
        Corner::TopRight => (work.right - c.w - m, work.top + m),
        Corner::BottomLeft => (work.left + m, work.bottom - c.h - m),
        Corner::BottomRight => (work.right - c.w - m, work.bottom - c.h - m),
    };
    t.badge.pixels = c.bgra_premul();
    t.badge.w = c.w;
    t.badge.h = c.h;
    t.badge.x = x;
    t.badge.y = y;
    push_overlay(&mut t.badge, 235);
}

fn poll_caps(t: &mut Tray) {
    let on = unsafe { GetKeyState(VK_CAPITAL.0 as i32) } & 1 != 0;
    if t.caps_prev == Some(on) {
        return;
    }
    let first = t.caps_prev.is_none();
    t.caps_prev = Some(on);
    shared().caps_on.store(on, Ordering::SeqCst);
    let settings = shared().settings.lock().unwrap().clone();
    if !first && settings.caps_popup && (on || settings.caps_popup_when_off) {
        show_popup(t, on);
    }
    refresh_caps(t, &settings, settings::system_light_theme());
    update_strip(t);
    if t.card.visible && !t.card_is_alert {
        show_card(t, None);
    }
    shared::repaint();
}

// ---------------------------------------------------------------------------
// Panel + menu

/// Hides the panel once it has had focus and something else takes it (click-away to close).
fn check_panel_focus(t: &mut Tray) {
    let s = shared();
    let h = s.panel_hwnd.load(Ordering::SeqCst);
    if h == 0 || !s.panel_visible.load(Ordering::SeqCst) {
        t.panel_had_focus = false;
        return;
    }
    let panel = HWND(h as *mut _);
    let fg = unsafe { GetForegroundWindow() };
    if fg == panel {
        t.panel_had_focus = true;
    } else if t.panel_had_focus {
        t.panel_had_focus = false;
        park_panel(panel);
        shared::repaint();
    }
}

/// Where a closed panel waits, far outside every screen.
pub const PARK_XY: i32 = -32000;

/// Closes the panel by moving it far off-screen instead of hiding it.
///
/// A hidden window never gets to paint, and the window library keeps asking it to, spinning
/// in a tight loop (about one CPU core) until the panel is shown again. A window that is
/// merely off-screen still paints its occasional background frame and then goes idle.
pub fn park_panel(panel: HWND) {
    let s = shared();
    unsafe {
        let was_foreground = GetForegroundWindow() == panel;
        let _ = SetWindowPos(panel, HWND_BOTTOM, PARK_XY, PARK_XY, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
        if was_foreground {
            // Don't leave keyboard focus on a window nobody can see.
            if let Ok(tb) = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) {
                let _ = SetForegroundWindow(tb);
            }
        }
    }
    s.panel_visible.store(false, Ordering::SeqCst);
    s.panel_hidden_at_ms.store(shared::now_ms(), Ordering::SeqCst);
}

/// Shows the panel above the taskbar readout (or near the mouse), or hides it if open.
pub fn toggle_panel(force_show: bool) {
    let s = shared();
    let h = s.panel_hwnd.load(Ordering::SeqCst);
    if h == 0 {
        return;
    }
    let hwnd = HWND(h as *mut _);
    let anchor = with_tray(|t| t.strip.visible.then_some(t.strip.x)).flatten();
    unsafe {
        if s.panel_visible.load(Ordering::SeqCst) {
            if force_show {
                let _ = SetForegroundWindow(hwnd);
                return;
            }
            park_panel(hwnd);
            return;
        }
        // The click that brought us here also took focus away from the panel and hid it.
        if !force_show && shared::now_ms().saturating_sub(s.panel_hidden_at_ms.load(Ordering::SeqCst)) < 350 {
            return;
        }
        let mut r = RECT::default();
        let _ = GetWindowRect(hwnd, &mut r);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let settings = s.settings.lock().unwrap().clone();
        let geo = if anchor.is_some() { chosen_taskbar(&settings) } else { None };
        let (work, full, scale) = match &geo {
            Some(g) => (g.work, g.monitor, g.scale),
            None => {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
                let (full, work, _) = monitor_info(mon);
                let (mut dx, mut dy) = (96u32, 96u32);
                let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
                (work, full, dx as f32 / 96.0)
            }
        };
        let m = (6.0 * scale) as i32;
        let x = match anchor {
            Some(ax) => (ax - m).clamp(work.left + m, (work.right - w - m).max(work.left + m)),
            None if work.left > full.left => work.left + m,
            None => work.right - w - m,
        };
        let y = if work.top > full.top { work.top + m } else { work.bottom - h - m };
        s.panel_visible.store(true, Ordering::SeqCst);
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_SHOWWINDOW);
        let _ = SetForegroundWindow(hwnd);
    }
    with_tray(|t| {
        t.card_is_alert = false;
        hide_overlay(&mut t.card);
    });
    shared::request_scan();
    shared::repaint();
}

fn post(msg: u32) {
    let h = shared().tray_hwnd.load(Ordering::SeqCst);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(HWND(h as *mut _), msg, WPARAM(0), LPARAM(0));
        }
    }
}

/// Asks the taskbar thread to open the panel.
pub fn post_show_panel() {
    post(WM_APP_SHOW_PANEL);
}

/// Shows the Caps Lock popup once so the person can see what it looks like.
pub fn preview_popup() {
    post(WM_APP_PREVIEW);
}

pub fn open_uri(uri: &str) {
    unsafe {
        ShellExecuteW(HWND::default(), w!("open"), &HSTRING::from(uri), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

pub fn exit_app() {
    std::process::exit(0);
}

fn show_menu(hwnd: HWND) {
    let st = shared().settings.lock().unwrap().clone();
    let screens = screen_choices();
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let chk = |b: bool| if b { MF_STRING | MF_CHECKED } else { MF_STRING | MF_UNCHECKED };
        let _ = AppendMenuW(menu, MF_STRING, 1, w!("Open panel"));
        let _ = AppendMenuW(menu, MF_STRING, 2, w!("Refresh battery levels"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        if let Ok(sub) = CreatePopupMenu() {
            let current = screens.iter().position(|c| c.device == st.taskbar_monitor).or_else(|| screens.iter().position(|c| c.primary));
            for (i, c) in screens.iter().enumerate() {
                let _ = AppendMenuW(sub, chk(Some(i) == current), 300 + i, &HSTRING::from(c.label.as_str()));
            }
            let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, w!("Show on screen"));
        }
        let _ = AppendMenuW(menu, chk(st.caps_on_taskbar), 12, w!("Caps Lock light on the taskbar"));
        let _ = AppendMenuW(menu, chk(st.caps_popup), 10, w!("Caps Lock on-screen popup"));
        let _ = AppendMenuW(menu, chk(st.caps_badge), 11, w!("Caps Lock badge while on"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, 20, w!("Bluetooth settings…"));
        let _ = AppendMenuW(menu, MF_STRING, 21, w!("Sound settings…"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, 99, w!("Exit"));
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN, pt.x, pt.y, 0, hwnd, None).0 as usize;
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        let change = |f: &dyn Fn(&mut Settings)| {
            let mut s = shared().settings.lock().unwrap();
            f(&mut s);
            s.save();
        };
        match cmd {
            1 => toggle_panel(true),
            2 => shared::request_scan(),
            10 => change(&|s| s.caps_popup = !s.caps_popup),
            11 => change(&|s| s.caps_badge = !s.caps_badge),
            12 => change(&|s| s.caps_on_taskbar = !s.caps_on_taskbar),
            20 => open_uri("ms-settings:bluetooth"),
            21 => open_uri("ms-settings:sound"),
            99 => exit_app(),
            n if (300..300 + screens.len()).contains(&n) => {
                let dev = screens[n - 300].device.clone();
                change(&|s| s.taskbar_monitor = dev.clone());
            }
            _ => {}
        }
        if (10..=12).contains(&cmd) || cmd >= 300 {
            with_tray(refresh_all);
            shared::repaint();
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_APP_REFRESH => {
            with_tray(refresh_all);
            LRESULT(0)
        }
        WM_APP_SHOW_PANEL => {
            toggle_panel(true);
            LRESULT(0)
        }
        WM_APP_PREVIEW => {
            with_tray(|t| {
                let on = shared().caps_on.load(Ordering::SeqCst);
                show_popup(t, on);
            });
            LRESULT(0)
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_TICK => {
                    with_tray(poll_caps);
                    with_tray(check_panel_focus);
                    with_tray(|t| {
                        t.tick = t.tick.wrapping_add(1);
                        if t.tick % 5 == 0 {
                            update_strip(t);
                        }
                    });
                }
                TIMER_POPUP => {
                    with_tray(animate_popup);
                }
                TIMER_ALERT => {
                    with_tray(|t| {
                        unsafe {
                            let _ = KillTimer(t.hwnd, TIMER_ALERT);
                        }
                        if t.card_is_alert {
                            t.card_is_alert = false;
                            hide_overlay(&mut t.card);
                        }
                    });
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE | WM_DISPLAYCHANGE => {
            with_tray(refresh_all);
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        _ => {
            let recreate = with_tray(|t| t.taskbar_created != 0 && msg == t.taskbar_created).unwrap_or(false);
            if recreate {
                // Explorer restarted: the taskbars are new windows; place the readout again.
                with_tray(refresh_all);
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

fn make_window(hinst: HINSTANCE, class: PCWSTR, ex: WINDOW_EX_STYLE) -> Overlay {
    unsafe {
        let hwnd = CreateWindowExW(ex, class, w!("Battery Buddy"), WS_POPUP, 0, 0, 1, 1, HWND::default(), HMENU::default(), hinst, None)
            .unwrap_or_default();
        Overlay { hwnd, visible: false, pixels: Vec::new(), w: 0, h: 0, x: 0, y: 0 }
    }
}

fn make_overlay(hinst: HINSTANCE) -> Overlay {
    make_window(
        hinst,
        w!("BatteryBuddyOverlay"),
        WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
    )
}

fn make_strip(hinst: HINSTANCE) -> Overlay {
    make_window(hinst, w!("BatteryBuddyStrip"), WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE)
}

extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCHITTEST {
        return LRESULT(-1); // HTTRANSPARENT: clicks go to whatever is underneath
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

extern "system" fn strip_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            with_tray(|t| {
                if !t.strip_hover {
                    t.strip_hover = true;
                    let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    unsafe {
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    update_strip(t);
                    if !shared().panel_visible.load(Ordering::SeqCst) {
                        t.card_is_alert = false;
                        show_card(t, None);
                    }
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with_tray(|t| {
                t.strip_hover = false;
                if !t.card_is_alert {
                    hide_overlay(&mut t.card);
                }
                update_strip(t);
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            with_tray(|t| {
                t.card_is_alert = false;
                hide_overlay(&mut t.card);
            });
            toggle_panel(false);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            with_tray(|t| hide_overlay(&mut t.card));
            let h = shared().tray_hwnd.load(Ordering::SeqCst);
            if h != 0 {
                show_menu(HWND(h as *mut _));
            }
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Starts the taskbar thread. Call after the panel window exists.
pub fn start() {
    std::thread::Builder::new()
        .name("taskbar".into())
        .spawn(|| unsafe {
            let hinst: HINSTANCE = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).map(|m| HINSTANCE(m.0)).unwrap_or_default();
            let class_name = HSTRING::from(shared::TRAY_CLASS);
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst, lpszClassName: PCWSTR(class_name.as_ptr()), ..Default::default() });
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(overlay_proc), hInstance: hinst, lpszClassName: w!("BatteryBuddyOverlay"), ..Default::default() });
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(strip_proc),
                hInstance: hinst,
                lpszClassName: w!("BatteryBuddyStrip"),
                hCursor: LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            });
            // Hidden window that receives our messages (it is not a tray icon).
            let Ok(hwnd) = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                PCWSTR(class_name.as_ptr()),
                w!("Battery Buddy messages"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                HWND::default(),
                HMENU::default(),
                hinst,
                None,
            ) else {
                return;
            };
            let tray = Tray {
                hwnd,
                taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
                caps_prev: None,
                popup: make_overlay(hinst),
                popup_started: None,
                badge: make_overlay(hinst),
                alerted: HashSet::new(),
                panel_had_focus: false,
                strip: make_strip(hinst),
                card: make_overlay(hinst),
                card_is_alert: false,
                strip_hover: false,
                strip_sig: String::new(),
                tick: 0,
            };
            TRAY.with(|t| *t.borrow_mut() = Some(tray));
            shared().tray_hwnd.store(hwnd.0 as isize, Ordering::SeqCst);
            with_tray(poll_caps);
            with_tray(refresh_all);
            SetTimer(hwnd, TIMER_TICK, 100, None);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        })
        .ok();
}

/// Saves the taskbar readout / card / popup drawings as PNGs (for checking how they look).
pub fn render_samples(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    let save = |name: &str, c: &Canvas| {
        let bgra = c.bgra_straight();
        let mut rgba = Vec::with_capacity(bgra.len());
        for px in bgra.chunks_exact(4) {
            rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
        if let Ok(f) = std::fs::File::create(dir.join(name)) {
            let mut enc = png::Encoder::new(std::io::BufWriter::new(f), c.w as u32, c.h as u32);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            if let Ok(mut w) = enc.write_header() {
                let _ = w.write_image_data(&rgba);
            }
        }
    };
    let demo = crate::bluetooth::demo_devices();
    let devs: Vec<&BtDevice> = demo.iter().filter(|d| d.connected).collect();
    for light in [false, true] {
        let t = if light { "light" } else { "dark" };
        save(&format!("popup_{t}_on.png"), &draw_popup(1.5, true, light));
        save(&format!("popup_{t}_off.png"), &draw_popup(1.5, false, light));
        save(&format!("badge_{t}.png"), &draw_badge(1.5, light));
        let mut rows: Vec<CardRow> = devs.iter().map(|d| device_row(d, 20, light)).collect();
        rows.push(CardRow { icon: CardIcon::Keycap(true), icon_color: 0, title: "Caps Lock".into(), lead: Some(("On".into(), accent(light))), rest: " \u{00B7} typing in capitals".into() });
        save(&format!("card_{t}_all.png"), &draw_card(&rows, 1.5, true, light));
        let mut items: Vec<StripItem> = devs.iter().map(|d| StripItem::Device { kind: d.kind, pct: d.battery.unwrap_or(0) }).collect();
        items.push(StripItem::Caps { on: true });
        save(&format!("strip_{t}.png"), &draw_strip(&items, 72, 1.5, 20, false, light));
        save(&format!("strip_{t}_idle.png"), &draw_strip(&[StripItem::Idle, StripItem::Caps { on: false }], 72, 1.5, 20, false, light));
    }
}
