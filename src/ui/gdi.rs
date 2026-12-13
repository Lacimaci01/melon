//! GDI drawing: a back buffer, fonts, text, flat fills, icon glyphs and
//! alpha-blended favicons. Fill colors use the DC brush, so painting
//! allocates no GDI objects.

use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;

use super::theme::Metrics;
use crate::platform::windows::{from_wide, wide};

/* ---------------- geometry ---------------- */

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub l: i32,
    pub t: i32,
    pub r: i32,
    pub b: i32,
}

impl Rect {
    pub const fn new(l: i32, t: i32, r: i32, b: i32) -> Self {
        Self { l, t, r, b }
    }

    pub const fn xywh(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { l: x, t: y, r: x + w, b: y + h }
    }

    pub fn w(&self) -> i32 {
        self.r - self.l
    }

    pub fn h(&self) -> i32 {
        self.b - self.t
    }

    pub fn is_empty(&self) -> bool {
        self.r <= self.l || self.b <= self.t
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.l && x < self.r && y >= self.t && y < self.b
    }

    pub fn inset(&self, dx: i32, dy: i32) -> Self {
        Self { l: self.l + dx, t: self.t + dy, r: self.r - dx, b: self.b - dy }
    }

    pub fn intersect(&self, o: &Rect) -> Rect {
        Rect { l: self.l.max(o.l), t: self.t.max(o.t), r: self.r.min(o.r), b: self.b.min(o.b) }
    }

    /// A `w`x`h` rect centered in this one.
    pub fn center(&self, w: i32, h: i32) -> Rect {
        Rect::xywh(self.l + (self.w() - w) / 2, self.t + (self.h() - h) / 2, w, h)
    }

    pub fn to_win(self) -> RECT {
        RECT { left: self.l, top: self.t, right: self.r, bottom: self.b }
    }

    pub fn from_win(r: &RECT) -> Self {
        Self { l: r.left, t: r.top, r: r.right, b: r.bottom }
    }
}

/* ---------------- fonts ---------------- */

fn create_font(height: i32, weight: i32, face: &str) -> HFONT {
    let face = wide(face);
    // SAFETY: valid NUL-terminated face name.
    unsafe {
        CreateFontW(
            -height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            (DEFAULT_PITCH as u32) | (FF_DONTCARE as u32),
            face.as_ptr(),
        )
    }
}

/// The face GDI actually mapped `font` to.
fn actual_face(font: HFONT) -> String {
    // SAFETY: screen DC borrowed and released; font selected and restored.
    unsafe {
        let dc = GetDC(null_mut());
        let old = SelectObject(dc, font as HGDIOBJ);
        let mut buf = [0u16; 64];
        GetTextFaceW(dc, buf.len() as i32, buf.as_mut_ptr());
        SelectObject(dc, old);
        ReleaseDC(null_mut(), dc);
        from_wide(&buf)
    }
}

fn icon_font(height: i32) -> HFONT {
    let fluent = create_font(height, FW_NORMAL as i32, "Segoe Fluent Icons");
    if actual_face(fluent).eq_ignore_ascii_case("Segoe Fluent Icons") {
        return fluent;
    }
    // SAFETY: font created above and not selected anywhere.
    unsafe { DeleteObject(fluent as HGDIOBJ) };
    create_font(height, FW_NORMAL as i32, "Segoe MDL2 Assets")
}

/// All fonts for one DPI.
pub struct Fonts {
    pub ui: HFONT,
    pub ui_bold: HFONT,
    pub small: HFONT,
    pub title: HFONT,
    pub icon: HFONT,
    pub icon_small: HFONT,
}

impl Fonts {
    pub fn new(m: &Metrics) -> Self {
        Self {
            ui: create_font(m.font_ui, FW_NORMAL as i32, "Segoe UI"),
            ui_bold: create_font(m.font_ui, FW_SEMIBOLD as i32, "Segoe UI"),
            small: create_font(m.font_small, FW_NORMAL as i32, "Segoe UI"),
            title: create_font(m.font_title, FW_SEMIBOLD as i32, "Segoe UI"),
            icon: icon_font(m.font_icon),
            icon_small: icon_font(m.font_icon_small),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for f in [self.ui, self.ui_bold, self.small, self.title, self.icon, self.icon_small] {
            // SAFETY: fonts owned by this struct; callers deselect before drop.
            unsafe { DeleteObject(f as HGDIOBJ) };
        }
    }
}

/* ---------------- back buffer ---------------- */

/// An off-screen bitmap the window paints into before one BitBlt.
pub struct BackBuffer {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    w: i32,
    h: i32,
}

impl Default for BackBuffer {
    fn default() -> Self {
        Self { dc: null_mut(), bitmap: null_mut(), old: null_mut(), w: 0, h: 0 }
    }
}

impl BackBuffer {
    /// Returns a memory DC of at least `w`x`h`, compatible with `target`.
    pub fn prepare(&mut self, target: HDC, w: i32, h: i32) -> HDC {
        let w = w.max(1);
        let h = h.max(1);
        // SAFETY: GDI objects owned by this struct.
        unsafe {
            if self.dc.is_null() {
                self.dc = CreateCompatibleDC(target);
                SetBkMode(self.dc, TRANSPARENT as i32);
            }
            if self.w < w || self.h < h {
                if !self.bitmap.is_null() {
                    SelectObject(self.dc, self.old);
                    DeleteObject(self.bitmap as HGDIOBJ);
                }
                // Grow with headroom so live resizing does not reallocate
                // on every step.
                self.w = w.max(self.w) + 64;
                self.h = h.max(self.h) + 64;
                self.bitmap = CreateCompatibleBitmap(target, self.w, self.h);
                self.old = SelectObject(self.dc, self.bitmap as HGDIOBJ);
            }
        }
        self.dc
    }

    pub fn present(&self, target: HDC, area: Rect) {
        // SAFETY: both DCs valid during WM_PAINT.
        unsafe { BitBlt(target, area.l, area.t, area.w(), area.h(), self.dc, area.l, area.t, SRCCOPY) };
    }

    /// Frees the bitmap (e.g. while minimized).
    pub fn release(&mut self) {
        // SAFETY: owned objects.
        unsafe {
            if !self.bitmap.is_null() {
                SelectObject(self.dc, self.old);
                DeleteObject(self.bitmap as HGDIOBJ);
                self.bitmap = null_mut();
            }
        }
        self.w = 0;
        self.h = 0;
    }
}

impl Drop for BackBuffer {
    fn drop(&mut self) {
        self.release();
        if !self.dc.is_null() {
            // SAFETY: owned DC.
            unsafe { DeleteDC(self.dc) };
        }
    }
}

/* ---------------- drawing ---------------- */

pub fn fill(dc: HDC, r: Rect, color: u32) {
    if r.is_empty() {
        return;
    }
    let rc = r.to_win();
    // SAFETY: valid DC; the stock DC brush is never deleted.
    unsafe {
        SetDCBrushColor(dc, color);
        FillRect(dc, &rc, GetStockObject(DC_BRUSH) as HBRUSH);
    }
}

/// 1px outline inside `r`.
pub fn frame(dc: HDC, r: Rect, color: u32) {
    fill(dc, Rect::new(r.l, r.t, r.r, r.t + 1), color);
    fill(dc, Rect::new(r.l, r.b - 1, r.r, r.b), color);
    fill(dc, Rect::new(r.l, r.t, r.l + 1, r.b), color);
    fill(dc, Rect::new(r.r - 1, r.t, r.r, r.b), color);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// Single-line text, vertically centered, ellipsized at the end.
pub fn text(dc: HDC, r: Rect, s: &str, font: HFONT, color: u32, align: Align) {
    if r.is_empty() || s.is_empty() {
        return;
    }
    let w: Vec<u16> = s.encode_utf16().collect();
    let mut rc = r.to_win();
    let a = match align {
        Align::Left => DT_LEFT,
        Align::Center => DT_CENTER,
        Align::Right => DT_RIGHT,
    };
    // SAFETY: valid DC, font and buffer.
    unsafe {
        let old = SelectObject(dc, font as HGDIOBJ);
        SetTextColor(dc, color);
        DrawTextW(
            dc,
            w.as_ptr(),
            w.len() as i32,
            &mut rc,
            a | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        SelectObject(dc, old);
    }
}

/// Word-wrapped text from the top of `r`; returns the height used.
pub fn paragraph(dc: HDC, r: Rect, s: &str, font: HFONT, color: u32) -> i32 {
    if r.is_empty() || s.is_empty() {
        return 0;
    }
    let w: Vec<u16> = s.encode_utf16().collect();
    let mut rc = r.to_win();
    // SAFETY: valid DC, font and buffer.
    unsafe {
        let old = SelectObject(dc, font as HGDIOBJ);
        SetTextColor(dc, color);
        let mut measure = rc;
        DrawTextW(dc, w.as_ptr(), w.len() as i32, &mut measure, DT_WORDBREAK | DT_NOPREFIX | DT_CALCRECT);
        DrawTextW(dc, w.as_ptr(), w.len() as i32, &mut rc, DT_WORDBREAK | DT_NOPREFIX | DT_END_ELLIPSIS);
        SelectObject(dc, old);
        measure.bottom - measure.top
    }
}

pub fn text_width(dc: HDC, s: &str, font: HFONT) -> i32 {
    if s.is_empty() {
        return 0;
    }
    let w: Vec<u16> = s.encode_utf16().collect();
    let mut size = SIZE { cx: 0, cy: 0 };
    // SAFETY: valid DC, font and buffer.
    unsafe {
        let old = SelectObject(dc, font as HGDIOBJ);
        GetTextExtentPoint32W(dc, w.as_ptr(), w.len() as i32, &mut size);
        SelectObject(dc, old);
    }
    size.cx
}

/// One icon-font glyph centered in `r`.
pub fn glyph(dc: HDC, r: Rect, g: char, font: HFONT, color: u32) {
    let mut buf = [0u16; 2];
    let s = g.encode_utf16(&mut buf);
    let mut rc = r.to_win();
    // SAFETY: valid DC, font and buffer.
    unsafe {
        let old = SelectObject(dc, font as HGDIOBJ);
        SetTextColor(dc, color);
        DrawTextW(dc, s.as_ptr(), s.len() as i32, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(dc, old);
    }
}

/* ---------------- images ---------------- */

/// A premultiplied 32-bit bitmap for AlphaBlend, pre-scaled to its display
/// size so drawing never stretches.
pub struct Image {
    bitmap: HBITMAP,
    pub size: i32,
}

impl Image {
    /// From straight-alpha RGBA of `src` x `src` pixels, box-filtered to
    /// `dst` x `dst`.
    pub fn from_rgba(rgba: &[u8], src: usize, dst: i32) -> Option<Self> {
        if src == 0 || rgba.len() != src * src * 4 || dst <= 0 || dst > 256 {
            return None;
        }
        let d = dst as usize;
        let scaled = resample(rgba, src, d);
        // SAFETY: top-down 32bpp DIB of d*d pixels; we write exactly that.
        unsafe {
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = dst;
            bmi.bmiHeader.biHeight = -dst;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;
            let mut bits: *mut core::ffi::c_void = null_mut();
            let bitmap = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bitmap.is_null() || bits.is_null() {
                return None;
            }
            let out = std::slice::from_raw_parts_mut(bits as *mut u8, d * d * 4);
            for (o, px) in out.chunks_exact_mut(4).zip(scaled.chunks_exact(4)) {
                let a = px[3] as u32;
                o[0] = ((px[2] as u32 * a + 127) / 255) as u8;
                o[1] = ((px[1] as u32 * a + 127) / 255) as u8;
                o[2] = ((px[0] as u32 * a + 127) / 255) as u8;
                o[3] = a as u8;
            }
            Some(Self { bitmap, size: dst })
        }
    }

    pub fn draw(&self, dc: HDC, x: i32, y: i32) {
        // SAFETY: temporary memory DC, bitmap selected and restored.
        unsafe {
            let mem = CreateCompatibleDC(dc);
            let old = SelectObject(mem, self.bitmap as HGDIOBJ);
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            AlphaBlend(dc, x, y, self.size, self.size, mem, 0, 0, self.size, self.size, blend);
            SelectObject(mem, old);
            DeleteDC(mem);
        }
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        // SAFETY: owned bitmap, never left selected.
        unsafe { DeleteObject(self.bitmap as HGDIOBJ) };
    }
}

/// The application icon (icon group 1 in melon.exe's resources, built from
/// res/melon.ico) at one pixel size, for drawing in the UI. Windows scales it
/// from the nearest larger frame of the icon.
pub struct Logo {
    icon: windows_sys::Win32::UI::WindowsAndMessaging::HICON,
    pub size: i32,
}

impl Logo {
    pub fn load(size: i32) -> Option<Self> {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::Controls::LoadIconWithScaleDown;
        if size <= 0 {
            return None;
        }
        let mut icon = null_mut();
        // SAFETY: our own module; the resource id is passed as an ordinal
        // (MAKEINTRESOURCE(1)); the icon handle is owned by the result.
        let hr = unsafe { LoadIconWithScaleDown(GetModuleHandleW(null_mut()), 1 as _, size, size, &mut icon) };
        (hr >= 0 && !icon.is_null()).then_some(Self { icon, size })
    }

    pub fn draw(&self, dc: HDC, x: i32, y: i32) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{DI_NORMAL, DrawIconEx};
        // SAFETY: owned icon handle, valid DC.
        unsafe { DrawIconEx(dc, x, y, self.icon, self.size, self.size, 0, null_mut(), DI_NORMAL) };
    }
}

impl Drop for Logo {
    fn drop(&mut self) {
        // SAFETY: icon created by LoadIconWithScaleDown, owned here.
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon(self.icon) };
    }
}

/// Area-averaging resample of square RGBA, weighting color by alpha so
/// transparent pixels do not darken edges.
pub fn resample(rgba: &[u8], src: usize, dst: usize) -> Vec<u8> {
    if src == dst {
        return rgba.to_vec();
    }
    let mut out = vec![0u8; dst * dst * 4];
    let scale = src as f32 / dst as f32;
    for oy in 0..dst {
        let y0 = oy as f32 * scale;
        let y1 = y0 + scale;
        for ox in 0..dst {
            let x0 = ox as f32 * scale;
            let x1 = x0 + scale;
            let (mut r, mut g, mut b, mut a, mut wsum) = (0f32, 0f32, 0f32, 0f32, 0f32);
            let mut sy = y0.floor() as usize;
            while (sy as f32) < y1 && sy < src {
                let wy = (y1.min(sy as f32 + 1.0) - y0.max(sy as f32)).max(0.0);
                let mut sx = x0.floor() as usize;
                while (sx as f32) < x1 && sx < src {
                    let wx = (x1.min(sx as f32 + 1.0) - x0.max(sx as f32)).max(0.0);
                    let w = wx * wy;
                    let p = &rgba[(sy * src + sx) * 4..][..4];
                    let pa = p[3] as f32;
                    r += p[0] as f32 * pa * w;
                    g += p[1] as f32 * pa * w;
                    b += p[2] as f32 * pa * w;
                    a += pa * w;
                    wsum += w;
                    sx += 1;
                }
                sy += 1;
            }
            let o = &mut out[(oy * dst + ox) * 4..][..4];
            if a > 0.0 {
                o[0] = (r / a).round().clamp(0.0, 255.0) as u8;
                o[1] = (g / a).round().clamp(0.0, 255.0) as u8;
                o[2] = (b / a).round().clamp(0.0, 255.0) as u8;
            }
            o[3] = if wsum > 0.0 { (a / wsum).round().clamp(0.0, 255.0) as u8 } else { 0 };
        }
    }
    out
}

/// Measures text without a window (layout before the first paint).
pub fn measure(s: &str, font: HFONT) -> i32 {
    // SAFETY: screen DC borrowed and released.
    unsafe {
        let dc = GetDC(null_mut());
        let w = text_width(dc, s, font);
        ReleaseDC(null_mut(), dc);
        w
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_ops() {
        let r = Rect::xywh(10, 10, 100, 50);
        assert!(r.contains(10, 10) && !r.contains(110, 10));
        assert_eq!(r.center(20, 10), Rect::xywh(50, 30, 20, 10));
        assert_eq!(r.inset(5, 5).w(), 90);
        assert!(Rect::new(5, 5, 5, 10).is_empty());
    }

    #[test]
    fn resample_keeps_opaque_color_and_alpha() {
        let src = 4;
        let mut rgba = vec![0u8; src * src * 4];
        for px in rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&[200, 100, 50, 255]);
        }
        let out = resample(&rgba, src, 2);
        assert_eq!(out.len(), 16);
        assert_eq!(&out[..4], &[200, 100, 50, 255]);

        // Half transparent black/white mix: color comes only from opaque pixels.
        let mut rgba = vec![0u8; 2 * 2 * 4];
        rgba[..4].copy_from_slice(&[255, 255, 255, 255]);
        let out = resample(&rgba, 2, 1);
        assert_eq!(&out[..3], &[255, 255, 255]);
        assert!((out[3] as i32 - 64).abs() <= 1);
    }
}
