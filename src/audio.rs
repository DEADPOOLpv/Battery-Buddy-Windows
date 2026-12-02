//! Sound devices (outputs and inputs), their volume, switching the default device, and the
//! per-app mixer: each app's volume, mute and which output device it plays on.

use std::collections::HashMap;
use std::ffi::c_void;

use windows::core::{Interface, IUnknown, GUID, HRESULT, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Flow {
    Output,
    Input,
}

impl Flow {
    fn edf(self) -> EDataFlow {
        match self {
            Flow::Output => eRender,
            Flow::Input => eCapture,
        }
    }
    fn idx(self) -> usize {
        match self {
            Flow::Output => 0,
            Flow::Input => 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OutputDevice {
    pub id: String,
    pub name: String,
}

/// One app in the mixer (all of its sound sessions, on every output device, grouped together).
#[derive(Clone, Debug)]
pub struct AppSession {
    /// Grouping key: the program's file path (or "pid:N" / "system").
    pub key: String,
    pub name: String,
    pub exe: Option<String>,
    pub pids: Vec<u32>,
    pub volume: f32,
    pub muted: bool,
    pub playing: bool,
    pub system: bool,
    /// The output device the app was sent to (None = follows the Windows default).
    pub routed_to: Option<String>,
}

pub struct Audio {
    enumerator: Option<IMMDeviceEnumerator>,
    volume: [Option<(String, IAudioEndpointVolume)>; 2],
    managers: HashMap<String, IAudioSessionManager2>,
    names: HashMap<String, String>,
    policy: Option<PolicyFactory>,
    policy_tried: bool,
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
            Self {
                enumerator,
                volume: [None, None],
                managers: HashMap::new(),
                names: HashMap::new(),
                policy: None,
                policy_tried: false,
            }
        }
    }

    /// Active devices of one direction and the id of the current default one.
    pub fn devices(&self, flow: Flow) -> (Vec<OutputDevice>, Option<String>) {
        let mut list = Vec::new();
        let Some(e) = &self.enumerator else { return (list, None) };
        unsafe {
            let default_id = e.GetDefaultAudioEndpoint(flow.edf(), eConsole).and_then(|d| d.GetId()).ok().map(pwstr_take);
            if let Ok(coll) = e.EnumAudioEndpoints(flow.edf(), DEVICE_STATE_ACTIVE) {
                let n = coll.GetCount().unwrap_or(0);
                for i in 0..n {
                    let Ok(dev) = coll.Item(i) else { continue };
                    let Ok(id) = dev.GetId().map(pwstr_take) else { continue };
                    let name = dev
                        .OpenPropertyStore(STGM_READ)
                        .and_then(|s| s.GetValue(&PKEY_Device_FriendlyName))
                        .map(|v| v.to_string())
                        .unwrap_or_else(|_| if flow == Flow::Output { "Output device" } else { "Microphone" }.to_string());
                    list.push(OutputDevice { id, name });
                }
            }
            (list, default_id)
        }
    }

    fn endpoint(&mut self, flow: Flow, default_id: &str) -> Option<&IAudioEndpointVolume> {
        let slot = &mut self.volume[flow.idx()];
        let stale = slot.as_ref().map_or(true, |(id, _)| id != default_id);
        if stale {
            *slot = None;
            let e = self.enumerator.as_ref()?;
            unsafe {
                let dev = e.GetDevice(&HSTRING::from(default_id)).ok()?;
                let vol: IAudioEndpointVolume = dev.Activate(CLSCTX_ALL, None).ok()?;
                *slot = Some((default_id.to_string(), vol));
            }
        }
        slot.as_ref().map(|(_, v)| v)
    }

    /// (volume 0..1, muted) of a device.
    pub fn level(&mut self, flow: Flow, id: &str) -> Option<(f32, bool)> {
        let ep = self.endpoint(flow, id)?;
        unsafe {
            let v = ep.GetMasterVolumeLevelScalar().ok()?;
            let m = ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
            Some((v, m))
        }
    }

    pub fn set_level(&mut self, flow: Flow, id: &str, v: f32) {
        if let Some(ep) = self.endpoint(flow, id) {
            unsafe {
                let _ = ep.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), std::ptr::null());
                if v > 0.0 {
                    let _ = ep.SetMute(false, std::ptr::null());
                }
            }
        }
    }

    pub fn set_device_mute(&mut self, flow: Flow, id: &str, mute: bool) {
        if let Some(ep) = self.endpoint(flow, id) {
            unsafe {
                let _ = ep.SetMute(mute, std::ptr::null());
            }
        }
    }

    /// Make `id` the default device of its direction for every role.
    pub fn set_default(&mut self, id: &str) -> bool {
        self.volume = [None, None];
        set_default_endpoint(id)
    }

    // ------------------------------------------------------------------ per-app mixer

    fn manager(&mut self, id: &str) -> Option<IAudioSessionManager2> {
        if let Some(m) = self.managers.get(id) {
            return Some(m.clone());
        }
        let e = self.enumerator.as_ref()?;
        unsafe {
            let dev = e.GetDevice(&HSTRING::from(id)).ok()?;
            let m: IAudioSessionManager2 = dev.Activate(CLSCTX_ALL, None).ok()?;
            self.managers.insert(id.to_string(), m.clone());
            Some(m)
        }
    }

    /// Every sound session on every output device, as (group key, pid, control).
    fn raw_sessions(&mut self) -> Vec<(String, u32, IAudioSessionControl2)> {
        let (outs, _) = self.devices(Flow::Output);
        self.managers.retain(|id, _| outs.iter().any(|o| &o.id == id));
        let mut out = Vec::new();
        for dev in &outs {
            let Some(mgr) = self.manager(&dev.id) else { continue };
            unsafe {
                let Ok(en) = mgr.GetSessionEnumerator() else { continue };
                let n = en.GetCount().unwrap_or(0);
                for i in 0..n {
                    let Ok(ctl) = en.GetSession(i) else { continue };
                    let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else { continue };
                    if ctl.GetState().map_or(true, |s| s == AudioSessionStateExpired) {
                        continue;
                    }
                    let pid = ctl2.GetProcessId().unwrap_or(0);
                    let system = ctl2.IsSystemSoundsSession() == windows::Win32::Foundation::S_OK;
                    let key = if system || pid == 0 {
                        "system".to_string()
                    } else {
                        process_path(pid).map(|p| p.to_lowercase()).unwrap_or_else(|| format!("pid:{pid}"))
                    };
                    out.push((key, pid, ctl2));
                }
            }
        }
        out
    }

    /// The apps that currently have sound sessions, grouped by program.
    pub fn sessions(&mut self) -> Vec<AppSession> {
        let raw = self.raw_sessions();
        let mut apps: Vec<AppSession> = Vec::new();
        for (key, pid, ctl) in raw {
            let (vol, muted) = unsafe {
                match ctl.cast::<ISimpleAudioVolume>() {
                    Ok(v) => (v.GetMasterVolume().unwrap_or(1.0), v.GetMute().map(|b| b.as_bool()).unwrap_or(false)),
                    Err(_) => (1.0, false),
                }
            };
            let playing = unsafe { ctl.GetState().map_or(false, |s| s == AudioSessionStateActive) };
            if let Some(a) = apps.iter_mut().find(|a| a.key == key) {
                if !a.pids.contains(&pid) {
                    a.pids.push(pid);
                }
                a.playing |= playing;
                // Show the loudest session's level and only call it muted when every one is.
                a.volume = a.volume.max(vol);
                a.muted &= muted;
                continue;
            }
            let system = key == "system";
            let exe = if system || key.starts_with("pid:") { None } else { process_path(pid) };
            let name = if system {
                "System sounds".to_string()
            } else {
                let display = unsafe { ctl.GetDisplayName().ok().map(pwstr_take).unwrap_or_default() };
                self.app_name(&key, exe.as_deref(), &display, pid)
            };
            apps.push(AppSession { key, name, exe, pids: vec![pid], volume: vol, muted, playing, system, routed_to: None });
        }
        // Where each app was sent (asked once per app).
        let routes: Vec<Option<String>> = apps
            .iter()
            .map(|a| if a.system { None } else { a.pids.first().and_then(|p| self.app_route(*p)) })
            .collect();
        for (a, r) in apps.iter_mut().zip(routes) {
            a.routed_to = r;
        }
        apps.sort_by(|a, b| a.system.cmp(&b.system).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        apps
    }

    fn app_name(&mut self, key: &str, exe: Option<&str>, display: &str, pid: u32) -> String {
        if let Some(n) = self.names.get(key) {
            return n.clone();
        }
        let name = exe
            .and_then(file_description)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| (!display.is_empty() && !display.starts_with('@')).then(|| display.to_string()))
            .or_else(|| {
                exe.and_then(|p| std::path::Path::new(p).file_stem().map(|s| {
                    let s = s.to_string_lossy().to_string();
                    let mut c = s.chars();
                    match c.next() {
                        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                        None => s,
                    }
                }))
            })
            .unwrap_or_else(|| format!("App {pid}"));
        self.names.insert(key.to_string(), name.clone());
        name
    }

    fn for_each_session(&mut self, key: &str, mut f: impl FnMut(&ISimpleAudioVolume)) {
        for (k, _, ctl) in self.raw_sessions() {
            if k == key {
                if let Ok(v) = ctl.cast::<ISimpleAudioVolume>() {
                    f(&v);
                }
            }
        }
    }

    pub fn set_app_volume(&mut self, key: &str, v: f32) {
        let v = v.clamp(0.0, 1.0);
        self.for_each_session(key, |s| unsafe {
            let _ = s.SetMasterVolume(v, std::ptr::null());
            if v > 0.0 {
                let _ = s.SetMute(false, std::ptr::null());
            }
        });
    }

    pub fn set_app_mute(&mut self, key: &str, mute: bool) {
        self.for_each_session(key, |s| unsafe {
            let _ = s.SetMute(mute, std::ptr::null());
        });
    }

    fn policy(&mut self) -> Option<&PolicyFactory> {
        if !self.policy_tried {
            self.policy_tried = true;
            self.policy = PolicyFactory::new();
        }
        self.policy.as_ref()
    }

    /// Whether this copy of Windows lets apps be sent to their own output device.
    pub fn can_route_apps(&mut self) -> bool {
        self.policy().is_some()
    }

    fn app_route(&mut self, pid: u32) -> Option<String> {
        let raw = self.policy()?.get(pid, Flow::Output)?;
        Some(strip_device_path(&raw))
    }

    /// Send an app to an output device (None = back to the Windows default).
    pub fn route_app(&mut self, pids: &[u32], device: Option<&str>) -> bool {
        let Some(p) = self.policy() else { return false };
        let mut ok = true;
        for pid in pids {
            ok &= p.set(*pid, Flow::Output, device);
        }
        ok
    }
}

// ---------------------------------------------------------------------------- processes

fn process_path(pid: u32) -> Option<String> {
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        r.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// The "File description" of a program (what Windows shows as its name).
fn file_description(path: &str) -> Option<String> {
    use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
    unsafe {
        let wide = HSTRING::from(path);
        let size = GetFileVersionInfoSizeW(PCWSTR(wide.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(wide.as_ptr()), 0, size, data.as_mut_ptr() as *mut c_void).ok()?;
        let mut ptr: *mut c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let mut langs: Vec<(u16, u16)> = Vec::new();
        if VerQueryValueW(data.as_ptr() as *const c_void, windows::core::w!("\\VarFileInfo\\Translation"), &mut ptr, &mut len).as_bool() && len >= 4 {
            let n = len as usize / 4;
            let p = ptr as *const u16;
            for i in 0..n {
                langs.push((*p.add(i * 2), *p.add(i * 2 + 1)));
            }
        }
        langs.push((0x0409, 0x04b0));
        langs.push((0x0409, 0x04e4));
        for (lang, cp) in langs {
            let q = HSTRING::from(format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\FileDescription"));
            let mut p: *mut c_void = std::ptr::null_mut();
            let mut l = 0u32;
            if VerQueryValueW(data.as_ptr() as *const c_void, PCWSTR(q.as_ptr()), &mut p, &mut l).as_bool() && l > 1 {
                let s = std::slice::from_raw_parts(p as *const u16, l as usize);
                let end = s.iter().position(|c| *c == 0).unwrap_or(s.len());
                let text = String::from_utf16_lossy(&s[..end]).trim().to_string();
                if !text.is_empty() {
                    return Some(text);
                }
            }
        }
        None
    }
}

/// A program's icon as RGBA pixels (size x size), for the mixer list.
pub fn app_icon(path: &str, size: i32) -> Option<(usize, usize, Vec<u8>)> {
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, PrivateExtractIconsW, HICON, ICONINFO};
    unsafe {
        let mut name = [0u16; 260];
        let wide: Vec<u16> = path.encode_utf16().collect();
        if wide.len() >= name.len() {
            return None;
        }
        name[..wide.len()].copy_from_slice(&wide);
        let mut icons = [HICON::default(); 1];
        let mut ids = [0u32; 1];
        let n = PrivateExtractIconsW(&name, 0, size, size, Some(&mut icons), Some(ids.as_mut_ptr()), 0);
        if n == 0 || n == u32::MAX || icons[0].is_invalid() {
            return None;
        }
        let icon = icons[0];
        let mut info = ICONINFO::default();
        let result = (|| {
            GetIconInfo(icon, &mut info).ok()?;
            let dc = CreateCompatibleDC(None);
            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = size;
            bmi.bmiHeader.biHeight = -size;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB.0;
            let mut px = vec![0u8; (size * size * 4) as usize];
            let got = GetDIBits(dc, info.hbmColor, 0, size as u32, Some(px.as_mut_ptr() as *mut c_void), &mut bmi, DIB_RGB_COLORS);
            let _ = DeleteDC(dc);
            if got == 0 {
                return None;
            }
            let has_alpha = px.chunks(4).any(|c| c[3] != 0);
            for c in px.chunks_mut(4) {
                c.swap(0, 2); // BGRA -> RGBA
                if !has_alpha {
                    c[3] = 255;
                }
            }
            Some((size as usize, size as usize, px))
        })();
        if !info.hbmColor.is_invalid() {
            let _ = DeleteObject(info.hbmColor);
        }
        if !info.hbmMask.is_invalid() {
            let _ = DeleteObject(info.hbmMask);
        }
        let _ = DestroyIcon(icon);
        result
    }
}

// ---------------------------------------------------------------------------- default device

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

// ---------------------------------------------------------------------------- per-app device

// Windows 10/11 keep a per-app output device (Settings > Sound > Volume mixer). Its factory
// has no published header either; it's a WinRT activation factory reached by name.
const IID_POLICY_FACTORY_NEW: GUID = GUID::from_u128(0xab3d4648_e242_459f_b02f_541c70306324);
const IID_POLICY_FACTORY_OLD: GUID = GUID::from_u128(0x2a59116d_6c4f_45e0_a74f_707e3fef9258);
const SLOT_SET_PERSISTED: usize = 25;
const SLOT_GET_PERSISTED: usize = 26;
const MMDEV_PREFIX: &str = "\\\\?\\SWD#MMDEVAPI#";
const RENDER_SUFFIX: &str = "#{e6327cad-dcec-4949-ae8a-991e976a79d2}";
const CAPTURE_SUFFIX: &str = "#{2eef81be-33fa-4800-9670-1cd474972c3f}";

struct PolicyFactory {
    ptr: *mut c_void,
}

impl Drop for PolicyFactory {
    fn drop(&mut self) {
        unsafe {
            let vtbl = *(self.ptr as *const *const usize);
            type Release = unsafe extern "system" fn(*mut c_void) -> u32;
            let release: Release = std::mem::transmute(*vtbl.add(2));
            release(self.ptr);
        }
    }
}

fn strip_device_path(raw: &str) -> String {
    let s = raw.strip_prefix(MMDEV_PREFIX).unwrap_or(raw);
    let s = s.strip_suffix(RENDER_SUFFIX).or_else(|| s.strip_suffix(CAPTURE_SUFFIX)).unwrap_or(s);
    s.to_string()
}

impl PolicyFactory {
    fn new() -> Option<Self> {
        use windows::Win32::System::WinRT::{IActivationFactory, RoGetActivationFactory};
        unsafe {
            let class = HSTRING::from("Windows.Media.Internal.AudioPolicyConfig");
            let f: IActivationFactory = RoGetActivationFactory(&class).ok()?;
            for iid in [IID_POLICY_FACTORY_NEW, IID_POLICY_FACTORY_OLD] {
                let mut p: *mut c_void = std::ptr::null_mut();
                if f.query(&iid, &mut p).is_ok() && !p.is_null() {
                    return Some(Self { ptr: p });
                }
            }
            None
        }
    }

    fn slot(&self, i: usize) -> usize {
        unsafe { *(*(self.ptr as *const *const usize)).add(i) }
    }

    fn set(&self, pid: u32, flow: Flow, device: Option<&str>) -> bool {
        type SetFn = unsafe extern "system" fn(*mut c_void, u32, i32, i32, *mut c_void) -> HRESULT;
        unsafe {
            let set: SetFn = std::mem::transmute(self.slot(SLOT_SET_PERSISTED));
            let full = device.map(|id| {
                let suffix = if flow == Flow::Output { RENDER_SUFFIX } else { CAPTURE_SUFFIX };
                HSTRING::from(format!("{MMDEV_PREFIX}{id}{suffix}"))
            });
            let raw: *mut c_void = match &full {
                Some(h) => std::mem::transmute_copy(h),
                None => std::ptr::null_mut(),
            };
            let mut ok = true;
            for role in [eConsole, eMultimedia] {
                ok &= set(self.ptr, pid, flow.edf().0, role.0, raw).is_ok();
            }
            drop(full);
            ok
        }
    }

    fn get(&self, pid: u32, flow: Flow) -> Option<String> {
        type GetFn = unsafe extern "system" fn(*mut c_void, u32, i32, i32, *mut HSTRING) -> HRESULT;
        unsafe {
            let get: GetFn = std::mem::transmute(self.slot(SLOT_GET_PERSISTED));
            let mut out = HSTRING::new();
            if get(self.ptr, pid, flow.edf().0, eMultimedia.0, &mut out).is_err() {
                return None;
            }
            let s = out.to_string();
            (!s.is_empty()).then_some(s)
        }
    }
}
