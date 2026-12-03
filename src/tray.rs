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
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_CAPITAL};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::shared::LockExt;
use crate::bluetooth::{BtDevice, DeviceKind};
use crate::canvas::{self, Canvas, Rgba};
use crate::settings::{self, Corner, PopupPos, Settings, StripPos};
use crate::shared::{self, shared, WM_APP_PLACE_PANEL, WM_APP_PREVIEW, WM_APP_REFRESH, WM_APP_SHOW_PANEL};
use crate::theme::{readable_on, Palette, Rgb, ThemeSpec};

const TIMER_TICK: usize = 1;
const TIMER_POPUP: usize = 2;
const TIMER_ALERT: usize = 3;
/// Fast timer that keeps the readout glued to an auto-hiding taskbar while it slides.
const TIMER_FOLLOW: usize = 4;
const FOLLOW_MS: u32 = 16;
const WM_MOUSELEAVE: u32 = 0x02A3;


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
    /// Taskbar window the readout is on, and its last rectangle (for the follow timer).
    bar_hwnd: HWND,
    last_bar: RECT,
    follow_on: bool,
    drag: Option<Drag>,
}

/// The readout being dragged along the taskbar.
struct Drag {
    cursor0: i32,
    x0: i32,
    min_x: i32,
    max_x: i32,
    threshold: i32,
    moved: bool,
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



/// Colours and shape for the on-screen pieces, read from the settings once per drawing (no
/// lock is held while drawing).
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub pal: Palette,
    pub light: bool,
    /// Background opacity of pop-ups and the hover card.
    pub bg_alpha: f32,
    /// 1.0 = rounded corners, smaller = squarer.
    pub round: f32,
    /// Accent for icons drawn straight on the taskbar.
    pub glyph: u32,
}

impl Look {
    fn build(s: &Settings, light: bool) -> Self {
        let pal = Palette::new(ThemeSpec { accent: s.accent, light, tint: s.tint });
        // Taskbar backgrounds are roughly these greys; keep icons readable on them.
        let bar = Rgb::from_u32(if light { 0xeeeeee } else { 0x1c1c1c });
        Look {
            pal,
            light,
            bg_alpha: s.backdrop.card_alpha(s.opacity.get().min(100) as u8).clamp(0.3, 0.98),
            round: if s.rounded { 1.0 } else { 0.3 },
            glyph: readable_on(s.accent, bar, 3.0).to_u32(),
        }
    }

    /// For pop-ups and cards: the person's light/dark choice.
    pub fn overlay(s: &Settings) -> Self {
        Self::build(s, s.theme_mode.is_light(settings::system_light_theme()))
    }

    /// For the readout: always the taskbar's own theme, since it is drawn on the taskbar.
    pub fn taskbar(s: &Settings) -> Self {
        Self::build(s, settings::system_light_theme())
    }

    fn c(&self, rgb: Rgb) -> u32 {
        rgb.to_u32()
    }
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

/// A small "A" key cap: filled with the theme colour when Caps Lock is on, an outline when off.
fn draw_keycap(c: &mut Canvas, x: f32, y: f32, s: f32, on: bool, look: &Look, scale: f32) {
    let r = s * 0.24 * look.round;
    let light = look.light;
    if on {
        c.fill_rrect(x, y, s, s, r, Rgba::hex(look.c(look.pal.accent), 1.0));
        let t = look.c(look.pal.on_accent);
        c.text("A", x as i32, y as i32, s as i32 + 1, s as i32 + 1, (s * 0.72) as i32, 800, "Segoe UI", Rgba::hex(t, 1.0), false);
    } else {
        c.stroke_rrect(x, y, s, s, r, (1.1 * scale).max(1.0), Rgba::hex(fg(light), 0.5));
        c.text("A", x as i32, y as i32, s as i32 + 1, s as i32 + 1, (s * 0.66) as i32, 600, "Segoe UI", Rgba::hex(fg(light), 0.55), false);
    }
}

// ---------------------------------------------------------------------------
// Caps Lock popup and badge drawings

/// The on-screen popup shown when Caps Lock changes.
pub fn draw_popup(scale: f32, on: bool, look: &Look) -> Canvas {
    let w = (300.0 * scale).round() as i32;
    let h = (72.0 * scale).round() as i32;
    let (wf, hf) = (w as f32, h as f32);
    let mut c = Canvas::new(w, h);
    let p = &look.pal;
    let (bg, border, text, sub) = (look.c(p.bg), look.c(p.frame), look.c(p.text), look.c(p.sub));
    let accent = look.c(p.accent);
    let rr = 12.0 * scale * look.round;
    c.fill_rrect(0.0, 0.0, wf, hf, rr, Rgba::hex(bg, look.bg_alpha));
    c.stroke_rrect(0.0, 0.0, wf, hf, rr, scale.max(1.0), Rgba::hex(border, 0.9));
    let k = 44.0 * scale;
    let kx = 14.0 * scale;
    let ky = (hf - k) * 0.5;
    if on {
        c.fill_rrect(kx, ky, k, k, 9.0 * scale * look.round, Rgba::hex(accent, 1.0));
        c.text("A", kx as i32, ky as i32, k as i32, k as i32, (28.0 * scale) as i32, 800, "Segoe UI", Rgba::hex(look.c(p.on_accent), 1.0), false);
    } else {
        c.stroke_rrect(kx, ky, k, k, 9.0 * scale * look.round, (1.5 * scale).max(1.0), Rgba::hex(text, 0.45));
        c.text("a", kx as i32, ky as i32, k as i32, k as i32, (26.0 * scale) as i32, 600, "Segoe UI", Rgba::hex(text, 0.6), false);
    }
    let tx = (72.0 * scale) as i32;
    let tw = w - tx - (56.0 * scale) as i32;
    c.text("Caps Lock", tx, (13.0 * scale) as i32, tw, (24.0 * scale) as i32, (17.0 * scale) as i32, 600, "Segoe UI", Rgba::hex(text, 1.0), true);
    let line2 = if on { "ON  \u{2014}  typing in capitals" } else { "Off" };
    c.text(line2, tx, (37.0 * scale) as i32, tw, (22.0 * scale) as i32, (13.0 * scale) as i32, 400, "Segoe UI", Rgba::hex(sub, 1.0), true);
    let lx = wf - 30.0 * scale;
    if on {
        c.fill_circle(lx, hf * 0.5, 9.0 * scale, Rgba::hex(accent, 0.25));
        c.fill_circle(lx, hf * 0.5, 5.5 * scale, Rgba::hex(accent, 1.0));
    } else {
        c.fill_circle(lx, hf * 0.5, 5.5 * scale, Rgba::hex(text, 0.25));
    }
    c
}

/// The small badge that stays on screen while Caps Lock is on.
pub fn draw_badge(scale: f32, look: &Look) -> Canvas {
    let s = (40.0 * scale).round() as i32;
    let sf = s as f32;
    let mut c = Canvas::new(s, s);
    c.fill_rrect(0.0, 0.0, sf, sf, 10.0 * scale * look.round, Rgba::hex(look.c(look.pal.accent), 0.92));
    let ktext = look.c(look.pal.on_accent);
    c.text("A", 0, (-2.0 * scale) as i32, s, s, (24.0 * scale) as i32, 800, "Segoe UI", Rgba::hex(ktext, 1.0), false);
    c.fill_rrect(sf * 0.3, sf * 0.78, sf * 0.4, (2.5 * scale).max(1.5), 1.5 * scale, Rgba::hex(ktext, 0.85));
    c
}

// ---------------------------------------------------------------------------
// Taskbars and screens

#[derive(Clone)]
pub struct TaskbarGeo {
    hwnd: HWND,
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
        Some(TaskbarGeo { hwnd: tb, bar, notify, monitor, work, scale: dx.max(96) as f32 / 96.0, device, primary })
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
pub fn draw_strip(items: &[StripItem], height: i32, sc: f32, low_level: u8, hover: bool, look: &Look, show_pct: bool) -> Canvas {
    let light = look.light;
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
        StripItem::Device { pct, .. } if show_pct => format!("{pct}%"),
        StripItem::Device { .. } => String::new(),
        StripItem::Idle => "\u{2013}".to_string(),
        StripItem::Caps { .. } => String::new(),
    };
    let text_ws: Vec<i32> = items
        .iter()
        .map(|it| {
            let l = label(it);
            if l.is_empty() { -gap } else { canvas::measure(&l, text_px, 400, "Segoe UI") + 2 }
        })
        .collect();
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
                draw_glyph(&mut c, *kind, x, 0, glyph_w, height, glyph_px, Rgba::hex(look.glyph, 1.0));
                x += glyph_w + gap;
                c.battery(x as f32, cy - batt_h / 2.0, batt_w, batt_h, Some(*pct), Rgba::hex(0xd9cdc4, 0.95).min_light(light), Rgba::hex(fill_color(*pct, low_level, light), 1.0), sc);
                x += batt_w.ceil() as i32 + gap;
                if text_ws[i] > 0 {
                    c.text(&label(it), x, 0, text_ws[i], height, text_px, 400, "Segoe UI", Rgba::hex(pct_color(*pct, low_level, light), 1.0), true);
                }
                x += text_ws[i];
            }
            StripItem::Idle => {
                c.battery(x as f32, cy - batt_h / 2.0, batt_w, batt_h, None, Rgba::hex(fg(light), 0.6), Rgba::hex(fg(light), 0.6), sc);
                x += batt_w.ceil() as i32 + gap;
                c.text(&label(it), x, 0, text_ws[i], height, text_px, 400, "Segoe UI", Rgba::hex(fg(light), 0.6), true);
                x += text_ws[i];
            }
            StripItem::Caps { on } => {
                draw_keycap(&mut c, x as f32, cy - key / 2.0, key, *on, look, sc);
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

/// Left edge of the readout on a taskbar spanning `bar_left..bar_right` (screen pixels).
///
/// `notify_left` is the left edge of the clock / notification area when known; extra screens
/// have none, so their clock width is estimated. `offset_permille` (0..=1000) is used for
/// the custom position: 0 = left end, 1000 = right end.
#[allow(clippy::too_many_arguments)]
pub fn place_strip(pos: StripPos, offset_permille: u16, bar_left: i32, bar_right: i32, notify_left: Option<i32>, primary: bool, width: i32, sc: f32) -> i32 {
    let margin = (6.0 * sc).round() as i32;
    let min_x = bar_left;
    let max_x = (bar_right - width).max(bar_left);
    let x = match (pos, notify_left) {
        (StripPos::NearTray, Some(n)) if n > bar_left + width => n - width - margin,
        (StripPos::NearTray, _) => bar_right - width - (if primary { 330.0 } else { 140.0 } * sc) as i32,
        (StripPos::Left, _) => bar_left + (12.0 * sc) as i32,
        (StripPos::Custom, _) => {
            let span = i64::from(max_x - min_x);
            let off = i64::from(offset_permille.min(1000));
            // i64 so a very wide multi-screen span can't overflow the multiplication.
            min_x + i32::try_from(span * off / 1000).unwrap_or(0)
        }
    };
    x.clamp(min_x, max_x)
}

/// The inverse of the custom position: where along the taskbar `x` is, 0..=1000.
pub fn offset_of(x: i32, bar_left: i32, bar_right: i32, width: i32) -> u16 {
    let span = i64::from((bar_right - width - bar_left).max(1));
    let rel = i64::from(x - bar_left).clamp(0, span);
    u16::try_from(rel * 1000 / span).unwrap_or(1000).min(1000)
}

fn update_strip(t: &mut Tray) {
    // Mid-drag the readout follows the mouse, not the settings.
    if t.drag.as_ref().is_some_and(|d| d.moved) {
        return;
    }
    let settings = shared().settings.locked().clone();
    let devices = shared().devices.locked().clone();
    let caps_on = shared().caps_on.load(Ordering::SeqCst);
    let geo = if settings.taskbar_strip { chosen_taskbar(&settings) } else { None };
    let Some(geo) = geo.filter(|g| g.bar.right - g.bar.left > g.bar.bottom - g.bar.top) else {
        hide_overlay(&mut t.strip);
        if !t.card_is_alert {
            hide_overlay(&mut t.card);
        }
        t.strip_sig.clear();
        t.bar_hwnd = HWND::default();
        return;
    };
    t.bar_hwnd = geo.hwnd;
    t.last_bar = geo.bar;
    // An auto-hidden taskbar slides off the screen edge, leaving a sliver of a pixel or two.
    // The readout rides along with it (see the follow timer) and only disappears once the
    // taskbar is essentially gone, or when a full-screen app is in front.
    let bar_h = geo.bar.bottom - geo.bar.top;
    let visible_h = geo.bar.bottom.min(geo.monitor.bottom) - geo.bar.top.max(geo.monitor.top);
    if visible_h < (6.0 * geo.scale) as i32 || fullscreen_app_on(&geo.monitor) {
        hide_overlay(&mut t.strip);
        hide_overlay(&mut t.card);
        t.strip_sig.clear();
        return;
    }
    let look = Look::taskbar(&settings);
    let items = strip_items(&devices, &settings, caps_on);
    // Everything that changes the picture or the horizontal place, but not the vertical
    // slide of an auto-hiding taskbar (that only moves the window).
    let sig = format!(
        "{:?}|{:?}|{:?}|{}|{}|{:?}|{}|{}|{}|{}|{}|{}",
        items,
        (geo.bar.left, geo.bar.right, bar_h),
        geo.notify.map(|r| r.left),
        t.strip_hover,
        look.light,
        settings.strip_pos,
        settings.strip_offset_permille,
        settings.low_battery_level,
        geo.scale,
        settings.strip_show_pct,
        look.glyph,
        settings.rounded,
    );
    if sig == t.strip_sig && t.strip.visible {
        let flags = if geo.bar.top == t.strip.y { SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE } else { SWP_NOSIZE | SWP_NOACTIVATE };
        t.strip.y = geo.bar.top;
        unsafe {
            let _ = SetWindowPos(t.strip.hwnd, HWND_TOPMOST, t.strip.x, t.strip.y, 0, 0, flags);
        }
        return;
    }
    t.strip_sig = sig;

    let sc = geo.scale;
    let c = draw_strip(&items, bar_h, sc, settings.low_battery_level, t.strip_hover, &look, settings.strip_show_pct);
    let width = c.w;
    let sx = place_strip(settings.strip_pos, settings.strip_offset_permille, geo.bar.left, geo.bar.right, geo.notify.map(|n| n.left), geo.primary, width, sc);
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

/// True when the taskbar is set to hide automatically.
fn taskbar_autohide() -> bool {
    const ABS_AUTOHIDE_FLAG: usize = 0x1;
    let mut abd = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, ..Default::default() };
    // SAFETY: `abd` is a correctly sized, initialised APPBARDATA that lives across the call.
    let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut abd) };
    state & ABS_AUTOHIDE_FLAG != 0
}

/// Starts or stops the fast follow timer depending on the auto-hide setting.
fn sync_follow_timer(t: &mut Tray) {
    let want = taskbar_autohide();
    if want == t.follow_on {
        return;
    }
    t.follow_on = want;
    // SAFETY: `t.hwnd` is our own message window, alive for the thread's lifetime.
    unsafe {
        if want {
            SetTimer(t.hwnd, TIMER_FOLLOW, FOLLOW_MS, None);
        } else {
            let _ = KillTimer(t.hwnd, TIMER_FOLLOW);
        }
    }
}

/// Follow timer: a cheap rectangle check; the readout is only touched when the taskbar moved.
fn follow_taskbar(t: &mut Tray) {
    if t.bar_hwnd.0.is_null() {
        return;
    }
    let mut r = RECT::default();
    // SAFETY: plain query on a window handle; a stale handle just fails.
    if unsafe { GetWindowRect(t.bar_hwnd, &mut r) }.is_err() {
        t.bar_hwnd = HWND::default();
        return;
    }
    if r != t.last_bar {
        update_strip(t);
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

fn device_row(d: &BtDevice, low_level: u8, look: &Look) -> CardRow {
    let light = look.light;
    let p = d.battery.unwrap_or(0);
    let pcol = pct_color(p, low_level, light);
    let state = if d.charging { "Charging" } else { "Connected" };
    CardRow {
        icon: CardIcon::Device(d.kind),
        icon_color: if p <= low_level { pcol } else { look.c(look.pal.accent_text) },
        title: d.name.clone(),
        lead: Some((format!("{p}%"), pcol)),
        rest: format!(" \u{00B7} {state} \u{00B7} {}", d.link.label()),
    }
}

/// The hover card: one row per device ("8% · Connected · 2.4 GHz"), plus Caps Lock.
pub fn draw_card(rows: &[CardRow], scale: f32, warn: bool, look: &Look) -> Canvas {
    let light = look.light;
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
    let p = &look.pal;
    let (bg, border) = if warn {
        (Rgba::hex(look.c(p.bg.mix(p.accent, 0.06)), look.bg_alpha), Rgba::hex(look.c(p.accent), 1.0))
    } else {
        (Rgba::hex(look.c(p.bg), look.bg_alpha), Rgba::hex(look.c(p.frame), 1.0))
    };
    let r = 8.0 * sc * look.round;
    c.fill_rrect(0.0, 0.0, w as f32, h as f32, r, bg);
    c.stroke_rrect(0.0, 0.0, w as f32, h as f32, r, (1.5 * sc).max(1.0), border);
    let sub_col = look.c(p.sub);
    for (i, row) in rows.iter().enumerate() {
        let top = (4.0 * sc) as i32 + row_h * i as i32;
        let gx = (12.0 * sc) as i32;
        let gw = (28.0 * sc) as i32;
        match row.icon {
            CardIcon::Device(kind) => draw_glyph(&mut c, kind, gx, top, gw, row_h, (22.0 * sc) as i32, Rgba::hex(row.icon_color, 1.0)),
            CardIcon::Keycap(on) => {
                let k = 22.0 * sc;
                draw_keycap(&mut c, gx as f32 + (gw as f32 - k) / 2.0, top as f32 + (row_h as f32 - k) / 2.0, k, on, look, sc)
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
    let settings = shared().settings.locked().clone();
    let devices = shared().devices.locked().clone();
    let caps_on = shared().caps_on.load(Ordering::SeqCst);
    let look = Look::overlay(&settings);
    let light = look.light;
    let low = settings.low_battery_level;
    let mut rows: Vec<CardRow> = match only {
        Some(d) => vec![device_row(d, low, &look)],
        None => strip_devices(&devices).into_iter().map(|d| device_row(d, low, &look)).collect(),
    };
    if only.is_none() {
        if rows.is_empty() {
            rows.push(CardRow {
                icon: CardIcon::Device(DeviceKind::Other),
                icon_color: look.c(look.pal.sub),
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
                lead: caps_on.then(|| ("On".to_string(), look.c(look.pal.accent_text))),
                rest: if caps_on { " \u{00B7} typing in capitals".into() } else { "Off".into() },
            });
        }
    }
    let warn = only.is_some() || strip_devices(&devices).iter().any(|d| d.battery.is_some_and(|p| p <= low));
    let geo = chosen_taskbar(&settings);
    let scale = geo.as_ref().map_or(1.0, |g| g.scale) * settings.popup_scale.factor();
    let _ = light;
    let c = draw_card(&rows, scale, warn, &look);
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
    let settings = shared().settings.locked().clone();
    let devices = shared().devices.locked().clone();
    refresh_caps(t, &settings);
    sync_follow_timer(t);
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

fn refresh_caps(t: &mut Tray, settings: &Settings) {
    let on = shared().caps_on.load(Ordering::SeqCst);
    if settings.caps_badge && on {
        show_badge(t, settings);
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
    let settings = shared().settings.locked().clone();
    let look = Look::overlay(&settings);
    let (work, dpi) = work_area_at_cursor();
    let scale = fit_overlay_scale(dpi * settings.popup_scale.factor(), 300.0, work.right - work.left);
    let c = draw_popup(scale, on, &look);
    let margin = (56.0 * dpi) as i32;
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

/// Largest scale at which something `base_w` wide still fits in 90 % of the screen width.
pub fn fit_overlay_scale(wanted: f32, base_w: f32, screen_w: i32) -> f32 {
    let max = (screen_w.max(1) as f32 * 0.9) / base_w;
    wanted.min(max).max(0.5)
}

/// The badge sits in a corner of the screen chosen for the taskbar readout.
fn show_badge(t: &mut Tray, settings: &Settings) {
    let (work, dpi) = match chosen_taskbar(settings) {
        Some(g) => (g.work, g.scale),
        None => primary_work_area(),
    };
    let look = Look::overlay(settings);
    let scale = fit_overlay_scale(dpi * settings.popup_scale.factor(), 40.0, work.right - work.left);
    let c = draw_badge(scale, &look);
    let m = (16.0 * dpi) as i32;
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
    let settings = shared().settings.locked().clone();
    if !first && settings.caps_popup && (on || settings.caps_popup_when_off) {
        show_popup(t, on);
    }
    refresh_caps(t, &settings);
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
        s.panel_visible.store(true, Ordering::SeqCst);
        place_panel(hwnd, anchor);
        let _ = SetForegroundWindow(hwnd);
    }
    with_tray(|t| {
        t.card_is_alert = false;
        hide_overlay(&mut t.card);
    });
    shared::request_scan();
    shared::repaint();
}

/// Panel size for a screen: (width, height, zoom). `dpi` is the screen's scale factor,
/// `avail_*` the usable screen area in pixels. Auto mode shrinks the panel (never below
/// 70 %) so all of it fits; a fixed size is kept but the window is cut to the screen and
/// the panel scrolls.
pub fn fit_panel(base_w: f32, base_h: f32, dpi: f32, avail_w: i32, avail_h: i32, auto: bool, user_zoom: f32) -> (i32, i32, f32) {
    let (aw, ah) = (avail_w.max(100) as f32, avail_h.max(100) as f32);
    let zoom = if auto { (ah / (base_h * dpi)).min(aw / (base_w * dpi)).clamp(0.7, 1.0) } else { user_zoom.clamp(0.7, 1.5) };
    let w = (base_w * dpi * zoom).round().min(aw);
    let h = (base_h * dpi * zoom).round().min(ah);
    (w as i32, h as i32, zoom)
}

/// Sizes the panel for its screen and puts it above the readout (or the screen corner).
fn place_panel(hwnd: HWND, anchor: Option<i32>) {
    let s = shared();
    // SAFETY: Win32 queries/moves on the panel window owned by this process.
    unsafe {
        let settings = s.settings.locked().clone();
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
        let (w, h, zoom) = fit_panel(
            crate::panel::PANEL_W,
            crate::panel::PANEL_H,
            scale,
            work.right - work.left - 2 * m,
            work.bottom - work.top - 2 * m,
            settings.panel_scale_auto,
            settings.panel_scale.factor(),
        );
        shared::set_panel_zoom(zoom);
        let x = match anchor {
            Some(ax) => (ax - m).clamp(work.left + m, (work.right - w - m).max(work.left + m)),
            None if work.left > full.left => work.left + m,
            None => work.right - w - m,
        };
        let y = if work.top > full.top { work.top + m } else { work.bottom - h - m };
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_SHOWWINDOW);
    }
    shared::repaint();
}

/// Asks the taskbar thread to re-size and re-place the open panel.
pub fn post_place_panel() {
    post(WM_APP_PLACE_PANEL);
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
    let st = shared().settings.locked().clone();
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
            let mut s = shared().settings.locked();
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
        WM_APP_PLACE_PANEL => {
            let s = shared();
            let h = s.panel_hwnd.load(Ordering::SeqCst);
            if h != 0 && s.panel_visible.load(Ordering::SeqCst) {
                let anchor = with_tray(|t| t.strip.visible.then_some(t.strip.x)).flatten();
                place_panel(HWND(h as *mut _), anchor);
            }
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
                        if t.tick % 10 == 0 {
                            sync_follow_timer(t);
                        }
                    });
                }
                TIMER_POPUP => {
                    with_tray(animate_popup);
                }
                TIMER_FOLLOW => {
                    with_tray(follow_taskbar);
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
        WM_LBUTTONDOWN => {
            with_tray(|t| {
                let mut pt = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut pt);
                }
                let settings = shared().settings.locked().clone();
                if let Some(g) = chosen_taskbar(&settings) {
                    t.drag = Some(Drag {
                        cursor0: pt.x,
                        x0: t.strip.x,
                        min_x: g.bar.left,
                        max_x: (g.bar.right - t.strip.w).max(g.bar.left),
                        threshold: (5.0 * g.scale) as i32,
                        moved: false,
                    });
                }
            });
            unsafe {
                SetCapture(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE if with_tray(|t| t.drag.is_some()).unwrap_or(false) => {
            with_tray(|t| {
                let mut pt = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut pt);
                }
                let Some(d) = t.drag.as_mut() else { return };
                let dx = pt.x - d.cursor0;
                if !d.moved && dx.abs() >= d.threshold {
                    d.moved = true;
                    hide_overlay(&mut t.card);
                }
                if d.moved {
                    let nx = (d.x0 + dx).clamp(d.min_x, d.max_x);
                    t.strip.x = nx;
                    unsafe {
                        let _ = SetWindowPos(t.strip.hwnd, HWND_TOPMOST, nx, t.strip.y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
                    }
                }
            });
            LRESULT(0)
        }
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
            let dragged = with_tray(finish_drag).unwrap_or(false);
            unsafe {
                let _ = ReleaseCapture();
            }
            if !dragged {
                with_tray(|t| {
                    t.card_is_alert = false;
                    hide_overlay(&mut t.card);
                });
                toggle_panel(false);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            with_tray(finish_drag);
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

/// Ends a drag of the readout. Returns true when it was moved (then the spot is saved as the
/// custom position); false for a plain click.
fn finish_drag(t: &mut Tray) -> bool {
    let Some(d) = t.drag.take() else { return false };
    if !d.moved {
        return false;
    }
    let settings = shared().settings.locked().clone();
    if let Some(g) = chosen_taskbar(&settings) {
        let offset = offset_of(t.strip.x, g.bar.left, g.bar.right, t.strip.w);
        let mut st = shared().settings.locked();
        st.strip_pos = StripPos::Custom;
        st.strip_offset_permille = offset;
        st.save();
    }
    t.strip_sig.clear();
    update_strip(t);
    shared::repaint();
    true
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
                bar_hwnd: HWND::default(),
                last_bar: RECT::default(),
                follow_on: false,
                drag: None,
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
    let settings = shared().settings.locked().clone();
    for light in [false, true] {
        let t = if light { "light" } else { "dark" };
        let look = Look::build(&settings, light);
        save(&format!("popup_{t}_on.png"), &draw_popup(1.5, true, &look));
        save(&format!("popup_{t}_off.png"), &draw_popup(1.5, false, &look));
        save(&format!("badge_{t}.png"), &draw_badge(1.5, &look));
        let mut rows: Vec<CardRow> = devs.iter().map(|d| device_row(d, 20, &look)).collect();
        rows.push(CardRow { icon: CardIcon::Keycap(true), icon_color: 0, title: "Caps Lock".into(), lead: Some(("On".into(), look.c(look.pal.accent_text))), rest: " \u{00B7} typing in capitals".into() });
        save(&format!("card_{t}_all.png"), &draw_card(&rows, 1.5, true, &look));
        let mut items: Vec<StripItem> = devs.iter().map(|d| StripItem::Device { kind: d.kind, pct: d.battery.unwrap_or(0) }).collect();
        items.push(StripItem::Caps { on: true });
        save(&format!("strip_{t}.png"), &draw_strip(&items, 72, 1.5, 20, false, &look, true));
        save(&format!("strip_{t}_idle.png"), &draw_strip(&[StripItem::Idle, StripItem::Caps { on: false }], 72, 1.5, 20, false, &look, true));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_clock_sits_left_of_the_tray() {
        let x = place_strip(StripPos::NearTray, 0, 0, 1920, Some(1700), true, 100, 1.0);
        assert_eq!(x, 1700 - 100 - 6);
    }

    #[test]
    fn custom_ends_and_middle() {
        assert_eq!(place_strip(StripPos::Custom, 0, 100, 1100, None, true, 200, 1.0), 100);
        assert_eq!(place_strip(StripPos::Custom, 1000, 100, 1100, None, true, 200, 1.0), 900);
        assert_eq!(place_strip(StripPos::Custom, 500, 100, 1100, None, true, 200, 1.0), 500);
        assert_eq!(place_strip(StripPos::Custom, 9999, 100, 1100, None, true, 200, 1.0), 900, "offset is capped");
    }

    #[test]
    fn readout_never_leaves_the_taskbar() {
        for pos in StripPos::ALL {
            for off in [0u16, 500, 1000] {
                let x = place_strip(pos, off, -1920, 0, Some(-1910), false, 300, 2.0);
                assert!((-1920..=-300).contains(&x), "{pos:?} {off} -> {x}");
            }
        }
        // Readout wider than the taskbar: pinned to the left end.
        assert_eq!(place_strip(StripPos::NearTray, 0, 0, 100, None, true, 400, 1.0), 0);
    }

    #[test]
    fn offset_round_trip() {
        for off in [0u16, 1, 250, 500, 999, 1000] {
            let x = place_strip(StripPos::Custom, off, 0, 2560, None, true, 160, 1.5);
            let back = offset_of(x, 0, 2560, 160);
            assert!((i32::from(back) - i32::from(off)).abs() <= 1, "{off} -> {x} -> {back}");
        }
        assert_eq!(offset_of(-50, 0, 1000, 100), 0);
        assert_eq!(offset_of(5000, 0, 1000, 100), 1000);
        assert_eq!(offset_of(0, 0, 50, 100), 0, "no divide-by-zero when the readout is wider");
    }

    #[test]
    fn panel_fits_small_screens_in_auto_mode() {
        // 1366x768 at 100 %: work area ~ 1354 x 716.
        let (w, h, z) = fit_panel(440.0, 660.0, 1.0, 1354, 716, true, 1.0);
        assert!(h <= 716 && w <= 1354);
        assert!((z - 1.0).abs() < 1e-6, "660 fits in 716");
        let (_, h, z) = fit_panel(440.0, 660.0, 1.25, 1354, 700, true, 1.0);
        assert!(h <= 700);
        assert!(z < 1.0 && z >= 0.7);
    }

    #[test]
    fn panel_user_scale_is_clamped_and_cut_to_screen() {
        let (w, h, z) = fit_panel(440.0, 660.0, 1.0, 3000, 3000, false, 1.25);
        assert_eq!((w, h), (550, 825));
        assert!((z - 1.25).abs() < 1e-6);
        let (_, h, z) = fit_panel(440.0, 660.0, 1.0, 3000, 500, false, 5.0);
        assert_eq!(h, 500);
        assert!((z - 1.5).abs() < 1e-6);
    }

    #[test]
    fn overlays_fit_narrow_screens() {
        assert!((fit_overlay_scale(2.0, 300.0, 400) - 1.2).abs() < 1e-6);
        assert!((fit_overlay_scale(1.0, 300.0, 1920) - 1.0).abs() < 1e-6);
        assert!(fit_overlay_scale(1.0, 300.0, 0) >= 0.5);
    }
}
