# Changelog

All notable changes to Battery Buddy. Versions follow [Semantic Versioning](https://semver.org/):
`MAJOR.MINOR.PATCH`. While the major number is 0, a new minor number (0.**2**.0) means new
features and a new patch number (0.2.**1**) means fixes only.

## [0.2.0] - 2026-12-03

### Added
- **Sound tab**: choose the default output and input (microphone) device, set their levels
  and mute them.
- **App mixer**: volume and mute for each app playing sound, and a menu that sends an app to
  its own output device (or back to the Windows default).
- **Colour themes**: Orange (default, #FE5000), Blue, Purple, Green, Red, Pink, Teal, Yellow
  and Graphite, plus any custom colour (colour picker or `#RRGGBB`). Text colours adjust
  automatically so every colour stays readable.
- **Light / Dark / Follow Windows** mode, and an option to tint the greys with the theme colour.
- **Backgrounds**: Solid, Translucent (with an opacity slider), Blur (Windows 11 acrylic) and
  Transparent. Pop-ups and the hover card follow the same style.
- **Rounded or square corners.**
- **Panel size**: fits itself to small screens automatically, or a fixed size from 70 % to 150 %.
- **Pop-up size**: 70 % to 200 % for the Caps Lock popup, the corner badge and the hover card,
  never wider than the screen.
- **Taskbar readout anywhere**: drag it along the taskbar, or pick Custom and use the slider.
  Option to hide the percentages.
- **Update check**: the General tab shows the version, checks GitHub for a newer release
  (once a day, can be turned off, or "Check now") and opens the release page to download it.
- `--check-update <file.txt>` and `--sound` command-line options.
- Version history (this file).

### Changed
- The taskbar readout now sits **next to the clock** by default. Existing settings that used
  the old default (left side) are moved once.
- Orange (#FE5000) replaces the amber theme.

### Fixed
- The readout disappeared on taskbars with left-aligned icons, because the left side sits
  under the Start button. It now defaults to next to the clock.
- With an **auto-hiding taskbar** the readout lagged up to half a second behind when the
  taskbar slid in or out. It now moves with the taskbar as it slides.
- The mouse wheel no longer changes the volume while pointing at the volume slider.

### Security and reliability
- The app no longer stops if a background thread fails while holding shared data.
- The current folder is taken out of the DLL search order at start-up.
- Command-line file paths are checked before anything is written.
- The settings file is size-limited, every value is range-checked, and saving is atomic.
- The update check uses Windows' own HTTPS stack (TLS 1.2+), reads at most 2 MB, and only ever
  opens pages inside this project's GitHub releases.

## [0.1.0]

First release: battery readout on the taskbar for Bluetooth, Razer HyperSpeed and PlayStation
devices, low-battery warnings, Caps Lock popup / badge / taskbar light, output device and
volume control.

[0.2.0]: https://github.com/DEADPOOLpv/Battery-Buddy-Windows/releases/tag/v0.2.0
[0.1.0]: https://github.com/DEADPOOLpv/Battery-Buddy-Windows/releases/tag/v0.1.0
