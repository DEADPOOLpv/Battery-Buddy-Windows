//! The panel that opens from the taskbar readout. Three tabs, like the original:
//! - Devices: connected and disconnected devices with battery (last level remembered),
//!   plus the sound output picker, volume and Caps Lock status,
//! - General: battery warnings, Caps Lock popup/badge, start with Windows,
//! - Design: which screen's taskbar the readout sits on, where, and what it shows.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Galley, Layout,
    Margin, Rect, Response, Sense, Stroke, StrokeKind, Ui,
};

use crate::audio::{Audio, OutputDevice};
use crate::bluetooth::{BtDevice, DeviceKind};
use crate::settings::{self, Corner, PopupPos, Settings, StripPos};
use crate::shared::{self, shared};
use crate::tray::{self, ScreenChoice};

/// Test switches for screenshots: 1 = start on General, 2 = start on Design.
pub static START_TAB: AtomicU8 = AtomicU8::new(0);
/// Kept for the `--expand` switch; disconnected devices are listed by default now.
pub static EXPAND_PAIRED: AtomicBool = AtomicBool::new(true);

pub const PANEL_W: f32 = 440.0;
pub const PANEL_H: f32 = 620.0;

// Segoe Fluent Icons / Segoe MDL2 Assets code points
const IC_BLUETOOTH: char = '\u{E702}';
const IC_REFRESH: char = '\u{E72C}';
const IC_HEADPHONE: char = '\u{E7F6}';
const IC_SPEAKERS: char = '\u{E7F5}';
const IC_MOUSE: char = '\u{E962}';
const IC_KEYBOARD: char = '\u{E765}';
const IC_GAME: char = '\u{E7FC}';
const IC_PHONE: char = '\u{E8EA}';
const IC_MUTE: char = '\u{E74F}';
const IC_VOL1: char = '\u{E993}';
const IC_VOL2: char = '\u{E994}';
const IC_VOL3: char = '\u{E995}';
const IC_CHECK: char = '\u{E73E}';
const IC_CLOSE: char = '\u{E8BB}';
const IC_CHEVRON_RIGHT: char = '\u{E76C}';
const IC_CHEVRON_DOWN: char = '\u{E70D}';

#[derive(Clone, Copy)]
struct Pal {
    bg: Color32,
    card: Color32,
    card_border: Color32,
    tile: Color32,
    tile_off: Color32,
    hover: Color32,
    text: Color32,
    sub: Color32,
    accent: Color32,
    on_accent: Color32,
    track: Color32,
    frame: Color32,
    tab_active: Color32,
    batt: Color32,
    batt_off: Color32,
}

fn hex(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

impl Pal {
    fn new(light: bool) -> Self {
        if light {
            Pal {
                bg: hex(0xfbf8f0),
                card: hex(0xffffff),
                card_border: hex(0xe6dcc0),
                tile: hex(0xfbefc9),
                tile_off: hex(0xf1ead8),
                hover: hex(0xf5eedc),
                text: hex(0x1b1b1b),
                sub: hex(0x6b6250),
                accent: hex(tray::ACCENT_LIGHT),
                on_accent: Color32::WHITE,
                track: hex(0xe6dcc0),
                frame: hex(0xd8b45a),
                tab_active: hex(0xfbefc9),
                batt: hex(0x6b6250),
                batt_off: hex(0xb8ad8f),
            }
        } else {
            Pal {
                bg: hex(0x19140a),
                card: hex(0x252012),
                card_border: hex(0x3b321d),
                tile: hex(0x413515),
                tile_off: hex(0x302b1a),
                hover: hex(0x322a17),
                text: hex(0xf5f0e1),
                sub: hex(0xb8ad8f),
                accent: hex(tray::ACCENT_DARK),
                on_accent: hex(0x1c1300),
                track: hex(0x3b321d),
                frame: hex(0x9e883e),
                tab_active: hex(0x4b3c15),
                batt: hex(0xd6cba0),
                batt_off: hex(0x938664),
            }
        }
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Devices,
    General,
    Design,
}

pub struct PanelApp {
    screenshot: Option<PathBuf>,
    frames: u32,
    shot_sent: bool,
    start_hidden: bool,
    hwnd: isize,
    audio: Audio,
    outputs: Vec<OutputDevice>,
    default_out: Option<String>,
    volume: f32,
    muted: bool,
    last_vol_poll: Option<Instant>,
    last_list_poll: Option<Instant>,
    tab: Tab,
    autostart: bool,
    was_focused: bool,
    show_disconnected: bool,
    light: bool,
    pal: Pal,
    has_icons: bool,
    last_theme_check: Instant,
    screens: Vec<ScreenChoice>,
    screens_at: Option<Instant>,
}

fn load_fonts(ctx: &egui::Context) -> bool {
    let mut fonts = FontDefinitions::default();
    let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    let read = |f: &str| std::fs::read(format!("{dir}\\Fonts\\{f}")).ok();
    if let Some(b) = read("segoeui.ttf") {
        fonts.font_data.insert("segoe".into(), Arc::new(FontData::from_owned(b)));
        fonts.families.get_mut(&FontFamily::Proportional).unwrap().insert(0, "segoe".into());
    }
    let semibold = read("seguisb.ttf").or_else(|| read("segoeuib.ttf"));
    let mut sb_family = vec![];
    if let Some(b) = semibold {
        fonts.font_data.insert("segoe-sb".into(), Arc::new(FontData::from_owned(b)));
        sb_family.push("segoe-sb".to_string());
    }
    sb_family.extend(fonts.families[&FontFamily::Proportional].iter().cloned());
    fonts.families.insert(FontFamily::Name("semibold".into()), sb_family);
    let icons = read("SegoeIcons.ttf").or_else(|| read("segmdl2.ttf"));
    let has_icons = icons.is_some();
    let mut icon_family = vec![];
    if let Some(b) = icons {
        fonts.font_data.insert("icons".into(), Arc::new(FontData::from_owned(b)));
        icon_family.push("icons".to_string());
    }
    icon_family.extend(fonts.families[&FontFamily::Proportional].iter().cloned());
    fonts.families.insert(FontFamily::Name("icons".into()), icon_family);
    ctx.set_fonts(fonts);
    has_icons
}

fn regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}
fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

fn one_line(ui: &Ui, text: &str, font: FontId, color: Color32, max_w: f32) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat { font_id: font, color, ..Default::default() });
    job.wrap = TextWrapping { max_width: max_w.max(10.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    ui.fonts(|f| f.layout_job(job))
}

fn kind_icon(kind: DeviceKind) -> (char, &'static str) {
    match kind {
        DeviceKind::Headphones => (IC_HEADPHONE, "H"),
        DeviceKind::Speaker => (IC_SPEAKERS, "S"),
        DeviceKind::Mouse => (IC_MOUSE, "M"),
        DeviceKind::Keyboard => (IC_KEYBOARD, "K"),
        DeviceKind::Gamepad => (IC_GAME, "G"),
        DeviceKind::Phone => (IC_PHONE, "P"),
        DeviceKind::Other => (IC_BLUETOOTH, "B"),
    }
}

fn hide_panel(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    tray::park_panel(windows::Win32::Foundation::HWND(hwnd as *mut _));
}

/// Horizontal battery glyph with a level fill.
fn battery_glyph(ui: &Ui, rect: Rect, pct: Option<u8>, outline: Color32, fill: Color32) {
    let p = ui.painter();
    let body = Rect::from_min_max(rect.min, pos2(rect.right() - 3.0, rect.bottom()));
    p.rect_stroke(body, 3.5, Stroke::new(1.4_f32, outline), StrokeKind::Inside);
    let nub = Rect::from_min_size(pos2(body.right() + 0.5, body.center().y - 3.0), vec2(2.5, 6.0));
    p.rect_filled(nub, 1.0, outline);
    if let Some(v) = pct {
        let inner = body.shrink(3.0);
        let mut f = inner;
        f.set_width((inner.width() * v as f32 / 100.0).max(2.0));
        p.rect_filled(f, 1.5, fill);
    }
}

impl PanelApp {
    pub fn new(cc: &eframe::CreationContext<'_>, screenshot: Option<PathBuf>, show_at_start: bool) -> Self {
        let has_icons = load_fonts(&cc.egui_ctx);
        let _ = shared().ctx.set(cc.egui_ctx.clone());
        let mut hwnd = 0isize;
        {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(h) = cc.window_handle() {
                if let RawWindowHandle::Win32(w) = h.as_raw() {
                    hwnd = w.hwnd.get();
                }
            }
        }
        shared().panel_hwnd.store(hwnd, Ordering::SeqCst);
        if hwnd != 0 {
            unsafe {
                use windows::Win32::Foundation::HWND;
                use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
                let pref = DWMWCP_ROUND;
                let _ = DwmSetWindowAttribute(
                    HWND(hwnd as *mut _),
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    &pref as *const _ as *const _,
                    std::mem::size_of_val(&pref) as u32,
                );
            }
        }
        let light = settings::apps_light_theme();
        cc.egui_ctx.set_visuals(if light { egui::Visuals::light() } else { egui::Visuals::dark() });
        let mut app = Self {
            start_hidden: screenshot.is_none() && !show_at_start,
            screenshot,
            frames: 0,
            shot_sent: false,
            hwnd,
            audio: Audio::new(),
            outputs: Vec::new(),
            default_out: None,
            volume: 0.0,
            muted: false,
            last_vol_poll: None,
            last_list_poll: None,
            tab: match START_TAB.load(Ordering::SeqCst) {
                1 => Tab::General,
                2 => Tab::Design,
                _ => Tab::Devices,
            },
            autostart: settings::autostart_enabled(),
            was_focused: false,
            show_disconnected: EXPAND_PAIRED.load(Ordering::SeqCst),
            light,
            pal: Pal::new(light),
            has_icons,
            last_theme_check: Instant::now(),
            screens: Vec::new(),
            screens_at: None,
        };
        app.poll_audio(true);
        app
    }

    fn poll_audio(&mut self, force_list: bool) {
        let now = Instant::now();
        if force_list || self.last_list_poll.map_or(true, |t| now - t > Duration::from_secs(2)) {
            let (list, def) = self.audio.outputs();
            self.outputs = list;
            self.default_out = def;
            self.last_list_poll = Some(now);
        }
        if force_list || self.last_vol_poll.map_or(true, |t| now - t > Duration::from_millis(250)) {
            if let Some(id) = self.default_out.clone() {
                if let Some((v, m)) = self.audio.volume(&id) {
                    self.volume = v;
                    self.muted = m;
                }
            }
            self.last_vol_poll = Some(now);
        }
    }

    fn icon(&self, cp: char, fallback: &str) -> String {
        if self.has_icons { cp.to_string() } else { fallback.to_string() }
    }

    fn icon_button(&self, ui: &mut Ui, cp: char, fallback: &str, hint: &str) -> Response {
        let (rect, resp) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
        let pal = self.pal;
        if resp.hovered() {
            ui.painter().rect_filled(rect, 6.0, pal.hover);
        }
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, self.icon(cp, fallback), icon_font(14.0), pal.text);
        resp.on_hover_text(hint)
    }

    fn caption(&self, ui: &mut Ui, text: &str) {
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            ui.label(egui::RichText::new(text).font(semibold(11.0)).color(self.pal.text));
        });
        ui.add_space(6.0);
    }

    fn card_frame(&self) -> egui::Frame {
        egui::Frame::new()
            .fill(self.pal.card)
            .stroke(Stroke::new(1.0_f32, self.pal.card_border))
            .corner_radius(8)
            .inner_margin(Margin::symmetric(12, 10))
    }

    // ---------------------------------------------------------------- header + tabs

    fn header(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        let connected = shared().devices.lock().unwrap().iter().filter(|d| d.connected).count();
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.set_height(40.0);
            ui.add_space(14.0);
            // App tile: a battery with a green level.
            let (tile, _) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::hover());
            ui.painter().rect_filled(tile, 7.0, pal.tile);
            battery_glyph(ui, Rect::from_center_size(tile.center(), vec2(20.0, 11.0)), Some(70), pal.batt, hex(0x5fcf6b));
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.add_space(2.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(egui::RichText::new("Battery Buddy").font(semibold(15.5)).color(pal.text));
                let sub = match connected {
                    1 => "1 device connected".to_string(),
                    n => format!("{n} devices connected"),
                };
                ui.label(egui::RichText::new(sub).font(regular(12.0)).color(pal.text));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(12.0);
                if self.icon_button(ui, IC_CLOSE, "x", "Close").clicked() {
                    hide_panel(self.hwnd);
                }
                if self.icon_button(ui, IC_REFRESH, "R", "Refresh battery levels").clicked() {
                    shared::request_scan();
                    self.poll_audio(true);
                }
            });
        });
        ui.add_space(10.0);
        // Segmented tabs
        egui::Frame::new().inner_margin(Margin::symmetric(16, 0)).show(ui, |ui| {
            let w = ui.available_width();
            let (rect, _) = ui.allocate_exact_size(vec2(w, 34.0), Sense::hover());
            ui.painter().rect_filled(rect, 8.0, pal.card);
            ui.painter().rect_stroke(rect, 8.0, Stroke::new(1.0_f32, pal.card_border), StrokeKind::Inside);
            let tabs = [(Tab::Devices, "Devices"), (Tab::General, "General"), (Tab::Design, "Design")];
            let seg = (rect.width() - 6.0) / 3.0;
            for (i, (tab, label)) in tabs.iter().enumerate() {
                let r = Rect::from_min_size(pos2(rect.left() + 3.0 + seg * i as f32, rect.top() + 3.0), vec2(seg, rect.height() - 6.0));
                let resp = ui.interact(r, ui.id().with(("tab", i)), Sense::click());
                let active = self.tab == *tab;
                if active {
                    ui.painter().rect_filled(r, 6.0, pal.tab_active);
                    ui.painter().rect_stroke(r, 6.0, Stroke::new(1.0_f32, pal.accent), StrokeKind::Inside);
                } else if resp.hovered() {
                    ui.painter().rect_filled(r, 6.0, pal.hover);
                }
                ui.painter().text(r.center(), Align2::CENTER_CENTER, *label, regular(13.0), if active { pal.text } else { pal.text.gamma_multiply(0.85) });
                if resp.clicked() {
                    self.tab = *tab;
                    self.autostart = settings::autostart_enabled();
                }
            }
        });
        ui.add_space(4.0);
    }

    // ---------------------------------------------------------------- devices tab

    fn device_card(&self, ui: &mut Ui, d: &BtDevice) {
        let pal = self.pal;
        let low_level = shared().settings.lock().unwrap().low_battery_level;
        let w = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(vec2(w, 60.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, 8.0, pal.card);
        p.rect_stroke(rect, 8.0, Stroke::new(1.0_f32, pal.card_border), StrokeKind::Inside);
        let tile = Rect::from_min_size(pos2(rect.left() + 12.0, rect.center().y - 18.0), vec2(36.0, 36.0));
        p.rect_filled(tile, 8.0, if d.connected { pal.tile } else { pal.tile_off });
        let (cp, fb) = kind_icon(d.kind);
        p.text(tile.center(), Align2::CENTER_CENTER, self.icon(cp, fb), icon_font(17.0), if d.connected { pal.accent } else { pal.sub });

        let tx = tile.right() + 14.0;
        let name = one_line(ui, &d.name, regular(14.0), pal.text, rect.right() - tx - 110.0);
        p.galley(pos2(tx, rect.top() + 11.0), name, pal.text);
        let sub = if d.connected {
            format!("{} \u{00B7} {}", if d.charging { "Charging" } else { "Connected" }, d.link.label())
        } else {
            match d.last_level {
                Some(l) => format!("Disconnected \u{00B7} last level {l}%"),
                None => "Disconnected".to_string(),
            }
        };
        let sub = one_line(ui, &sub, regular(12.0), pal.sub, rect.right() - tx - 110.0);
        p.galley(pos2(tx, rect.top() + 32.0), sub, pal.sub);

        let level = if d.connected { d.battery } else { d.last_level };
        let batt = Rect::from_min_size(pos2(rect.right() - 92.0, rect.center().y - 7.5), vec2(30.0, 15.0));
        let (text, col, fill) = match (d.connected, level) {
            (true, Some(b)) => {
                let c = hex(tray::pct_color(b, low_level, self.light));
                let f = if b > 50 { hex(tray::level_color(b)) } else { c };
                (format!("{b}%"), c, f)
            }
            (false, Some(b)) => (format!("{b}%"), pal.batt_off, pal.batt_off),
            (_, None) => ("\u{2013}".to_string(), pal.sub, pal.sub),
        };
        battery_glyph(ui, batt, level, if d.connected { pal.batt } else { pal.batt_off }, fill);
        ui.painter().text(pos2(rect.right() - 12.0, rect.center().y), Align2::RIGHT_CENTER, text, semibold(15.0), col);
    }

    fn devices_section(&mut self, ui: &mut Ui) {
        let devices = shared().devices.lock().unwrap().clone();
        let connected: Vec<&BtDevice> = devices.iter().filter(|d| d.connected).collect();
        let disconnected: Vec<&BtDevice> = devices.iter().filter(|d| !d.connected).collect();
        let pal = self.pal;
        self.caption(ui, "CONNECTED");
        if connected.is_empty() {
            self.card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(egui::RichText::new("No devices connected").font(semibold(14.0)).color(pal.text));
                ui.label(
                    egui::RichText::new("Turn on your headphones, mouse or keyboard. Bluetooth devices and Razer wireless receivers show up here.")
                        .font(regular(12.0))
                        .color(pal.sub),
                );
                ui.add_space(4.0);
                if link(ui, pal, "Open Bluetooth settings").clicked() {
                    tray::open_uri("ms-settings:bluetooth");
                }
            });
        }
        for d in &connected {
            self.device_card(ui, d);
            ui.add_space(8.0);
        }
        if !disconnected.is_empty() {
            ui.add_space(4.0);
            let chevron = if self.show_disconnected { self.icon(IC_CHEVRON_DOWN, "v") } else { self.icon(IC_CHEVRON_RIGHT, ">") };
            let label = format!("Disconnected ({})", disconnected.len());
            let clicked = ui
                .horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.add_space(4.0);
                    let a = ui.add(egui::Label::new(egui::RichText::new(chevron).font(icon_font(9.0)).color(pal.text)).sense(Sense::click()));
                    let b = ui.add(egui::Label::new(egui::RichText::new(label).font(regular(13.0)).color(pal.text)).sense(Sense::click()));
                    a.clicked() || b.clicked()
                })
                .inner;
            if clicked {
                self.show_disconnected = !self.show_disconnected;
            }
            if self.show_disconnected {
                ui.add_space(8.0);
                for d in &disconnected {
                    self.device_card(ui, d);
                    ui.add_space(8.0);
                }
            }
        }
    }

    fn output_row(&mut self, ui: &mut Ui, dev: &OutputDevice, devices: &[BtDevice]) {
        let pal = self.pal;
        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(vec2(w, 38.0), Sense::click());
        let selected = self.default_out.as_deref() == Some(dev.id.as_str());
        let p = ui.painter();
        if selected {
            p.rect_filled(rect, 6.0, pal.tile_off);
            let bar = Rect::from_center_size(pos2(rect.left() + 2.5, rect.center().y), vec2(3.0, 16.0));
            p.rect_filled(bar, 2.0, pal.accent);
        } else if resp.hovered() {
            p.rect_filled(rect, 6.0, pal.hover);
        }
        let lower = dev.name.to_lowercase();
        let bt = devices.iter().find(|d| d.connected && lower.contains(&d.name.to_lowercase()));
        let headset = lower.contains("head") || lower.contains("buds") || lower.contains("hands-free") || bt.is_some_and(|d| d.kind == DeviceKind::Headphones);
        let glyph = if headset { IC_HEADPHONE } else { IC_SPEAKERS };
        p.text(pos2(rect.left() + 22.0, rect.center().y), Align2::CENTER_CENTER, self.icon(glyph, "~"), icon_font(15.0), if selected { pal.accent } else { pal.sub });
        let right = if bt.and_then(|d| d.battery).is_some() { 84.0 } else { 36.0 };
        let name = one_line(ui, &dev.name, regular(13.5), pal.text, rect.width() - 44.0 - right);
        let ny = rect.center().y - name.size().y / 2.0;
        p.galley(pos2(rect.left() + 42.0, ny), name, pal.text);
        if selected {
            p.text(pos2(rect.right() - 14.0, rect.center().y), Align2::RIGHT_CENTER, self.icon(IC_CHECK, "*"), icon_font(13.0), pal.accent);
        }
        if let Some(b) = bt.and_then(|d| d.battery) {
            p.text(pos2(rect.right() - 36.0, rect.center().y), Align2::RIGHT_CENTER, format!("{b}%"), regular(12.0), hex(tray::level_color(b)));
        }
        if resp.clicked() && !selected {
            if self.audio.set_default(&dev.id) {
                self.default_out = Some(dev.id.clone());
            }
            self.poll_audio(true);
        }
        resp.on_hover_text(&dev.name);
    }

    fn sound_section(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        self.caption(ui, "SOUND OUTPUT");
        let devices = shared().devices.lock().unwrap().clone();
        let outputs = self.outputs.clone();
        self.card_frame().inner_margin(Margin::same(6)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.0;
            if outputs.is_empty() {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new("No output devices found").font(regular(13.0)).color(pal.sub));
                });
                ui.add_space(6.0);
            }
            for dev in &outputs {
                self.output_row(ui, dev, &devices);
            }
            ui.add_space(4.0);
            let r = ui.available_rect_before_wrap();
            ui.painter().hline(r.x_range().shrink(6.0), r.top(), Stroke::new(1.0_f32, pal.card_border));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.set_height(36.0);
                let glyph = if self.muted || self.volume <= 0.001 {
                    IC_MUTE
                } else if self.volume < 0.34 {
                    IC_VOL1
                } else if self.volume < 0.67 {
                    IC_VOL2
                } else {
                    IC_VOL3
                };
                let hint = if self.muted { "Unmute" } else { "Mute" };
                if self.icon_button(ui, glyph, "V", hint).clicked() {
                    if let Some(id) = self.default_out.clone() {
                        self.muted = !self.muted;
                        self.audio.set_mute(&id, self.muted);
                    }
                }
                let mut v = (self.volume * 100.0).round();
                ui.spacing_mut().slider_width = ui.available_width() - 48.0;
                let vis = ui.visuals_mut();
                vis.selection.bg_fill = if self.muted { pal.sub } else { pal.accent };
                vis.widgets.inactive.bg_fill = pal.track;
                vis.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, pal.accent);
                vis.widgets.hovered.bg_fill = pal.accent;
                vis.widgets.active.bg_fill = pal.accent;
                let resp = ui.add_enabled(self.default_out.is_some(), egui::Slider::new(&mut v, 0.0..=100.0).show_value(false).trailing_fill(true));
                if resp.changed() {
                    if let Some(id) = self.default_out.clone() {
                        self.volume = v / 100.0;
                        self.muted = false;
                        self.audio.set_volume(&id, self.volume);
                        self.last_vol_poll = Some(Instant::now());
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(format!("{}", (self.volume * 100.0).round() as i32)).font(semibold(14.0)).color(pal.text));
                });
            });
            // Mouse wheel over the sound card changes the volume.
            let hovered = ui.rect_contains_pointer(ui.min_rect());
            let scroll = ui.input(|i| i.raw_scroll_delta.y);
            if hovered && scroll.abs() > 0.0 {
                if let Some(id) = self.default_out.clone() {
                    let step = if scroll > 0.0 { 0.02 } else { -0.02 };
                    self.volume = (self.volume + step).clamp(0.0, 1.0);
                    self.audio.set_volume(&id, self.volume);
                    self.last_vol_poll = Some(Instant::now());
                }
            }
        });
    }

    fn caps_section(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        let on = shared().caps_on.load(Ordering::SeqCst);
        self.caption(ui, "CAPS LOCK");
        let mut st = shared().settings.lock().unwrap().clone();
        let before = st.clone();
        self.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
                let p = ui.painter();
                if on {
                    p.rect_filled(rect, 8.0, pal.accent);
                    p.text(rect.center(), Align2::CENTER_CENTER, "A", semibold(20.0), pal.on_accent);
                } else {
                    p.rect_filled(rect, 8.0, pal.tile_off);
                    p.text(rect.center(), Align2::CENTER_CENTER, "a", semibold(19.0), pal.sub);
                }
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let title = if on { "Caps Lock is ON" } else { "Caps Lock is off" };
                    ui.label(egui::RichText::new(title).font(regular(14.0)).color(if on { pal.accent } else { pal.text }));
                    let sub = if on { "You're typing in capitals" } else { "Shown on the taskbar and on screen when it changes" };
                    ui.label(egui::RichText::new(sub).font(regular(12.0)).color(pal.sub));
                });
            });
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                if chip(ui, pal, "Taskbar light", st.caps_on_taskbar).clicked() {
                    st.caps_on_taskbar = !st.caps_on_taskbar;
                }
                if chip(ui, pal, "Popup", st.caps_popup).clicked() {
                    st.caps_popup = !st.caps_popup;
                }
                if chip(ui, pal, "Badge while on", st.caps_badge).clicked() {
                    st.caps_badge = !st.caps_badge;
                }
            });
        });
        if st != before {
            apply_settings(st, &before);
        }
    }

    fn footer(&self, ui: &mut Ui) {
        let last = *shared().last_scan.lock().unwrap();
        let secs = shared().settings.lock().unwrap().refresh_secs;
        let ago = match last {
            Some(t) => {
                let s = t.elapsed().as_secs();
                if s < 5 {
                    "just now".to_string()
                } else if s < 120 {
                    format!("{s} s ago")
                } else {
                    format!("{} min ago", s / 60)
                }
            }
            None => "checking…".to_string(),
        };
        ui.add_space(12.0);
        ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new(format!("Batteries updated {ago} \u{00B7} every {}", fmt_interval(secs))).font(regular(11.5)).color(self.pal.sub));
        });
        ui.add_space(10.0);
    }

    // ---------------------------------------------------------------- general tab

    fn general_tab(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        let mut st = shared().settings.lock().unwrap().clone();
        let before = st.clone();

        self.caption(ui, "BATTERY");
        self.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            toggle_row(ui, pal, "Warn when a battery is low", Some("A card pops up above the taskbar readout"), &mut st.low_battery_alert);
            if st.low_battery_alert {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Warn at").font(regular(13.0)).color(pal.text));
                    let mut lvl = st.low_battery_level as f32;
                    ui.spacing_mut().slider_width = ui.available_width() - 60.0;
                    let vis = ui.visuals_mut();
                    vis.selection.bg_fill = pal.accent;
                    vis.widgets.inactive.bg_fill = pal.track;
                    if ui.add(egui::Slider::new(&mut lvl, 5.0..=50.0).step_by(5.0).show_value(false).trailing_fill(true)).changed() {
                        st.low_battery_level = lvl as u8;
                    }
                    ui.label(egui::RichText::new(format!("{}%", st.low_battery_level)).font(semibold(13.0)).color(pal.text));
                });
                ui.add_space(4.0);
            }
            ui.label(egui::RichText::new("Check batteries every").font(regular(13.0)).color(pal.text));
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                for secs in [30u32, 60, 300, 900] {
                    if chip(ui, pal, &fmt_interval(secs), st.refresh_secs == secs).clicked() {
                        st.refresh_secs = secs;
                    }
                }
            });
        });

        self.caption(ui, "CAPS LOCK ON SCREEN");
        self.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            toggle_row(ui, pal, "Pop up on screen when it changes", None, &mut st.caps_popup);
            if st.caps_popup {
                toggle_row(ui, pal, "Also when it turns off", None, &mut st.caps_popup_when_off);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    ui.label(egui::RichText::new("Position").font(regular(13.0)).color(pal.text));
                    for p in PopupPos::ALL {
                        if chip(ui, pal, p.label(), st.popup_pos == p).clicked() {
                            st.popup_pos = p;
                        }
                    }
                });
                ui.add_space(4.0);
                if link(ui, pal, "Show me the popup").clicked() {
                    tray::preview_popup();
                }
                ui.add_space(4.0);
            }
            toggle_row(ui, pal, "Badge on screen while on", Some("A small \"A\" that stays in a corner"), &mut st.caps_badge);
            if st.caps_badge {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    for c in Corner::ALL {
                        if chip(ui, pal, c.label(), st.badge_corner == c).clicked() {
                            st.badge_corner = c;
                        }
                    }
                });
            }
        });

        self.caption(ui, "STARTUP");
        self.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let mut auto = self.autostart;
            toggle_row(ui, pal, "Start with Windows", None, &mut auto);
            if auto != self.autostart {
                settings::set_autostart(auto);
                self.autostart = settings::autostart_enabled();
            }
            ui.horizontal(|ui| {
                if link(ui, pal, "Sound settings").clicked() {
                    tray::open_uri("ms-settings:sound");
                }
                ui.add_space(12.0);
                if link(ui, pal, "Bluetooth settings").clicked() {
                    tray::open_uri("ms-settings:bluetooth");
                }
            });
            ui.add_space(8.0);
            let quit = ui.add(
                egui::Button::new(egui::RichText::new("Exit Battery Buddy").font(regular(13.0)).color(pal.text))
                    .fill(pal.tile_off)
                    .stroke(Stroke::new(1.0_f32, pal.card_border))
                    .corner_radius(6)
                    .min_size(vec2(ui.available_width(), 32.0)),
            );
            if quit.clicked() {
                tray::exit_app();
            }
        });
        ui.add_space(10.0);
        ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new(format!("Battery Buddy {}", env!("CARGO_PKG_VERSION"))).font(regular(11.5)).color(pal.sub));
        });
        ui.add_space(10.0);

        if st != before {
            apply_settings(st, &before);
        }
    }

    // ---------------------------------------------------------------- design tab

    fn design_tab(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        if self.screens_at.map_or(true, |t| t.elapsed() > Duration::from_secs(2)) {
            self.screens = tray::screen_choices();
            self.screens_at = Some(Instant::now());
        }
        let screens = self.screens.clone();
        let mut st = shared().settings.lock().unwrap().clone();
        let before = st.clone();

        self.caption(ui, "TASKBAR READOUT");
        self.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            toggle_row(ui, pal, "Show on the taskbar", Some("Device icon, battery and % \u{2014} click it to open this panel"), &mut st.taskbar_strip);
            if st.taskbar_strip {
                ui.add_space(4.0);
                ui.label(egui::RichText::new("Screen").font(regular(13.0)).color(pal.text));
                ui.add_space(4.0);
                let current = screens
                    .iter()
                    .position(|c| c.device == st.taskbar_monitor)
                    .or_else(|| screens.iter().position(|c| c.primary));
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    if screens.is_empty() {
                        ui.label(egui::RichText::new("No taskbar found").font(regular(12.0)).color(pal.sub));
                    }
                    for (i, c) in screens.iter().enumerate() {
                        if chip(ui, pal, &c.label, Some(i) == current).clicked() {
                            st.taskbar_monitor = c.device.clone();
                        }
                    }
                });
                ui.add_space(8.0);
                ui.label(egui::RichText::new("Position").font(regular(13.0)).color(pal.text));
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    for p in StripPos::ALL {
                        if chip(ui, pal, p.label(), st.strip_pos == p).clicked() {
                            st.strip_pos = p;
                        }
                    }
                });
                ui.add_space(6.0);
            }
        });

        self.caption(ui, "CAPS LOCK ON THE TASKBAR");
        self.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            toggle_row(ui, pal, "Caps Lock light", Some("An \"A\" key in the readout that lights up when on"), &mut st.caps_on_taskbar);
            if st.caps_on_taskbar {
                toggle_row(ui, pal, "Only while Caps Lock is on", None, &mut st.caps_taskbar_only_when_on);
            }
        });
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new("Tip: right-click the readout on the taskbar for quick switches, or start the app again to open this panel.")
                    .font(regular(11.5))
                    .color(pal.sub),
            );
        });
        ui.add_space(10.0);

        if st != before {
            apply_settings(st, &before);
        }
    }

    fn save_screenshot(&self, ctx: &egui::Context) {
        let Some(path) = &self.screenshot else { return };
        let images: Vec<Arc<egui::ColorImage>> = ctx.input(|i| {
            i.raw
                .events
                .iter()
                .filter_map(|e| if let egui::Event::Screenshot { image, .. } = e { Some(image.clone()) } else { None })
                .collect()
        });
        if let Some(img) = images.last() {
            let [w, h] = img.size;
            let mut bytes = Vec::with_capacity(w * h * 4);
            for c in &img.pixels {
                bytes.extend_from_slice(&c.to_srgba_unmultiplied());
            }
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(file) = std::fs::File::create(path) {
                let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
                enc.set_color(png::ColorType::Rgba);
                enc.set_depth(png::BitDepth::Eight);
                if let Ok(mut writer) = enc.write_header() {
                    let _ = writer.write_image_data(&bytes);
                }
            }
            std::process::exit(0);
        }
    }
}

fn fmt_interval(secs: u32) -> String {
    if secs < 60 { format!("{secs} s") } else { format!("{} min", secs / 60) }
}

fn apply_settings(new: Settings, old: &Settings) {
    let refresh_changed = new.refresh_secs != old.refresh_secs;
    new.save();
    *shared().settings.lock().unwrap() = new;
    shared::notify_tray();
    if refresh_changed {
        shared::request_scan();
    }
}

fn link(ui: &mut Ui, pal: Pal, text: &str) -> Response {
    let resp = ui.add(egui::Label::new(egui::RichText::new(text).font(regular(13.0)).color(pal.accent)).sense(Sense::click()));
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

fn chip(ui: &mut Ui, pal: Pal, text: &str, selected: bool) -> Response {
    let color = pal.text;
    let galley = one_line(ui, text, regular(12.5), color, 380.0);
    let size = galley.size() + vec2(22.0, 10.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter();
    let radius = CornerRadius::same((size.y / 2.0) as u8);
    if selected {
        p.rect_filled(rect, radius, pal.tab_active);
        p.rect_stroke(rect, radius, Stroke::new(1.0_f32, pal.accent), StrokeKind::Inside);
    } else {
        p.rect_filled(rect, radius, if resp.hovered() { pal.hover } else { pal.card });
        p.rect_stroke(rect, radius, Stroke::new(1.0_f32, pal.card_border), StrokeKind::Inside);
    }
    p.galley(rect.center() - galley.size() / 2.0, galley, color);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

fn toggle(ui: &mut Ui, pal: Pal, on: &mut bool) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(40.0, 20.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool(resp.id, *on);
    let p = ui.painter();
    let r = rect.height() / 2.0;
    if *on {
        p.rect_filled(rect, r, pal.accent);
    } else {
        p.rect_stroke(rect, r, Stroke::new(1.0_f32, pal.sub), StrokeKind::Inside);
    }
    let x = egui::lerp((rect.left() + r)..=(rect.right() - r), t);
    let knob = if *on { pal.on_accent } else { pal.sub };
    let kr = if resp.hovered() { r * 0.62 } else { r * 0.52 };
    p.circle_filled(pos2(x, rect.center().y), kr, knob);
    resp
}

fn toggle_row(ui: &mut Ui, pal: Pal, label: &str, sub: Option<&str>, on: &mut bool) {
    ui.horizontal(|ui| {
        ui.set_min_height(if sub.is_some() { 42.0 } else { 32.0 });
        ui.vertical(|ui| {
            ui.add_space(if sub.is_some() { 3.0 } else { 7.0 });
            ui.label(egui::RichText::new(label).font(regular(13.0)).color(pal.text));
            if let Some(s) = sub {
                ui.label(egui::RichText::new(s).font(regular(11.5)).color(pal.sub));
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            toggle(ui, pal, on);
        });
    });
}

impl eframe::App for PanelApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        self.pal.bg.to_normalized_gamma_f32()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.frames += 1;

        // Follow the Windows light/dark setting.
        if self.last_theme_check.elapsed() > Duration::from_secs(3) {
            self.last_theme_check = Instant::now();
            let light = settings::apps_light_theme();
            if light != self.light {
                self.light = light;
                self.pal = Pal::new(light);
                ctx.set_visuals(if light { egui::Visuals::light() } else { egui::Visuals::dark() });
                shared::notify_tray();
            }
        }

        if self.screenshot.is_none() {
            if self.start_hidden && self.frames == 2 {
                hide_panel(self.hwnd);
            }
            let focused = ctx.input(|i| i.viewport().focused).unwrap_or(false);
            if self.was_focused && !focused && shared().panel_visible.load(Ordering::SeqCst) {
                hide_panel(self.hwnd);
            }
            if focused && !self.was_focused {
                self.poll_audio(true);
            }
            self.was_focused = focused;
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                hide_panel(self.hwnd);
            }
        }

        self.poll_audio(false);

        let pal = self.pal;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(pal.bg).stroke(Stroke::new(1.0_f32, pal.frame)))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                self.header(ui);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    egui::Frame::new().inner_margin(Margin { left: 16, right: 16, top: 0, bottom: 0 }).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        match self.tab {
                            Tab::Devices => {
                                self.devices_section(ui);
                                self.sound_section(ui);
                                self.caps_section(ui);
                                self.footer(ui);
                            }
                            Tab::General => self.general_tab(ui),
                            Tab::Design => self.design_tab(ui),
                        }
                    });
                });
            });

        if self.screenshot.is_some() {
            ctx.request_repaint();
            if self.frames >= 120 && !self.shot_sent {
                self.shot_sent = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
            }
            self.save_screenshot(ctx);
        } else {
            ctx.request_repaint_after(Duration::from_millis(if shared().panel_visible.load(Ordering::SeqCst) { 300 } else { 5000 }));
        }
    }
}
