use crate::format::parse_hex_rgb;
use std::cell::RefCell;
use std::collections::HashMap;
use windows::core::{PCWSTR, Result};
use windows::Win32::Foundation::{COLORREF, D2DERR_RECREATE_TARGET, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP,
    HDC, HGDIOBJ,
};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

/// RAII wrapper for a reusable top-down 32-bit BGRA GDI DIBSection + memory DC.
/// Guarantees zero GDI handle leaks on errors or resize.
struct CachedDib {
    mem_dc: HDC,
    hbmp: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
}

impl CachedDib {
    fn new(width: i32, height: i32) -> Result<Self> {
        let w = width.max(1);
        let h = height.max(1);
        unsafe {
            let mem_dc: HDC = CreateCompatibleDC(HDC::default());
            if mem_dc.is_invalid() {
                return Err(windows::core::Error::from_win32());
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbmp = match CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) => b,
                Err(err) => {
                    let _ = DeleteDC(mem_dc);
                    return Err(err);
                }
            };
            let old_obj = SelectObject(mem_dc, hbmp);
            Ok(Self {
                mem_dc,
                hbmp,
                old_obj,
                bits: bits as *mut u8,
                width: w,
                height: h,
            })
        }
    }
}

impl Drop for CachedDib {
    fn drop(&mut self) {
        unsafe {
            if !self.mem_dc.is_invalid() {
                if !self.old_obj.is_invalid() {
                    SelectObject(self.mem_dc, self.old_obj);
                }
                if !self.hbmp.is_invalid() {
                    let _ = DeleteObject(self.hbmp);
                }
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }
}

#[derive(Hash, PartialEq, Eq)]
struct FormatKey {
    family: String,
    size_tenths: u16,
    bold: bool,
    align_right: bool,
}

pub struct D2DRenderer {
    d2d_factory: ID2D1Factory,
    pub dwrite_factory: IDWriteFactory,
    target: RefCell<ID2D1DCRenderTarget>,
    brush: RefCell<Option<ID2D1SolidColorBrush>>,
    text_formats: RefCell<HashMap<FormatKey, IDWriteTextFormat>>,
    dib_cache: RefCell<Option<CachedDib>>,
}

impl D2DRenderer {
    fn create_dc_target(d2d_factory: &ID2D1Factory) -> Result<ID2D1DCRenderTarget> {
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            ..Default::default()
        };
        unsafe {
            let target = d2d_factory.CreateDCRenderTarget(&props)?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            Ok(target)
        }
    }

    pub fn new() -> Result<Self> {
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let target = Self::create_dc_target(&d2d_factory)?;
            Ok(Self {
                d2d_factory,
                dwrite_factory,
                target: RefCell::new(target),
                brush: RefCell::new(None),
                text_formats: RefCell::new(HashMap::new()),
                dib_cache: RefCell::new(None),
            })
        }
    }

    fn recreate_target(&self) -> Result<()> {
        *self.brush.borrow_mut() = None;
        let new_target = Self::create_dc_target(&self.d2d_factory)?;
        *self.target.borrow_mut() = new_target;
        Ok(())
    }

    /// Return the single cached solid-color brush updated to `color`, avoiding
    /// per-draw COM brush allocations.
    fn solid_brush(&self, color: D2D1_COLOR_F) -> Result<ID2D1SolidColorBrush> {
        let mut slot = self.brush.borrow_mut();
        if let Some(b) = slot.as_ref() {
            unsafe {
                b.SetColor(&color);
            }
            return Ok(b.clone());
        }
        let target = self.target.borrow();
        let created = unsafe { target.CreateSolidColorBrush(&color, None)? };
        *slot = Some(created.clone());
        Ok(created)
    }

    /// Return a cached `IDWriteTextFormat` for the given font spec.
    pub fn create_text_format(
        &self,
        font_family: &str,
        font_size: f32,
        bold: bool,
        align_right: bool,
    ) -> Result<IDWriteTextFormat> {
        let size_tenths = (font_size.clamp(6.0, 96.0) * 10.0).round() as u16;
        let key = FormatKey {
            family: font_family.to_string(),
            size_tenths,
            bold,
            align_right,
        };
        if let Some(cached) = self.text_formats.borrow().get(&key) {
            return Ok(cached.clone());
        }

        let family_w: Vec<u16> = font_family.encode_utf16().chain(Some(0)).collect();
        let locale_w: Vec<u16> = "en-US".encode_utf16().chain(Some(0)).collect();
        let weight = if bold {
            DWRITE_FONT_WEIGHT_SEMI_BOLD
        } else {
            DWRITE_FONT_WEIGHT_MEDIUM
        };
        let actual_size = (size_tenths as f32) / 10.0;
        let fmt = unsafe {
            let fmt = self.dwrite_factory.CreateTextFormat(
                PCWSTR(family_w.as_ptr()),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                actual_size,
                PCWSTR(locale_w.as_ptr()),
            )?;
            fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            fmt.SetTextAlignment(if align_right {
                DWRITE_TEXT_ALIGNMENT_TRAILING
            } else {
                DWRITE_TEXT_ALIGNMENT_LEADING
            })?;
            fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            fmt
        };

        let mut cache = self.text_formats.borrow_mut();
        if cache.len() >= 128 {
            cache.clear();
        }
        cache.insert(key, fmt.clone());
        Ok(fmt)
    }

    fn ensure_dib(&self, w: i32, h: i32) -> Result<()> {
        let mut slot = self.dib_cache.borrow_mut();
        let reuse = slot
            .as_ref()
            .map(|d| d.width == w && d.height == h)
            .unwrap_or(false);
        if !reuse {
            *slot = Some(CachedDib::new(w, h)?);
        }
        Ok(())
    }

    fn draw_into_cached_dib<F>(&self, w: i32, h: i32, draw_fn: F) -> Result<()>
    where
        F: Fn(&D2DRenderer, f32, f32) -> Result<()>,
    {
        self.ensure_dib(w, h)?;
        let mem_dc = self
            .dib_cache
            .borrow()
            .as_ref()
            .map(|d| d.mem_dc)
            .unwrap_or_default();
        let rc = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };

        let attempt = || -> Result<()> {
            unsafe {
                let target = self.target.borrow().clone();
                target.BindDC(mem_dc, &rc)?;
                target.BeginDraw();
                target.Clear(Some(&D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                }));
                let inner_res = draw_fn(self, w as f32, h as f32);
                let end_res = target.EndDraw(None, None);
                inner_res?;
                end_res?;
            }
            Ok(())
        };

        match attempt() {
            Ok(()) => Ok(()),
            Err(err) if err.code() == D2DERR_RECREATE_TARGET => {
                self.recreate_target()?;
                attempt()
            }
            Err(err) => Err(err),
        }
    }

    /// Paint a layered window atomically using a reusable 32-bit premultiplied BGRA DIB + UpdateLayeredWindow.
    pub fn paint_layered<F>(
        &self,
        hwnd: HWND,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        draw_fn: F,
    ) -> Result<()>
    where
        F: Fn(&D2DRenderer, f32, f32) -> Result<()>,
    {
        let w = width.max(1);
        let h = height.max(1);
        self.draw_into_cached_dib(w, h, draw_fn)?;

        let dib_ref = self.dib_cache.borrow();
        let Some(dib) = dib_ref.as_ref() else {
            return Ok(());
        };
        unsafe {
            let pt_dst = POINT { x, y };
            let pt_src = POINT { x: 0, y: 0 };
            let sz = SIZE { cx: w, cy: h };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                HDC::default(),
                Some(&pt_dst),
                Some(&sz),
                dib.mem_dc,
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
        Ok(())
    }

    /// Render a widget offscreen via the exact same Direct2D/DirectWrite pipeline
    /// and return premultiplied RGBA8 pixels (`width * height * 4` bytes) for
    /// 1:1 WYSIWYG previews and automated pixel-level verification tests.
    pub fn render_to_rgba<F>(&self, width: i32, height: i32, draw_fn: F) -> Result<Vec<u8>>
    where
        F: Fn(&D2DRenderer, f32, f32) -> Result<()>,
    {
        let w = width.max(1);
        let h = height.max(1);
        self.draw_into_cached_dib(w, h, draw_fn)?;

        let pixel_count = (w as usize) * (h as usize);
        let mut rgba = vec![0u8; pixel_count * 4];
        let dib_ref = self.dib_cache.borrow();
        if let Some(dib) = dib_ref.as_ref() {
            if !dib.bits.is_null() {
                let src = unsafe { std::slice::from_raw_parts(dib.bits, pixel_count * 4) };
                for (dst_px, src_px) in rgba.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                    // Direct2D DIB is premultiplied BGRA; swap B <-> R to premultiplied RGBA.
                    dst_px[0] = src_px[2];
                    dst_px[1] = src_px[1];
                    dst_px[2] = src_px[0];
                    dst_px[3] = src_px[3];
                }
            }
        }
        Ok(rgba)
    }

    pub fn draw_background(
        &self,
        width: f32,
        height: f32,
        bg_hex: &str,
        opacity_pct: u8,
        corner_radius: f32,
        allow_hit_backing: bool,
    ) -> Result<()> {
        let alpha = (opacity_pct.min(100) as f32) / 100.0;
        let rect = D2D_RECT_F {
            left: 0.5,
            top: 0.5,
            right: (width - 0.5).max(1.0),
            bottom: (height - 0.5).max(1.0),
        };
        let r = corner_radius.clamp(0.0, (height * 0.5).max(0.0));
        let rounded = D2D1_ROUNDED_RECT {
            rect,
            radiusX: r,
            radiusY: r,
        };

        let target = self.target.borrow().clone();
        unsafe {
            if alpha <= 0.001 {
                if allow_hit_backing {
                    let hit_brush = self.solid_brush(D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 1.0 / 255.0,
                    })?;
                    target.FillRoundedRectangle(&rounded, &hit_brush);
                }
                return Ok(());
            }

            let (cr, cg, cb) = parse_hex_rgb(bg_hex, (0.06, 0.09, 0.16));
            let bg_brush = self.solid_brush(D2D1_COLOR_F {
                r: cr,
                g: cg,
                b: cb,
                a: alpha,
            })?;
            target.FillRoundedRectangle(&rounded, &bg_brush);

            let border_luma = if (cr * 0.299 + cg * 0.587 + cb * 0.114) > 0.6 {
                0.0
            } else {
                1.0
            };
            let border_brush = self.solid_brush(D2D1_COLOR_F {
                r: border_luma,
                g: border_luma,
                b: border_luma,
                a: (alpha * 0.22).clamp(0.06, 0.22),
            })?;
            target.DrawRoundedRectangle(&rounded, &border_brush, 1.0, None);
        }
        Ok(())
    }

    pub fn draw_text_crisp(
        &self,
        text: &str,
        format: &IDWriteTextFormat,
        rect: D2D_RECT_F,
        color_hex: &str,
        with_shadow: bool,
    ) -> Result<()> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let (r, g, b) = parse_hex_rgb(color_hex, (0.97, 0.98, 0.99));
        let target = self.target.borrow().clone();

        unsafe {
            if with_shadow {
                let shadow_brush = self.solid_brush(D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.85,
                })?;
                let shadow_rect = D2D_RECT_F {
                    left: rect.left + 1.0,
                    top: rect.top + 1.0,
                    right: rect.right + 1.0,
                    bottom: rect.bottom + 1.0,
                };
                target.DrawText(
                    &wide,
                    format,
                    &shadow_rect,
                    &shadow_brush,
                    windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }

            let fg_brush = self.solid_brush(D2D1_COLOR_F { r, g, b, a: 1.0 })?;
            target.DrawText(
                &wide,
                format,
                &rect,
                &fg_brush,
                windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
        Ok(())
    }

    /// Draw a sleek rounded progress bar (track + clamped 0..100% fill).
    pub fn draw_progress_bar(
        &self,
        rect: D2D_RECT_F,
        percent: f64,
        fill_hex: &str,
        text_hex: &str,
        transparent_bg: bool,
    ) -> Result<()> {
        let h = (rect.bottom - rect.top).max(2.0);
        let w = (rect.right - rect.left).max(2.0);
        let radius = h * 0.5;
        let clamped = if percent.is_finite() {
            (percent / 100.0).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };

        let (tr, tg, tb) = parse_hex_rgb(text_hex, (0.95, 0.96, 0.98));
        let (fr, fg, fb) = parse_hex_rgb(fill_hex, (0.22, 0.74, 0.97));
        let target = self.target.borrow().clone();

        unsafe {
            let track_alpha = if transparent_bg { 0.30 } else { 0.16 };
            let track_brush = self.solid_brush(D2D1_COLOR_F {
                r: tr,
                g: tg,
                b: tb,
                a: track_alpha,
            })?;
            let track_rr = D2D1_ROUNDED_RECT {
                rect,
                radiusX: radius,
                radiusY: radius,
            };
            target.FillRoundedRectangle(&track_rr, &track_brush);

            let fill_w = (w * clamped).clamp(0.0, w);
            if fill_w >= 1.5 {
                let fill_brush = self.solid_brush(D2D1_COLOR_F {
                    r: fr,
                    g: fg,
                    b: fb,
                    a: 0.95,
                })?;
                let fill_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: rect.left,
                        top: rect.top,
                        right: rect.left + fill_w.max(h.min(w)),
                        bottom: rect.bottom,
                    },
                    radiusX: radius,
                    radiusY: radius,
                };
                target.FillRoundedRectangle(&fill_rr, &fill_brush);
            }
        }
        Ok(())
    }

    /// Draw a subtle 1 px horizontal divider line.
    pub fn draw_divider(&self, x0: f32, x1: f32, y: f32, color_hex: &str, alpha: f32) -> Result<()> {
        let (r, g, b) = parse_hex_rgb(color_hex, (1.0, 1.0, 1.0));
        let target = self.target.borrow().clone();
        unsafe {
            let brush = self.solid_brush(D2D1_COLOR_F {
                r,
                g,
                b,
                a: alpha.clamp(0.0, 1.0),
            })?;
            target.FillRectangle(
                &D2D_RECT_F {
                    left: x0,
                    top: y,
                    right: x1,
                    bottom: y + 1.0,
                },
                &brush,
            );
        }
        Ok(())
    }

    /// Draw a vertical utilization bar (bottom-up fill) for CPU core equalizers.
    pub fn draw_vertical_bar(
        &self,
        rect: D2D_RECT_F,
        percent: f64,
        fill_hex: &str,
        text_hex: &str,
        transparent_bg: bool,
    ) -> Result<()> {
        let h = (rect.bottom - rect.top).max(2.0);
        let w = (rect.right - rect.left).max(2.0);
        let radius = (w * 0.35).min(3.0);
        let clamped = if percent.is_finite() {
            (percent / 100.0).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let (tr, tg, tb) = parse_hex_rgb(text_hex, (0.95, 0.96, 0.98));
        let (fr, fg, fb) = parse_hex_rgb(fill_hex, (0.22, 0.74, 0.97));
        let target = self.target.borrow().clone();
        unsafe {
            let track_brush = self.solid_brush(D2D1_COLOR_F {
                r: tr,
                g: tg,
                b: tb,
                a: if transparent_bg { 0.28 } else { 0.14 },
            })?;
            target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: radius,
                    radiusY: radius,
                },
                &track_brush,
            );

            let fill_h = (h * clamped).clamp(0.0, h);
            if fill_h >= 1.5 {
                let fill_brush = self.solid_brush(D2D1_COLOR_F {
                    r: fr,
                    g: fg,
                    b: fb,
                    a: 0.95,
                })?;
                target.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: rect.left,
                            top: rect.bottom - fill_h,
                            right: rect.right,
                            bottom: rect.bottom,
                        },
                        radiusX: radius,
                        radiusY: radius,
                    },
                    &fill_brush,
                );
            }
        }
        Ok(())
    }

    /// Draw a tinted rounded heatmap tile (used by the CPU Core Grid layout).
    pub fn draw_tinted_tile(
        &self,
        rect: D2D_RECT_F,
        fill_hex: &str,
        alpha: f32,
        radius: f32,
    ) -> Result<()> {
        let (r, g, b) = parse_hex_rgb(fill_hex, (0.22, 0.74, 0.97));
        let target = self.target.borrow().clone();
        unsafe {
            let brush = self.solid_brush(D2D1_COLOR_F {
                r,
                g,
                b,
                a: alpha.clamp(0.05, 0.95),
            })?;
            target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: radius,
                    radiusY: radius,
                },
                &brush,
            );
        }
        Ok(())
    }

    /// Draw a smooth Direct2D sparkline chart with subtle guide frame and endpoint dot.
    pub fn draw_sparkline(
        &self,
        rect: D2D_RECT_F,
        values: &[f64],
        max_val: f64,
        line_hex: &str,
        text_hex: &str,
        transparent_bg: bool,
    ) -> Result<()> {
        let w = (rect.right - rect.left).max(4.0);
        let h = (rect.bottom - rect.top).max(6.0);
        let (tr, tg, tb) = parse_hex_rgb(text_hex, (0.95, 0.96, 0.98));
        let (lr, lg, lb) = parse_hex_rgb(line_hex, (0.22, 0.74, 0.97));
        let target = self.target.borrow().clone();

        unsafe {
            let bg_brush = self.solid_brush(D2D1_COLOR_F {
                r: tr,
                g: tg,
                b: tb,
                a: if transparent_bg { 0.14 } else { 0.06 },
            })?;
            target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: 4.0,
                    radiusY: 4.0,
                },
                &bg_brush,
            );

            let grid_brush = self.solid_brush(D2D1_COLOR_F {
                r: tr,
                g: tg,
                b: tb,
                a: if transparent_bg { 0.20 } else { 0.10 },
            })?;
            let mid_y = rect.top + h * 0.5;
            target.DrawLine(
                D2D_POINT_2F { x: rect.left + 2.0, y: mid_y },
                D2D_POINT_2F { x: rect.right - 2.0, y: mid_y },
                &grid_brush,
                0.75,
                None,
            );

            if values.is_empty() {
                return Ok(());
            }

            let denom = if max_val.is_finite() && max_val > 0.0 {
                max_val
            } else {
                100.0
            };

            let pad = 2.5;
            let plot_w = (w - pad * 2.0).max(1.0);
            let plot_h = (h - pad * 2.0).max(1.0);

            let to_pt = |idx: usize, val: f64, len: usize| -> D2D_POINT_2F {
                let frac_x = if len <= 1 {
                    1.0
                } else {
                    (idx as f32) / ((len - 1) as f32)
                };
                let norm_y = if val.is_finite() {
                    (val / denom).clamp(0.0, 1.0) as f32
                } else {
                    0.0
                };
                D2D_POINT_2F {
                    x: rect.left + pad + frac_x * plot_w,
                    y: rect.bottom - pad - norm_y * plot_h,
                }
            };

            let line_brush = self.solid_brush(D2D1_COLOR_F {
                r: lr,
                g: lg,
                b: lb,
                a: 0.96,
            })?;

            if values.len() >= 2 {
                let mut prev = to_pt(0, values[0], values.len());
                for (i, &v) in values.iter().enumerate().skip(1) {
                    let cur = to_pt(i, v, values.len());
                    target.DrawLine(prev, cur, &line_brush, 1.7, None);
                    prev = cur;
                }
                target.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: prev,
                        radiusX: 2.3,
                        radiusY: 2.3,
                    },
                    &line_brush,
                );
            } else {
                let pt = to_pt(0, values[0], 1);
                target.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: pt,
                        radiusX: 2.5,
                        radiusY: 2.5,
                    },
                    &line_brush,
                );
            }
        }
        Ok(())
    }
}
