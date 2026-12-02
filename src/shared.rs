//! State shared by the panel (UI thread), the tray/popup thread and the Bluetooth poller.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use std::collections::HashMap;

use crate::bluetooth::{self, BtDevice};
use crate::gamepad;
use crate::razer;
use crate::settings::Settings;

pub const WM_APP_REFRESH: u32 = 0x8000 + 2;
pub const WM_APP_SHOW_PANEL: u32 = 0x8000 + 3;
pub const WM_APP_PREVIEW: u32 = 0x8000 + 4;
pub const TRAY_CLASS: &str = "BatteryBuddyTrayWindow";

pub struct Shared {
    pub devices: Mutex<Vec<BtDevice>>,
    pub last_scan: Mutex<Option<Instant>>,
    pub settings: Mutex<Settings>,
    pub caps_on: AtomicBool,
    pub ctx: OnceLock<egui::Context>,
    pub panel_hwnd: AtomicIsize,
    pub tray_hwnd: AtomicIsize,
    pub panel_visible: AtomicBool,
    pub panel_hidden_at_ms: AtomicU64,
    pub demo: AtomicBool,
    scan_wake: (Mutex<bool>, Condvar),
}

static SHARED: OnceLock<Shared> = OnceLock::new();

pub fn shared() -> &'static Shared {
    SHARED.get_or_init(|| Shared {
        devices: Mutex::new(Vec::new()),
        last_scan: Mutex::new(None),
        settings: Mutex::new(Settings::load()),
        caps_on: AtomicBool::new(false),
        ctx: OnceLock::new(),
        panel_hwnd: AtomicIsize::new(0),
        tray_hwnd: AtomicIsize::new(0),
        panel_visible: AtomicBool::new(false),
        panel_hidden_at_ms: AtomicU64::new(0),
        demo: AtomicBool::new(false),
        scan_wake: (Mutex::new(false), Condvar::new()),
    })
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn repaint() {
    if let Some(ctx) = shared().ctx.get() {
        ctx.request_repaint();
    }
}

/// Ask the tray thread to redraw its icons / popups (after new data or a settings change).
pub fn notify_tray() {
    let h = shared().tray_hwnd.load(Ordering::SeqCst);
    if h != 0 {
        unsafe {
            use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                HWND(h as *mut _),
                WM_APP_REFRESH,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

pub fn request_scan() {
    let (lock, cv) = &shared().scan_wake;
    *lock.lock().unwrap() = true;
    cv.notify_all();
}

fn levels_path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    Some(std::path::PathBuf::from(base).join("BatteryBuddy").join("levels.ini"))
}

/// Last battery level seen for each device id (so disconnected devices can show it).
fn load_levels() -> HashMap<String, u8> {
    let mut map = HashMap::new();
    if let Some(text) = levels_path().and_then(|p| std::fs::read_to_string(p).ok()) {
        for line in text.lines() {
            if let Some((k, v)) = line.rsplit_once('=') {
                if let Ok(n) = v.trim().parse::<u8>() {
                    map.insert(k.trim().to_string(), n.min(100));
                }
            }
        }
    }
    map
}

fn save_levels(map: &HashMap<String, u8>) {
    let Some(path) = levels_path() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut keys: Vec<_> = map.keys().collect();
    keys.sort();
    let text: String = keys.iter().map(|k| format!("{}={}\n", k, map[*k])).collect();
    let _ = std::fs::write(path, text);
}

/// PlayStation controllers: Windows lists them as Bluetooth devices without a battery level,
/// so the level read from the controller itself is put on that entry (or a new one for USB).
fn merge_gamepads(devices: &mut Vec<BtDevice>) {
    for pad in gamepad::scan() {
        let existing = pad.container.as_ref().and_then(|c| devices.iter_mut().find(|d| &d.id == c));
        match existing {
            Some(d) => {
                d.battery = Some(pad.battery);
                d.charging = pad.charging;
                d.connected = true;
                d.kind = bluetooth::DeviceKind::Gamepad;
            }
            None => devices.push(BtDevice {
                id: pad.container.clone().unwrap_or_else(|| format!("pad-{:04x}", pad.pid)),
                name: pad.name.clone(),
                battery: Some(pad.battery),
                connected: true,
                link: if pad.bluetooth { bluetooth::Link::Bluetooth } else { bluetooth::Link::Usb },
                kind: bluetooth::DeviceKind::Gamepad,
                charging: pad.charging,
                last_level: None,
            }),
        }
    }
}

/// Bluetooth devices plus Razer receiver devices, with remembered last levels filled in.
pub fn read_all_devices() -> Vec<BtDevice> {
    let mut devices = bluetooth::scan();
    merge_gamepads(&mut devices);
    let mut levels = load_levels();
    let before = levels.clone();
    // Razer devices that never reported a battery (e.g. wired keyboards) aren't shown.
    devices.extend(razer::scan().into_iter().filter(|d| d.battery.is_some() || levels.contains_key(&d.id)));
    for d in devices.iter_mut() {
        if let (true, Some(b)) = (d.connected, d.battery) {
            levels.insert(d.id.clone(), b);
        }
        d.last_level = levels.get(&d.id).copied();
    }
    if levels != before {
        save_levels(&levels);
    }
    devices.sort_by(|a, b| b.connected.cmp(&a.connected).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    devices
}

pub fn scan_now() {
    let s = shared();
    let devices = if s.demo.load(Ordering::SeqCst) { bluetooth::demo_devices() } else { read_all_devices() };
    *s.devices.lock().unwrap() = devices;
    *s.last_scan.lock().unwrap() = Some(Instant::now());
    notify_tray();
    repaint();
}

/// Background thread: re-reads battery levels every few seconds (setting) or when asked.
pub fn start_bluetooth_poller() {
    std::thread::Builder::new()
        .name("bluetooth-poller".into())
        .spawn(|| loop {
            scan_now();
            let secs = shared().settings.lock().unwrap().refresh_secs.max(10) as u64;
            let (lock, cv) = &shared().scan_wake;
            let mut woke = lock.lock().unwrap();
            if !*woke {
                woke = cv.wait_timeout(woke, Duration::from_secs(secs)).unwrap().0;
            }
            *woke = false;
        })
        .ok();
}
