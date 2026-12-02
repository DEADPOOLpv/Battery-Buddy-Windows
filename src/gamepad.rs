//! Battery level of PlayStation controllers (PS5 DualSense / DualSense Edge, PS4 DualShock 4),
//! connected over Bluetooth or USB.
//!
//! Windows doesn't publish a battery level for game controllers, so it's read from the
//! controller's own input reports, using the layout the open-source Linux driver
//! (hid-playstation / hid-sony) documents:
//! - DualSense: status byte 52 of the report body; low nibble = level 0..10, high nibble =
//!   0 discharging, 1 charging, 2 full. USB report 0x01 (body after the id byte),
//!   Bluetooth report 0x31 (body after id + 1 byte).
//! - DualShock 4: byte 29 of the body; low nibble = level, bit 4 = cable plugged in.
//!   USB report 0x01, Bluetooth report 0x11 (body after id + 2 bytes).
//!
//! Over Bluetooth both controllers send a short report without the battery until their
//! calibration feature report is read once (0x05 DualSense, 0x02 DualShock 4); that's what
//! games and Steam do too, and we only do it when the full report isn't already coming.

use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::HumanInterfaceDevice::*;
use windows::Win32::Devices::Properties::DEVPKEY_Device_ContainerId;
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, HWND, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::IO::{CancelIo, GetOverlappedResult, OVERLAPPED};

use crate::bluetooth::prop_guid;

const SONY_VID: u16 = 0x054c;

#[derive(Clone, Copy, PartialEq)]
enum Model {
    DualSense,
    DualSenseEdge,
    DualShock4,
}

impl Model {
    fn from_pid(pid: u16) -> Option<Model> {
        match pid {
            0x0ce6 => Some(Model::DualSense),
            0x0df2 => Some(Model::DualSenseEdge),
            0x05c4 | 0x09cc | 0x0ba0 => Some(Model::DualShock4),
            _ => None,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Model::DualSense => "DualSense Wireless Controller",
            Model::DualSenseEdge => "DualSense Edge Wireless Controller",
            Model::DualShock4 => "DUALSHOCK 4 Wireless Controller",
        }
    }
}

/// One controller whose battery could be read.
#[derive(Clone, Debug)]
pub struct Pad {
    pub name: String,
    pub pid: u16,
    /// Container id (same as the Bluetooth device's), as 32 hex digits.
    pub container: Option<String>,
    pub bluetooth: bool,
    pub battery: u8,
    pub charging: bool,
}

struct Iface {
    path: String,
    container: Option<String>,
}

fn sony_interfaces() -> Vec<Iface> {
    let mut out = Vec::new();
    unsafe {
        let guid = HidD_GetHidGuid();
        let Ok(set) = SetupDiGetClassDevsW(Some(&guid), PCWSTR::null(), HWND::default(), DIGCF_DEVICEINTERFACE | DIGCF_PRESENT) else {
            return out;
        };
        let mut i = 0;
        loop {
            let mut data = SP_DEVICE_INTERFACE_DATA { cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
            if SetupDiEnumDeviceInterfaces(set, None, &guid, i, &mut data).is_err() {
                break;
            }
            i += 1;
            let mut needed = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(set, &data, None, 0, Some(&mut needed), None);
            if needed < 8 || needed > 4096 {
                continue;
            }
            let mut buf = vec![0u64; (needed as usize + 7) / 8];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            let mut dev = SP_DEVINFO_DATA { cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            if SetupDiGetDeviceInterfaceDetailW(set, &data, Some(detail), needed, None, Some(&mut dev)).is_err() {
                continue;
            }
            let p = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
            let mut len = 0;
            while *p.add(len) != 0 && len < 2048 {
                len += 1;
            }
            let path = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
            let lower = path.to_ascii_lowercase();
            if lower.contains("vid_054c") || lower.contains("vid&0002054c") {
                let container = prop_guid(set, &dev, &DEVPKEY_Device_ContainerId).map(|g| format!("{:032x}", g.to_u128()));
                out.push(Iface { path, container });
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    out
}

/// Reads one input report, waiting at most `timeout`.
fn read_report(h: HANDLE, buf: &mut [u8], timeout: Duration) -> Option<usize> {
    unsafe {
        let event = CreateEventW(None, true, false, PCWSTR::null()).ok()?;
        let mut ov = OVERLAPPED { hEvent: event, ..Default::default() };
        let mut n = 0u32;
        let started = ReadFile(h, Some(buf), None, Some(&mut ov));
        let ok = match started {
            Ok(()) => true,
            Err(e) if e.code() == windows::Win32::Foundation::ERROR_IO_PENDING.to_hresult() => {
                if WaitForSingleObject(event, timeout.as_millis() as u32) == WAIT_OBJECT_0 {
                    true
                } else {
                    let _ = CancelIo(h);
                    // Let the cancelled read finish before the buffer goes away.
                    let _ = GetOverlappedResult(h, &ov, &mut n, true);
                    false
                }
            }
            Err(_) => false,
        };
        let got = ok && GetOverlappedResult(h, &ov, &mut n, false).is_ok();
        let _ = CloseHandle(event);
        got.then_some(n as usize)
    }
}

/// (level 0..100, charging) from a report, if it's a full report.
fn parse(model: Model, r: &[u8]) -> Option<(u8, bool)> {
    let id = *r.first()?;
    match model {
        Model::DualSense | Model::DualSenseEdge => {
            let status = match id {
                0x01 if r.len() >= 64 => r[1 + 52],
                0x31 if r.len() >= 78 => r[2 + 52],
                _ => return None,
            };
            let level = status & 0x0f;
            Some(match status >> 4 {
                0x0 => ((level as u32 * 10 + 5).min(100) as u8, false),
                0x1 => ((level as u32 * 10 + 5).min(100) as u8, true),
                0x2 => (100, false),
                _ => return None, // voltage or temperature error
            })
        }
        Model::DualShock4 => {
            let b = match id {
                0x01 if r.len() >= 64 => r[1 + 29],
                0x11 if r.len() >= 78 => r[3 + 29],
                _ => return None,
            };
            let level = (b & 0x0f) as u32;
            let cable = b & 0x10 != 0;
            if cable {
                Some(if level >= 10 { (100, false) } else { ((level * 10 + 5) as u8, true) })
            } else {
                Some(((level * 10 + 5).min(100) as u8, false))
            }
        }
    }
}

fn read_pad(path: &str) -> Option<(Model, u16, bool, u8, bool)> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let h = CreateFileW(
            PCWSTR(wide.as_ptr()),
            (GENERIC_READ | GENERIC_WRITE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            HANDLE::default(),
        )
        .ok()?;
        let result = (|| {
            let mut attrs = HIDD_ATTRIBUTES { Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as u32, ..Default::default() };
            if !HidD_GetAttributes(h, &mut attrs).as_bool() || attrs.VendorID != SONY_VID {
                return None;
            }
            let model = Model::from_pid(attrs.ProductID)?;
            let mut caps = HIDP_CAPS::default();
            let mut pp = PHIDP_PREPARSED_DATA::default();
            if HidD_GetPreparsedData(h, &mut pp).as_bool() {
                let _ = HidP_GetCaps(pp, &mut caps);
                let _ = HidD_FreePreparsedData(pp);
            }
            // Only the gamepad collection (generic desktop / game pad) carries the reports.
            if caps.UsagePage != 0x01 || caps.Usage != 0x05 || caps.InputReportByteLength < 10 {
                return None;
            }
            let bluetooth = path.to_ascii_lowercase().contains("00001124-0000-1000-8000-00805f9b34fb");
            let mut buf = vec![0u8; caps.InputReportByteLength.max(64) as usize];
            let mut switched = false;
            let deadline = Instant::now() + Duration::from_millis(1200);
            while Instant::now() < deadline {
                let Some(n) = read_report(h, &mut buf, Duration::from_millis(250)) else {
                    if switched {
                        return None;
                    }
                    // No reports at all yet: ask for the full report mode and try again.
                    switched = true;
                    ask_full_reports(h, model, caps.FeatureReportByteLength);
                    continue;
                };
                if let Some((level, charging)) = parse(model, &buf[..n]) {
                    return Some((model, attrs.ProductID, bluetooth, level, charging));
                }
                // A short report: the controller is in its basic mode.
                if !switched && bluetooth {
                    switched = true;
                    ask_full_reports(h, model, caps.FeatureReportByteLength);
                }
            }
            None
        })();
        let _ = CloseHandle(h);
        result
    }
}

/// Reading the calibration feature report makes the controller send full reports over Bluetooth.
fn ask_full_reports(h: HANDLE, model: Model, feature_len: u16) {
    let id = match model {
        Model::DualSense | Model::DualSenseEdge => 0x05,
        Model::DualShock4 => 0x02,
    };
    let mut buf = vec![0u8; (feature_len as usize).max(41)];
    buf[0] = id;
    unsafe {
        let _ = HidD_GetFeature(h, buf.as_mut_ptr() as *mut _, buf.len() as u32);
    }
}

/// Connected PlayStation controllers with their battery level.
pub fn scan() -> Vec<Pad> {
    let mut out: Vec<Pad> = Vec::new();
    for iface in sony_interfaces() {
        if iface.container.is_some() && out.iter().any(|p| p.container == iface.container) {
            continue;
        }
        if let Some((model, pid, bluetooth, battery, charging)) = read_pad(&iface.path) {
            out.push(Pad { name: model.name().to_string(), pid, container: iface.container, bluetooth, battery, charging });
        }
    }
    out
}
