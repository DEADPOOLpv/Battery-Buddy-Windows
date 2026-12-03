# Battery Buddy: values and rules

## Status of the original's code

Deep mode was turned on in round 4 (2026-11-10), but the original program
(`SmartToolsStudio.BluetoothBatteryMonitorWidget_2.2.1.0`, `ControlBateria.exe`) is no longer
installed on this PC. The Store package is gone, and no copy of `ControlBateria*.exe` was
found in Program Files, LocalAppData, Downloads, Desktop or XboxGames. So **no function of the
original was decompiled**, and **no value below comes from its code**. The person chose to keep
the current values. To read the real ones, reinstall the app from the Microsoft Store and run
this again.

Each value says where it comes from: a picture of the original (`reference/`), a measured fact
from this PC, or my estimate (marked *estimated*). The machine-readable copy is
`mechanics.json`.

## Battery reading

| What | Rule | Source |
|---|---|---|
| Bluetooth headsets and LE devices | Windows device property `{104EA319-6EE2-4701-BD47-8DDBF425BBE5},2` (byte, 0–100), grouped by container id | Windows; measured on this PC (WH-1000XM5 Hands-Free AG = 40) |
| Connected? | Property `{83DA6326-97A6-4088-9453-A1923F573B29},15` (bool) on the device's nodes | Windows; matches `Get-PnpDeviceProperty` on this PC |
| Razer HyperSpeed receiver | HID feature report, class 0x07 id 0x80; `arg[1]` 0–255 → `round(v*100/255)` %; charging = 0x07/0x84 `arg[1] != 0` | openrazer protocol; measured 7%, 4%, 66% on this PC |
| PS5 DualSense / Edge | Input report status byte (USB r[53], BT 0x31 r[54]); level = low nibble 0–10 → `min(level*10+5, 100)` %; high nibble 1 = charging, 2 = full (100%) | Linux hid-playstation layout; measured 100% on this PC |
| PS4 DualShock 4 | Byte r[30] (USB) / r[32] (BT 0x11); low nibble level, bit 4 = cable; cable & level ≥ 10 → 100% full | Linux hid-sony layout; *not tested here* |
| Last level | Remembered per device in `%APPDATA%\BatteryBuddy\levels.ini`; shown as "Disconnected · last level N%" | `reference/picture-2.png` shows "last level 100%" |

## Colours and thresholds

| What | Value | Source |
|---|---|---|
| Percent shown red | at or below the warning level (default 20%) | `reference/picture-1.png` (10% red), `picture-2.png` (8% red); the exact cut-off is *estimated* |
| Percent shown amber | 21–50% | *estimated* |
| Battery fill green | above 50% | *estimated* |
| Low-battery warning level | 20% (5–50 adjustable) | *estimated* |
| Low-battery card on the taskbar | shown for 6 s, once per device until it rises 5% above the level | *estimated* |
| Theme colour | #FE5000 by default (person's choice, replacing the amber #fbbf24 sampled from `reference/picture-2.png`); presets Blue #0A84FF, Purple #8B5CF6, Green #22C55E, Red #EF4444, Pink #EC4899, Teal #14B8A6, Yellow #FBBF24, Graphite #8E8E93, or any custom colour | person's request; preset values *chosen* |
| Panel and pop-up greys | neutral greys (dark: background #141414, cards #1f1f1f) moved 3–28% towards the theme colour; text colours raised to WCAG 4.5:1 contrast | `src/theme.rs`, *chosen* |
| Background opacity | Translucent/Blur: window = opacity (default 80%), cards = opacity + 25% (min 55%); Transparent: window 0%, cards 85% | `src/theme.rs` Backdrop, *chosen* |

## Timing

| What | Value | Source |
|---|---|---|
| Battery check interval | 60 s default; choices 30 s, 1 min, 5 min, 15 min | *estimated* |
| Caps Lock check | every 100 ms | *estimated* |
| Caps Lock popup | fade in 120 ms, hold 1500 ms, fade out 350 ms | *estimated* |
| Taskbar readout position check | every 500 ms; with an auto-hiding taskbar every 16 ms (cheap rectangle check, the readout only moves when the taskbar did) | *estimated*; 16 ms = one 60 Hz frame |
| Readout hides when | less than 6 px (× screen scale) of the taskbar is on screen, or a full-screen app is in front | *chosen* |
| Update check | once a day, first one 30 s after start; 15 s network timeouts; responses up to 2 MB | *chosen* |
| Closed panel | parked off-screen (not hidden), redrawn every 5 s; open panel every 300 ms | measured on this PC: hiding the window made the UI loop spin at ~8% CPU (one core of 12); parking it measures 0.01–0.04% |

## Layout

| What | Value | Source |
|---|---|---|
| Panel | 440 × 660 px at 100 %, opens above the readout, tabs Devices / Sound / General / Design | `reference/picture-2.png` (620 px tall, made taller for the Sound tab) |
| Panel size | fits the screen automatically (70–100 %), or fixed 70–150 %; never taller or wider than the screen's work area | person's request, *chosen* |
| Pop-up size | 70–200 %, capped at 90 % of the screen width | person's request, *chosen* |
| Readout position | next to the clock (default), left side, or custom 0–1000 along the taskbar (drag or slider) | person's request (was left side, from `reference/picture-2.png`) |
| Taskbar readout | device icon + battery outline + "NN%", left end of the taskbar by default | `reference/picture-2.png` |
| Devices on the readout | up to 4 | *estimated* |
