use crate::format::parse_hex_rgb;
use windows::core::{PCWSTR, Result};
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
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
    HDC,
};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

pub struct D2DRenderer {
    _d2d_factory: ID2D1Factory,
    pub dwrite_factory: IDWriteFactory,
    pub target: ID2D1DCRenderTarget,
}

impl D2DRenderer {
    pub fn new() -> Result<Self> {
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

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
            let target = d2d_factory.CreateDCRenderTarget(&props)?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

            Ok(Self {
                _d2d_factory: d2d_factory,
                dwrite_factory,
                target,
            })
        }
    }

    pub fn create_text_format(
        &self,
        font_family: &str,
        font_size: f32,
        bold: bool,
        align_right: bool,
    ) -> Result<IDWriteTextFormat> {
        let family_w: Vec<u16> = font_family.encode_utf16().chain(Some(0)).collect();
        let locale_w: Vec<u16> = "en-US".encode_utf16().chain(Some(0)).collect();
        let weight = if bold {
            DWRITE_FONT_WEIGHT_SEMI_BOLD
        } else {
            DWRITE_FONT_WEIGHT_MEDIUM
        };
        unsafe {
            let fmt = self.dwrite_factory.CreateTextFormat(
                PCWSTR(family_w.as_ptr()),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                font_size,
                PCWSTR(locale_w.as_ptr()),
            )?;
            fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            fmt.SetTextAlignment(if align_right {
                DWRITE_TEXT_ALIGNMENT_TRAILING
            } else {
                DWRITE_TEXT_ALIGNMENT_LEADING
            })?;
            fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            Ok(fmt)
        }
    }

    /// Paint a layered window atomically using a 32-bit premultiplied BGRA DIB + UpdateLayeredWindow.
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
        F: FnOnce(&D2DRenderer, f32, f32) -> Result<()>,
    {
        let w = width.max(1);
        let h = height.max(1);

        unsafe {
            let mem_dc: HDC = CreateCompatibleDC(HDC::default());
            if mem_dc.is_invalid() {
                return Ok(());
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
            let hbmp: HBITMAP = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let old_obj = SelectObject(mem_dc, hbmp);

            let rc = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };

            let draw_result = (|| -> Result<()> {
                self.target.BindDC(mem_dc, &rc)?;
                self.target.BeginDraw();
                self.target.Clear(Some(&D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                }));
                let inner_res = draw_fn(self, w as f32, h as f32);
                let end_res = self.target.EndDraw(None, None);
                inner_res?;
                end_res?;
                Ok(())
            })();

            if draw_result.is_ok() {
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
                    mem_dc,
                    Some(&pt_src),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
            }

            SelectObject(mem_dc, old_obj);
            let _ = DeleteObject(hbmp);
            let _ = DeleteDC(mem_dc);

            draw_result
        }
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

        unsafe {
            if alpha <= 0.001 {
                // Invisible 1/255 alpha hit-test mask so 0% transparent text-only
                // widgets remain smoothly draggable unless Click-Through is active.
                if allow_hit_backing {
                    let hit_brush = self.target.CreateSolidColorBrush(
                        &D2D1_COLOR_F {
                            r: 0.0,
                            g: 0.0,
                            b: 0.0,
                            a: 1.0 / 255.0,
                        },
                        None,
                    )?;
                    self.target.FillRoundedRectangle(&rounded, &hit_brush);
                }
                return Ok(());
            }

            let (cr, cg, cb) = parse_hex_rgb(bg_hex, (0.06, 0.09, 0.16));
            let bg_brush = self.target.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: cr,
                    g: cg,
                    b: cb,
                    a: alpha,
                },
                None,
            )?;
            self.target.FillRoundedRectangle(&rounded, &bg_brush);

            // Subtle crisp border for glass / solid pills.
            let border_luma = if (cr * 0.299 + cg * 0.587 + cb * 0.114) > 0.6 {
                0.0
            } else {
                1.0
            };
            let border_brush = self.target.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: border_luma,
                    g: border_luma,
                    b: border_luma,
                    a: (alpha * 0.22).clamp(0.06, 0.22),
                },
                None,
            )?;
            self.target.DrawRoundedRectangle(&rounded, &border_brush, 1.0, None);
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

        unsafe {
            if with_shadow {
                let shadow_brush = self.target.CreateSolidColorBrush(
                    &D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.85,
                    },
                    None,
                )?;
                let shadow_rect = D2D_RECT_F {
                    left: rect.left + 1.0,
                    top: rect.top + 1.0,
                    right: rect.right + 1.0,
                    bottom: rect.bottom + 1.0,
                };
                self.target.DrawText(
                    &wide,
                    format,
                    &shadow_rect,
                    &shadow_brush,
                    windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }

            let fg_brush = self.target.CreateSolidColorBrush(
                &D2D1_COLOR_F { r, g, b, a: 1.0 },
                None,
            )?;
            self.target.DrawText(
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
}
