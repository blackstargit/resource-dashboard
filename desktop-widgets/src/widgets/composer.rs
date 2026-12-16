//! Unified Direct2D Block Composer for user-created & customizable widgets.
//!
//! Renders any ordered `cfg.blocks[]` list across all 11 block types in
//! `horizontal` (pill/ribbon), `vertical` (modular card), or `expanded`
//! (titled detailed panel) orientation.

use crate::format::{format_speed, format_speed_compact, short_gpu_name, threshold_color};
use crate::protocol::{GpuTelemetry, TelemetrySnapshot, WidgetConfig};
use crate::renderer::D2DRenderer;
use crate::widgets::fps_badge::{format_fps_summary, fps_color};
use serde_json::Value;
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

fn scale_of(cfg: &WidgetConfig) -> f32 {
    let mult = match cfg.size.as_str() {
        "large" => 1.24,
        "small" => 0.88,
        _ => 1.0,
    };
    (mult * cfg.font_scale).clamp(0.7, 2.2)
}

fn b_str<'a>(blk: &'a Value, key: &str, def: &'a str) -> &'a str {
    blk.get(key).and_then(|v| v.as_str()).unwrap_or(def)
}

fn b_bool(blk: &Value, key: &str, def: bool) -> bool {
    blk.get(key).and_then(|v| v.as_bool()).unwrap_or(def)
}

fn b_usize(blk: &Value, key: &str, def: usize, lo: usize, hi: usize) -> usize {
    blk.get(key)
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(lo, hi))
        .unwrap_or(def)
}

fn format_uptime(secs: u64) -> String {
    let days = secs / 86400;
    let hours = (secs % 86400) / 3600;
    let mins = (secs % 3600) / 60;
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else {
        format!("{mins}m")
    }
}

fn select_gpus<'a>(blk: &Value, telemetry: &'a TelemetrySnapshot) -> Vec<(usize, &'a GpuTelemetry)> {
    let valid: Vec<&GpuTelemetry> = telemetry
        .gpus
        .as_ref()
        .map(|list| list.iter().filter(|g| g.error.is_none()).collect())
        .unwrap_or_default();
    let target = b_str(blk, "target", "all");
    if target == "all" {
        return valid.into_iter().enumerate().collect();
    }
    if let Ok(idx) = target.parse::<usize>() {
        if let Some(g) = valid.get(idx) {
            return vec![(idx, *g)];
        }
    }
    valid.into_iter().take(1).enumerate().collect()
}

fn block_height_vertical(blk: &Value, telemetry: &TelemetrySnapshot, expanded: bool) -> f32 {
    let btype = b_str(blk, "type", "cpu");
    match btype {
        "cpu" => {
            let mode = b_str(blk, "mode", "summary");
            if mode == "bars" {
                74.0
            } else if mode == "grid" {
                let cores = telemetry.cpu.as_ref().map(|c| c.per_core_percent.len()).unwrap_or(8).max(4);
                let cols = if cores >= 16 { 8 } else { 4 };
                let rows = cores.div_ceil(cols);
                24.0 + (rows as f32) * 22.0
            } else if expanded {
                36.0
            } else if b_bool(blk, "show_bar", true) {
                28.0
            } else {
                22.0
            }
        }
        "ram" => {
            let mut h = if b_bool(blk, "show_bar", true) { 28.0 } else { 22.0 };
            if b_bool(blk, "show_swap", false) || expanded {
                h += 13.0;
            }
            h
        }
        "gpu" => {
            let count = select_gpus(blk, telemetry).len().max(1) as f32;
            let extra_details = b_bool(blk, "show_power", false)
                || b_bool(blk, "show_clocks", false)
                || b_bool(blk, "show_fan", false)
                || expanded;
            let per_gpu = if extra_details {
                54.0
            } else if b_bool(blk, "show_bars", true) {
                30.0
            } else {
                22.0
            };
            count * per_gpu
        }
        "network" => {
            if b_bool(blk, "show_totals", false) || expanded {
                36.0
            } else {
                24.0
            }
        }
        "storage" => {
            let mode = b_str(blk, "mode", "primary");
            let count = if mode == "all" {
                let max_d = b_usize(blk, "max_drives", 4, 1, 8);
                telemetry
                    .disks
                    .as_ref()
                    .map(|v| v.len().min(max_d))
                    .unwrap_or(1)
                    .max(1)
            } else {
                1
            };
            let per = if b_bool(blk, "show_bars", true) { 29.0 } else { 22.0 };
            (count as f32) * per
        }
        "top_processes" => {
            let count = b_usize(blk, "count", 5, 1, 10);
            let actual = telemetry
                .top_processes
                .as_ref()
                .map(|v| v.len().min(count))
                .unwrap_or(count)
                .max(1);
            18.0 + (actual as f32) * 20.0
        }
        "fps" => 24.0,
        "sparkline" => {
            let metric = b_str(blk, "metric", "cpu");
            let tall = b_str(blk, "height", "compact") == "tall";
            if metric == "all" {
                if tall { 164.0 } else { 126.0 }
            } else if tall {
                86.0
            } else {
                62.0
            }
        }
        "history_summary" => {
            let mut curves = 0usize;
            if b_bool(blk, "show_cpu", true) { curves += 1; }
            if b_bool(blk, "show_ram", true) { curves += 1; }
            if b_bool(blk, "show_gpu", true) { curves += 1; }
            18.0 + (curves.max(1) as f32) * 44.0
        }
        "top_apps_history" => {
            let range = b_str(blk, "range", "24h");
            let count = b_usize(blk, "count", 5, 1, 8);
            let actual = telemetry
                .history_by_range
                .get(range)
                .map(|h| h.top_apps.len().min(count))
                .unwrap_or(count)
                .max(1);
            18.0 + (actual as f32) * 26.0
        }
        "system_info" => 24.0,
        _ => 24.0,
    }
}

pub fn dimensions(cfg: &WidgetConfig, telemetry: &TelemetrySnapshot) -> (i32, i32) {
    let s = scale_of(cfg);
    let blocks = &cfg.blocks;
    if blocks.is_empty() {
        return ((200.0 * s).round() as i32, (36.0 * s).round() as i32);
    }

    let layout = cfg.layout.as_str();
    if layout.eq_ignore_ascii_case("horizontal") || layout.eq_ignore_ascii_case("compact") {
        let mut total_w = 18.0_f32;
        for blk in blocks {
            total_w += match b_str(blk, "type", "cpu") {
                "network" => 152.0,
                "gpu" => {
                    let n = select_gpus(blk, telemetry).len().max(1) as f32;
                    n * 116.0
                }
                "top_processes" => 148.0,
                "fps" => 112.0,
                "system_info" => 136.0,
                _ => 98.0,
            };
        }
        let w = (total_w * s).round().clamp(140.0, 1400.0) as i32;
        let h = (32.0 * s).round().max(24.0) as i32;
        return (w, h);
    }

    let expanded = layout.eq_ignore_ascii_case("expanded");
    let mut h = if expanded { 34.0 } else { 16.0 };
    for blk in blocks {
        h += block_height_vertical(blk, telemetry, expanded) + 4.0;
    }
    let base_w = if expanded { 300.0 } else { 262.0 };
    ((base_w * s).round().max(190.0) as i32, (h * s).round().max(42.0) as i32)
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

    if cfg.blocks.is_empty() {
        let fmt = renderer.create_text_format("Segoe UI", 12.0, true, false)?;
        return renderer.draw_text_crisp(
            "Empty widget — add blocks in Studio",
            &fmt,
            D2D_RECT_F { left: 10.0, top: 0.0, right: width - 10.0, bottom: height },
            &cfg.text_color,
            cfg.bg_opacity < 30,
        );
    }

    let layout = cfg.layout.as_str();
    if layout.eq_ignore_ascii_case("horizontal") || layout.eq_ignore_ascii_case("compact") {
        render_horizontal(renderer, cfg, telemetry, width, height)
    } else {
        render_vertical(
            renderer,
            cfg,
            telemetry,
            width,
            height,
            layout.eq_ignore_ascii_case("expanded"),
        )
    }
}

fn render_horizontal(
    renderer: &D2DRenderer,
    cfg: &WidgetConfig,
    telemetry: &TelemetrySnapshot,
    width: f32,
    height: f32,
) -> Result<()> {
    let s = scale_of(cfg);
    let shadow = cfg.bg_opacity < 30;
    let font_size = (12.0 * s).clamp(9.5, 24.0);
    let lbl_fmt = renderer.create_text_format("Segoe UI", font_size * 0.9, true, false)?;
    let val_fmt = renderer.create_text_format("Cascadia Mono", font_size, true, false)?;

    let mut segments: Vec<(String, String, String)> = Vec::new();

    for blk in &cfg.blocks {
        match b_str(blk, "type", "cpu") {
            "cpu" => {
                let pct = telemetry.cpu.as_ref().map(|c| c.percent);
                let val = pct.map(|p| format!("{:.0}%", p)).unwrap_or_else(|| "—".to_string());
                let col = pct.map(|p| threshold_color(p, &cfg.accent_color)).unwrap_or(&cfg.accent_color).to_string();
                segments.push(("CPU".to_string(), val, col));
            }
            "ram" => {
                let pct = telemetry.ram.as_ref().map(|r| r.percent);
                let val = match telemetry.ram.as_ref() {
                    Some(r) if b_str(blk, "format", "gb_pct") == "gb" => format!("{:.1}G", r.used_gb),
                    Some(r) => format!("{:.0}%", r.percent),
                    None => "—".to_string(),
                };
                let col = pct.map(|p| threshold_color(p, &cfg.accent_color)).unwrap_or(&cfg.accent_color).to_string();
                segments.push(("RAM".to_string(), val, col));
            }
            "gpu" => {
                let gpus = select_gpus(blk, telemetry);
                if gpus.is_empty() {
                    segments.push(("GPU".to_string(), "N/A".to_string(), cfg.accent_color.clone()));
                } else {
                    for (idx, g) in gpus {
                        let lbl = if b_str(blk, "target", "all") == "all" && telemetry.gpus.as_ref().map(|v| v.len()).unwrap_or(0) > 1 {
                            format!("G{idx}")
                        } else {
                            "GPU".to_string()
                        };
                        let mut parts = Vec::new();
                        if b_bool(blk, "show_load", true) {
                            parts.push(g.load_percent.map(|p| format!("{:.0}%", p)).unwrap_or_else(|| "N/A".to_string()));
                        }
                        if b_bool(blk, "show_temp", true) {
                            if let Some(t) = g.temp_celsius {
                                parts.push(format!("{:.0}°", t));
                            }
                        }
                        if b_bool(blk, "show_vram", true) {
                            if let Some(u) = g.memory_used_gb {
                                parts.push(format!("{:.1}G", u));
                            }
                        }
                        let col = g.load_percent.map(|p| threshold_color(p, &cfg.accent_color)).unwrap_or(&cfg.accent_color).to_string();
                        segments.push((lbl, parts.join(" "), col));
                    }
                }
            }
            "network" => {
                let unit = b_str(blk, "unit", "bytes");
                let arrows = b_bool(blk, "show_arrows", true);
                let (rx, tx) = telemetry.network.as_ref().map(|n| (n.rx_bytes_s, n.tx_bytes_s)).unwrap_or((0.0, 0.0));
                let val = if arrows {
                    format!("▼{} ▲{}", format_speed_compact(rx, unit), format_speed_compact(tx, unit))
                } else {
                    format!("{} / {}", format_speed_compact(rx, unit), format_speed_compact(tx, unit))
                };
                segments.push(("NET".to_string(), val, cfg.download_color.clone()));
            }
            "storage" => {
                let pct = telemetry.disk.as_ref().map(|d| d.percent);
                let val = pct.map(|p| format!("{:.0}%", p)).unwrap_or_else(|| "—".to_string());
                let col = pct.map(|p| threshold_color(p, &cfg.accent_color)).unwrap_or(&cfg.accent_color).to_string();
                segments.push(("DSK".to_string(), val, col));
            }
            "top_processes" => {
                let val = telemetry
                    .top_processes
                    .as_ref()
                    .and_then(|v| v.first())
                    .map(|p| format!("{} {:.0}%", short_gpu_name(&p.group, 10), p.cpu_percent))
                    .unwrap_or_else(|| "—".to_string());
                segments.push(("TOP".to_string(), val, cfg.upload_color.clone()));
            }
            "fps" => {
                let txt = format_fps_summary(telemetry.fps.as_ref(), b_bool(blk, "show_frametime", true));
                let col = telemetry.fps.as_ref().and_then(|f| f.fps).map(|v| fps_color(v, &cfg.upload_color)).unwrap_or(&cfg.upload_color).to_string();
                segments.push(("FPS".to_string(), txt, col));
            }
            "system_info" => {
                let val = telemetry
                    .system
                    .as_ref()
                    .map(|sys| format_uptime(sys.uptime_seconds))
                    .unwrap_or_else(|| "—".to_string());
                segments.push(("UP".to_string(), val, cfg.accent_color.clone()));
            }
            "sparkline" => {
                let m = b_str(blk, "metric", "cpu");
                let val = telemetry.live_rings.cpu.back().map(|v| format!("{:.0}%", v)).unwrap_or_else(|| "—".to_string());
                segments.push((m.to_uppercase(), val, cfg.accent_color.clone()));
            }
            "history_summary" | "top_apps_history" => {
                let r = b_str(blk, "range", "24h").to_uppercase();
                let val = telemetry
                    .history_by_range
                    .get(b_str(blk, "range", "24h"))
                    .and_then(|h| h.cpu_avg)
                    .map(|v| format!("avg {:.0}%", v))
                    .unwrap_or_else(|| "—".to_string());
                segments.push((r, val, cfg.accent_color.clone()));
            }
            _ => {}
        }
    }

    if segments.is_empty() {
        return Ok(());
    }

    let pad_x = 10.0 * s;
    let slot_w = ((width - pad_x * 2.0) / (segments.len() as f32)).max(40.0);
    for (i, (lbl, val, col)) in segments.iter().enumerate() {
        let x0 = pad_x + (i as f32) * slot_w;
        let lw = (32.0 * s).min(slot_w * 0.36);
        renderer.draw_text_crisp(lbl, &lbl_fmt, D2D_RECT_F { left: x0, top: 0.0, right: x0 + lw, bottom: height }, col, shadow)?;
        renderer.draw_text_crisp(val, &val_fmt, D2D_RECT_F { left: x0 + lw + 2.0, top: 0.0, right: x0 + slot_w - 4.0, bottom: height }, &cfg.text_color, shadow)?;
    }

    Ok(())
}

fn render_vertical(
    renderer: &D2DRenderer,
    cfg: &WidgetConfig,
    telemetry: &TelemetrySnapshot,
    width: f32,
    _height: f32,
    expanded: bool,
) -> Result<()> {
    let s = scale_of(cfg);
    let shadow = cfg.bg_opacity < 30;
    let transparent_bg = cfg.bg_opacity < 25;
    let pad_x = 12.0 * s;

    let hdr_fmt = renderer.create_text_format("Segoe UI", (10.5 * s).clamp(8.5, 20.0), true, false)?;
    let lbl_fmt = renderer.create_text_format("Segoe UI", (11.5 * s).clamp(9.0, 22.0), true, false)?;
    let val_fmt = renderer.create_text_format("Cascadia Mono", (11.2 * s).clamp(8.5, 22.0), true, true)?;
    let sub_fmt = renderer.create_text_format("Segoe UI", (10.0 * s).clamp(8.5, 18.0), false, false)?;
    let cell_fmt = renderer.create_text_format("Cascadia Mono", (9.2 * s).clamp(8.0, 16.0), true, true)?;

    let mut y = 8.0 * s;
    if expanded {
        renderer.draw_text_crisp(&cfg.label.to_uppercase(), &hdr_fmt, D2D_RECT_F { left: pad_x, top: y, right: width - pad_x, bottom: y + 16.0 * s }, &cfg.accent_color, shadow)?;
        y += 18.0 * s;
        renderer.draw_divider(pad_x, width - pad_x, y, &cfg.text_color, if transparent_bg { 0.28 } else { 0.14 })?;
        y += 6.0 * s;
    }

    let text_h = 17.0 * s;
    let bar_h = 4.5 * s;
    let sub_h = 13.5 * s;

    for blk in &cfg.blocks {
        let block_h = block_height_vertical(blk, telemetry, expanded) * s;
        let btype = b_str(blk, "type", "cpu");
        match btype {
            "cpu" => {
                let mode = b_str(blk, "mode", "summary");
                let cpu = telemetry.cpu.as_ref();
                let pct = cpu.map(|c| c.percent).unwrap_or(0.0);
                let col = threshold_color(pct, &cfg.accent_color);
                if mode == "bars" || mode == "grid" {
                    let cores = cpu.map(|c| c.per_core_percent.as_slice()).unwrap_or(&[]);
                    let freq = cpu.and_then(|c| c.freq_mhz).filter(|f| *f > 0.0).map(|f| format!(" · {:.1}G", f / 1000.0)).unwrap_or_default();
                    renderer.draw_text_crisp(&format!("CPU ({})", cores.len()), &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: width * 0.55, bottom: y + text_h }, col, shadow)?;
                    renderer.draw_text_crisp(&format!("{:.0}%{}", pct, freq), &val_fmt, D2D_RECT_F { left: width * 0.45, top: y, right: width - pad_x, bottom: y + text_h }, &cfg.text_color, shadow)?;
                    let plot_y = y + text_h + 3.0 * s;
                    let plot_h = (block_h - text_h - 6.0 * s).max(16.0);
                    let usable_w = (width - pad_x * 2.0).max(20.0);
                    if !cores.is_empty() {
                        if mode == "bars" {
                            let gap = (2.5 * s).min(usable_w / (cores.len() as f32 * 3.0));
                            let bw = ((usable_w - gap * (cores.len() as f32 - 1.0)) / cores.len() as f32).max(2.5);
                            for (i, p) in cores.iter().enumerate() {
                                let x0 = pad_x + (i as f32) * (bw + gap);
                                renderer.draw_vertical_bar(D2D_RECT_F { left: x0, top: plot_y, right: x0 + bw, bottom: plot_y + plot_h }, *p, threshold_color(*p, &cfg.accent_color), &cfg.text_color, transparent_bg)?;
                            }
                        } else {
                            let cols = if cores.len() >= 16 { 8 } else { 4 };
                            let rows = cores.len().div_ceil(cols);
                            let gap = 3.0 * s;
                            let cw = ((usable_w - gap * (cols as f32 - 1.0)) / cols as f32).max(14.0);
                            let ch = ((plot_h - gap * (rows as f32 - 1.0)) / rows as f32).max(14.0);
                            for (i, p) in cores.iter().enumerate() {
                                let x0 = pad_x + ((i % cols) as f32) * (cw + gap);
                                let y0 = plot_y + ((i / cols) as f32) * (ch + gap);
                                let rect = D2D_RECT_F { left: x0, top: y0, right: x0 + cw, bottom: y0 + ch };
                                let alpha = (0.14 + ((*p as f32) / 100.0) * 0.66).clamp(0.14, 0.85);
                                renderer.draw_tinted_tile(rect, threshold_color(*p, &cfg.accent_color), alpha, 3.0 * s)?;
                                renderer.draw_text_crisp(&format!("{:.0}", p), &cell_fmt, D2D_RECT_F { left: x0 + 1.0, top: y0, right: x0 + cw - 2.0, bottom: y0 + ch }, &cfg.text_color, shadow)?;
                            }
                        }
                    }
                } else {
                    let mut parts = vec![format!("{:.0}%", pct)];
                    if b_bool(blk, "show_freq", true) {
                        if let Some(f) = cpu.and_then(|c| c.freq_mhz).filter(|v| *v > 0.0) {
                            parts.push(format!("{:.1} GHz", f / 1000.0));
                        }
                    }
                    if b_bool(blk, "show_threads", false) {
                        if let Some(n) = cpu.and_then(|c| c.count) {
                            parts.push(format!("{n}T"));
                        }
                    }
                    renderer.draw_text_crisp("CPU", &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: pad_x + 56.0 * s, bottom: y + text_h }, col, shadow)?;
                    renderer.draw_text_crisp(&parts.join(" · "), &val_fmt, D2D_RECT_F { left: pad_x + 56.0 * s, top: y, right: width - pad_x, bottom: y + text_h }, &cfg.text_color, shadow)?;
                    if b_bool(blk, "show_bar", true) {
                        renderer.draw_progress_bar(D2D_RECT_F { left: pad_x, top: y + text_h + 2.0 * s, right: width - pad_x, bottom: y + text_h + 2.0 * s + bar_h }, pct, col, &cfg.text_color, transparent_bg)?;
                    }
                }
            }
            "ram" => {
                let (val, pct, swap_txt) = match telemetry.ram.as_ref() {
                    Some(r) => {
                        let v = match b_str(blk, "format", "gb_pct") {
                            "pct" => format!("{:.0}%", r.percent),
                            "gb" => format!("{:.1} / {:.0} GB", r.used_gb, r.total_gb),
                            _ => format!("{:.1}/{:.0} GB ({:.0}%)", r.used_gb, r.total_gb, r.percent),
                        };
                        let sw = if (b_bool(blk, "show_swap", false) || expanded) && r.swap_total_gb > 0.05 {
                            Some(format!("Swap {:.1} / {:.0} GB", r.swap_used_gb, r.swap_total_gb))
                        } else {
                            None
                        };
                        (v, r.percent, sw)
                    }
                    None => ("—".to_string(), 0.0, None),
                };
                let col = threshold_color(pct, &cfg.accent_color);
                renderer.draw_text_crisp("RAM", &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: pad_x + 56.0 * s, bottom: y + text_h }, col, shadow)?;
                renderer.draw_text_crisp(&val, &val_fmt, D2D_RECT_F { left: pad_x + 56.0 * s, top: y, right: width - pad_x, bottom: y + text_h }, &cfg.text_color, shadow)?;
                if b_bool(blk, "show_bar", true) {
                    renderer.draw_progress_bar(D2D_RECT_F { left: pad_x, top: y + text_h + 2.0 * s, right: width - pad_x, bottom: y + text_h + 2.0 * s + bar_h }, pct, col, &cfg.text_color, transparent_bg)?;
                }
                if let Some(sw) = swap_txt {
                    let sy = y + text_h + if b_bool(blk, "show_bar", true) { bar_h + 3.0 * s } else { 2.0 * s };
                    renderer.draw_text_crisp(&sw, &sub_fmt, D2D_RECT_F { left: pad_x, top: sy, right: width - pad_x, bottom: sy + sub_h }, &cfg.text_color, shadow)?;
                }
            }
            "gpu" => {
                let gpus = select_gpus(blk, telemetry);
                let show_bars = b_bool(blk, "show_bars", true);
                let extra_details = b_bool(blk, "show_power", false)
                    || b_bool(blk, "show_clocks", false)
                    || b_bool(blk, "show_fan", false)
                    || expanded;
                let step = (if extra_details { 54.0 } else if show_bars { 30.0 } else { 22.0 }) * s;
                if gpus.is_empty() {
                    renderer.draw_text_crisp("GPU", &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: pad_x + 56.0 * s, bottom: y + text_h }, &cfg.accent_color, shadow)?;
                    renderer.draw_text_crisp("N/A", &val_fmt, D2D_RECT_F { left: pad_x + 56.0 * s, top: y, right: width - pad_x, bottom: y + text_h }, &cfg.text_color, shadow)?;
                } else {
                    let mut gy = y;
                    for (idx, g) in gpus {
                        let col = g.load_percent.map(|p| threshold_color(p, &cfg.accent_color)).unwrap_or(&cfg.accent_color);
                        let lbl = if extra_details && !g.name.is_empty() {
                            format!("GPU {idx}: {}", short_gpu_name(&g.name, 16))
                        } else {
                            format!("GPU {idx}")
                        };
                        let mut main_parts = Vec::new();
                        if b_bool(blk, "show_load", true) {
                            main_parts.push(g.load_percent.map(|p| format!("{:.0}%", p)).unwrap_or_else(|| "N/A".to_string()));
                        }
                        if b_bool(blk, "show_temp", true) {
                            if let Some(t) = g.temp_celsius {
                                main_parts.push(format!("{:.0}°C", t));
                            }
                        }
                        if b_bool(blk, "show_vram", true) && !extra_details {
                            if let (Some(u), Some(t)) = (g.memory_used_gb, g.memory_total_gb) {
                                if t > 0.0 { main_parts.push(format!("{:.1}/{:.0}G", u, t)); }
                            }
                        }
                        let split = if extra_details { width - pad_x - 86.0 * s } else { pad_x + 56.0 * s };
                        renderer.draw_text_crisp(&lbl, &lbl_fmt, D2D_RECT_F { left: pad_x, top: gy, right: split, bottom: gy + text_h }, col, shadow)?;
                        renderer.draw_text_crisp(&main_parts.join(" · "), &val_fmt, D2D_RECT_F { left: split, top: gy, right: width - pad_x, bottom: gy + text_h }, &cfg.text_color, shadow)?;
                        if show_bars {
                            renderer.draw_progress_bar(D2D_RECT_F { left: pad_x, top: gy + text_h + 2.0 * s, right: width - pad_x, bottom: gy + text_h + 2.0 * s + bar_h }, g.load_percent.unwrap_or(0.0), col, &cfg.text_color, transparent_bg)?;
                        }
                        if extra_details {
                            let mut det = Vec::new();
                            if b_bool(blk, "show_vram", true) {
                                if let (Some(u), Some(t)) = (g.memory_used_gb, g.memory_total_gb) {
                                    if t > 0.0 { det.push(format!("VRAM {:.1}/{:.0}G", u, t)); }
                                }
                            }
                            if b_bool(blk, "show_power", false) {
                                if let Some(pw) = g.power_w { det.push(format!("{:.0}W", pw)); }
                            }
                            if b_bool(blk, "show_clocks", false) {
                                if let Some(clk) = g.clock_sm_mhz { det.push(format!("{clk} MHz")); }
                            }
                            if b_bool(blk, "show_fan", false) {
                                if let Some(fan) = g.fan_percent { det.push(format!("Fan {fan}%")); }
                            }
                            if !det.is_empty() {
                                let dy = gy + text_h + bar_h + 4.0 * s;
                                renderer.draw_text_crisp(&det.join(" · "), &sub_fmt, D2D_RECT_F { left: pad_x, top: dy, right: width - pad_x, bottom: dy + sub_h }, &cfg.text_color, shadow)?;
                            }
                        }
                        gy += step;
                    }
                }
            }
            "network" => {
                let unit = b_str(blk, "unit", "bytes");
                let arrows = b_bool(blk, "show_arrows", true);
                let (rx, tx, rx_gb, tx_gb) = telemetry.network.as_ref().map(|n| (n.rx_bytes_s, n.tx_bytes_s, n.rx_total_gb, n.tx_total_gb)).unwrap_or((0.0, 0.0, 0.0, 0.0));
                let val = if arrows {
                    format!("▼ {}  ▲ {}", format_speed(rx, unit), format_speed(tx, unit))
                } else {
                    format!("{} / {}", format_speed(rx, unit), format_speed(tx, unit))
                };
                renderer.draw_text_crisp("NET", &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: pad_x + 42.0 * s, bottom: y + text_h }, &cfg.download_color, shadow)?;
                renderer.draw_text_crisp(&val, &val_fmt, D2D_RECT_F { left: pad_x + 42.0 * s, top: y, right: width - pad_x, bottom: y + text_h }, &cfg.text_color, shadow)?;
                if b_bool(blk, "show_totals", false) || expanded {
                    renderer.draw_text_crisp(&format!("Total: ↓ {:.2} GB · ↑ {:.2} GB", rx_gb, tx_gb), &sub_fmt, D2D_RECT_F { left: pad_x, top: y + text_h + 1.0, right: width - pad_x, bottom: y + text_h + 1.0 + sub_h }, &cfg.text_color, shadow)?;
                }
            }
            "storage" => {
                let mode = b_str(blk, "mode", "primary");
                let show_free = b_bool(blk, "show_free", true);
                let show_bars = b_bool(blk, "show_bars", true);
                let step = (if show_bars { 29.0 } else { 22.0 }) * s;
                if mode == "all" {
                    let max_d = b_usize(blk, "max_drives", 4, 1, 8);
                    let mut dy = y;
                    if let Some(list) = telemetry.disks.as_ref() {
                        for drv in list.iter().take(max_d) {
                            let col = threshold_color(drv.percent, &cfg.accent_color);
                            let lbl = short_gpu_name(if drv.mount.is_empty() { &drv.device } else { &drv.mount }, 10);
                            let val = if show_free {
                                format!("{:.0}% ({:.0}G free)", drv.percent, drv.free_gb)
                            } else {
                                format!("{:.0}/{:.0} GB", drv.used_gb, drv.total_gb)
                            };
                            renderer.draw_text_crisp(&lbl, &lbl_fmt, D2D_RECT_F { left: pad_x, top: dy, right: pad_x + 64.0 * s, bottom: dy + text_h }, col, shadow)?;
                            renderer.draw_text_crisp(&val, &val_fmt, D2D_RECT_F { left: pad_x + 64.0 * s, top: dy, right: width - pad_x, bottom: dy + text_h }, &cfg.text_color, shadow)?;
                            if show_bars {
                                renderer.draw_progress_bar(D2D_RECT_F { left: pad_x, top: dy + text_h + 2.0 * s, right: width - pad_x, bottom: dy + text_h + 2.0 * s + bar_h }, drv.percent, col, &cfg.text_color, transparent_bg)?;
                            }
                            dy += step;
                        }
                    }
                } else {
                    let (val, pct) = match telemetry.disk.as_ref() {
                        Some(d) => (
                            if show_free { format!("{:.0}% ({:.0} GB free)", d.percent, d.free_gb) } else { format!("{:.0}/{:.0} GB", d.used_gb, d.total_gb) },
                            d.percent,
                        ),
                        None => ("—".to_string(), 0.0),
                    };
                    let col = threshold_color(pct, &cfg.accent_color);
                    renderer.draw_text_crisp("DISK", &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: pad_x + 56.0 * s, bottom: y + text_h }, col, shadow)?;
                    renderer.draw_text_crisp(&val, &val_fmt, D2D_RECT_F { left: pad_x + 56.0 * s, top: y, right: width - pad_x, bottom: y + text_h }, &cfg.text_color, shadow)?;
                    if show_bars {
                        renderer.draw_progress_bar(D2D_RECT_F { left: pad_x, top: y + text_h + 2.0 * s, right: width - pad_x, bottom: y + text_h + 2.0 * s + bar_h }, pct, col, &cfg.text_color, transparent_bg)?;
                    }
                }
            }
            "top_processes" => {
                let count = b_usize(blk, "count", 5, 1, 10);
                let sort = b_str(blk, "sort_by", "cpu");
                let show_ram = b_bool(blk, "show_ram", true);
                let show_vram = b_bool(blk, "show_vram", false);
                let show_pid = b_bool(blk, "show_pid", false);
                let title = match sort {
                    "memory" => format!("TOP {count} (RAM)"),
                    "gpu_memory" => format!("TOP {count} (VRAM)"),
                    _ => format!("TOP {count} (CPU)"),
                };
                renderer.draw_text_crisp(&title, &hdr_fmt, D2D_RECT_F { left: pad_x, top: y, right: width - pad_x, bottom: y + 15.0 * s }, &cfg.accent_color, shadow)?;
                let mut py = y + 17.0 * s;
                if let Some(procs) = telemetry.top_processes.as_ref() {
                    for p in procs.iter().take(count) {
                        let base_name = if p.group.is_empty() { &p.name } else { &p.group };
                        let name = if show_pid {
                            format!("{} [{}]", short_gpu_name(base_name, 11), p.pid)
                        } else {
                            short_gpu_name(base_name, 14)
                        };
                        let mut metrics = vec![format!("{:.1}%", p.cpu_percent)];
                        if show_ram {
                            if p.memory_mb >= 1024.0 {
                                metrics.push(format!("{:.1}G", p.memory_mb / 1024.0));
                            } else {
                                metrics.push(format!("{:.0}M", p.memory_mb));
                            }
                        }
                        if show_vram {
                            if let Some(gm) = p.gpu_memory_mb {
                                metrics.push(format!("V:{:.0}M", gm));
                            }
                        }
                        renderer.draw_text_crisp(&name, &sub_fmt, D2D_RECT_F { left: pad_x, top: py, right: width - pad_x - 108.0 * s, bottom: py + 17.0 * s }, &cfg.text_color, shadow)?;
                        renderer.draw_text_crisp(&metrics.join(" · "), &val_fmt, D2D_RECT_F { left: width - pad_x - 112.0 * s, top: py, right: width - pad_x, bottom: py + 17.0 * s }, threshold_color(p.cpu_percent, &cfg.text_color), shadow)?;
                        py += 20.0 * s;
                    }
                }
            }
            "fps" => {
                let detailed = b_bool(blk, "show_frametime", true) || b_bool(blk, "show_1pct_low", true);
                let txt = format_fps_summary(telemetry.fps.as_ref(), detailed);
                let col = telemetry.fps.as_ref().and_then(|f| f.fps).map(|v| fps_color(v, &cfg.upload_color)).unwrap_or(&cfg.upload_color);
                renderer.draw_text_crisp("FPS", &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: pad_x + 48.0 * s, bottom: y + text_h }, col, shadow)?;
                renderer.draw_text_crisp(&txt, &val_fmt, D2D_RECT_F { left: pad_x + 48.0 * s, top: y, right: width - pad_x, bottom: y + text_h }, &cfg.text_color, shadow)?;
            }
            "sparkline" => {
                let metric = b_str(blk, "metric", "cpu");
                if metric == "all" {
                    let band = (block_h / 3.0).max(32.0);
                    let mut sy = y;
                    let items: [(&str, Vec<f64>, &str); 3] = [
                        ("CPU", telemetry.live_rings.cpu.iter().copied().collect(), &cfg.accent_color),
                        ("RAM", telemetry.live_rings.ram.iter().copied().collect(), &cfg.upload_color),
                        ("GPU", telemetry.live_rings.gpu.iter().copied().collect(), &cfg.download_color),
                    ];
                    for (t, vals, c) in items {
                        let txt = vals.last().map(|v| format!("{:.0}%", v)).unwrap_or_else(|| "—".to_string());
                        renderer.draw_text_crisp(t, &hdr_fmt, D2D_RECT_F { left: pad_x, top: sy, right: pad_x + 44.0 * s, bottom: sy + 14.0 * s }, c, shadow)?;
                        renderer.draw_text_crisp(&txt, &val_fmt, D2D_RECT_F { left: pad_x + 44.0 * s, top: sy, right: width - pad_x, bottom: sy + 14.0 * s }, &cfg.text_color, shadow)?;
                        renderer.draw_sparkline(D2D_RECT_F { left: pad_x, top: sy + 15.0 * s, right: width - pad_x, bottom: sy + band - 3.0 * s }, &vals, 100.0, c, &cfg.text_color, transparent_bg)?;
                        sy += band;
                    }
                } else {
                    let (t, vals, max_v, txt, c) = match metric {
                        "ram" => {
                            let v: Vec<f64> = telemetry.live_rings.ram.iter().copied().collect();
                            let s_txt = v.last().map(|p| format!("{:.0}%", p)).unwrap_or_else(|| "—".to_string());
                            ("RAM LIVE", v, 100.0, s_txt, cfg.upload_color.as_str())
                        }
                        "gpu" => {
                            let v: Vec<f64> = telemetry.live_rings.gpu.iter().copied().collect();
                            let s_txt = v.last().map(|p| format!("{:.0}%", p)).unwrap_or_else(|| "N/A".to_string());
                            ("GPU LIVE", v, 100.0, s_txt, cfg.download_color.as_str())
                        }
                        "network" => {
                            let v: Vec<f64> = telemetry.live_rings.net_rx.iter().copied().collect();
                            let peak = v.iter().copied().fold(1024.0_f64, f64::max);
                            let s_txt = format!("▼ {}", format_speed(v.last().copied().unwrap_or(0.0), "bytes"));
                            ("NET LIVE", v, peak * 1.1, s_txt, cfg.download_color.as_str())
                        }
                        _ => {
                            let v: Vec<f64> = telemetry.live_rings.cpu.iter().copied().collect();
                            let s_txt = v.last().map(|p| format!("{:.0}%", p)).unwrap_or_else(|| "—".to_string());
                            ("CPU LIVE", v, 100.0, s_txt, cfg.accent_color.as_str())
                        }
                    };
                    renderer.draw_text_crisp(t, &hdr_fmt, D2D_RECT_F { left: pad_x, top: y, right: width * 0.55, bottom: y + 15.0 * s }, c, shadow)?;
                    renderer.draw_text_crisp(&txt, &val_fmt, D2D_RECT_F { left: width * 0.45, top: y, right: width - pad_x, bottom: y + 15.0 * s }, &cfg.text_color, shadow)?;
                    renderer.draw_sparkline(D2D_RECT_F { left: pad_x, top: y + 17.0 * s, right: width - pad_x, bottom: y + block_h - 3.0 * s }, &vals, max_v, c, &cfg.text_color, transparent_bg)?;
                }
            }
            "history_summary" => {
                let range = b_str(blk, "range", "24h");
                renderer.draw_text_crisp(&format!("HISTORY ({})", range.to_uppercase()), &hdr_fmt, D2D_RECT_F { left: pad_x, top: y, right: width - pad_x, bottom: y + 15.0 * s }, &cfg.accent_color, shadow)?;
                let mut hy = y + 17.0 * s;
                if let Some(hist) = telemetry.history_by_range.get(range) {
                    let specs = [
                        (b_bool(blk, "show_cpu", true), "CPU", &hist.cpu_series, hist.cpu_avg, hist.cpu_peak, &cfg.accent_color),
                        (b_bool(blk, "show_ram", true), "RAM", &hist.ram_series, hist.ram_avg, hist.ram_peak, &cfg.upload_color),
                        (b_bool(blk, "show_gpu", true), "GPU", &hist.gpu_series, hist.gpu_avg, hist.gpu_peak, &cfg.download_color),
                    ];
                    for (enabled, title, series, avg, peak, col) in specs {
                        if !enabled { continue; }
                        let st = match (avg, peak) {
                            (Some(a), Some(p)) => format!("avg {:.0}% · pk {:.0}%", a, p),
                            _ => "N/A".to_string(),
                        };
                        renderer.draw_text_crisp(title, &sub_fmt, D2D_RECT_F { left: pad_x, top: hy, right: pad_x + 40.0 * s, bottom: hy + 13.0 * s }, col, shadow)?;
                        renderer.draw_text_crisp(&st, &val_fmt, D2D_RECT_F { left: pad_x + 40.0 * s, top: hy, right: width - pad_x, bottom: hy + 13.0 * s }, &cfg.text_color, shadow)?;
                        renderer.draw_sparkline(D2D_RECT_F { left: pad_x, top: hy + 15.0 * s, right: width - pad_x, bottom: hy + 41.0 * s }, series, 100.0, col, &cfg.text_color, transparent_bg)?;
                        hy += 44.0 * s;
                    }
                }
            }
            "top_apps_history" => {
                let range = b_str(blk, "range", "24h");
                let count = b_usize(blk, "count", 5, 1, 8);
                let show_bars = b_bool(blk, "show_bars", true);
                renderer.draw_text_crisp(&format!("TOP APPS ({})", range.to_uppercase()), &hdr_fmt, D2D_RECT_F { left: pad_x, top: y, right: width - pad_x, bottom: y + 15.0 * s }, &cfg.accent_color, shadow)?;
                let mut ay = y + 17.0 * s;
                if let Some(hist) = telemetry.history_by_range.get(range) {
                    let slice = &hist.top_apps[..hist.top_apps.len().min(count)];
                    let max_sc = slice.iter().map(|a| a.gpu_hours * 2.0 + a.cpu_core_hours).fold(0.01_f64, f64::max);
                    for a in slice {
                        let stat = if a.gpu_hours >= 0.01 { format!("{:.2}h GPU", a.gpu_hours) } else { format!("{:.2}h CPU", a.cpu_core_hours) };
                        renderer.draw_text_crisp(&short_gpu_name(&a.project, 15), &sub_fmt, D2D_RECT_F { left: pad_x, top: ay, right: width - pad_x - 80.0 * s, bottom: ay + 15.0 * s }, &cfg.text_color, shadow)?;
                        renderer.draw_text_crisp(&stat, &val_fmt, D2D_RECT_F { left: width - pad_x - 82.0 * s, top: ay, right: width - pad_x, bottom: ay + 15.0 * s }, &cfg.upload_color, shadow)?;
                        if show_bars {
                            let pct = ((a.gpu_hours * 2.0 + a.cpu_core_hours) / max_sc) * 100.0;
                            renderer.draw_progress_bar(D2D_RECT_F { left: pad_x, top: ay + 16.0 * s, right: width - pad_x, bottom: ay + 20.0 * s }, pct, &cfg.accent_color, &cfg.text_color, transparent_bg)?;
                        }
                        ay += 26.0 * s;
                    }
                }
            }
            "system_info" => {
                let mut parts = Vec::new();
                if let Some(sys) = telemetry.system.as_ref() {
                    if b_bool(blk, "show_hostname", true) && !sys.hostname.is_empty() {
                        parts.push(short_gpu_name(&sys.hostname, 12));
                    }
                    if b_bool(blk, "show_uptime", true) {
                        parts.push(format!("Up {}", format_uptime(sys.uptime_seconds)));
                    }
                    if b_bool(blk, "show_battery", true) {
                        if let Some(bp) = sys.battery_percent {
                            parts.push(format!("Bat {:.0}%", bp));
                        }
                    }
                }
                renderer.draw_text_crisp("SYS", &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: pad_x + 42.0 * s, bottom: y + text_h }, &cfg.accent_color, shadow)?;
                renderer.draw_text_crisp(&if parts.is_empty() { "—".to_string() } else { parts.join(" · ") }, &val_fmt, D2D_RECT_F { left: pad_x + 42.0 * s, top: y, right: width - pad_x, bottom: y + text_h }, &cfg.text_color, shadow)?;
            }
            _ => {}
        }
        y += block_h + 4.0 * s;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ProcessEntry;

    #[test]
    fn custom_composer_horizontal_and_vertical_dimensions() {
        let h_cfg: WidgetConfig = serde_json::from_value(serde_json::json!({
            "widget_id": "custom_bar",
            "kind": "custom",
            "label": "Horizontal Bar",
            "layout": "horizontal",
            "blocks": [
                {"type": "cpu"},
                {"type": "network"},
                {"type": "fps"}
            ]
        }))
        .unwrap();
        let v_cfg: WidgetConfig = serde_json::from_value(serde_json::json!({
            "widget_id": "custom_vert",
            "kind": "custom",
            "label": "Widget Vertical",
            "layout": "vertical",
            "blocks": [
                {"type": "cpu"},
                {"type": "top_processes", "count": 6},
                {"type": "system_info"}
            ]
        }))
        .unwrap();
        let snap = TelemetrySnapshot {
            top_processes: Some(vec![ProcessEntry::default(); 6]),
            ..Default::default()
        };
        let (hw, hh) = dimensions(&h_cfg, &snap);
        let (vw, vh) = dimensions(&v_cfg, &snap);
        assert!(hw > vw && vh > hh);
        assert!(vh >= 170, "6 top processes should expand vertical height, got {vh}");
    }
}
