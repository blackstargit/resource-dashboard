use crate::format::format_speed;
use crate::protocol::{TelemetrySnapshot, WidgetConfig};
use crate::renderer::D2DRenderer;
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

fn size_multiplier(size: &str) -> f32 {
    match size {
        "large" => 1.32,
        "medium" => 1.15,
        _ => 1.0,
    }
}

pub fn dimensions(cfg: &WidgetConfig) -> (i32, i32) {
    let scale = (size_multiplier(&cfg.size) * cfg.font_scale).clamp(0.7, 2.4);
    let stacked = cfg.layout.eq_ignore_ascii_case("stacked");
    if stacked {
        let w = (108.0 * scale).round() as i32;
        let h = (40.0 * scale).round() as i32;
        (w.max(82), h.max(32))
    } else {
        let w = (196.0 * scale).round() as i32;
        let h = (30.0 * scale).round() as i32;
        (w.max(150), h.max(24))
    }
}

pub fn render(
    renderer: &D2DRenderer,
    cfg: &WidgetConfig,
    telemetry: &TelemetrySnapshot,
    width: f32,
    height: f32,
) -> Result<()> {
    let allow_hit_backing = !cfg.click_through;
    renderer.draw_background(
        width,
        height,
        &cfg.bg_color,
        cfg.bg_opacity,
        cfg.corner_radius as f32,
        allow_hit_backing,
    )?;

    let unit = cfg.opt_str("unit", "bytes");
    let show_arrows = cfg.opt_bool("show_arrows", true);
    let (rx, tx) = match telemetry.network.as_ref() {
        Some(net) => (net.rx_bytes_s, net.tx_bytes_s),
        None => (0.0, 0.0),
    };

    let down_str = format_speed(rx, &unit);
    let up_str = format_speed(tx, &unit);
    let shadow = cfg.bg_opacity < 30;
    let scale = (size_multiplier(&cfg.size) * cfg.font_scale).clamp(0.7, 2.4);
    let stacked = cfg.layout.eq_ignore_ascii_case("stacked");

    if stacked {
        let font_size = (12.0 * scale).clamp(9.5, 26.0);
        let arrow_fmt = renderer.create_text_format("Segoe UI", font_size, true, false)?;
        let val_fmt = renderer.create_text_format("Cascadia Mono", font_size, true, true)?;
        let pad_x = 9.0 * scale;
        let pad_y = 2.5 * scale;
        let row_h = (height - pad_y * 2.0) / 2.0;

        let up_y0 = pad_y;
        let up_y1 = pad_y + row_h;
        let dn_y0 = up_y1;
        let dn_y1 = height - pad_y;

        if show_arrows {
            renderer.draw_text_crisp(
                "▲",
                &arrow_fmt,
                D2D_RECT_F {
                    left: pad_x,
                    top: up_y0,
                    right: pad_x + 16.0 * scale,
                    bottom: up_y1,
                },
                &cfg.upload_color,
                shadow,
            )?;
            renderer.draw_text_crisp(
                "▼",
                &arrow_fmt,
                D2D_RECT_F {
                    left: pad_x,
                    top: dn_y0,
                    right: pad_x + 16.0 * scale,
                    bottom: dn_y1,
                },
                &cfg.download_color,
                shadow,
            )?;
        }

        let val_left = if show_arrows {
            pad_x + 14.0 * scale
        } else {
            pad_x
        };
        renderer.draw_text_crisp(
            &up_str,
            &val_fmt,
            D2D_RECT_F {
                left: val_left,
                top: up_y0,
                right: width - pad_x,
                bottom: up_y1,
            },
            &cfg.text_color,
            shadow,
        )?;
        renderer.draw_text_crisp(
            &down_str,
            &val_fmt,
            D2D_RECT_F {
                left: val_left,
                top: dn_y0,
                right: width - pad_x,
                bottom: dn_y1,
            },
            &cfg.text_color,
            shadow,
        )?;
    } else {
        let font_size = (12.5 * scale).clamp(9.5, 28.0);
        let arrow_fmt = renderer.create_text_format("Segoe UI", font_size, true, false)?;
        let val_fmt = renderer.create_text_format("Cascadia Mono", font_size, true, true)?;
        let pad_x = 9.0 * scale;
        let half = width * 0.5;
        let arrow_w = if show_arrows { 14.0 * scale } else { 0.0 };

        // Left half: Download
        if show_arrows {
            renderer.draw_text_crisp(
                "▼",
                &arrow_fmt,
                D2D_RECT_F {
                    left: pad_x,
                    top: 0.0,
                    right: pad_x + arrow_w + 4.0,
                    bottom: height,
                },
                &cfg.download_color,
                shadow,
            )?;
        }
        renderer.draw_text_crisp(
            &down_str,
            &val_fmt,
            D2D_RECT_F {
                left: pad_x + arrow_w,
                top: 0.0,
                right: half - 4.0 * scale,
                bottom: height,
            },
            &cfg.text_color,
            shadow,
        )?;

        // Right half: Upload
        let right_start = half + 4.0 * scale;
        if show_arrows {
            renderer.draw_text_crisp(
                "▲",
                &arrow_fmt,
                D2D_RECT_F {
                    left: right_start,
                    top: 0.0,
                    right: right_start + arrow_w + 4.0,
                    bottom: height,
                },
                &cfg.upload_color,
                shadow,
            )?;
        }
        renderer.draw_text_crisp(
            &up_str,
            &val_fmt,
            D2D_RECT_F {
                left: right_start + arrow_w,
                top: 0.0,
                right: width - pad_x,
                bottom: height,
            },
            &cfg.text_color,
            shadow,
        )?;
    }

    Ok(())
}
