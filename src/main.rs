//! Battery Buddy: a Windows taskbar app that shows the battery of connected Bluetooth devices,
//! controls the volume and default output device, and shows Caps Lock on screen and in the tray.
//!
//! Options:
//!   --screenshot <file.png>  open the panel, draw ~120 frames, save a picture and exit
//!   --show                   open the panel right away
//!   --demo                   use sample Bluetooth devices (for trying the look)
//!   --settings / --design / --sound   start on the General / Design / Sound tab
//!   --dump <file.txt>        write the Bluetooth devices found to a text file and exit

#![windows_subsystem = "windows"]

mod audio;
mod bluetooth;
mod canvas;
mod gamepad;
mod panel;
mod razer;
mod settings;
mod shared;
mod tray;

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use shared::shared;

fn already_running_signal_it() -> bool {
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, LPARAM, WPARAM};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, FindWindowW, PostMessageW, ASFW_ANY};
    unsafe {
        let Ok(handle) = CreateMutexW(None, true, w!("Local\\BatteryBuddy.SingleInstance")) else { return false };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let class = HSTRING::from(shared::TRAY_CLASS);
            if let Ok(h) = FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()) {
                // Let the running copy bring its panel to the front.
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let _ = PostMessageW(h, shared::WM_APP_SHOW_PANEL, WPARAM(0), LPARAM(0));
            }
            return true;
        }

        // The mutex handle stays open for the life of the process.
        let _ = handle;
        false
    }
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let mut screenshot: Option<PathBuf> = None;
    let mut show = false;
    let mut demo = false;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--screenshot" if i + 1 < args.len() => {
                screenshot = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            "--show" => show = true,
            "--demo" => demo = true,
            "--settings" => panel::START_TAB.store(1, Ordering::SeqCst),
            "--design" => panel::START_TAB.store(2, Ordering::SeqCst),
            "--sound" => panel::START_TAB.store(3, Ordering::SeqCst),
            "--expand" => panel::EXPAND_PAIRED.store(true, Ordering::SeqCst),
            "--render-icons" if i + 1 < args.len() => {
                tray::render_samples(std::path::Path::new(&args[i + 1]));
                return Ok(());
            }
            "--dump" if i + 1 < args.len() => {
                // Write what was found to a text file (for troubleshooting) and exit.
                let text = format!("{:#?}\n", shared::read_all_devices());
                let _ = std::fs::write(&args[i + 1], text);
                return Ok(());
            }
            _ => {}
        }
        i += 1;
    }

    if screenshot.is_none() && already_running_signal_it() {
        return Ok(());
    }

    shared().demo.store(demo, Ordering::SeqCst);
    if screenshot.is_some() {
        // Make sure the picture has real data in it.
        shared::scan_now();
        let on = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x14) } & 1 != 0;
        shared().caps_on.store(on, Ordering::SeqCst);
    }
    shared::start_bluetooth_poller();

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Battery Buddy")
        .with_inner_size([panel::PANEL_W, panel::PANEL_H])
        .with_decorations(false)
        .with_resizable(false)
        .with_taskbar(false);
    if screenshot.is_some() {
        // Checks must never steal focus or cover what the person is doing.
        viewport = viewport.with_active(false).with_window_level(egui::WindowLevel::AlwaysOnBottom);
    } else {
        viewport = viewport.with_always_on_top();
    }
    if screenshot.is_none() {
        // Start out of sight; the tray icon places the panel next to the taskbar when opened.
        viewport = viewport.with_position([tray::PARK_XY as f32, tray::PARK_XY as f32]);
    }

    let options = eframe::NativeOptions {
        viewport,
        centered: screenshot.is_some(),
        persist_window: false,
        ..Default::default()
    };

    let is_shot = screenshot.is_some();
    eframe::run_native(
        "Battery Buddy",
        options,
        Box::new(move |cc| {
            let app = panel::PanelApp::new(cc, screenshot, show);
            if !is_shot {
                tray::start();
                if show {
                    std::thread::spawn(|| {
                        // Wait for the tray thread's window, then open the panel.
                        for _ in 0..50 {
                            if shared().tray_hwnd.load(Ordering::SeqCst) != 0 {
                                break;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(20));
                        }
                        std::thread::sleep(std::time::Duration::from_millis(150));
                        tray::post_show_panel();
                    });
                }
            }
            Ok(Box::new(app))
        }),
    )
}
