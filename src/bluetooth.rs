//! Reads paired Bluetooth devices and the battery level Windows reports for them.
//!
//! Windows publishes the battery level of hands-free headsets and Bluetooth LE
//! devices (that expose the Battery Service) as a device property on one of the
//! device's PnP nodes. All nodes of one physical device share a "container id",
//! so we group by it, take the name from the top-level Bluetooth node and the
//! battery level from whichever node has it.

use std::collections::HashMap;

use windows::core::{w, GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::Properties::*;
use windows::Win32::Foundation::HWND;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Headphones,
    Speaker,
    Mouse,
    Keyboard,
    Gamepad,
    Phone,
    Other,
}

/// How the device talks to the PC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    Bluetooth,
    BluetoothLe,
    /// A USB wireless receiver ("dongle").
    Dongle,
    /// A USB cable.
    Usb,
}

impl Link {
    pub fn label(self) -> &'static str {
        match self {
            Link::Bluetooth => "Bluetooth",
            Link::BluetoothLe => "Bluetooth LE",
            Link::Dongle => "2.4 GHz",
            Link::Usb => "USB",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BtDevice {
    /// Container id, stable for the device.
    pub id: String,
    pub name: String,
    pub battery: Option<u8>,
    pub connected: bool,
    pub link: Link,
    pub kind: DeviceKind,
    pub charging: bool,
    /// Last level seen while connected (remembered between runs).
    pub last_level: Option<u8>,
}

const DEVPKEY_BLUETOOTH_BATTERY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5),
    pid: 2,
};
/// "Is connected" flag that Windows sets on Bluetooth device nodes.
const DEVPKEY_BT_IS_CONNECTED: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x83da6326_97a6_4088_9453_a1923f573b29),
    pid: 15,
};
/// Bluetooth "class of device" (classic devices).
const DEVPKEY_BT_CLASS_OF_DEVICE: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x2bd67d8b_8beb_48d5_87e0_6cda3428040a),
    pid: 10,
};
const GUID_DEVCLASS_BLUETOOTH: GUID = GUID::from_u128(0xe0cbf06c_cd8b_4647_bb8a_263b43f0f974);
/// Container id used for the PC itself (local radio services).
const LOCAL_CONTAINER: GUID = GUID::from_u128(0x00000000_0000_0000_ffff_ffffffffffff);

#[derive(Default)]
struct Agg {
    name: Option<String>,
    fallback_name: Option<String>,
    battery: Option<u8>,
    connected: Option<bool>,
    low_energy: bool,
    cod: Option<u32>,
    has_primary: bool,
}

fn get_prop(set: HDEVINFO, data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<(u32, Vec<u8>)> {
    unsafe {
        let mut ty = DEVPROPTYPE::default();
        let mut buf = vec![0u8; 512];
        let mut needed = 0u32;
        let ok = SetupDiGetDevicePropertyW(set, data, key, &mut ty, Some(&mut buf), Some(&mut needed), 0);
        if ok.is_err() {
            if needed as usize > buf.len() && needed < 65536 {
                buf.resize(needed as usize, 0);
                SetupDiGetDevicePropertyW(set, data, key, &mut ty, Some(&mut buf), Some(&mut needed), 0).ok()?;
            } else {
                return None;
            }
        }
        buf.truncate(needed as usize);
        Some((ty.0, buf))
    }
}

fn prop_string(set: HDEVINFO, data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<String> {
    let (ty, buf) = get_prop(set, data, key)?;
    if ty != DEVPROP_TYPE_STRING.0 {
        return None;
    }
    let wide: Vec<u16> = buf.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    let s = String::from_utf16_lossy(&wide[..end]).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn prop_u8(set: HDEVINFO, data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<u8> {
    let (ty, buf) = get_prop(set, data, key)?;
    if ty == DEVPROP_TYPE_BYTE.0 && !buf.is_empty() {
        Some(buf[0])
    } else {
        None
    }
}

fn prop_u32(set: HDEVINFO, data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<u32> {
    let (ty, buf) = get_prop(set, data, key)?;
    if ty == DEVPROP_TYPE_UINT32.0 && buf.len() >= 4 {
        Some(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]))
    } else {
        None
    }
}

fn prop_bool(set: HDEVINFO, data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<bool> {
    let (ty, buf) = get_prop(set, data, key)?;
    if ty == DEVPROP_TYPE_BOOLEAN.0 && !buf.is_empty() {
        Some(buf[0] != 0)
    } else {
        None
    }
}

pub(crate) fn prop_guid(set: HDEVINFO, data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<GUID> {
    let (ty, buf) = get_prop(set, data, key)?;
    if ty == DEVPROP_TYPE_GUID.0 && buf.len() >= 16 {
        let mut b = [0u8; 16];
        b.copy_from_slice(&buf[..16]);
        Some(GUID::from_u128(u128::from_be_bytes(guid_bytes_to_be(b))))
    } else {
        None
    }
}

/// GUIDs are stored with the first three fields little-endian.
fn guid_bytes_to_be(b: [u8; 16]) -> [u8; 16] {
    [b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]]
}

fn instance_id(set: HDEVINFO, data: &SP_DEVINFO_DATA) -> String {
    unsafe {
        let mut buf = [0u16; 512];
        let mut needed = 0u32;
        if SetupDiGetDeviceInstanceIdW(set, data, Some(&mut buf), Some(&mut needed)).is_ok() {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..end])
        } else {
            String::new()
        }
    }
}

fn scan_enumerator(enumerator: PCWSTR, map: &mut HashMap<u128, Agg>) {
    unsafe {
        let Ok(set) = SetupDiGetClassDevsW(None, enumerator, HWND::default(), DIGCF_ALLCLASSES | DIGCF_PRESENT) else {
            return;
        };
        let mut i = 0u32;
        loop {
            let mut data = SP_DEVINFO_DATA { cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            if SetupDiEnumDeviceInfo(set, i, &mut data).is_err() {
                break;
            }
            i += 1;
            let Some(container) = prop_guid(set, &data, &DEVPKEY_Device_ContainerId) else { continue };
            if container == LOCAL_CONTAINER || container == GUID::zeroed() {
                continue;
            }
            let id = instance_id(set, &data).to_ascii_uppercase();
            let agg = map.entry(container.to_u128()).or_default();
            let is_primary = data.ClassGuid == GUID_DEVCLASS_BLUETOOTH
                && (id.starts_with("BTHENUM\\DEV_") || id.starts_with("BTHLE\\DEV_"));
            if id.starts_with("BTHLE") {
                agg.low_energy = true;
            }
            let name = prop_string(set, &data, &DEVPKEY_Device_FriendlyName)
                .or_else(|| prop_string(set, &data, &DEVPKEY_NAME));
            if is_primary {
                agg.has_primary = true;
                if name.is_some() {
                    agg.name = name;
                }
                if let Some(cod) = prop_u32(set, &data, &DEVPKEY_BT_CLASS_OF_DEVICE) {
                    agg.cod = Some(cod);
                }
            } else if agg.fallback_name.is_none() {
                agg.fallback_name = name;
            }
            if let Some(b) = prop_u8(set, &data, &DEVPKEY_BLUETOOTH_BATTERY) {
                if b <= 100 {
                    // Prefer the highest-quality (non-zero) reading if several nodes report.
                    agg.battery = Some(agg.battery.map_or(b, |old| old.max(b)));
                }
            }
            if let Some(c) = prop_bool(set, &data, &DEVPKEY_BT_IS_CONNECTED) {
                agg.connected = Some(agg.connected.unwrap_or(false) || c);
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
}

pub fn guess_kind(name: &str, cod: Option<u32>) -> DeviceKind {
    if let Some(cod) = cod {
        let major = (cod >> 8) & 0x1f;
        let minor = (cod >> 2) & 0x3f;
        match major {
            0x02 => return DeviceKind::Phone,
            0x04 => {
                return match minor {
                    0x05 | 0x0a | 0x0b => DeviceKind::Speaker,
                    _ => DeviceKind::Headphones,
                }
            }
            0x05 => {
                let kb = minor & 0x10 != 0;
                let pointer = minor & 0x20 != 0;
                if kb && !pointer {
                    return DeviceKind::Keyboard;
                }
                if pointer && !kb {
                    return DeviceKind::Mouse;
                }
                if minor & 0x0f == 0x01 || minor & 0x0f == 0x02 {
                    return DeviceKind::Gamepad;
                }
            }
            _ => {}
        }
    }
    let n = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| n.contains(w));
    if has(&["headphone", "headset", "buds", "earbud", "pods", "ear", "hands-free", "wh-", "wf-"]) {
        DeviceKind::Headphones
    } else if has(&["speaker", "soundbar", "boom"]) {
        DeviceKind::Speaker
    } else if has(&["mouse", "trackpad", "mx "]) {
        DeviceKind::Mouse
    } else if has(&["keyboard", "keys"]) {
        DeviceKind::Keyboard
    } else if has(&["controller", "gamepad", "joy"]) {
        DeviceKind::Gamepad
    } else if has(&["phone", "galaxy"]) {
        DeviceKind::Phone
    } else {
        DeviceKind::Other
    }
}

/// Paired Bluetooth devices, connected ones first.
pub fn scan() -> Vec<BtDevice> {
    let mut map: HashMap<u128, Agg> = HashMap::new();
    for e in [w!("BTHENUM"), w!("BTHLE"), w!("BTHLEDEVICE")] {
        scan_enumerator(e, &mut map);
    }
    let mut out: Vec<BtDevice> = map
        .into_iter()
        .filter(|(_, a)| a.has_primary)
        .filter_map(|(id, a)| {
            let name = a.name.or(a.fallback_name)?;
            let connected = a.connected.unwrap_or(a.battery.is_some());
            Some(BtDevice {
                id: format!("{:032x}", id),
                kind: guess_kind(&name, a.cod),
                name,
                // A battery reading for a device that's not connected is stale.
                battery: if connected { a.battery } else { None },
                connected,
                link: if a.low_energy { Link::BluetoothLe } else { Link::Bluetooth },
                charging: false,
                last_level: None,
            })
        })
        .collect();
    out.sort_by(|a, b| b.connected.cmp(&a.connected).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}

/// Sample devices used only by `--demo`.
pub fn demo_devices() -> Vec<BtDevice> {
    vec![
        BtDevice { id: "demo1".into(), name: "Wireless Headphones".into(), battery: Some(82), connected: true, link: Link::Bluetooth, charging: false, last_level: None, kind: DeviceKind::Headphones },
        BtDevice { id: "demo2".into(), name: "Travel Mouse".into(), battery: Some(34), connected: true, link: Link::Dongle, charging: false, last_level: None, kind: DeviceKind::Mouse },
        BtDevice { id: "demo3".into(), name: "Slim Keyboard".into(), battery: Some(12), connected: true, link: Link::BluetoothLe, charging: false, last_level: None, kind: DeviceKind::Keyboard },
        BtDevice { id: "demo4".into(), name: "Kitchen Speaker".into(), battery: None, connected: false, link: Link::Bluetooth, charging: false, last_level: Some(64), kind: DeviceKind::Speaker },
    ]
}
