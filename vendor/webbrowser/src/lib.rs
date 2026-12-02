//! Minimal `webbrowser::open` for Windows using ShellExecuteW from shell32.

use std::io;

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: *mut core::ffi::c_void,
        op: *const u16,
        file: *const u16,
        params: *const u16,
        dir: *const u16,
        show: i32,
    ) -> *mut core::ffi::c_void;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Opens `url` in the default browser.
pub fn open(url: &str) -> io::Result<()> {
    let op = wide("open");
    let file = wide(url);
    let r = unsafe { ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), 1) };
    if r as isize > 32 {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::Other, "could not open the link"))
    }
}
