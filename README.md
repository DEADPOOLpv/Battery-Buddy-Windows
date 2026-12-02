# Battery Buddy

A small Windows taskbar widget, written in Rust. It sits **on the taskbar itself** and shows:

- the **battery level** of your wireless devices (Bluetooth headphones, mice, keyboards,
  Razer HyperSpeed receivers, PlayStation controllers), and
- a **Caps Lock indicator**: a light on the taskbar, an on-screen popup when Caps Lock
  changes, and an optional badge that stays in a screen corner while it is on.

Click the readout on the taskbar to open a panel with every device, a sound mixer
(output and input devices, per-app volume and per-app output device), and all the settings.

**[⬇ Download the latest version](https://github.com/DEADPOOLpv/Battery-Buddy-Windows/releases/latest)**

| Devices | General | Design |
|---|---|---|
| ![Devices tab](docs/panel-devices.png) | ![General tab](docs/panel-general.png) | ![Design tab](docs/panel-design.png) |

*(Screenshots taken with `--demo`, which uses sample devices.)*

---

## Features

### Taskbar readout
- Device icon + battery outline + percentage, drawn directly on the taskbar (no tray icon needed).
- Shows up to 4 devices at once.
- Sits on the **left side** of the taskbar or **next to the clock**, on the screen you pick
  (multi-monitor aware).
- **Click** to open the panel, **right-click** for a quick menu, **hover** for a card with details.
- Colours follow the level: red at or below the warning level, amber up to 50%, green above.

### Battery reading
| Device type | How the level is read |
|---|---|
| Bluetooth headsets and Bluetooth LE devices | The battery property Windows publishes for the device |
| Razer wireless mice/keyboards (HyperSpeed 2.4 GHz receiver) | Razer's HID "get battery" / "get charging" reports (openrazer protocol) |
| PS5 DualSense / DualSense Edge (USB or Bluetooth) | Status byte in the controller's input report |
| PS4 DualShock 4 (USB or Bluetooth) | Status byte in the controller's input report *(not yet tested on hardware)* |

- Disconnected devices stay in the list with their **last known level**.
- **Low-battery warning**: a card pops up above the readout when a device drops to the
  warning level (default 20%, adjustable 5–50%).
- Levels are re-checked every 30 s, 1 min (default), 5 min or 15 min, or on demand with the refresh button.

### Caps Lock indicator
- **Taskbar light**: an "A" key in the readout that lights up when Caps Lock is on
  (can be set to appear only while it is on).
- **On-screen popup** when Caps Lock changes, at the bottom, centre or top of the screen
  (optionally also when it turns off).
- **Corner badge**: a small "A" that stays in a chosen screen corner while Caps Lock is on.

### Sound
- **Devices tab**: the current output device (click to switch) and the master volume.
- **Sound tab**:
  - **Output device**: every speaker/headphone output, click one to make it the default, plus its volume and mute.
  - **Input device**: every microphone, click one to make it the default, plus its level and mute.
  - **App mixer**: every app that is using sound, with its icon, a *Playing* marker, its own
    volume and mute, and a menu to send that app to a different output device (or back
    to the Windows default). Some apps switch only after you pause and play again.
- The mouse wheel does not change the volume; it scrolls the panel.

### Other
- Optional **Start with Windows**.
- Orange theme (#FE5000) that follows the Windows light/dark setting.
- Single instance: starting it again just opens the panel of the copy already running.
- Light on resources: when the panel is closed it is parked off-screen and redrawn only
  every 5 seconds (about 0.01–0.04% CPU when measured).

---

## Download

1. Go to the **[Releases page](https://github.com/DEADPOOLpv/Battery-Buddy-Windows/releases/latest)**.
2. Under **Assets**, download `BatteryBuddy-vX.Y.Z-windows-x64.exe`.
3. Run it. There is no installer and no console window. The readout appears on your taskbar.

The program is not code-signed, so Windows SmartScreen may warn you the first time.
Choose **More info**, then **Run anyway**. Each release also has a `SHA256SUMS.txt` file
for checking that the download is intact.

To build it yourself instead, see [Build and run](#build-and-run).

## Requirements

- Windows 10 or 11
- To build: [Rust](https://rustup.rs/) (stable, MSVC toolchain)

## Build and run

```sh
git clone https://github.com/DEADPOOLpv/Battery-Buddy-Windows.git
cd Battery-Buddy-Windows
cargo build --release
```

The program is written to `target/release/battery_buddy.exe`. Run it and the readout
appears on your taskbar. It has no console window. To close it, right-click the
readout and choose **Exit**, or use **Exit Battery Buddy** in the panel's General tab.

To have it start automatically, turn on **Start with Windows** in the General tab.

## Using it

| Action | Result |
|---|---|
| Click the taskbar readout | Opens / closes the panel |
| Hover over the readout | Card with each device's battery details |
| Right-click the readout | Menu: open panel, refresh, choose screen, Caps Lock switches, Bluetooth / Sound settings, Exit |
| Start the program again | Opens the panel of the copy already running |

### Panel tabs
- **Devices**: connected and disconnected devices with battery level and charging state,
  the current output device with a quick switcher, volume slider, and the Caps Lock status with quick toggles.
- **Sound**: output devices, input devices, and the per-app mixer (volume, mute and output device for each app).
- **General**: low-battery warning and level, how often batteries are checked,
  Caps Lock popup and badge options, Start with Windows, links to Windows Sound and
  Bluetooth settings, and Exit.
- **Design**: show/hide the taskbar readout, which screen and where on the taskbar,
  and the Caps Lock light options.

## Command-line options

| Option | What it does |
|---|---|
| `--show` | Open the panel right away |
| `--settings` | Start on the General tab |
| `--design` | Start on the Design tab |
| `--sound` | Start on the Sound tab |
| `--demo` | Use sample devices (to try the look without real hardware) |
| `--screenshot <file.png>` | Draw the panel, save it as a PNG and exit |
| `--dump <file.txt>` | Write every device found to a text file and exit (for troubleshooting) |

Example: `battery_buddy.exe --demo --show`

## Settings and data

| What | Where |
|---|---|
| Settings | `%APPDATA%\BatteryBuddy\settings.ini` (plain `key=value` lines) |
| Last known battery levels | `%APPDATA%\BatteryBuddy\levels.ini` |
| Start with Windows | Registry value `BatteryBuddy` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` |

Settings you can edit by hand in `settings.ini`:

| Key | Values | Default |
|---|---|---|
| `taskbar_strip` | `1` / `0` | `1` |
| `taskbar_pos` | `left`, `near-clock` | `left` |
| `taskbar_monitor` | Windows display name, e.g. `\\.\DISPLAY2`; empty = main screen | empty |
| `low_battery_alert` | `1` / `0` | `1` |
| `low_battery_level` | 5–50 | `20` |
| `refresh_secs` | 10–3600 | `60` |
| `caps_on_taskbar` | `1` / `0` | `1` |
| `caps_taskbar_only_when_on` | `1` / `0` | `0` |
| `caps_popup` | `1` / `0` | `1` |
| `caps_popup_when_off` | `1` / `0` | `1` |
| `popup_pos` | `bottom`, `center`, `top` | `bottom` |
| `caps_badge` | `1` / `0` | `1` |
| `badge_corner` | `top-left`, `top-right`, `bottom-left`, `bottom-right` | `top-right` |

To reset everything, close the app and delete the `%APPDATA%\BatteryBuddy` folder.

## Troubleshooting

- **A device doesn't appear or shows no level.** Windows only reports battery for
  hands-free Bluetooth headsets and Bluetooth LE devices that support the Battery Service.
  Other devices may not report a level at all. Run `battery_buddy.exe --dump devices.txt`
  to see what the app finds.
- **The readout is missing from the taskbar.** Check that **Show on the taskbar** is on in
  the Design tab and that the right screen is selected. The readout comes back
  automatically when Explorer restarts.
- **Nothing happens when I start it.** It may already be running; starting it again opens
  its panel.

## Project layout

| File | Purpose |
|---|---|
| `src/main.rs` | Entry point, command-line options, single-instance check |
| `src/tray.rs` | Taskbar readout, hover card, right-click menu, Caps Lock popup/badge, low-battery alerts (Win32 thread) |
| `src/panel.rs` | The panel window and its four tabs (egui) |
| `src/bluetooth.rs` | Paired Bluetooth devices and their Windows-reported battery levels |
| `src/razer.rs` | Razer HyperSpeed receiver battery over HID |
| `src/gamepad.rs` | PlayStation controller battery over HID |
| `src/audio.rs` | Output and input devices, volume, switching the default device, per-app volume and per-app output device |
| `src/settings.rs` | Settings file, Start with Windows, theme detection |
| `src/shared.rs` | State shared between the UI thread, the taskbar thread and the battery poller |
| `src/canvas.rs` | Small software painter for the taskbar readout and popups |
| `vendor/webbrowser` | Local patch of the `webbrowser` crate |
| `MECHANICS.md`, `mechanics.json` | Every threshold, colour and timing value, and where each came from |

Built with [egui/eframe](https://github.com/emilk/egui) and the
[`windows`](https://github.com/microsoft/windows-rs) crate.
