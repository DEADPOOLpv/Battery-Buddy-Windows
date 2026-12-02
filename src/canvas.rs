//! A tiny software painter for tray icons and the on-screen Caps Lock popup:
//! anti-aliased rounded rectangles and circles, plus text rendered by GDI as a mask.

use windows::core::HSTRING;
use windows::Win32::Foundation::{COLORREF, HANDLE, RECT, SIZE};
use windows::Win32::Graphics::Gdi::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba(pub f32, pub f32, pub f32, pub f32);

impl Rgba {
    pub const fn hex(rgb: u32, a: f32) -> Self {
        Rgba(
            ((rgb >> 16) & 0xff) as f32 / 255.0,
            ((rgb >> 8) & 0xff) as f32 / 255.0,
            (rgb & 0xff) as f32 / 255.0,
            a,
        )
    }
}

/// Width in pixels of `text` drawn with the given font.
pub fn measure(text: &str, size: i32, weight: i32, face: &str) -> i32 {
    unsafe {
        let dc = CreateCompatibleDC(HDC::default());
        let face_w = HSTRING::from(face);
        let font = CreateFontW(
            -size, 0, 0, 0, weight, 0, 0, 0,
            DEFAULT_CHARSET.0 as u32,
            OUT_TT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            ANTIALIASED_QUALITY.0 as u32,
            0,
            &face_w,
        );
        let old = SelectObject(dc, font);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut ext = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &wide, &mut ext);
        SelectObject(dc, old);
        let _ = DeleteObject(font);
        let _ = DeleteDC(dc);
        ext.cx
    }
}

/// The Windows icon font: Segoe Fluent Icons (Windows 11) or Segoe MDL2 Assets (Windows 10).
pub fn icon_face() -> Option<&'static str> {
    use std::sync::OnceLock;
    static FACE: OnceLock<Option<&'static str>> = OnceLock::new();
    *FACE.get_or_init(|| {
        let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
        if std::path::Path::new(&format!("{dir}\\Fonts\\SegoeIcons.ttf")).exists() {
            Some("Segoe Fluent Icons")
        } else if std::path::Path::new(&format!("{dir}\\Fonts\\segmdl2.ttf")).exists() {
            Some("Segoe MDL2 Assets")
        } else {
            None
        }
    })
}

/// Premultiplied RGBA float pixels.
pub struct Canvas {
    pub w: i32,
    pub h: i32,
    px: Vec<[f32; 4]>,
}

fn rrect_sdf(px: f32, py: f32, x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let r = r.min(w * 0.5).min(h * 0.5);
    let qx = (px - cx).abs() - (w * 0.5 - r);
    let qy = (py - cy).abs() - (h * 0.5 - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Self {
        Self { w, h, px: vec![[0.0; 4]; (w * h).max(0) as usize] }
    }

    fn blend(&mut self, i: usize, c: Rgba, cov: f32) {
        let a = (c.3 * cov).clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let p = &mut self.px[i];
        let inv = 1.0 - a;
        p[0] = c.0 * a + p[0] * inv;
        p[1] = c.1 * a + p[1] * inv;
        p[2] = c.2 * a + p[2] * inv;
        p[3] = a + p[3] * inv;
    }

    fn shape(&mut self, x: f32, y: f32, w: f32, h: f32, c: Rgba, sdf: impl Fn(f32, f32) -> f32) {
        let x0 = (x.floor() as i32 - 1).max(0);
        let y0 = (y.floor() as i32 - 1).max(0);
        let x1 = ((x + w).ceil() as i32 + 1).min(self.w);
        let y1 = ((y + h).ceil() as i32 + 1).min(self.h);
        for py in y0..y1 {
            for px in x0..x1 {
                let d = sdf(px as f32 + 0.5, py as f32 + 0.5);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let i = (py * self.w + px) as usize;
                    self.blend(i, c, cov);
                }
            }
        }
    }

    pub fn fill_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Rgba) {
        self.shape(x, y, w, h, c, |px, py| rrect_sdf(px, py, x, y, w, h, r));
    }

    pub fn stroke_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, t: f32, c: Rgba) {
        // Stroke centred inside the rect edge.
        let (ix, iy, iw, ih) = (x + t * 0.5, y + t * 0.5, w - t, h - t);
        let ir = (r - t * 0.5).max(0.0);
        self.shape(x, y, w, h, c, |px, py| rrect_sdf(px, py, ix, iy, iw, ih, ir).abs() - t * 0.5);
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, c: Rgba) {
        self.shape(cx - r, cy - r, r * 2.0, r * 2.0, c, |px, py| ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r);
    }

    /// Draws `text` centred in the given box, shrinking the font until it fits the width.
    pub fn text(&mut self, text: &str, x: i32, y: i32, w: i32, h: i32, size: i32, weight: i32, face: &str, c: Rgba, left: bool) {
        if w <= 0 || h <= 0 || text.is_empty() {
            return;
        }
        unsafe {
            let dc = CreateCompatibleDC(HDC::default());
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, HANDLE::default(), 0) else {
                let _ = DeleteDC(dc);
                return;
            };
            let old_bmp = SelectObject(dc, bmp);
            let face_w = HSTRING::from(face);
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            let mut size = size.max(4);
            let mut font;
            loop {
                font = CreateFontW(
                    -size, 0, 0, 0, weight, 0, 0, 0,
                    DEFAULT_CHARSET.0 as u32,
                    OUT_TT_PRECIS.0 as u32,
                    CLIP_DEFAULT_PRECIS.0 as u32,
                    ANTIALIASED_QUALITY.0 as u32,
                    0,
                    &face_w,
                );
                let old = SelectObject(dc, font);
                let mut ext = SIZE::default();
                let _ = GetTextExtentPoint32W(dc, &wide, &mut ext);
                SelectObject(dc, old);
                if ext.cx <= w || size <= 5 {
                    break;
                }
                let _ = DeleteObject(font);
                size -= 1;
            }
            let old_font = SelectObject(dc, font);
            SetTextColor(dc, COLORREF(0x00ffffff));
            SetBkMode(dc, TRANSPARENT);
            let mut rc = RECT { left: 0, top: 0, right: w, bottom: h };
            let align = if left { DT_LEFT } else { DT_CENTER };
            DrawTextW(dc, &mut wide, &mut rc, align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            let _ = GdiFlush();
            let data = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
            for py in 0..h {
                for px in 0..w {
                    let i = ((py * w + px) * 4) as usize;
                    let cov = data[i].max(data[i + 1]).max(data[i + 2]) as f32 / 255.0;
                    let (tx, ty) = (x + px, y + py);
                    if cov > 0.0 && tx >= 0 && ty >= 0 && tx < self.w && ty < self.h {
                        let j = (ty * self.w + tx) as usize;
                        self.blend(j, c, cov);
                    }
                }
            }
            SelectObject(dc, old_font);
            let _ = DeleteObject(font);
            SelectObject(dc, old_bmp);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(dc);
        }
    }

    /// Horizontal battery outline with a level fill, like the taskbar battery glyph.
    pub fn battery(&mut self, x: f32, y: f32, w: f32, h: f32, pct: Option<u8>, outline: Rgba, fill: Rgba, scale: f32) {
        let t = (1.2 * scale).max(1.0);
        let nub = (2.0 * scale).max(1.5);
        let bw = w - nub - t * 0.5;
        self.stroke_rrect(x, y, bw, h, h * 0.28, t, outline);
        self.fill_rrect(x + bw + t * 0.3, y + h * 0.3, nub, h * 0.4, nub * 0.4, outline);
        if let Some(p) = pct {
            let inset = t + (1.0 * scale).max(1.0);
            let iw = bw - inset * 2.0;
            let wf = (iw * p as f32 / 100.0).max(1.5 * scale);
            self.fill_rrect(x + inset, y + inset, wf, h - inset * 2.0, (h - inset * 2.0) * 0.25, fill);
        }
    }

    /// BGRA bytes, premultiplied (for layered windows).
    pub fn bgra_premul(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.px.len() * 4);
        for p in &self.px {
            out.push((p[2] * 255.0).round().clamp(0.0, 255.0) as u8);
            out.push((p[1] * 255.0).round().clamp(0.0, 255.0) as u8);
            out.push((p[0] * 255.0).round().clamp(0.0, 255.0) as u8);
            out.push((p[3] * 255.0).round().clamp(0.0, 255.0) as u8);
        }
        out
    }

    /// BGRA bytes, straight alpha (for icons).
    pub fn bgra_straight(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.px.len() * 4);
        for p in &self.px {
            let a = p[3];
            let un = |v: f32| if a > 0.0 { (v / a * 255.0).round().clamp(0.0, 255.0) as u8 } else { 0 };
            out.push(un(p[2]));
            out.push(un(p[1]));
            out.push(un(p[0]));
            out.push((a * 255.0).round().clamp(0.0, 255.0) as u8);
        }
        out
    }
}
