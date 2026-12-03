//! Window-level look of the panel: rounded or square corners, dark title colouring, and the
//! Windows 11 acrylic blur behind it. Uses only documented DWM attributes.

use windows::Win32::Foundation::{BOOL, HWND};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWCP_ROUND, DWMWINDOWATTRIBUTE,
};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_STYLE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU,
};

use crate::theme::Backdrop;

/// Sets one DWM attribute from a plain value.
fn set_attr<T: Copy>(hwnd: HWND, attr: DWMWINDOWATTRIBUTE, value: T) -> bool {
    let size = u32::try_from(std::mem::size_of::<T>()).unwrap_or(0);
    // SAFETY: `value` is a live local of the exact size passed; DWM copies it before returning.
    unsafe { DwmSetWindowAttribute(hwnd, attr, &value as *const T as *const _, size).is_ok() }
}

/// The window library leaves the system-menu / minimise / maximise style bits on its
/// borderless window. Normally invisible, but once the frame is extended into the window
/// (needed for the blur) Windows draws those caption buttons on top of the panel.
fn remove_caption_buttons(hwnd: HWND) {
    let unwanted = (WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0) as isize;
    // SAFETY: reading and writing the style of our own top-level window; SWP_FRAMECHANGED
    // makes Windows re-evaluate the frame without moving, sizing or activating it.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        if style & unwanted != 0 {
            SetWindowLongPtrW(hwnd, GWL_STYLE, style & !unwanted);
            let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
        }
    }
}

/// Applies corners, light/dark and backdrop. Returns false when the blur isn't available
/// (Windows 10 and early Windows 11), in which case the panel stays translucent.
pub fn apply(hwnd_raw: isize, backdrop: Backdrop, rounded: bool, dark: bool) -> bool {
    if hwnd_raw == 0 {
        return false;
    }
    let hwnd = HWND(hwnd_raw as *mut _);
    remove_caption_buttons(hwnd);
    let corners = if rounded { DWMWCP_ROUND } else { DWMWCP_DONOTROUND };
    let _ = set_attr(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, corners);
    // Tints the acrylic dark or light to match the theme.
    let _ = set_attr(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, BOOL::from(dark));
    let blur = backdrop == Backdrop::Blur;
    let ok = set_attr(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, if blur { DWMSBT_TRANSIENTWINDOW } else { DWMSBT_NONE });
    // The system backdrop only shows through where the frame covers the client area. The
    // glass is grown up from the bottom edge rather than "everywhere" (-1): extending the
    // top edge would also bring in the caption area, where Windows paints its own buttons.
    let m = if blur && ok { MARGINS { cxLeftWidth: 0, cxRightWidth: 0, cyTopHeight: 0, cyBottomHeight: 16_000 } } else { MARGINS::default() };
    // SAFETY: `m` is a live MARGINS for the duration of the call; `hwnd` is our own window.
    let _ = unsafe { DwmExtendFrameIntoClientArea(hwnd, &m) };
    !blur || ok
}
