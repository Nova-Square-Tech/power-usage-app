//! Drawing surface: Direct2D onto an in-memory bitmap. The software renderer keeps the graphics card asleep
//! and saves loading its driver into this process.
use std::cell::RefCell;
use windows::core::{w, Interface, Result};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows_numerics::{Matrix3x2, Vector2};

pub const TEXT: u32 = 0xEFEFEF;
pub const MUTED: u32 = 0x9C9C9C;
pub const LINE: u32 = 0x333333;
pub const SURFACE: u32 = 0x191919;
pub const ACCENT: u32 = 0x338CED;
pub const WARN: u32 = 0xFBB315;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rect { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }
impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Rect { Rect { x, y, w, h } }
    pub fn has(&self, p: (f32, f32)) -> bool { p.0 >= self.x && p.1 >= self.y && p.0 < self.x + self.w && p.1 < self.y + self.h }
    fn d2d(&self) -> D2D_RECT_F { D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h } }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Align { Left, Right, Center }

/// A bitmap in memory that GDI can copy to a window.
pub struct Surface { pub dc: HDC, bitmap: HBITMAP, old: HGDIOBJ, pub bits: *mut u32, pub width: i32, pub height: i32 }

impl Surface {
    pub fn new(width: i32, height: i32) -> Result<Surface> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: 40, biWidth: width, biHeight: -height, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
            let mut bits = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) { Ok(b) => b, Err(e) => { let _ = DeleteDC(dc); return Err(e); } };
            let old = SelectObject(dc, bitmap.into());
            Ok(Surface { dc, bitmap, old, bits: bits as _, width, height })
        }
    }
}
impl Drop for Surface {
    fn drop(&mut self) { unsafe { SelectObject(self.dc, self.old); let _ = DeleteObject(self.bitmap.into()); let _ = DeleteDC(self.dc); } }
}

pub struct Canvas {
    factory: ID2D1Factory,
    target: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    write: IDWriteFactory,
    formats: RefCell<Vec<(u32, bool, IDWriteTextFormat, IDWriteInlineObject)>>,
    /// Text that did not fit its place, collected for the layout check.
    pub clipped: RefCell<Vec<String>>,
}

fn color(c: u32, alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: (c >> 16 & 255) as f32 / 255.0, g: (c >> 8 & 255) as f32 / 255.0, b: (c & 255) as f32 / 255.0, a: alpha }
}

impl Canvas {
    pub fn new() -> Result<Canvas> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let target = factory.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0, dpiY: 96.0, ..Default::default()
            })?;
            let brush = target.CreateSolidColorBrush(&color(0, 1.0), None)?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            Ok(Canvas { factory, target, brush, write: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?, formats: Default::default(), clipped: Default::default() })
        }
    }

    /// Draws one frame. `scale` turns layout units into pixels.
    pub fn frame(&self, s: &Surface, scale: f32, back: Option<u32>, paint: impl FnOnce(&Canvas)) -> Result<()> {
        unsafe {
            self.target.BindDC(s.dc, &RECT { left: 0, top: 0, right: s.width, bottom: s.height })?;
            self.target.BeginDraw();
            self.target.SetTransform(&Matrix3x2 { M11: scale, M12: 0.0, M21: 0.0, M22: scale, M31: 0.0, M32: 0.0 });
            self.target.Clear(Some(&back.map_or(color(0, 0.0), |b| color(b, 1.0))));
            paint(self);
            self.target.EndDraw(None, None)?;
            let _ = GdiFlush();
            Ok(())
        }
    }

    fn ink(&self, c: u32, alpha: f32) -> &ID2D1SolidColorBrush { unsafe { self.brush.SetColor(&color(c, alpha)) }; &self.brush }

    pub fn fill(&self, r: Rect, radius: f32, c: u32) { self.fill_alpha(r, radius, c, 1.0) }
    pub fn fill_alpha(&self, r: Rect, radius: f32, c: u32, alpha: f32) {
        unsafe { self.target.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius }, self.ink(c, alpha)) }
    }
    pub fn outline(&self, r: Rect, radius: f32, c: u32) {
        let r = Rect::new(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0);
        unsafe { self.target.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius }, self.ink(c, 1.0), 1.0, None) }
    }
    pub fn dot(&self, x: f32, y: f32, radius: f32, c: u32) {
        unsafe { self.target.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { X: x, Y: y }, radiusX: radius, radiusY: radius }, self.ink(c, 1.0)) }
    }
    pub fn line(&self, a: (f32, f32), b: (f32, f32), width: f32, c: u32) {
        unsafe { self.target.DrawLine(Vector2 { X: a.0, Y: a.1 }, Vector2 { X: b.0, Y: b.1 }, self.ink(c, 1.0), width, None) }
    }
    pub fn clip(&self, r: Rect, paint: impl FnOnce()) {
        unsafe { self.target.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_ALIASED) };
        paint();
        unsafe { self.target.PopAxisAlignedClip() };
    }

    /// A line through the points. With a base height, also a light wash down to it.
    pub fn path(&self, points: &[(f32, f32)], base: Option<f32>, width: f32, c: u32) {
        if points.len() < 2 { return; }
        let shape = |close: Option<f32>| -> Result<ID2D1PathGeometry> {
            unsafe {
                let g = self.factory.CreatePathGeometry()?;
                let sink = g.Open()?;
                let at = |p: (f32, f32)| Vector2 { X: p.0, Y: p.1 };
                sink.BeginFigure(at(points[0]), if close.is_some() { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW });
                let mut rest: Vec<Vector2> = points[1..].iter().map(|p| at(*p)).collect();
                if let Some(y) = close { rest.push(at((points[points.len() - 1].0, y))); rest.push(at((points[0].0, y))); }
                sink.AddLines(&rest);
                sink.EndFigure(if close.is_some() { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
                sink.Close()?;
                Ok(g)
            }
        };
        unsafe {
            if let Some(y) = base { if let Ok(g) = shape(Some(y)) { self.target.FillGeometry(&g, self.ink(c, 0.1), None); } }
            if let Ok(g) = shape(None) { self.target.DrawGeometry(&g, self.ink(c, 1.0), width, None); }
        }
    }

    fn layout(&self, text: &str, size: f32, bold: bool, width: f32, wrap: bool) -> Result<IDWriteTextLayout> {
        let key = (size * 10.0) as u32;
        let mut formats = self.formats.borrow_mut();
        if !formats.iter().any(|f| f.0 == key && f.1 == bold) {
            unsafe {
                let weight = if bold { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
                let f = self.write.CreateTextFormat(w!("Segoe UI"), None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us"))?;
                let dots = self.write.CreateEllipsisTrimmingSign(&f)?;
                formats.push((key, bold, f, dots));
            }
        }
        let f = formats.iter().find(|f| f.0 == key && f.1 == bold).unwrap();
        unsafe {
            let l = self.write.CreateTextLayout(&text.encode_utf16().collect::<Vec<_>>(), &f.2, width, 10_000.0)?;
            if !wrap {
                l.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                l.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() }, &f.3)?;
            }
            Ok(l)
        }
    }

    pub fn measure(&self, text: &str, size: f32, bold: bool) -> f32 {
        let mut m = DWRITE_TEXT_METRICS::default();
        if let Ok(l) = self.layout(text, size, bold, 100_000.0, false) { unsafe { let _ = l.GetMetrics(&mut m); } }
        m.width
    }

    /// One line of text at the top left of a box `width` wide. Returns the width it took.
    #[allow(clippy::too_many_arguments)]
    pub fn text(&self, x: f32, y: f32, width: f32, text: &str, size: f32, bold: bool, c: u32, align: Align) -> f32 {
        if text.is_empty() { return 0.0; }
        let natural = self.measure(text, size, bold);
        if natural > width + 0.5 { self.clipped.borrow_mut().push(format!("{text} ({natural:.0} in {width:.0})")); }
        let taken = natural.min(width);
        let x = match align { Align::Left => x, Align::Right => x + width - taken, Align::Center => x + (width - taken) / 2.0 };
        if let Ok(l) = self.layout(text, size, bold, taken + 0.5, false) { self.put(&l, x, y, c); }
        taken
    }

    /// Wrapped text. Returns its height.
    pub fn paragraph(&self, x: f32, y: f32, width: f32, text: &str, size: f32, c: u32) -> f32 {
        let Ok(l) = self.layout(text, size, false, width, true) else { return 0.0 };
        self.put(&l, x, y, c);
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe { let _ = l.GetMetrics(&mut m); }
        m.height
    }

    fn put(&self, l: &IDWriteTextLayout, x: f32, y: f32, c: u32) {
        let l: IDWriteTextLayout = l.cast().unwrap();
        unsafe { self.target.DrawTextLayout(Vector2 { X: x, Y: y }, &l, self.ink(c, 1.0), D2D1_DRAW_TEXT_OPTIONS_NONE) }
    }
}
