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
| Panel colours | background #19140a, cards #252012, card border #3b321d, icon tile #413515, accent #fbbf24, frame #9e883e | sampled from `reference/picture-2.png` |
| Hover card colours | #252012 with #9e883e border when a device is low | sampled from `reference/picture-1.png` |

## Timing

| What | Value | Source |
|---|---|---|
| Battery check interval | 60 s default; choices 30 s, 1 min, 5 min, 15 min | *estimated* |
| Caps Lock check | every 100 ms | *estimated* |
| Caps Lock popup | fade in 120 ms, hold 1500 ms, fade out 350 ms | *estimated* |
| Taskbar readout position check | every 500 ms | *estimated* |
| Closed panel | parked off-screen (not hidden), redrawn every 5 s; open panel every 300 ms | measured on this PC: hiding the window made the UI loop spin at ~8% CPU (one core of 12); parking it measures 0.01–0.04% |

## Layout

| What | Value | Source |
|---|---|---|
| Panel | 440 × 620 px, opens above the readout, tabs Devices / General / Design | `reference/picture-2.png` |
| Taskbar readout | device icon + battery outline + "NN%", left end of the taskbar by default | `reference/picture-2.png` |
| Devices on the readout | up to 4 | *estimated* |
