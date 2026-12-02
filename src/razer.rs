//! Battery level of Razer wireless mice/keyboards on a 2.4 GHz HyperSpeed receiver.
//!
//! Razer devices answer 90-byte HID "feature reports" (the protocol documented by the
//! open-source openrazer project): we send "get battery" (class 0x07, id 0x80) and
//! "get charging" (0x07, 0x84) and read the reply. Windows doesn't know these levels
//! itself, so this is read straight from the receiver.

use std::collections::HashMap;
use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::HumanInterfaceDevice::*;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Storage::FileSystem::*;

use crate::bluetooth::{guess_kind, BtDevice, DeviceKind, Link};

const RAZER_VID: u16 = 0x1532;
const REPORT_LEN: usize = 91; // report id + 90 bytes

struct Found {
    name: String,
    kind: DeviceKind,
    battery: Option<u8>,
    charging: bool,
}

fn crc(r: &[u8]) -> u8 {
    r[2..88].iter().fold(0u8, |a, b| a ^ b)
}

/// Sends one command and returns the 80 argument bytes of the reply.
fn query(h: HANDLE, class: u8, id: u8, size: u8, tid_hint: &mut Option<u8>) -> Option<[u8; 80]> {
    let tids: Vec<u8> = match tid_hint {
        Some(t) => vec![*t],
        None => vec![0x1f, 0xff, 0x3f, 0x9f],
    };
    for tid in tids {
        let mut buf = [0u8; REPORT_LEN];
        {
            let r = &mut buf[1..];
            r[1] = tid;
            r[5] = size;
            r[6] = class;
            r[7] = id;
            r[88] = crc(r);
        }
        unsafe {
            if !HidD_SetFeature(h, buf.as_ptr() as *const _, REPORT_LEN as u32).as_bool() {
                return None;
            }
        }
        for _ in 0..6 {
            std::thread::sleep(Duration::from_millis(35));
            let mut resp = [0u8; REPORT_LEN];
            let ok = unsafe { HidD_GetFeature(h, resp.as_mut_ptr() as *mut _, REPORT_LEN as u32).as_bool() };
            if !ok {
                return None;
            }
            let r = &resp[1..];
            match r[0] {
                0x01 => continue, // busy: ask again
                0x02 if r[6] == class && r[7] == id => {
                    *tid_hint = Some(tid);
                    let mut args = [0u8; 80];
                    args.copy_from_slice(&r[8..88]);
                    return Some(args);
                }
                _ => break, // failure / timeout / wrong id: try the next transaction id
            }
        }
    }
    None
}

fn product_string(h: HANDLE) -> Option<String> {
    let mut buf = [0u16; 128];
    unsafe {
        if HidD_GetProductString(h, buf.as_mut_ptr() as *mut _, (buf.len() * 2) as u32).as_bool() {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
            return (!s.is_empty()).then_some(s);
        }
    }
    None
}

fn interface_paths() -> Vec<String> {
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
            // u64-aligned buffer for the variable-length detail struct.
            let mut buf = vec![0u64; (needed as usize + 7) / 8];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(set, &data, Some(detail), needed, None, None).is_err() {
                continue;
            }
            let p = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
            let mut len = 0;
            while *p.add(len) != 0 && len < 2048 {
                len += 1;
            }
            let path = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
            if path.to_ascii_lowercase().contains("vid_1532") {
                out.push(path);
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    out
}

/// Razer wireless devices on a receiver. A receiver whose device is asleep or off shows
/// up as "not connected".
pub fn scan() -> Vec<BtDevice> {
    let mut found: HashMap<u16, Found> = HashMap::new();
    for path in interface_paths() {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let Ok(h) = CreateFileW(
                PCWSTR(wide.as_ptr()),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                HANDLE::default(),
            ) else {
                continue;
            };
            let mut attrs = HIDD_ATTRIBUTES { Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as u32, ..Default::default() };
            let mut caps = HIDP_CAPS::default();
            let mut usable = HidD_GetAttributes(h, &mut attrs).as_bool() && attrs.VendorID == RAZER_VID;
            if usable {
                let mut pp = PHIDP_PREPARSED_DATA::default();
                if HidD_GetPreparsedData(h, &mut pp).as_bool() {
                    let _ = HidP_GetCaps(pp, &mut caps);
                    let _ = HidD_FreePreparsedData(pp);
                }
                usable = caps.FeatureReportByteLength as usize >= REPORT_LEN;
            }
            let pid = attrs.ProductID;
            let done = found.get(&pid).is_some_and(|f| f.battery.is_some());
            if usable && !done {
                let name = product_string(h).unwrap_or_else(|| format!("Razer device {pid:04X}"));
                let mut kind = guess_kind(&name, None);
                if caps.UsagePage == 0x01 && caps.Usage == 0x02 {
                    kind = DeviceKind::Mouse;
                } else if caps.UsagePage == 0x01 && caps.Usage == 0x06 && kind == DeviceKind::Other {
                    kind = DeviceKind::Keyboard;
                }
                let mut tid = None;
                let battery = query(h, 0x07, 0x80, 0x02, &mut tid).map(|a| ((a[1] as u32 * 100 + 127) / 255).min(100) as u8);
                let charging = battery.is_some() && query(h, 0x07, 0x84, 0x02, &mut tid).is_some_and(|a| a[1] != 0);
                let entry = found.entry(pid).or_insert(Found { name: name.clone(), kind, battery: None, charging: false });
                if battery.is_some() {
                    *entry = Found { name, kind, battery, charging };
                }
            }
            let _ = CloseHandle(h);
        }
    }
    let mut out: Vec<BtDevice> = found
        .into_iter()
        .map(|(pid, f)| BtDevice {
            id: format!("razer-{pid:04x}"),
            name: f.name,
            battery: f.battery,
            connected: f.battery.is_some(),
            link: Link::Dongle,
            kind: f.kind,
            charging: f.charging,
            last_level: None,
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}
