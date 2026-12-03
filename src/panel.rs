//! The panel that opens from the taskbar readout. Four tabs:
//! - Devices: connected and disconnected devices with battery (last level remembered),
//!   plus a compact output picker, volume and Caps Lock status,
//! - Sound: output and input devices with their levels, and the per-app mixer
//!   (volume, mute and output device for each app),
//! - General: battery warnings, Caps Lock popup/badge, start with Windows,
//! - Design: which screen's taskbar the readout sits on, where, and what it shows.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    pos2, vec2, Align, Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, Galley, Layout,
    Margin, Rect, Response, Sense, Stroke, StrokeKind, Ui,
};

use crate::shared::LockExt;
use crate::audio::{self, AppSession, Audio, Flow, OutputDevice};
use crate::bluetooth::{BtDevice, DeviceKind};
use crate::settings::{self, Corner, Opacity, PanelScale, PopupPos, PopupScale, Settings, StripPos};
use crate::theme::{Backdrop, Palette, Preset, Rgb, ThemeMode, ThemeSpec};
use crate::update::{self, UpdateStatus};
use crate::window_style;
use crate::shared::{self, shared};
use crate::tray::{self, ScreenChoice};

/// Test switches for screenshots: 1 = General, 2 = Design, 3 = Sound.
pub static START_TAB: AtomicU8 = AtomicU8::new(0);
/// Kept for the `--expand` switch; disconnected devices are listed by default now.
pub static EXPAND_PAIRED: AtomicBool = AtomicBool::new(true);

pub const PANEL_W: f32 = 440.0;
pub const PANEL_H: f32 = 660.0;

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
const IC_CHEVRON_UP: char = '\u{E70E}';
const IC_MIC: char = '\u{E720}';
const IC_MIC_OFF: char = '\u{EC54}';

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
    accent_text: Color32,
    on_accent: Color32,
    track: Color32,
    frame: Color32,
    tab_active: Color32,
    batt: Color32,
    batt_off: Color32,
    /// 1.0 for rounded corners, smaller for squarer ones.
    round: f32,
}

fn hex(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

fn c32(c: Rgb) -> Color32 {
    Color32::from_rgb(c.r(), c.g(), c.b())
}

fn c32a(c: Rgb, alpha: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (alpha.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// Everything the panel's colours depend on; the palette is rebuilt only when this changes.
#[derive(Clone, Copy, PartialEq, Debug)]
struct LookKey {
    accent: Rgb,
    tint: bool,
    light: bool,
    backdrop: Backdrop,
    opacity: u16,
    rounded: bool,
}

impl LookKey {
    fn of(s: &Settings, windows_light: bool) -> Self {
        LookKey {
            accent: s.accent,
            tint: s.tint,
            light: s.theme_mode.is_light(windows_light),
            backdrop: s.backdrop,
            opacity: s.opacity.get(),
            rounded: s.rounded,
        }
    }
}

impl Pal {
    fn new(k: LookKey) -> Self {
        let p = Palette::new(ThemeSpec { accent: k.accent, light: k.light, tint: k.tint });
        let op = k.opacity.min(100) as u8;
        let wa = k.backdrop.window_alpha(op);
        let ca = k.backdrop.card_alpha(op);
        Pal {
            bg: c32a(p.bg, wa),
            card: c32a(p.card, ca),
            card_border: c32(p.card_border),
            tile: c32a(p.tile, ca.max(0.8)),
            tile_off: c32a(p.tile_off, ca),
            hover: c32a(p.hover, ca.max(0.7)),
            text: c32(p.text),
            sub: c32(p.sub),
            accent: c32(p.accent),
            accent_text: c32(p.accent_text),
            on_accent: c32(p.on_accent),
            track: c32(p.track),
            frame: c32(p.frame),
            tab_active: c32a(p.tab_active, ca.max(0.8)),
            batt: c32(p.batt),
            batt_off: c32(p.batt_off),
            round: if k.rounded { 1.0 } else { 0.3 },
        }
    }

    /// A corner radius scaled for the rounded/square setting.
    fn r(&self, v: f32) -> f32 {
        (v * self.round).round()
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Devices,
    Sound,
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
    inputs: Vec<OutputDevice>,
    default_in: Option<String>,
    in_volume: f32,
    in_muted: bool,
    apps: Vec<AppSession>,
    last_apps_poll: Option<Instant>,
    app_icons: HashMap<String, Option<egui::TextureHandle>>,
    expanded_app: Option<String>,
    out_picker_open: bool,
    can_route: bool,
    last_vol_poll: Option<Instant>,
    last_list_poll: Option<Instant>,
    tab: Tab,
    autostart: bool,
    was_focused: bool,
    show_disconnected: bool,
    light: bool,
    pal: Pal,
    look_key: LookKey,
    windows_light: bool,
    /// (backdrop, rounded, dark) last applied to the window.
    styled: Option<(Backdrop, bool, bool)>,
    blur_ok: bool,
    hex_edit: String,
    hex_error: bool,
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
        if let Some(family) = fonts.families.get_mut(&FontFamily::Proportional) {
            family.insert(0, "segoe".into());
        }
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
        let windows_light = settings::apps_light_theme();
        let look_key = LookKey::of(&shared().settings.locked(), windows_light);
        let light = look_key.light;
        cc.egui_ctx.set_visuals(if light { egui::Visuals::light() } else { egui::Visuals::dark() });
        if screenshot.is_some() {
            // Pictures use the chosen size (auto mode draws at 100 %).
            let s = shared().settings.locked().clone();
            shared::set_panel_zoom(if s.panel_scale_auto { 1.0 } else { s.panel_scale.factor() });
        }
        cc.egui_ctx.set_zoom_factor(shared::panel_zoom());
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
            inputs: Vec::new(),
            default_in: None,
            in_volume: 0.0,
            in_muted: false,
            apps: Vec::new(),
            last_apps_poll: None,
            app_icons: HashMap::new(),
            expanded_app: None,
            out_picker_open: false,
            can_route: false,
            last_vol_poll: None,
            last_list_poll: None,
            tab: match START_TAB.load(Ordering::SeqCst) {
                1 => Tab::General,
                2 => Tab::Design,
                3 => Tab::Sound,
                _ => Tab::Devices,
            },
            autostart: settings::autostart_enabled(),
            was_focused: false,
            show_disconnected: EXPAND_PAIRED.load(Ordering::SeqCst),
            light,
            pal: Pal::new(look_key),
            look_key,
            windows_light,
            styled: None,
            blur_ok: true,
            hex_edit: look_key.accent.to_hex(),
            hex_error: false,
            has_icons,
            last_theme_check: Instant::now(),
            screens: Vec::new(),
            screens_at: None,
        };
        app.can_route = app.audio.can_route_apps();
        app.poll_audio(true);
        app
    }

    fn poll_audio(&mut self, force_list: bool) {
        let now = Instant::now();
        let sound_tab = self.tab == Tab::Sound;
        if force_list || self.last_list_poll.map_or(true, |t| now - t > Duration::from_secs(2)) {
            let (list, def) = self.audio.devices(Flow::Output);
            self.outputs = list;
            self.default_out = def;
            let (list, def) = self.audio.devices(Flow::Input);
            self.inputs = list;
            self.default_in = def;
            self.last_list_poll = Some(now);
        }
        if force_list || self.last_vol_poll.map_or(true, |t| now - t > Duration::from_millis(250)) {
            if let Some(id) = self.default_out.clone() {
                if let Some((v, m)) = self.audio.level(Flow::Output, &id) {
                    self.volume = v;
                    self.muted = m;
                }
            }
            if sound_tab {
                if let Some(id) = self.default_in.clone() {
                    if let Some((v, m)) = self.audio.level(Flow::Input, &id) {
                        self.in_volume = v;
                        self.in_muted = m;
                    }
                }
            }
            self.last_vol_poll = Some(now);
        }
        if sound_tab && (force_list || self.last_apps_poll.map_or(true, |t| now - t > Duration::from_millis(1000))) {
            self.apps = self.audio.sessions();
            self.last_apps_poll = Some(now);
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
            .corner_radius(self.pal.r(8.0))
            .inner_margin(Margin::symmetric(12, 10))
    }

    // ---------------------------------------------------------------- header + tabs

    fn header(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        let connected = shared().devices.locked().iter().filter(|d| d.connected).count();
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
            ui.painter().rect_filled(rect, pal.r(8.0), pal.card);
            ui.painter().rect_stroke(rect, pal.r(8.0), Stroke::new(1.0_f32, pal.card_border), StrokeKind::Inside);
            let tabs = [(Tab::Devices, "Devices"), (Tab::Sound, "Sound"), (Tab::General, "General"), (Tab::Design, "Design")];
            let seg = (rect.width() - 6.0) / tabs.len() as f32;
            for (i, (tab, label)) in tabs.iter().enumerate() {
                let r = Rect::from_min_size(pos2(rect.left() + 3.0 + seg * i as f32, rect.top() + 3.0), vec2(seg, rect.height() - 6.0));
                let resp = ui.interact(r, ui.id().with(("tab", i)), Sense::click());
                let active = self.tab == *tab;
                if active {
                    ui.painter().rect_filled(r, pal.r(6.0), pal.tab_active);
                    ui.painter().rect_stroke(r, pal.r(6.0), Stroke::new(1.0_f32, pal.accent), StrokeKind::Inside);
                } else if resp.hovered() {
                    ui.painter().rect_filled(r, 6.0, pal.hover);
                }
                ui.painter().text(r.center(), Align2::CENTER_CENTER, *label, regular(13.0), if active { pal.text } else { pal.text.gamma_multiply(0.85) });
                if resp.clicked() && self.tab != *tab {
                    self.tab = *tab;
                    self.autostart = settings::autostart_enabled();
                    self.poll_audio(true);
                }
            }
        });
        ui.add_space(4.0);
    }

    // ---------------------------------------------------------------- devices tab

    fn device_card(&self, ui: &mut Ui, d: &BtDevice) {
        let pal = self.pal;
        let low_level = shared().settings.locked().low_battery_level;
        let w = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(vec2(w, 60.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, pal.r(8.0), pal.card);
        p.rect_stroke(rect, pal.r(8.0), Stroke::new(1.0_f32, pal.card_border), StrokeKind::Inside);
        let tile = Rect::from_min_size(pos2(rect.left() + 12.0, rect.center().y - 18.0), vec2(36.0, 36.0));
        p.rect_filled(tile, pal.r(8.0), if d.connected { pal.tile } else { pal.tile_off });
        let (cp, fb) = kind_icon(d.kind);
        p.text(tile.center(), Align2::CENTER_CENTER, self.icon(cp, fb), icon_font(17.0), if d.connected { pal.accent_text } else { pal.sub });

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
                let c = hex(tray::pct_color(b, low_level, self.look_key.light));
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
        let devices = shared().devices.locked().clone();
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

    // ---------------------------------------------------------------- sound (shared pieces)

    fn connected_bt(dev: &OutputDevice, devices: &[BtDevice]) -> Option<BtDevice> {
        let lower = dev.name.to_lowercase();
        devices.iter().find(|d| d.connected && !d.name.is_empty() && lower.contains(&d.name.to_lowercase())).cloned()
    }

    fn output_glyph(dev: &OutputDevice, devices: &[BtDevice]) -> char {
        let lower = dev.name.to_lowercase();
        let bt = Self::connected_bt(dev, devices);
        let headset = lower.contains("head") || lower.contains("buds") || lower.contains("hands-free") || bt.is_some_and(|d| d.kind == DeviceKind::Headphones);
        if headset { IC_HEADPHONE } else { IC_SPEAKERS }
    }

    fn vol_glyph(muted: bool, v: f32) -> char {
        if muted || v <= 0.001 {
            IC_MUTE
        } else if v < 0.34 {
            IC_VOL1
        } else if v < 0.67 {
            IC_VOL2
        } else {
            IC_VOL3
        }
    }

    /// One selectable device row. Returns true when a device that isn't selected was clicked.
    fn device_row(&self, ui: &mut Ui, label: &str, hover: &str, selected: bool, glyph: char, battery: Option<u8>) -> bool {
        let pal = self.pal;
        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(vec2(w, 36.0), Sense::click());
        let p = ui.painter();
        if selected {
            p.rect_filled(rect, 6.0, pal.tile_off);
            let bar = Rect::from_center_size(pos2(rect.left() + 2.5, rect.center().y), vec2(3.0, 16.0));
            p.rect_filled(bar, 2.0, pal.accent);
        } else if resp.hovered() {
            p.rect_filled(rect, 6.0, pal.hover);
        }
        p.text(pos2(rect.left() + 22.0, rect.center().y), Align2::CENTER_CENTER, self.icon(glyph, "~"), icon_font(15.0), if selected { pal.accent_text } else { pal.sub });
        let right = if battery.is_some() { 84.0 } else { 36.0 };
        let name = one_line(ui, label, regular(13.5), pal.text, rect.width() - 44.0 - right);
        let ny = rect.center().y - name.size().y / 2.0;
        p.galley(pos2(rect.left() + 42.0, ny), name, pal.text);
        if selected {
            p.text(pos2(rect.right() - 14.0, rect.center().y), Align2::RIGHT_CENTER, self.icon(IC_CHECK, "*"), icon_font(13.0), pal.accent_text);
        }
        if let Some(b) = battery {
            p.text(pos2(rect.right() - 36.0, rect.center().y), Align2::RIGHT_CENTER, format!("{b}%"), regular(12.0), hex(tray::level_color(b)));
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let clicked = resp.clicked() && !selected;
        resp.on_hover_text(hover);
        clicked
    }

    /// Mute button, slider and number. Returns (mute clicked, new level 0..1).
    /// The mouse wheel never changes the level (it scrolls the panel instead).
    fn level_row(&self, ui: &mut Ui, glyph: char, hint: &str, muted: bool, value: f32, enabled: bool) -> (bool, Option<f32>) {
        let pal = self.pal;
        let mut toggled = false;
        let mut new_value = None;
        ui.horizontal(|ui| {
            ui.set_height(34.0);
            if self.icon_button(ui, glyph, "V", hint).clicked() && enabled {
                toggled = true;
            }
            let mut v = (value * 100.0).round();
            ui.spacing_mut().slider_width = (ui.available_width() - 48.0).max(40.0);
            let vis = ui.visuals_mut();
            vis.selection.bg_fill = if muted { pal.sub } else { pal.accent };
            vis.widgets.inactive.bg_fill = pal.track;
            vis.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, pal.accent);
            vis.widgets.hovered.bg_fill = pal.accent;
            vis.widgets.active.bg_fill = pal.accent;
            let resp = ui.add_enabled(enabled, egui::Slider::new(&mut v, 0.0..=100.0).show_value(false).trailing_fill(true));
            if resp.changed() {
                new_value = Some(v / 100.0);
            }
            let shown = new_value.unwrap_or(value);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(6.0);
                ui.label(egui::RichText::new(format!("{}", (shown * 100.0).round() as i32)).font(semibold(14.0)).color(if muted { pal.sub } else { pal.text }));
            });
        });
        (toggled, new_value)
    }

    fn separator(&self, ui: &mut Ui) {
        ui.add_space(4.0);
        let r = ui.available_rect_before_wrap();
        ui.painter().hline(r.x_range().shrink(6.0), r.top(), Stroke::new(1.0_f32, self.pal.card_border));
        ui.add_space(6.0);
    }

    fn pick_default(&mut self, id: &str) {
        self.audio.set_default(id);
        self.poll_audio(true);
    }

    fn master_row(&mut self, ui: &mut Ui) {
        let hint = if self.muted { "Unmute" } else { "Mute" };
        let (toggle, v) = self.level_row(ui, Self::vol_glyph(self.muted, self.volume), hint, self.muted, self.volume, self.default_out.is_some());
        if let Some(id) = self.default_out.clone() {
            if toggle {
                self.muted = !self.muted;
                self.audio.set_device_mute(Flow::Output, &id, self.muted);
            }
            if let Some(v) = v {
                self.volume = v;
                self.muted = false;
                self.audio.set_level(Flow::Output, &id, v);
                self.last_vol_poll = Some(Instant::now());
            }
        }
    }

    // ---------------------------------------------------------------- devices tab: compact sound card

    fn sound_section(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        self.caption(ui, "SOUND");
        let devices = shared().devices.locked().clone();
        let outputs = self.outputs.clone();
        let current = outputs.iter().find(|o| Some(&o.id) == self.default_out.as_ref()).cloned();
        self.card_frame().inner_margin(Margin::same(6)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.0;
            // Current output; click to choose another.
            let w = ui.available_width();
            let (rect, resp) = ui.allocate_exact_size(vec2(w, 46.0), Sense::click());
            let p = ui.painter();
            if resp.hovered() || self.out_picker_open {
                p.rect_filled(rect, 6.0, pal.hover);
            }
            let glyph = current.as_ref().map_or(IC_SPEAKERS, |c| Self::output_glyph(c, &devices));
            p.text(pos2(rect.left() + 22.0, rect.center().y), Align2::CENTER_CENTER, self.icon(glyph, "~"), icon_font(16.0), pal.accent_text);
            p.text(pos2(rect.left() + 42.0, rect.top() + 7.0), Align2::LEFT_TOP, "Output", regular(11.5), pal.sub);
            let name = current.as_ref().map_or("No output device".to_string(), |c| c.name.clone());
            let g = one_line(ui, &name, regular(13.5), pal.text, rect.width() - 80.0);
            p.galley(pos2(rect.left() + 42.0, rect.top() + 23.0), g, pal.text);
            let chev = if self.out_picker_open { IC_CHEVRON_UP } else { IC_CHEVRON_DOWN };
            p.text(pos2(rect.right() - 16.0, rect.center().y), Align2::RIGHT_CENTER, self.icon(chev, "v"), icon_font(11.0), pal.text);
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() {
                self.out_picker_open = !self.out_picker_open;
            }
            if self.out_picker_open {
                ui.add_space(2.0);
                if outputs.is_empty() {
                    ui.label(egui::RichText::new("   No output devices found").font(regular(13.0)).color(pal.sub));
                }
                for dev in &outputs {
                    let selected = self.default_out.as_deref() == Some(dev.id.as_str());
                    let batt = Self::connected_bt(dev, &devices).and_then(|d| d.battery);
                    if self.device_row(ui, &dev.name, &dev.name, selected, Self::output_glyph(dev, &devices), batt) {
                        self.pick_default(&dev.id);
                        self.out_picker_open = false;
                    }
                }
            }
            self.separator(ui);
            self.master_row(ui);
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                if link(ui, pal, "Mixer, inputs and app sound \u{203A}").clicked() {
                    self.tab = Tab::Sound;
                    self.poll_audio(true);
                }
            });
            ui.add_space(4.0);
        });
    }

    // ---------------------------------------------------------------- sound tab

    fn app_texture(&mut self, ctx: &egui::Context, app: &AppSession) -> Option<egui::TextureHandle> {
        if let Some(t) = self.app_icons.get(&app.key) {
            return t.clone();
        }
        let tex = app.exe.as_deref().and_then(|exe| audio::app_icon(exe, 48)).map(|(w, h, px)| {
            ctx.load_texture(format!("app-icon-{}", app.key), egui::ColorImage::from_rgba_unmultiplied([w, h], &px), egui::TextureOptions::LINEAR)
        });
        self.app_icons.insert(app.key.clone(), tex.clone());
        tex
    }

    fn device_name(&self, id: &str) -> Option<String> {
        self.outputs.iter().find(|o| o.id == id).map(|o| o.name.clone())
    }

    fn app_row(&mut self, ui: &mut Ui, app: &AppSession, devices: &[BtDevice]) {
        let pal = self.pal;
        let tex = self.app_texture(ui.ctx(), app);
        let expanded = self.expanded_app.as_deref() == Some(app.key.as_str());
        let w = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(vec2(w, 40.0), Sense::hover());
        let icon_rect = Rect::from_min_size(pos2(rect.left() + 8.0, rect.center().y - 14.0), vec2(28.0, 28.0));
        match &tex {
            Some(t) => {
                ui.painter().image(t.id(), icon_rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
            None => {
                ui.painter().rect_filled(icon_rect, 7.0, pal.tile);
                if app.system {
                    ui.painter().text(icon_rect.center(), Align2::CENTER_CENTER, self.icon(IC_SPEAKERS, "S"), icon_font(14.0), pal.accent_text);
                } else {
                    let letter: String = app.name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
                    ui.painter().text(icon_rect.center(), Align2::CENTER_CENTER, letter, semibold(15.0), pal.accent_text);
                }
            }
        }

        // Output chooser chip on the right (not for system sounds).
        let routable = self.can_route && !app.system;
        let mut chip_w = 0.0;
        if routable {
            let label = match &app.routed_to {
                Some(id) => self.device_name(id).unwrap_or_else(|| "Unavailable device".into()),
                None => "Default output".into(),
            };
            let g = one_line(ui, &label, regular(12.0), pal.text, 132.0);
            chip_w = g.size().x + 34.0;
            let chip = Rect::from_min_size(pos2(rect.right() - chip_w - 4.0, rect.center().y - 13.0), vec2(chip_w, 26.0));
            let resp = ui.interact(chip, ui.id().with(("route", &app.key)), Sense::click());
            let radius = pal.r(13.0);
            let active = expanded || app.routed_to.is_some();
            ui.painter().rect_filled(chip, radius, if expanded { pal.tab_active } else if resp.hovered() { pal.hover } else { pal.card });
            ui.painter().rect_stroke(chip, radius, Stroke::new(1.0_f32, if active { pal.accent } else { pal.card_border }), StrokeKind::Inside);
            ui.painter().galley(pos2(chip.left() + 11.0, chip.center().y - g.size().y / 2.0), g, pal.text);
            let chev = if expanded { IC_CHEVRON_UP } else { IC_CHEVRON_DOWN };
            ui.painter().text(pos2(chip.right() - 10.0, chip.center().y), Align2::RIGHT_CENTER, self.icon(chev, "v"), icon_font(9.0), pal.text);
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.on_hover_text("Choose which output this app plays on").clicked() {
                self.expanded_app = if expanded { None } else { Some(app.key.clone()) };
            }
        }

        let tx = icon_rect.right() + 10.0;
        let avail = rect.right() - tx - chip_w - 12.0;
        let name = one_line(ui, &app.name, semibold(13.5), pal.text, avail);
        ui.painter().galley(pos2(tx, rect.top() + 3.0), name, pal.text);
        let (state, col) = if app.muted {
            ("Muted", pal.sub)
        } else if app.playing {
            ("Playing", pal.accent_text)
        } else {
            ("Quiet", pal.sub)
        };
        if app.playing && !app.muted {
            ui.painter().circle_filled(pos2(tx + 3.0, rect.top() + 29.0), 3.0, pal.accent);
            ui.painter().text(pos2(tx + 10.0, rect.top() + 29.0), Align2::LEFT_CENTER, state, regular(11.5), col);
        } else {
            ui.painter().text(pos2(tx, rect.top() + 29.0), Align2::LEFT_CENTER, state, regular(11.5), col);
        }

        let hint = if app.muted { "Unmute this app" } else { "Mute this app" };
        let (toggle, v) = ui.push_id(("level", &app.key), |ui| self.level_row(ui, Self::vol_glyph(app.muted, app.volume), hint, app.muted, app.volume, true)).inner;
        if toggle {
            self.audio.set_app_mute(&app.key, !app.muted);
            self.last_apps_poll = None;
        }
        if let Some(v) = v {
            self.audio.set_app_volume(&app.key, v);
            if let Some(a) = self.apps.iter_mut().find(|a| a.key == app.key) {
                a.volume = v;
                a.muted = false;
            }
            self.last_apps_poll = Some(Instant::now());
        }

        if expanded && routable {
            let outputs = self.outputs.clone();
            let default_name = self.default_out.as_deref().and_then(|id| self.device_name(id)).unwrap_or_else(|| "none".into());
            egui::Frame::new().inner_margin(Margin { left: 30, right: 0, top: 2, bottom: 4 }).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let follow = format!("Default output ({default_name})");
                if self.device_row(ui, &follow, "Follow the Windows default output", app.routed_to.is_none(), IC_SPEAKERS, None) {
                    self.audio.route_app(&app.pids, None);
                    self.expanded_app = None;
                    self.last_apps_poll = None;
                }
                for dev in &outputs {
                    let selected = app.routed_to.as_deref() == Some(dev.id.as_str());
                    let batt = Self::connected_bt(dev, devices).and_then(|d| d.battery);
                    if self.device_row(ui, &dev.name, &dev.name, selected, Self::output_glyph(dev, devices), batt) {
                        self.audio.route_app(&app.pids, Some(&dev.id));
                        self.expanded_app = None;
                        self.last_apps_poll = None;
                    }
                }
            });
        }
    }

    fn sound_tab(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        let devices = shared().devices.locked().clone();

        // Outputs
        self.caption(ui, "OUTPUT DEVICE");
        let outputs = self.outputs.clone();
        self.card_frame().inner_margin(Margin::same(6)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.0;
            if outputs.is_empty() {
                ui.label(egui::RichText::new("   No output devices found").font(regular(13.0)).color(pal.sub));
            }
            for dev in &outputs {
                let selected = self.default_out.as_deref() == Some(dev.id.as_str());
                let batt = Self::connected_bt(dev, &devices).and_then(|d| d.battery);
                if self.device_row(ui, &dev.name, &dev.name, selected, Self::output_glyph(dev, &devices), batt) {
                    self.pick_default(&dev.id);
                }
            }
            self.separator(ui);
            self.master_row(ui);
        });

        // Inputs
        self.caption(ui, "INPUT DEVICE");
        let inputs = self.inputs.clone();
        self.card_frame().inner_margin(Margin::same(6)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.0;
            if inputs.is_empty() {
                ui.label(egui::RichText::new("   No microphones found").font(regular(13.0)).color(pal.sub));
            }
            for dev in &inputs {
                let selected = self.default_in.as_deref() == Some(dev.id.as_str());
                if self.device_row(ui, &dev.name, &dev.name, selected, IC_MIC, None) {
                    self.pick_default(&dev.id);
                }
            }
            self.separator(ui);
            let glyph = if self.in_muted { IC_MIC_OFF } else { IC_MIC };
            let hint = if self.in_muted { "Turn the microphone back on" } else { "Mute the microphone" };
            let (toggle, v) = ui.push_id("mic-level", |ui| self.level_row(ui, glyph, hint, self.in_muted, self.in_volume, self.default_in.is_some())).inner;
            if let Some(id) = self.default_in.clone() {
                if toggle {
                    self.in_muted = !self.in_muted;
                    self.audio.set_device_mute(Flow::Input, &id, self.in_muted);
                }
                if let Some(v) = v {
                    self.in_volume = v;
                    self.in_muted = false;
                    self.audio.set_level(Flow::Input, &id, v);
                    self.last_vol_poll = Some(Instant::now());
                }
            }
        });

        // Per-app mixer
        self.caption(ui, "APP MIXER");
        let apps = self.apps.clone();
        self.card_frame().inner_margin(Margin::same(6)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.0;
            if apps.is_empty() {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("No apps are using sound").font(semibold(13.5)).color(pal.text));
                        ui.label(egui::RichText::new("Apps show up here once they play something.").font(regular(12.0)).color(pal.sub));
                    });
                });
                ui.add_space(6.0);
            }
            for (i, app) in apps.iter().enumerate() {
                if i > 0 {
                    self.separator(ui);
                }
                self.app_row(ui, app, &devices);
            }
        });
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.add_space(4.0);
            let note = if self.can_route {
                "Some apps switch output only after you pause and play again."
            } else {
                "This version of Windows doesn't let apps use their own output device."
            };
            ui.label(egui::RichText::new(note).font(regular(11.5)).color(pal.sub));
        });
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            if link(ui, pal, "Windows volume mixer").clicked() {
                tray::open_uri("ms-settings:apps-volume");
            }
            ui.add_space(12.0);
            if link(ui, pal, "Sound settings").clicked() {
                tray::open_uri("ms-settings:sound");
            }
        });
        ui.add_space(10.0);
    }

    fn caps_section(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        let on = shared().caps_on.load(Ordering::SeqCst);
        self.caption(ui, "CAPS LOCK");
        let mut st = shared().settings.locked().clone();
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
                    ui.label(egui::RichText::new(title).font(regular(14.0)).color(if on { pal.accent_text } else { pal.text }));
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
        let last = *shared().last_scan.locked();
        let secs = shared().settings.locked().refresh_secs;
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
        let mut st = shared().settings.locked().clone();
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

        self.updates_card(ui, &mut st);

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
            ui.label(egui::RichText::new(format!("Battery Buddy {}", update::CURRENT)).font(regular(11.5)).color(pal.sub));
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
        let mut st = shared().settings.locked().clone();
        let before = st.clone();

        // ------------------------------------------------ colour theme
        self.caption(ui, "THEME");
        self.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(egui::RichText::new("Mode").font(regular(13.0)).color(pal.text));
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                for m in ThemeMode::ALL {
                    if chip(ui, pal, m.label(), st.theme_mode == m).clicked() {
                        st.theme_mode = m;
                    }
                }
            });
            ui.add_space(10.0);
            ui.label(egui::RichText::new("Colour").font(regular(13.0)).color(pal.text));
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 6.0);
                for p in Preset::ALL {
                    if swatch(ui, pal, c32(p.color()), st.accent == p.color()).on_hover_text(p.label()).clicked() {
                        st.accent = p.color();
                    }
                }
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Custom").font(regular(13.0)).color(pal.text));
                ui.add_space(6.0);
                let mut rgb = [st.accent.r(), st.accent.g(), st.accent.b()];
                if egui::widgets::color_picker::color_edit_button_srgb(ui, &mut rgb).on_hover_text("Pick any colour").changed() {
                    st.accent = Rgb::new(rgb[0], rgb[1], rgb[2]);
                }
                ui.visuals_mut().extreme_bg_color = pal.tile_off;
                ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0_f32, pal.card_border);
                let edit = ui.add(egui::TextEdit::singleline(&mut self.hex_edit).desired_width(84.0).char_limit(7).font(regular(13.0)).hint_text("#RRGGBB"));
                if edit.changed() {
                    match Rgb::parse(&self.hex_edit) {
                        Ok(c) => {
                            st.accent = c;
                            self.hex_error = false;
                        }
                        Err(_) => self.hex_error = true,
                    }
                }
                if !edit.has_focus() && Rgb::parse(&self.hex_edit).ok() != Some(st.accent) {
                    self.hex_edit = st.accent.to_hex();
                    self.hex_error = false;
                }
                if self.hex_error {
                    ui.label(egui::RichText::new("Use #RRGGBB").font(regular(12.0)).color(hex(0xef4444)));
                } else if Preset::of(st.accent).is_none() {
                    ui.label(egui::RichText::new("Custom colour").font(regular(12.0)).color(pal.sub));
                }
            });
            ui.add_space(4.0);
            toggle_row(ui, pal, "Tint backgrounds with the colour", None, &mut st.tint);
        });

        // ------------------------------------------------ background
        self.caption(ui, "BACKGROUND");
        self.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                for b in Backdrop::ALL {
                    if chip(ui, pal, b.label(), st.backdrop == b).clicked() {
                        st.backdrop = b;
                    }
                }
            });
            ui.add_space(6.0);
            let note = match st.backdrop {
                Backdrop::Solid => "A plain, fully opaque background.",
                Backdrop::Translucent => "The desktop shows through the background.",
                Backdrop::Blur if !self.blur_ok => "Blur needs Windows 11 (22H2 or later); this PC shows it translucent.",
                Backdrop::Blur => "Frosted glass: what's behind the panel is blurred.",
                Backdrop::Transparent => "No background, only the cards. Pop-ups keep a light backing so they stay readable.",
            };
            ui.label(egui::RichText::new(note).font(regular(11.5)).color(pal.sub));
            if matches!(st.backdrop, Backdrop::Translucent | Backdrop::Blur) {
                ui.add_space(6.0);
                let mut o = st.opacity.get();
                if pct_slider(ui, pal, "Opacity", &mut o, Opacity::MIN, Opacity::MAX) {
                    st.opacity = Opacity::new(o);
                }
            }
            ui.add_space(4.0);
            toggle_row(ui, pal, "Rounded corners", None, &mut st.rounded);
        });

        // ------------------------------------------------ size
        self.caption(ui, "SIZE");
        self.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            toggle_row(ui, pal, "Fit the panel to my screen", Some("Shrinks it on small screens so nothing is cut off"), &mut st.panel_scale_auto);
            if !st.panel_scale_auto {
                let mut v = st.panel_scale.get();
                if pct_slider(ui, pal, "Panel size", &mut v, PanelScale::MIN, PanelScale::MAX) {
                    st.panel_scale = PanelScale::new(v);
                }
            }
            ui.add_space(4.0);
            let mut v = st.popup_scale.get();
            if pct_slider(ui, pal, "Pop-up size", &mut v, PopupScale::MIN, PopupScale::MAX) {
                st.popup_scale = PopupScale::new(v);
            }
            ui.label(egui::RichText::new("Caps Lock popup, corner badge and the card over the readout.").font(regular(11.5)).color(pal.sub));
            ui.add_space(4.0);
            if link(ui, pal, "Show me the popup").clicked() {
                tray::preview_popup();
            }
        });

        // ------------------------------------------------ taskbar readout
        self.caption(ui, "TASKBAR READOUT");
        self.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            toggle_row(ui, pal, "Show on the taskbar", Some("Device icon, battery and % \u{2014} click it to open this panel"), &mut st.taskbar_strip);
            if st.taskbar_strip {
                toggle_row(ui, pal, "Show percentages", None, &mut st.strip_show_pct);
                ui.add_space(4.0);
                ui.label(egui::RichText::new("Screen").font(regular(13.0)).color(pal.text));
                ui.add_space(4.0);
                let current = screens.iter().position(|c| c.device == st.taskbar_monitor).or_else(|| screens.iter().position(|c| c.primary));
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
                if st.strip_pos == StripPos::Custom {
                    ui.add_space(6.0);
                    let mut v = st.strip_offset_permille / 10;
                    if pct_slider(ui, pal, "Along the taskbar", &mut v, 0, 100) {
                        st.strip_offset_permille = v.min(100) * 10;
                    }
                }
                ui.add_space(4.0);
                ui.label(egui::RichText::new("Tip: drag the readout along the taskbar to put it anywhere.").font(regular(11.5)).color(pal.sub));
                ui.add_space(4.0);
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
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            if link(ui, pal, "Reset the look to defaults").clicked() {
                let d = Settings::default();
                st.theme_mode = d.theme_mode;
                st.accent = d.accent;
                st.tint = d.tint;
                st.backdrop = d.backdrop;
                st.opacity = d.opacity;
                st.rounded = d.rounded;
                st.panel_scale_auto = d.panel_scale_auto;
                st.panel_scale = d.panel_scale;
                st.popup_scale = d.popup_scale;
            }
        });
        ui.add_space(10.0);

        if st != before {
            apply_settings(st, &before);
        }
    }

    fn updates_card(&mut self, ui: &mut Ui, st: &mut Settings) {
        let pal = self.pal;
        self.caption(ui, "UPDATES");
        let status = shared().update.locked().clone();
        self.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(egui::RichText::new(format!("Battery Buddy {}", update::CURRENT)).font(semibold(14.0)).color(pal.text));
            let (line, col) = match &status {
                UpdateStatus::NotChecked => ("Not checked yet".to_string(), pal.sub),
                UpdateStatus::Checking => ("Checking\u{2026}".to_string(), pal.sub),
                UpdateStatus::UpToDate => ("You have the latest version".to_string(), pal.sub),
                UpdateStatus::Available(r) => (format!("Version {} is available", r.version), pal.accent_text),
                UpdateStatus::Failed(e) => (format!("Couldn't check: {e}"), hex(0xef4444)),
                UpdateStatus::NoSource => ("This build has no update source".to_string(), pal.sub),
            };
            ui.label(egui::RichText::new(line).font(regular(12.0)).color(col));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let checking = matches!(status, UpdateStatus::Checking);
                if action_button(ui, pal, "Check now", false, !checking).clicked() {
                    update::check_now();
                }
                if let UpdateStatus::Available(r) = &status {
                    if action_button(ui, pal, &format!("Download {}", r.version), true, true).on_hover_text("Opens the release page in your browser").clicked() {
                        tray::open_uri(&r.page);
                    }
                }
            });
            ui.add_space(4.0);
            toggle_row(ui, pal, "Check automatically", Some("Once a day, from the app's GitHub releases"), &mut st.auto_update);
        });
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
            let bg = Color32::from_rgb(self.pal.bg.r(), self.pal.bg.g(), self.pal.bg.b());
            for c in &img.pixels {
                // Pixels are premultiplied: out = c + bg * (1 - alpha).
                let k = 255 - u16::from(c.a());
                let mix = |fg: u8, b: u8| (u16::from(fg) + u16::from(b) * k / 255).min(255) as u8;
                bytes.extend_from_slice(&[mix(c.r(), bg.r()), mix(c.g(), bg.g()), mix(c.b(), bg.b()), 255]);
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
    let size_changed = new.panel_scale_auto != old.panel_scale_auto || new.panel_scale != old.panel_scale;
    new.save();
    *shared().settings.locked() = new;
    shared::notify_tray();
    if refresh_changed {
        shared::request_scan();
    }
    if size_changed {
        tray::post_place_panel();
    }
}

/// Labelled percentage slider. Returns true when the value changed.
fn pct_slider(ui: &mut Ui, pal: Pal, label: &str, value: &mut u16, min: u16, max: u16) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(label).font(regular(13.0)).color(pal.text));
        let mut v = f32::from(*value);
        ui.spacing_mut().slider_width = (ui.available_width() - 56.0).max(60.0);
        let vis = ui.visuals_mut();
        vis.selection.bg_fill = pal.accent;
        vis.widgets.inactive.bg_fill = pal.track;
        vis.widgets.hovered.bg_fill = pal.accent;
        vis.widgets.active.bg_fill = pal.accent;
        if ui.add(egui::Slider::new(&mut v, f32::from(min)..=f32::from(max)).step_by(5.0).show_value(false).trailing_fill(true)).changed() {
            // The slider keeps v inside min..=max, so the conversion can't truncate.
            *value = v.round().clamp(f32::from(min), f32::from(max)) as u16;
            changed = true;
        }
        ui.label(egui::RichText::new(format!("{}%", *value)).font(semibold(13.0)).color(pal.text));
    });
    changed
}

/// A round colour swatch; a ring marks the chosen one.
fn swatch(ui: &mut Ui, pal: Pal, color: Color32, selected: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
    let p = ui.painter();
    if selected {
        p.circle_stroke(rect.center(), 13.5, Stroke::new(2.0_f32, pal.text));
        p.circle_filled(rect.center(), 10.0, color);
    } else {
        p.circle_filled(rect.center(), if resp.hovered() { 12.5 } else { 11.5 }, color);
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// A filled (primary) or outlined button in the theme colours.
fn action_button(ui: &mut Ui, pal: Pal, text: &str, primary: bool, enabled: bool) -> Response {
    let (fill, fg, stroke) = if primary { (pal.accent, pal.on_accent, pal.accent) } else { (pal.tile_off, pal.text, pal.card_border) };
    ui.add_enabled(
        enabled,
        egui::Button::new(egui::RichText::new(text).font(regular(13.0)).color(fg))
            .fill(fill)
            .stroke(Stroke::new(1.0_f32, stroke))
            .corner_radius(pal.r(6.0))
            .min_size(vec2(0.0, 30.0)),
    )
}

fn link(ui: &mut Ui, pal: Pal, text: &str) -> Response {
    let resp = ui.add(egui::Label::new(egui::RichText::new(text).font(regular(13.0)).color(pal.accent_text)).sense(Sense::click()));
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
    let radius = pal.r(size.y / 2.0);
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
        // The panel's own frame paints the background (possibly see-through), so clear to
        // fully transparent and let the window's alpha reach the desktop.
        [0.0, 0.0, 0.0, 0.0]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.frames += 1;

        // Follow the Windows light/dark setting and the look settings.
        if self.last_theme_check.elapsed() > Duration::from_secs(3) {
            self.last_theme_check = Instant::now();
            let wl = settings::apps_light_theme();
            if wl != self.windows_light {
                self.windows_light = wl;
                shared::notify_tray();
            }
        }
        let key = LookKey::of(&shared().settings.locked(), self.windows_light);
        if key != self.look_key {
            self.look_key = key;
            self.pal = Pal::new(key);
            self.light = key.light;
            ctx.set_visuals(if key.light { egui::Visuals::light() } else { egui::Visuals::dark() });
        }
        let style = (key.backdrop, key.rounded, !key.light);
        if self.styled != Some(style) && self.screenshot.is_none() {
            self.styled = Some(style);
            self.blur_ok = window_style::apply(self.hwnd, key.backdrop, key.rounded, !key.light);
        }
        let zoom = shared::panel_zoom();
        if (ctx.zoom_factor() - zoom).abs() > 0.001 {
            ctx.set_zoom_factor(zoom);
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
                            Tab::Sound => self.sound_tab(ui),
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
