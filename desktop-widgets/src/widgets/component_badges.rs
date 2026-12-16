use crate::format::threshold_color;
use crate::protocol::{TelemetrySnapshot, WidgetConfig};
use crate::renderer::D2DRenderer;
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

fn pill_scale(cfg: &WidgetConfig) -> f32 {
    let mult = match cfg.size.as_str() {
        "large" => 1.32,
        "medium" => 1.15,
        _ => 1.0,
    };
    (mult * cfg.font_scale).clamp(0.7, 2.4)
}

// ── CPU + RAM Mini Pill ───────────────────────────────────────────────────────

pub fn cpu_ram_dimensions(cfg: &WidgetConfig) -> (i32, i32) {
    let s = pill_scale(cfg);
    if cfg.layout.eq_ignore_ascii_case("stacked") {
        ((106.0 * s).round().max(84.0) as i32, (40.0 * s).round().max(32.0) as i32)
    } else {
        ((164.0 * s).round().max(130.0) as i32, (30.0 * s).round().max(24.0) as i32)
    }
}

pub fn render_cpu_ram(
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

    let s = pill_scale(cfg);
    let shadow = cfg.bg_opacity < 30;
    let stacked = cfg.layout.eq_ignore_ascii_case("stacked");

    let cpu_pct = telemetry.cpu.as_ref().map(|c| c.percent);
    let ram_pct = telemetry.ram.as_ref().map(|r| r.percent);

    let cpu_val = cpu_pct.map(|p| format!("{:.0}%", p)).unwrap_or_else(|| "—".to_string());
    let ram_val = ram_pct.map(|p| format!("{:.0}%", p)).unwrap_or_else(|| "—".to_string());
    let cpu_col = cpu_pct.map(|p| threshold_color(p, &cfg.accent_color)).unwrap_or(&cfg.accent_color);
    let ram_col = ram_pct.map(|p| threshold_color(p, &cfg.upload_color)).unwrap_or(&cfg.upload_color);

    let font_size = (if stacked { 11.8 } else { 12.2 } * s).clamp(9.5, 26.0);
    let lbl_fmt = renderer.create_text_format("Segoe UI", font_size * 0.92, true, false)?;
    let val_fmt = renderer.create_text_format("Cascadia Mono", font_size, true, true)?;
    let pad_x = 9.0 * s;

    if stacked {
        let pad_y = 2.5 * s;
        let row_h = (height - pad_y * 2.0) / 2.0;
        let lbl_w = 34.0 * s;
        renderer.draw_text_crisp("CPU", &lbl_fmt, D2D_RECT_F { left: pad_x, top: pad_y, right: pad_x + lbl_w, bottom: pad_y + row_h }, cpu_col, shadow)?;
        renderer.draw_text_crisp(&cpu_val, &val_fmt, D2D_RECT_F { left: pad_x + lbl_w, top: pad_y, right: width - pad_x, bottom: pad_y + row_h }, &cfg.text_color, shadow)?;

        renderer.draw_text_crisp("RAM", &lbl_fmt, D2D_RECT_F { left: pad_x, top: pad_y + row_h, right: pad_x + lbl_w, bottom: height - pad_y }, ram_col, shadow)?;
        renderer.draw_text_crisp(&ram_val, &val_fmt, D2D_RECT_F { left: pad_x + lbl_w, top: pad_y + row_h, right: width - pad_x, bottom: height - pad_y }, &cfg.text_color, shadow)?;
    } else {
        let half = width * 0.5;
        let lbl_w = 31.0 * s;
        renderer.draw_text_crisp("CPU", &lbl_fmt, D2D_RECT_F { left: pad_x, top: 0.0, right: pad_x + lbl_w, bottom: height }, cpu_col, shadow)?;
        renderer.draw_text_crisp(&cpu_val, &val_fmt, D2D_RECT_F { left: pad_x + lbl_w, top: 0.0, right: half - 4.0 * s, bottom: height }, &cfg.text_color, shadow)?;

        let rx = half + 4.0 * s;
        renderer.draw_text_crisp("RAM", &lbl_fmt, D2D_RECT_F { left: rx, top: 0.0, right: rx + lbl_w, bottom: height }, ram_col, shadow)?;
        renderer.draw_text_crisp(&ram_val, &val_fmt, D2D_RECT_F { left: rx + lbl_w, top: 0.0, right: width - pad_x, bottom: height }, &cfg.text_color, shadow)?;
    }
    Ok(())
}

// ── GPU Mini Pill ─────────────────────────────────────────────────────────────

pub fn gpu_pill_dimensions(cfg: &WidgetConfig) -> (i32, i32) {
    let s = pill_scale(cfg);
    if cfg.layout.eq_ignore_ascii_case("stacked") {
        ((118.0 * s).round().max(92.0) as i32, (40.0 * s).round().max(32.0) as i32)
    } else {
        ((194.0 * s).round().max(150.0) as i32, (30.0 * s).round().max(24.0) as i32)
    }
}

pub fn render_gpu_pill(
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

    let s = pill_scale(cfg);
    let shadow = cfg.bg_opacity < 30;
    let stacked = cfg.layout.eq_ignore_ascii_case("stacked");

    let gpu_idx = cfg
        .options
        .get("gpu_index")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize;
    let gpu = telemetry.gpus.as_ref().and_then(|list| {
        let valid: Vec<_> = list.iter().filter(|g| g.error.is_none()).collect();
        valid.get(gpu_idx).or_else(|| valid.first()).copied()
    });

    let load_pct = gpu.and_then(|g| g.load_percent);
    let temp = gpu.and_then(|g| g.temp_celsius);
    let vram = gpu.and_then(|g| match (g.memory_used_gb, g.memory_total_gb) {
        (Some(u), Some(t)) if t > 0.0 => Some(format!("{:.1}/{:.0}G", u, t)),
        (Some(u), _) => Some(format!("{:.1}G", u)),
        _ => None,
    });

    let load_str = load_pct.map(|p| format!("{:.0}%", p)).unwrap_or_else(|| "N/A".to_string());
    let accent = load_pct.map(|p| threshold_color(p, &cfg.accent_color)).unwrap_or(&cfg.accent_color);
    let lbl = if gpu_idx > 0 { format!("G{}", gpu_idx) } else { "GPU".to_string() };

    let font_size = (if stacked { 11.5 } else { 12.0 } * s).clamp(9.5, 25.0);
    let lbl_fmt = renderer.create_text_format("Segoe UI", font_size * 0.92, true, false)?;
    let val_fmt = renderer.create_text_format("Cascadia Mono", font_size, true, true)?;
    let pad_x = 9.0 * s;

    if stacked {
        let pad_y = 2.5 * s;
        let row_h = (height - pad_y * 2.0) / 2.0;
        let top_right = match temp {
            Some(t) => format!("{} · {:.0}°", load_str, t),
            None => load_str,
        };
        let bottom_right = vram.unwrap_or_else(|| "—".to_string());
        renderer.draw_text_crisp(&lbl, &lbl_fmt, D2D_RECT_F { left: pad_x, top: pad_y, right: pad_x + 34.0 * s, bottom: pad_y + row_h }, accent, shadow)?;
        renderer.draw_text_crisp(&top_right, &val_fmt, D2D_RECT_F { left: pad_x + 34.0 * s, top: pad_y, right: width - pad_x, bottom: pad_y + row_h }, &cfg.text_color, shadow)?;

        renderer.draw_text_crisp("MEM", &lbl_fmt, D2D_RECT_F { left: pad_x, top: pad_y + row_h, right: pad_x + 34.0 * s, bottom: height - pad_y }, &cfg.upload_color, shadow)?;
        renderer.draw_text_crisp(&bottom_right, &val_fmt, D2D_RECT_F { left: pad_x + 34.0 * s, top: pad_y + row_h, right: width - pad_x, bottom: height - pad_y }, &cfg.text_color, shadow)?;
    } else {
        let mut parts = vec![load_str];
        if let Some(t) = temp {
            parts.push(format!("{:.0}°C", t));
        }
        if let Some(v) = vram {
            parts.push(v);
        }
        renderer.draw_text_crisp(&lbl, &lbl_fmt, D2D_RECT_F { left: pad_x, top: 0.0, right: pad_x + 34.0 * s, bottom: height }, accent, shadow)?;
        renderer.draw_text_crisp(&parts.join(" · "), &val_fmt, D2D_RECT_F { left: pad_x + 34.0 * s, top: 0.0, right: width - pad_x, bottom: height }, &cfg.text_color, shadow)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_cfg(kind: &str, layout: &str) -> WidgetConfig {
        serde_json::from_value(serde_json::json!({
            "widget_id": kind,
            "kind": kind,
            "label": kind,
            "layout": layout,
            "size": "small",
        }))
        .unwrap()
    }

    #[test]
    fn pill_dimensions_respect_layout() {
        let (hw, hh) = cpu_ram_dimensions(&mk_cfg("cpu_ram_pill", "horizontal"));
        let (sw, sh) = cpu_ram_dimensions(&mk_cfg("cpu_ram_pill", "stacked"));
        assert!(hw > sw && sh > hh);

        let (ghw, ghh) = gpu_pill_dimensions(&mk_cfg("gpu_pill", "horizontal"));
        let (gsw, gsh) = gpu_pill_dimensions(&mk_cfg("gpu_pill", "stacked"));
        assert!(ghw > gsw && gsh > ghh);
    }
}
