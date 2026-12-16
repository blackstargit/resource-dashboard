use crate::format::{format_speed, short_gpu_name, threshold_color};
use crate::protocol::{TelemetrySnapshot, WidgetConfig};
use crate::renderer::D2DRenderer;
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

fn card_scale(cfg: &WidgetConfig) -> f32 {
    let mult = match cfg.size.as_str() {
        "large" => 1.24,
        "small" => 0.88,
        _ => 1.0,
    };
    (mult * cfg.font_scale).clamp(0.7, 2.2)
}

// ── Live Sparkline Graph Widget ───────────────────────────────────────────────

pub fn sparkline_dimensions(cfg: &WidgetConfig) -> (i32, i32) {
    let s = card_scale(cfg);
    let metric = cfg.opt_str("metric", "cpu");
    let w = (264.0 * s).round().max(195.0) as i32;
    let h = if metric == "all" {
        (168.0 * s).round().max(126.0) as i32
    } else {
        (88.0 * s).round().max(68.0) as i32
    };
    (w, h)
}

pub fn render_sparkline(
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
    let s = card_scale(cfg);
    let shadow = cfg.bg_opacity < 30;
    let transparent_bg = cfg.bg_opacity < 25;
    let pad_x = 11.0 * s;

    let lbl_fmt = renderer.create_text_format("Segoe UI", (10.5 * s).clamp(8.5, 20.0), true, false)?;
    let val_fmt = renderer.create_text_format("Cascadia Mono", (11.0 * s).clamp(8.5, 20.0), true, true)?;
    let metric = cfg.opt_str("metric", "cpu");

    if metric == "all" {
        let mut y = 8.0 * s;
        let band_h = ((height - 16.0 * s) / 3.0).max(36.0);
        let series_specs: [(&str, Vec<f64>, &str); 3] = [
            ("CPU", telemetry.live_rings.cpu.iter().copied().collect(), &cfg.accent_color),
            ("RAM", telemetry.live_rings.ram.iter().copied().collect(), &cfg.upload_color),
            ("GPU", telemetry.live_rings.gpu.iter().copied().collect(), &cfg.download_color),
        ];
        for (title, vals, base_col) in series_specs {
            let cur = vals.last().copied();
            let col = cur.map(|v| threshold_color(v, base_col)).unwrap_or(base_col);
            let txt = cur.map(|v| format!("{:.0}%", v)).unwrap_or_else(|| "—".to_string());
            renderer.draw_text_crisp(title, &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: pad_x + 48.0 * s, bottom: y + 15.0 * s }, col, shadow)?;
            renderer.draw_text_crisp(&txt, &val_fmt, D2D_RECT_F { left: pad_x + 48.0 * s, top: y, right: width - pad_x, bottom: y + 15.0 * s }, &cfg.text_color, shadow)?;
            renderer.draw_sparkline(
                D2D_RECT_F {
                    left: pad_x,
                    top: y + 16.0 * s,
                    right: width - pad_x,
                    bottom: y + band_h - 4.0 * s,
                },
                &vals,
                100.0,
                col,
                &cfg.text_color,
                transparent_bg,
            )?;
            y += band_h;
        }
        return Ok(());
    }

    let (title, vals, max_val, cur_txt, col) = match metric.as_str() {
        "ram" => {
            let v: Vec<f64> = telemetry.live_rings.ram.iter().copied().collect();
            let cur = v.last().copied();
            let txt = cur.map(|p| format!("{:.1}%", p)).unwrap_or_else(|| "—".to_string());
            let c = cur.map(|p| threshold_color(p, &cfg.accent_color)).unwrap_or(&cfg.accent_color);
            ("RAM LIVE", v, 100.0, txt, c)
        }
        "gpu" => {
            let v: Vec<f64> = telemetry.live_rings.gpu.iter().copied().collect();
            let cur = v.last().copied();
            let txt = cur.map(|p| format!("{:.0}%", p)).unwrap_or_else(|| "N/A".to_string());
            let c = cur.map(|p| threshold_color(p, &cfg.upload_color)).unwrap_or(&cfg.upload_color);
            ("GPU LIVE", v, 100.0, txt, c)
        }
        "network" => {
            let v: Vec<f64> = telemetry.live_rings.net_rx.iter().copied().collect();
            let cur = v.last().copied().unwrap_or(0.0);
            let peak = v.iter().copied().fold(1024.0_f64, f64::max);
            let txt = format!("▼ {}", format_speed(cur, "bytes"));
            ("NET LIVE", v, peak * 1.1, txt, cfg.download_color.as_str())
        }
        _ => {
            let v: Vec<f64> = telemetry.live_rings.cpu.iter().copied().collect();
            let cur = v.last().copied();
            let txt = cur.map(|p| format!("{:.1}%", p)).unwrap_or_else(|| "—".to_string());
            let c = cur.map(|p| threshold_color(p, &cfg.accent_color)).unwrap_or(&cfg.accent_color);
            ("CPU LIVE", v, 100.0, txt, c)
        }
    };

    let hdr_h = 18.0 * s;
    renderer.draw_text_crisp(title, &lbl_fmt, D2D_RECT_F { left: pad_x, top: 7.0 * s, right: width * 0.55, bottom: 7.0 * s + hdr_h }, col, shadow)?;
    renderer.draw_text_crisp(&cur_txt, &val_fmt, D2D_RECT_F { left: width * 0.45, top: 7.0 * s, right: width - pad_x, bottom: 7.0 * s + hdr_h }, &cfg.text_color, shadow)?;
    renderer.draw_sparkline(
        D2D_RECT_F {
            left: pad_x,
            top: 28.0 * s,
            right: width - pad_x,
            bottom: height - 9.0 * s,
        },
        &vals,
        max_val,
        col,
        &cfg.text_color,
        transparent_bg,
    )?;

    Ok(())
}

// ── History Summary Card (1h / 24h / 7d / 30d from SQLite) ───────────────────

pub fn history_summary_dimensions(cfg: &WidgetConfig) -> (i32, i32) {
    let s = card_scale(cfg);
    ((284.0 * s).round().max(210.0) as i32, (194.0 * s).round().max(145.0) as i32)
}

pub fn render_history_summary(
    renderer: &D2DRenderer,
    cfg: &WidgetConfig,
    telemetry: &TelemetrySnapshot,
    width: f32,
    height: f32,
) -> Result<()> {
    renderer.draw_background(width, height, &cfg.bg_color, cfg.bg_opacity, cfg.corner_radius as f32, !cfg.click_through)?;
    let s = card_scale(cfg);
    let shadow = cfg.bg_opacity < 30;
    let transparent_bg = cfg.bg_opacity < 25;
    let pad_x = 12.0 * s;
    let range = cfg.opt_str("range", "24h");

    let hdr_fmt = renderer.create_text_format("Segoe UI", (10.5 * s).clamp(8.5, 20.0), true, false)?;
    let lbl_fmt = renderer.create_text_format("Segoe UI", (10.5 * s).clamp(8.5, 19.0), true, false)?;
    let val_fmt = renderer.create_text_format("Cascadia Mono", (10.0 * s).clamp(8.0, 18.0), true, true)?;
    let sub_fmt = renderer.create_text_format("Segoe UI", (10.0 * s).clamp(8.5, 18.0), false, false)?;

    let mut y = 8.0 * s;
    renderer.draw_text_crisp(&format!("HISTORY ({})", range.to_uppercase()), &hdr_fmt, D2D_RECT_F { left: pad_x, top: y, right: width - pad_x, bottom: y + 16.0 * s }, &cfg.accent_color, shadow)?;
    y += 18.0 * s;
    renderer.draw_divider(pad_x, width - pad_x, y, &cfg.text_color, if transparent_bg { 0.28 } else { 0.14 })?;
    y += 6.0 * s;

    let Some(hist) = telemetry.history_by_range.get(&range) else {
        renderer.draw_text_crisp("Loading SQLite history…", &sub_fmt, D2D_RECT_F { left: pad_x, top: y + 12.0 * s, right: width - pad_x, bottom: y + 32.0 * s }, &cfg.text_color, shadow)?;
        return Ok(());
    };

    if hist.samples == 0 {
        renderer.draw_text_crisp("No samples recorded in this range yet.", &sub_fmt, D2D_RECT_F { left: pad_x, top: y + 12.0 * s, right: width - pad_x, bottom: y + 32.0 * s }, &cfg.text_color, shadow)?;
        return Ok(());
    }

    let band_h = 52.0 * s;
    let rows: [(&str, &[f64], Option<f64>, Option<f64>, &str); 3] = [
        ("CPU", &hist.cpu_series, hist.cpu_avg, hist.cpu_peak, &cfg.accent_color),
        ("RAM", &hist.ram_series, hist.ram_avg, hist.ram_peak, &cfg.upload_color),
        ("GPU", &hist.gpu_series, hist.gpu_avg, hist.gpu_peak, &cfg.download_color),
    ];

    for (title, series, avg, peak, col) in rows {
        let stat = match (avg, peak) {
            (Some(a), Some(p)) => format!("avg {:.0}% · peak {:.0}%", a, p),
            _ => "N/A".to_string(),
        };
        renderer.draw_text_crisp(title, &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: pad_x + 44.0 * s, bottom: y + 15.0 * s }, col, shadow)?;
        renderer.draw_text_crisp(&stat, &val_fmt, D2D_RECT_F { left: pad_x + 44.0 * s, top: y, right: width - pad_x, bottom: y + 15.0 * s }, &cfg.text_color, shadow)?;
        renderer.draw_sparkline(
            D2D_RECT_F {
                left: pad_x,
                top: y + 17.0 * s,
                right: width - pad_x,
                bottom: y + band_h - 4.0 * s,
            },
            series,
            100.0,
            col,
            &cfg.text_color,
            transparent_bg,
        )?;
        y += band_h;
    }

    Ok(())
}

// ── Top Apps / Projects History Card ──────────────────────────────────────────

pub fn top_apps_history_dimensions(cfg: &WidgetConfig, telemetry: &TelemetrySnapshot) -> (i32, i32) {
    let s = card_scale(cfg);
    let range = cfg.opt_str("range", "24h");
    let max_rows = cfg.options.get("max_rows").and_then(|v| v.as_u64()).unwrap_or(5) as usize;
    let count = telemetry
        .history_by_range
        .get(&range)
        .map(|h| h.top_apps.len().min(max_rows))
        .unwrap_or(max_rows)
        .max(1);
    let w = (284.0 * s).round().max(210.0) as i32;
    let h = ((38.0 + (count as f32) * 30.0) * s).round().max(72.0) as i32;
    (w, h)
}

pub fn render_top_apps_history(
    renderer: &D2DRenderer,
    cfg: &WidgetConfig,
    telemetry: &TelemetrySnapshot,
    width: f32,
    height: f32,
) -> Result<()> {
    renderer.draw_background(width, height, &cfg.bg_color, cfg.bg_opacity, cfg.corner_radius as f32, !cfg.click_through)?;
    let s = card_scale(cfg);
    let shadow = cfg.bg_opacity < 30;
    let transparent_bg = cfg.bg_opacity < 25;
    let pad_x = 12.0 * s;
    let range = cfg.opt_str("range", "24h");
    let max_rows = cfg.options.get("max_rows").and_then(|v| v.as_u64()).unwrap_or(5) as usize;

    let hdr_fmt = renderer.create_text_format("Segoe UI", (10.5 * s).clamp(8.5, 20.0), true, false)?;
    let name_fmt = renderer.create_text_format("Segoe UI", (11.0 * s).clamp(9.0, 20.0), true, false)?;
    let val_fmt = renderer.create_text_format("Cascadia Mono", (10.0 * s).clamp(8.0, 18.0), true, true)?;
    let sub_fmt = renderer.create_text_format("Segoe UI", (10.0 * s).clamp(8.5, 18.0), false, false)?;

    let mut y = 8.0 * s;
    renderer.draw_text_crisp(&format!("TOP APPS ({})", range.to_uppercase()), &hdr_fmt, D2D_RECT_F { left: pad_x, top: y, right: width - pad_x, bottom: y + 16.0 * s }, &cfg.accent_color, shadow)?;
    y += 18.0 * s;
    renderer.draw_divider(pad_x, width - pad_x, y, &cfg.text_color, if transparent_bg { 0.28 } else { 0.14 })?;
    y += 6.0 * s;

    let Some(hist) = telemetry.history_by_range.get(&range) else {
        renderer.draw_text_crisp("Loading app history…", &sub_fmt, D2D_RECT_F { left: pad_x, top: y + 6.0 * s, right: width - pad_x, bottom: y + 24.0 * s }, &cfg.text_color, shadow)?;
        return Ok(());
    };

    if hist.top_apps.is_empty() {
        renderer.draw_text_crisp("No app history recorded yet.", &sub_fmt, D2D_RECT_F { left: pad_x, top: y + 6.0 * s, right: width - pad_x, bottom: y + 24.0 * s }, &cfg.text_color, shadow)?;
        return Ok(());
    }

    let apps = &hist.top_apps[..hist.top_apps.len().min(max_rows)];
    let max_score = apps
        .iter()
        .map(|a| a.gpu_hours * 2.0 + a.cpu_core_hours)
        .fold(0.01_f64, f64::max);

    for app in apps {
        let name = short_gpu_name(&app.project, 15);
        let mem = if app.ram_avg_mb >= 1024.0 {
            format!("{:.1}G", app.ram_avg_mb / 1024.0)
        } else {
            format!("{:.0}M", app.ram_avg_mb)
        };
        let stat = if app.gpu_hours >= 0.01 {
            format!("{:.2}h GPU · {}", app.gpu_hours, mem)
        } else {
            format!("{:.2}h CPU · {}", app.cpu_core_hours, mem)
        };
        let pct = ((app.gpu_hours * 2.0 + app.cpu_core_hours) / max_score) * 100.0;

        renderer.draw_text_crisp(&name, &name_fmt, D2D_RECT_F { left: pad_x, top: y, right: pad_x + 118.0 * s, bottom: y + 16.0 * s }, &cfg.text_color, shadow)?;
        renderer.draw_text_crisp(&stat, &val_fmt, D2D_RECT_F { left: pad_x + 116.0 * s, top: y, right: width - pad_x, bottom: y + 16.0 * s }, &cfg.upload_color, shadow)?;
        renderer.draw_progress_bar(
            D2D_RECT_F {
                left: pad_x,
                top: y + 18.0 * s,
                right: width - pad_x,
                bottom: y + 22.0 * s,
            },
            pct,
            &cfg.accent_color,
            &cfg.text_color,
            transparent_bg,
        )?;
        y += 30.0 * s;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{HistoryAppEntry, HistoryRangeData};

    #[test]
    fn sparkline_and_history_dimensions_work() {
        let sp_cpu: WidgetConfig = serde_json::from_value(serde_json::json!({
            "widget_id": "live_sparkline", "kind": "live_sparkline", "label": "Spark", "options": { "metric": "cpu" }
        })).unwrap();
        let sp_all: WidgetConfig = serde_json::from_value(serde_json::json!({
            "widget_id": "live_sparkline", "kind": "live_sparkline", "label": "Spark", "options": { "metric": "all" }
        })).unwrap();
        assert!(sparkline_dimensions(&sp_all).1 > sparkline_dimensions(&sp_cpu).1);

        let top_cfg: WidgetConfig = serde_json::from_value(serde_json::json!({
            "widget_id": "top_apps_history", "kind": "top_apps_history", "label": "Top", "size": "medium", "options": { "range": "24h", "max_rows": 5 }
        })).unwrap();
        let mut snap = TelemetrySnapshot::default();
        snap.history_by_range.insert("24h".to_string(), HistoryRangeData {
            range: "24h".to_string(),
            top_apps: vec![HistoryAppEntry::default(); 4],
            ..Default::default()
        });
        let (w, h) = top_apps_history_dimensions(&top_cfg, &snap);
        assert!(w >= 210 && h >= 140);
    }
}
