//! Battery Buddy: a Windows taskbar app that shows the battery of connected Bluetooth devices,
//! controls the volume and default output device, and shows Caps Lock on screen and in the tray.
//!
//! Options:
//!   --screenshot <file.png>  open the panel, draw ~120 frames, save a picture and exit
//!   --show                   open the panel right away
//!   --demo                   use sample Bluetooth devices (for trying the look)
//!   --settings / --design / --sound   start on the General / Design / Sound tab
//!   --dump <file.txt>        write the Bluetooth devices found to a text file and exit
//!   --check-update <file.txt> check GitHub for a newer release, write the result and exit

#![windows_subsystem = "windows"]

mod audio;
mod bluetooth;
mod canvas;
mod gamepad;
mod panel;
mod razer;
mod settings;
mod shared;
mod theme;
mod tray;
mod update;
mod window_style;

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

/// Takes the current directory out of the DLL search order, so a DLL planted next to
/// wherever the app was started from can't be loaded in place of a system one.
fn harden_dll_search() {
    use windows::core::w;
    use windows::Win32::System::LibraryLoader::SetDllDirectoryW;
    // SAFETY: constant, NUL-terminated empty string.
    unsafe {
        let _ = SetDllDirectoryW(w!(""));
    }
}

/// An output file given on the command line: must be a plain `.png`/`.txt` path whose
/// folder exists (no device names, no streams), resolved to an absolute path.
fn output_path(arg: &str, ext: &str) -> Option<PathBuf> {
    if arg.contains(['\0', '*', '?', '"', '<', '>', '|']) || arg.starts_with("\\\\") {
        return None;
    }
    let p = PathBuf::from(arg);
    if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)) {
        return None;
    }
    // A colon is only allowed as a drive letter (rules out "file.png:stream").
    if arg.char_indices().any(|(i, c)| c == ':' && i != 1) {
        return None;
    }
    let abs = if p.is_absolute() { p } else { std::env::current_dir().ok()?.join(p) };
    let parent = abs.parent()?;
    let _ = std::fs::create_dir_all(parent);
    let dir = parent.canonicalize().ok()?;
    Some(dir.join(abs.file_name()?))
}

fn main() -> eframe::Result<()> {
    harden_dll_search();
    let args: Vec<String> = std::env::args().collect();
    let mut screenshot: Option<PathBuf> = None;
    let mut show = false;
    let mut demo = false;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--screenshot" if i + 1 < args.len() => {
                screenshot = output_path(&args[i + 1], "png");
                if screenshot.is_none() {
                    return Ok(());
                }
                i += 1;
            }
            "--check-update" if i + 1 < args.len() => {
                if let Some(path) = output_path(&args[i + 1], "txt") {
                    let _ = std::fs::write(path, update::check_to_text());
                }
                return Ok(());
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
                if let Some(path) = output_path(&args[i + 1], "txt") {
                    let text = format!("{:#?}\n", shared::read_all_devices());
                    let _ = std::fs::write(path, text);
                }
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
    if screenshot.is_none() {
        update::start_auto_checker();
    }

    // Pictures use the chosen panel size; the live panel is sized to its screen when opened.
    let zoom = {
        use shared::LockExt;
        let s = shared().settings.locked();
        if screenshot.is_some() && !s.panel_scale_auto { s.panel_scale.factor() } else { 1.0 }
    };
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Battery Buddy")
        .with_inner_size([panel::PANEL_W * zoom, panel::PANEL_H * zoom])
        // Needed for the translucent / transparent / blurred backgrounds.
        .with_transparent(true)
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
