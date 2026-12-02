//! Output devices, master volume and switching the default output device.

use std::ffi::c_void;

use windows::core::{Interface, IUnknown, GUID, HRESULT, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

#[derive(Clone, Debug, PartialEq)]
pub struct OutputDevice {
    pub id: String,
    pub name: String,
}

pub struct Audio {
    enumerator: Option<IMMDeviceEnumerator>,
    volume: Option<(String, IAudioEndpointVolume)>,
}

fn pwstr_take(p: PWSTR) -> String {
    unsafe {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const c_void));
        s
    }
}

impl Audio {
    pub fn new() -> Self {
        unsafe {
            // The UI thread is already an STA (set up by the window library); this is a no-op then.
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let enumerator: Option<IMMDeviceEnumerator> = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok();
            Self { enumerator, volume: None }
        }
    }

    /// Active output devices and the id of the current default one.
    pub fn outputs(&self) -> (Vec<OutputDevice>, Option<String>) {
        let mut list = Vec::new();
        let Some(e) = &self.enumerator else { return (list, None) };
        unsafe {
            let default_id = e
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .and_then(|d| d.GetId())
                .ok()
                .map(pwstr_take);
            if let Ok(coll) = e.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) {
                let n = coll.GetCount().unwrap_or(0);
                for i in 0..n {
                    let Ok(dev) = coll.Item(i) else { continue };
                    let Ok(id) = dev.GetId().map(pwstr_take) else { continue };
                    let name = dev
                        .OpenPropertyStore(STGM_READ)
                        .and_then(|s| s.GetValue(&PKEY_Device_FriendlyName))
                        .map(|v| v.to_string())
                        .unwrap_or_else(|_| "Output device".to_string());
                    list.push(OutputDevice { id, name });
                }
            }
            (list, default_id)
        }
    }

    fn endpoint(&mut self, default_id: &str) -> Option<&IAudioEndpointVolume> {
        let stale = self.volume.as_ref().map_or(true, |(id, _)| id != default_id);
        if stale {
            self.volume = None;
            let e = self.enumerator.as_ref()?;
            unsafe {
                let dev = e.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
                let vol: IAudioEndpointVolume = dev.Activate(CLSCTX_ALL, None).ok()?;
                self.volume = Some((default_id.to_string(), vol));
            }
        }
        self.volume.as_ref().map(|(_, v)| v)
    }

    /// (volume 0..1, muted)
    pub fn volume(&mut self, default_id: &str) -> Option<(f32, bool)> {
        let ep = self.endpoint(default_id)?;
        unsafe {
            let v = ep.GetMasterVolumeLevelScalar().ok()?;
            let m = ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
            Some((v, m))
        }
    }

    pub fn set_volume(&mut self, default_id: &str, v: f32) {
        if let Some(ep) = self.endpoint(default_id) {
            unsafe {
                let _ = ep.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), std::ptr::null());
                if v > 0.0 {
                    let _ = ep.SetMute(false, std::ptr::null());
                }
            }
        }
    }

    pub fn set_mute(&mut self, default_id: &str, mute: bool) {
        if let Some(ep) = self.endpoint(default_id) {
            unsafe {
                let _ = ep.SetMute(mute, std::ptr::null());
            }
        }
    }

    /// Make `id` the default output for every role (console, multimedia, communications).
    pub fn set_default(&mut self, id: &str) -> bool {
        self.volume = None;
        set_default_endpoint(id)
    }
}

// The "policy config" COM object is how Windows' own sound settings switch the default
// device. It has no published header, so it's called through its vtable directly.
const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const IID_IPOLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
const IID_IPOLICY_CONFIG_VISTA: GUID = GUID::from_u128(0x568b9108_44bf_40b4_9006_86afe5b5a620);

fn set_default_endpoint(id: &str) -> bool {
    unsafe {
        let Ok(unk) = CoCreateInstance::<_, IUnknown>(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) else {
            return false;
        };
        // Both interface versions have SetDefaultEndpoint at the same slot.
        let mut p: *mut c_void = std::ptr::null_mut();
        let mut slot = 13usize;
        if unk.query(&IID_IPOLICY_CONFIG, &mut p).is_err() || p.is_null() {
            p = std::ptr::null_mut();
            if unk.query(&IID_IPOLICY_CONFIG_VISTA, &mut p).is_err() || p.is_null() {
                return false;
            }
            slot = 12;
        }
        let vtbl = *(p as *const *const usize);
        type SetDefaultEndpoint = unsafe extern "system" fn(*mut c_void, PCWSTR, i32) -> HRESULT;
        type Release = unsafe extern "system" fn(*mut c_void) -> u32;
        let set: SetDefaultEndpoint = std::mem::transmute(*vtbl.add(slot));
        let release: Release = std::mem::transmute(*vtbl.add(2));
        let wide = HSTRING::from(id);
        let mut ok = true;
        for role in [eConsole, eMultimedia, eCommunications] {
            ok &= set(p, PCWSTR(wide.as_ptr()), role.0).is_ok();
        }
        release(p);
        ok
    }
}
