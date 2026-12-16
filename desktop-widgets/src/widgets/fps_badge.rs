use crate::protocol::{FpsTelemetry, TelemetrySnapshot, WidgetConfig};
use crate::renderer::D2DRenderer;
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

fn badge_scale(cfg: &WidgetConfig) -> f32 {
    let mult = match cfg.size.as_str() {
        "large" => 1.30,
        "medium" => 1.12,
        _ => 1.0,
    };
    (mult * cfg.font_scale).clamp(0.7, 2.4)
}

pub fn fps_color<'a>(fps: f64, good_hex: &'a str) -> &'a str {
    if fps < 30.0 {
        "#EF4444"
    } else if fps < 60.0 {
        "#F59E0B"
    } else {
        good_hex
    }
}

pub fn format_fps_summary(fps: Option<&FpsTelemetry>, detailed: bool) -> String {
    let Some(f) = fps else {
        return "—".to_string();
    };
    if f.needs_admin {
        return "Admin".to_string();
    }
    let Some(val) = f.fps else {
        return "—".to_string();
    };
    if !detailed {
        return format!("{:.0}", val);
    }
    let mut parts = vec![format!("{:.0}", val)];
    if let Some(ms) = f.frametime_ms {
        parts.push(format!("{:.1}ms", ms));
    }
    if let Some(low) = f.low_1pct {
        parts.push(format!("1% {:.0}", low));
    }
    parts.join(" · ")
}

pub fn dimensions(cfg: &WidgetConfig) -> (i32, i32) {
    let s = badge_scale(cfg);
    if cfg.layout.eq_ignore_ascii_case("stacked") {
        ((126.0 * s).round().max(96.0) as i32, (42.0 * s).round().max(32.0) as i32)
    } else {
        let base_w = match cfg.size.as_str() {
            "large" => 228.0,
            "medium" => 168.0,
            _ => 104.0,
        };
        ((base_w * cfg.font_scale).round().max(84.0) as i32, (30.0 * s).round().max(24.0) as i32)
    }
}

pub fn render(
    renderer: &D2DRenderer,
    cfg: &WidgetConfig,
    telemetry: &TelemetrySnapshot,
    width: f32,
    height: f32,
) -> Result<()> {
    renderer.draw_background(
        width,
        height,
        &cfg.bg_color,
        cfg.bg_opacity,
        cfg.corner_radius as f32,
        !cfg.click_through,
    )?;

    let s = badge_scale(cfg);
    let shadow = cfg.bg_opacity < 30;
    let stacked = cfg.layout.eq_ignore_ascii_case("stacked");
    let fps_opt = telemetry.fps.as_ref();
    let accent = fps_opt
        .and_then(|f| f.fps)
        .map(|v| fps_color(v, &cfg.accent_color))
        .unwrap_or(&cfg.accent_color);

    let font_size = (if stacked { 11.8 } else { 12.2 } * s).clamp(9.5, 26.0);
    let lbl_fmt = renderer.create_text_format("Segoe UI", font_size * 0.92, true, false)?;
    let val_fmt = renderer.create_text_format("Cascadia Mono", font_size, true, true)?;
    let sub_fmt = renderer.create_text_format("Cascadia Mono", (font_size * 0.85).max(8.5), false, true)?;
    let pad_x = 9.0 * s;

    if stacked {
        let pad_y = 2.5 * s;
        let row_h = (height - pad_y * 2.0) / 2.0;
        let top_val = format_fps_summary(fps_opt, false);
        let sub_val = match fps_opt {
            Some(f) if f.needs_admin => "Run elevated".to_string(),
            Some(f) if f.fps.is_some() => {
                let mut parts = Vec::new();
                if let Some(low) = f.low_1pct {
                    parts.push(format!("1% {:.0}", low));
                }
                if let Some(ms) = f.frametime_ms {
                    parts.push(format!("{:.1}ms", ms));
                }
                if parts.is_empty() {
                    "Idle".to_string()
                } else {
                    parts.join(" · ")
                }
            }
            _ => "Waiting…".to_string(),
        };

        renderer.draw_text_crisp("FPS", &lbl_fmt, D2D_RECT_F { left: pad_x, top: pad_y, right: pad_x + 36.0 * s, bottom: pad_y + row_h }, accent, shadow)?;
        renderer.draw_text_crisp(&top_val, &val_fmt, D2D_RECT_F { left: pad_x + 36.0 * s, top: pad_y, right: width - pad_x, bottom: pad_y + row_h }, &cfg.text_color, shadow)?;
        renderer.draw_text_crisp(&sub_val, &sub_fmt, D2D_RECT_F { left: pad_x, top: pad_y + row_h, right: width - pad_x, bottom: height - pad_y }, &cfg.text_color, shadow)?;
    } else {
        let val = match cfg.size.as_str() {
            "small" => format_fps_summary(fps_opt, false),
            "medium" => match fps_opt {
                Some(f) if f.needs_admin => "Admin".to_string(),
                Some(f) if f.fps.is_some() => match f.frametime_ms {
                    Some(ms) => format!("{:.0} · {:.1}ms", f.fps.unwrap_or(0.0), ms),
                    None => format!("{:.0}", f.fps.unwrap_or(0.0)),
                },
                _ => "—".to_string(),
            },
            _ => format_fps_summary(fps_opt, true),
        };
        renderer.draw_text_crisp("FPS", &lbl_fmt, D2D_RECT_F { left: pad_x, top: 0.0, right: pad_x + 34.0 * s, bottom: height }, accent, shadow)?;
        renderer.draw_text_crisp(&val, &val_fmt, D2D_RECT_F { left: pad_x + 34.0 * s, top: 0.0, right: width - pad_x, bottom: height }, &cfg.text_color, shadow)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fps_formatting_and_colors() {
        assert_eq!(fps_color(120.0, "#34D399"), "#34D399");
        assert_eq!(fps_color(45.0, "#34D399"), "#F59E0B");
        assert_eq!(fps_color(20.0, "#34D399"), "#EF4444");

        let f = FpsTelemetry {
            fps: Some(144.0),
            frametime_ms: Some(6.9),
            low_1pct: Some(118.0),
            pid: 100,
            needs_admin: false,
            active: true,
        };
        assert_eq!(format_fps_summary(Some(&f), false), "144");
        assert_eq!(format_fps_summary(Some(&f), true), "144 · 6.9ms · 1% 118");

        let admin = FpsTelemetry {
            needs_admin: true,
            ..Default::default()
        };
        assert_eq!(format_fps_summary(Some(&admin), true), "Admin");
    }
}
