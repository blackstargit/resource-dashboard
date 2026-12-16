use crate::format::{format_speed, format_speed_compact, short_gpu_name, threshold_color};
use crate::protocol::{GpuTelemetry, TelemetrySnapshot, WidgetConfig};
use crate::renderer::D2DRenderer;
use crate::widgets::fps_badge::{format_fps_summary, fps_color};
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

fn size_multiplier(size: &str) -> f32 {
    match size {
        "large" => 1.24,
        "small" => 0.88,
        _ => 1.0,
    }
}

fn active_gpus(telemetry: &TelemetrySnapshot) -> Vec<&GpuTelemetry> {
    match telemetry.gpus.as_ref() {
        Some(list) => list.iter().filter(|g| g.error.is_none()).collect(),
        None => Vec::new(),
    }
}

fn gpu_slot_count(cfg: &WidgetConfig, telemetry: &TelemetrySnapshot) -> usize {
    if !cfg.opt_bool("show_gpu", true) {
        return 0;
    }
    let count = active_gpus(telemetry).len();
    // Reserve 1 GPU row before the first telemetry arrives (unless telemetry explicitly reports 0 GPUs).
    if telemetry.gpus.is_none() {
        1
    } else {
        count
    }
}

pub fn dimensions(cfg: &WidgetConfig, telemetry: &TelemetrySnapshot) -> (i32, i32) {
    let scale = (size_multiplier(&cfg.size) * cfg.font_scale).clamp(0.7, 2.2);
    let layout = cfg.layout.as_str();

    let show_cpu = cfg.opt_bool("show_cpu", true);
    let show_ram = cfg.opt_bool("show_ram", true);
    let gpu_count = gpu_slot_count(cfg, telemetry);
    let show_net = cfg.opt_bool("show_network", true);
    let show_disk = cfg.opt_bool("show_disk", true);
    let show_top = cfg.opt_bool("show_top_process", true);
    let show_fps = cfg.opt_bool("show_fps", false);

    if layout.eq_ignore_ascii_case("compact") {
        let mut segments = 0usize;
        if show_cpu {
            segments += 1;
        }
        if show_ram {
            segments += 1;
        }
        segments += gpu_count;
        if show_net {
            segments += 1;
        }
        if show_disk {
            segments += 1;
        }
        if show_top {
            segments += 1;
        }
        if show_fps {
            segments += 1;
        }
        let seg_count = segments.max(1) as f32;
        let w = ((20.0 + seg_count * 106.0) * scale).round() as i32;
        let h = (32.0 * scale).round() as i32;
        return (w.clamp(140, 1280), h.max(24));
    }

    if layout.eq_ignore_ascii_case("expanded") {
        let mut h = 34.0; // header + padding
        if show_cpu {
            h += 38.0;
        }
        if show_ram {
            h += 38.0;
        }
        h += (gpu_count as f32) * 52.0;
        if show_net {
            h += 36.0;
        }
        if show_disk {
            h += 38.0;
        }
        if show_top {
            h += 28.0;
        }
        if show_fps {
            h += 28.0;
        }
        h = h.max(66.0) + 10.0;
        let w = (296.0 * scale).round() as i32;
        return (w.max(220), (h * scale).round() as i32);
    }

    // Default: "card" (clean modular vertical HUD)
    let mut rows = 0usize;
    if show_cpu {
        rows += 1;
    }
    if show_ram {
        rows += 1;
    }
    rows += gpu_count;
    if show_net {
        rows += 1;
    }
    if show_disk {
        rows += 1;
    }
    if show_top {
        rows += 1;
    }
    if show_fps {
        rows += 1;
    }
    let show_bars = cfg.opt_bool("show_bars", true);
    let row_h = if show_bars { 28.0 } else { 23.0 };
    let h = (18.0 + (rows.max(1) as f32) * row_h) * scale;
    let w = (248.0 * scale).round() as i32;
    (w.max(185), h.round().max(40.0) as i32)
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

    let layout = cfg.layout.as_str();
    if layout.eq_ignore_ascii_case("compact") {
        render_compact(renderer, cfg, telemetry, width, height)
    } else if layout.eq_ignore_ascii_case("expanded") {
        render_expanded(renderer, cfg, telemetry, width, height)
    } else {
        render_card(renderer, cfg, telemetry, width, height)
    }
}

fn render_compact(
    renderer: &D2DRenderer,
    cfg: &WidgetConfig,
    telemetry: &TelemetrySnapshot,
    width: f32,
    height: f32,
) -> Result<()> {
    let scale = (size_multiplier(&cfg.size) * cfg.font_scale).clamp(0.7, 2.2);
    let shadow = cfg.bg_opacity < 30;
    let font_size = (12.0 * scale).clamp(9.5, 24.0);
    let lbl_fmt = renderer.create_text_format("Segoe UI", font_size * 0.9, true, false)?;
    let val_fmt = renderer.create_text_format("Cascadia Mono", font_size, true, false)?;
    let unit = cfg.opt_str("unit", "bytes");

    let mut items: Vec<(String, String, String)> = Vec::new();

    if cfg.opt_bool("show_cpu", true) {
        let pct = telemetry.cpu.as_ref().map(|c| c.percent);
        let val = pct
            .map(|p| format!("{:.0}%", p))
            .unwrap_or_else(|| "—".to_string());
        let col = pct
            .map(|p| threshold_color(p, &cfg.accent_color))
            .unwrap_or(&cfg.accent_color)
            .to_string();
        items.push(("CPU".to_string(), val, col));
    }

    if cfg.opt_bool("show_ram", true) {
        let pct = telemetry.ram.as_ref().map(|r| r.percent);
        let val = pct
            .map(|p| format!("{:.0}%", p))
            .unwrap_or_else(|| "—".to_string());
        let col = pct
            .map(|p| threshold_color(p, &cfg.accent_color))
            .unwrap_or(&cfg.accent_color)
            .to_string();
        items.push(("RAM".to_string(), val, col));
    }

    if cfg.opt_bool("show_gpu", true) {
        let gpus = active_gpus(telemetry);
        if gpus.is_empty() && telemetry.gpus.is_none() {
            items.push(("GPU".to_string(), "—".to_string(), cfg.accent_color.clone()));
        } else {
            for (idx, g) in gpus.iter().enumerate() {
                let lbl = if gpus.len() > 1 {
                    format!("G{}", idx)
                } else {
                    "GPU".to_string()
                };
                let mut parts: Vec<String> = Vec::new();
                if let Some(load) = g.load_percent {
                    parts.push(format!("{:.0}%", load));
                } else {
                    parts.push("N/A".to_string());
                }
                if let Some(t) = g.temp_celsius {
                    parts.push(format!("{:.0}°", t));
                }
                let col = g
                    .load_percent
                    .map(|p| threshold_color(p, &cfg.accent_color))
                    .unwrap_or(&cfg.accent_color)
                    .to_string();
                items.push((lbl, parts.join(" "), col));
            }
        }
    }

    if cfg.opt_bool("show_network", true) {
        let (rx, tx) = telemetry
            .network
            .as_ref()
            .map(|n| (n.rx_bytes_s, n.tx_bytes_s))
            .unwrap_or((0.0, 0.0));
        items.push((
            "NET".to_string(),
            format!(
                "▼{} ▲{}",
                format_speed_compact(rx, &unit),
                format_speed_compact(tx, &unit)
            ),
            cfg.download_color.clone(),
        ));
    }

    if cfg.opt_bool("show_disk", true) {
        let pct = telemetry.disk.as_ref().map(|d| d.percent);
        let val = pct
            .map(|p| format!("{:.0}%", p))
            .unwrap_or_else(|| "—".to_string());
        let col = pct
            .map(|p| threshold_color(p, &cfg.accent_color))
            .unwrap_or(&cfg.accent_color)
            .to_string();
        items.push(("DSK".to_string(), val, col));
    }

    if cfg.opt_bool("show_top_process", true) {
        let top = telemetry
            .top_processes
            .as_ref()
            .and_then(|v| v.first())
            .map(|p| format!("{} {:.0}%", short_gpu_name(&p.group, 8), p.cpu_percent))
            .unwrap_or_else(|| "—".to_string());
        items.push(("TOP".to_string(), top, cfg.text_color.clone()));
    }

    if cfg.opt_bool("show_fps", false) {
        let fps_txt = format_fps_summary(telemetry.fps.as_ref(), false);
        let col = telemetry
            .fps
            .as_ref()
            .and_then(|f| f.fps)
            .map(|v| fps_color(v, &cfg.upload_color))
            .unwrap_or(&cfg.upload_color)
            .to_string();
        items.push(("FPS".to_string(), fps_txt, col));
    }

    if items.is_empty() {
        items.push(("HUD".to_string(), "No modules".to_string(), cfg.text_color.clone()));
    }

    let pad_x = 10.0 * scale;
    let usable_w = (width - pad_x * 2.0).max(20.0);
    let slot_w = usable_w / (items.len() as f32);

    for (i, (label, value, color)) in items.iter().enumerate() {
        let x0 = pad_x + (i as f32) * slot_w;
        let lbl_w = (32.0 * scale).min(slot_w * 0.42);
        renderer.draw_text_crisp(
            label,
            &lbl_fmt,
            D2D_RECT_F {
                left: x0,
                top: 0.0,
                right: x0 + lbl_w,
                bottom: height,
            },
            color,
            shadow,
        )?;
        renderer.draw_text_crisp(
            value,
            &val_fmt,
            D2D_RECT_F {
                left: x0 + lbl_w + 2.0,
                top: 0.0,
                right: x0 + slot_w - 4.0,
                bottom: height,
            },
            &cfg.text_color,
            shadow,
        )?;
    }

    Ok(())
}

fn render_card(
    renderer: &D2DRenderer,
    cfg: &WidgetConfig,
    telemetry: &TelemetrySnapshot,
    width: f32,
    _height: f32,
) -> Result<()> {
    let scale = (size_multiplier(&cfg.size) * cfg.font_scale).clamp(0.7, 2.2);
    let shadow = cfg.bg_opacity < 30;
    let transparent_bg = cfg.bg_opacity < 25;
    let show_bars = cfg.opt_bool("show_bars", true);
    let unit = cfg.opt_str("unit", "bytes");

    let lbl_fmt = renderer.create_text_format("Segoe UI", (11.5 * scale).clamp(9.0, 22.0), true, false)?;
    let val_fmt = renderer.create_text_format("Cascadia Mono", (11.5 * scale).clamp(9.0, 22.0), true, true)?;

    let pad_x = 11.0 * scale;
    let mut y = 9.0 * scale;
    let row_h = (if show_bars { 28.0 } else { 23.0 }) * scale;
    let text_h = 17.0 * scale;
    let bar_h = 4.0 * scale;
    let lbl_w = 56.0 * scale;

    let draw_metric_row = |y_pos: f32, label: &str, value: &str, pct: Option<f64>, accent: &str| -> Result<()> {
        let color = pct
            .map(|p| threshold_color(p, accent))
            .unwrap_or(accent);
        renderer.draw_text_crisp(
            label,
            &lbl_fmt,
            D2D_RECT_F {
                left: pad_x,
                top: y_pos,
                right: pad_x + lbl_w,
                bottom: y_pos + text_h,
            },
            color,
            shadow,
        )?;
        renderer.draw_text_crisp(
            value,
            &val_fmt,
            D2D_RECT_F {
                left: pad_x + lbl_w,
                top: y_pos,
                right: width - pad_x,
                bottom: y_pos + text_h,
            },
            &cfg.text_color,
            shadow,
        )?;
        if show_bars {
            if let Some(p) = pct {
                renderer.draw_progress_bar(
                    D2D_RECT_F {
                        left: pad_x,
                        top: y_pos + text_h + 2.0 * scale,
                        right: width - pad_x,
                        bottom: y_pos + text_h + 2.0 * scale + bar_h,
                    },
                    p,
                    color,
                    &cfg.text_color,
                    transparent_bg,
                )?;
            }
        }
        Ok(())
    };

    if cfg.opt_bool("show_cpu", true) {
        let (val, pct) = match telemetry.cpu.as_ref() {
            Some(c) => {
                let extra = c
                    .freq_mhz
                    .filter(|f| *f > 0.0)
                    .map(|f| format!(" · {:.1} GHz", f / 1000.0))
                    .unwrap_or_default();
                (format!("{:.0}%{}", c.percent, extra), Some(c.percent))
            }
            None => ("—".to_string(), None),
        };
        draw_metric_row(y, "CPU", &val, pct, &cfg.accent_color)?;
        y += row_h;
    }

    if cfg.opt_bool("show_ram", true) {
        let (val, pct) = match telemetry.ram.as_ref() {
            Some(r) => (
                format!("{:.1}/{:.0} GB ({:.0}%)", r.used_gb, r.total_gb, r.percent),
                Some(r.percent),
            ),
            None => ("—".to_string(), None),
        };
        draw_metric_row(y, "RAM", &val, pct, &cfg.accent_color)?;
        y += row_h;
    }

    if cfg.opt_bool("show_gpu", true) {
        let gpus = active_gpus(telemetry);
        if gpus.is_empty() && telemetry.gpus.is_none() {
            draw_metric_row(y, "GPU", "—", None, &cfg.accent_color)?;
            y += row_h;
        } else {
            for (idx, g) in gpus.iter().enumerate() {
                let lbl = if gpus.len() > 1 {
                    format!("GPU {}", idx)
                } else {
                    "GPU".to_string()
                };
                let mut parts: Vec<String> = Vec::new();
                if let Some(load) = g.load_percent {
                    parts.push(format!("{:.0}%", load));
                } else {
                    parts.push("N/A".to_string());
                }
                if let Some(t) = g.temp_celsius {
                    parts.push(format!("{:.0}°C", t));
                }
                if let (Some(u), Some(tot)) = (g.memory_used_gb, g.memory_total_gb) {
                    if tot > 0.0 {
                        parts.push(format!("{:.1}/{:.0}G", u, tot));
                    }
                }
                draw_metric_row(y, &lbl, &parts.join(" · "), g.load_percent, &cfg.accent_color)?;
                y += row_h;
            }
        }
    }

    if cfg.opt_bool("show_network", true) {
        let (rx, tx) = telemetry
            .network
            .as_ref()
            .map(|n| (n.rx_bytes_s, n.tx_bytes_s))
            .unwrap_or((0.0, 0.0));
        let val = format!("▼ {}  ▲ {}", format_speed_compact(rx, &unit), format_speed_compact(tx, &unit));
        draw_metric_row(y, "NET", &val, None, &cfg.download_color)?;
        y += row_h;
    }

    if cfg.opt_bool("show_disk", true) {
        let (val, pct) = match telemetry.disk.as_ref() {
            Some(d) => (format!("{:.0}% ({:.0} GB free)", d.percent, d.free_gb), Some(d.percent)),
            None => ("—".to_string(), None),
        };
        draw_metric_row(y, "DISK", &val, pct, &cfg.accent_color)?;
        y += row_h;
    }

    if cfg.opt_bool("show_top_process", true) {
        let val = telemetry
            .top_processes
            .as_ref()
            .and_then(|v| v.first())
            .map(|p| format!("{} ({:.0}%)", short_gpu_name(&p.group, 14), p.cpu_percent))
            .unwrap_or_else(|| "—".to_string());
        draw_metric_row(y, "TOP", &val, None, &cfg.upload_color)?;
        y += row_h;
    }

    if cfg.opt_bool("show_fps", false) {
        let fps_txt = format_fps_summary(telemetry.fps.as_ref(), true);
        let col = telemetry
            .fps
            .as_ref()
            .and_then(|f| f.fps)
            .map(|v| fps_color(v, &cfg.upload_color))
            .unwrap_or(&cfg.upload_color);
        draw_metric_row(y, "FPS", &fps_txt, None, col)?;
    }

    Ok(())
}

fn render_expanded(
    renderer: &D2DRenderer,
    cfg: &WidgetConfig,
    telemetry: &TelemetrySnapshot,
    width: f32,
    _height: f32,
) -> Result<()> {
    let scale = (size_multiplier(&cfg.size) * cfg.font_scale).clamp(0.7, 2.2);
    let shadow = cfg.bg_opacity < 30;
    let transparent_bg = cfg.bg_opacity < 25;
    let unit = cfg.opt_str("unit", "bytes");

    let title_fmt = renderer.create_text_format("Segoe UI", (10.5 * scale).clamp(8.5, 20.0), true, false)?;
    let lbl_fmt = renderer.create_text_format("Segoe UI", (12.0 * scale).clamp(9.5, 22.0), true, false)?;
    let val_fmt = renderer.create_text_format("Cascadia Mono", (12.0 * scale).clamp(9.5, 22.0), true, true)?;
    let sub_fmt = renderer.create_text_format("Segoe UI", (10.0 * scale).clamp(8.5, 18.0), false, false)?;

    let pad_x = 12.0 * scale;
    let mut y = 8.0 * scale;

    renderer.draw_text_crisp(
        "SYSTEM MONITOR",
        &title_fmt,
        D2D_RECT_F {
            left: pad_x,
            top: y,
            right: width - pad_x,
            bottom: y + 16.0 * scale,
        },
        &cfg.accent_color,
        shadow,
    )?;
    y += 19.0 * scale;
    renderer.draw_divider(pad_x, width - pad_x, y, &cfg.text_color, if transparent_bg { 0.28 } else { 0.14 })?;
    y += 7.0 * scale;

    let bar_h = 5.0 * scale;
    let text_h = 18.0 * scale;
    let sub_h = 14.0 * scale;

    if cfg.opt_bool("show_cpu", true) {
        let (val, detail, pct) = match telemetry.cpu.as_ref() {
            Some(c) => {
                let mut d = Vec::new();
                if let Some(cnt) = c.count {
                    d.push(format!("{cnt} threads"));
                }
                if let Some(f) = c.freq_mhz.filter(|v| *v > 0.0) {
                    d.push(format!("{:.2} GHz", f / 1000.0));
                }
                if let Some(t) = c.temp_celsius {
                    d.push(format!("{:.0}°C", t));
                }
                (format!("{:.1}%", c.percent), d.join(" · "), c.percent)
            }
            None => ("—".to_string(), "Waiting for telemetry…".to_string(), 0.0),
        };
        let col = threshold_color(pct, &cfg.accent_color);
        renderer.draw_text_crisp("CPU", &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: pad_x + 70.0 * scale, bottom: y + text_h }, col, shadow)?;
        renderer.draw_text_crisp(&val, &val_fmt, D2D_RECT_F { left: pad_x + 70.0 * scale, top: y, right: width - pad_x, bottom: y + text_h }, &cfg.text_color, shadow)?;
        renderer.draw_progress_bar(D2D_RECT_F { left: pad_x, top: y + text_h + 1.0, right: width - pad_x, bottom: y + text_h + 1.0 + bar_h }, pct, col, &cfg.text_color, transparent_bg)?;
        if !detail.is_empty() {
            renderer.draw_text_crisp(&detail, &sub_fmt, D2D_RECT_F { left: pad_x, top: y + text_h + bar_h + 2.0, right: width - pad_x, bottom: y + text_h + bar_h + 2.0 + sub_h }, &cfg.text_color, shadow)?;
        }
        y += 38.0 * scale;
    }

    if cfg.opt_bool("show_ram", true) {
        let (val, detail, pct) = match telemetry.ram.as_ref() {
            Some(r) => {
                let swap = if r.swap_total_gb > 0.05 {
                    format!(" · Swap {:.1}/{:.0} GB", r.swap_used_gb, r.swap_total_gb)
                } else {
                    String::new()
                };
                (
                    format!("{:.1}%", r.percent),
                    format!("{:.1} / {:.1} GB{}", r.used_gb, r.total_gb, swap),
                    r.percent,
                )
            }
            None => ("—".to_string(), String::new(), 0.0),
        };
        let col = threshold_color(pct, &cfg.accent_color);
        renderer.draw_text_crisp("RAM", &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: pad_x + 70.0 * scale, bottom: y + text_h }, col, shadow)?;
        renderer.draw_text_crisp(&val, &val_fmt, D2D_RECT_F { left: pad_x + 70.0 * scale, top: y, right: width - pad_x, bottom: y + text_h }, &cfg.text_color, shadow)?;
        renderer.draw_progress_bar(D2D_RECT_F { left: pad_x, top: y + text_h + 1.0, right: width - pad_x, bottom: y + text_h + 1.0 + bar_h }, pct, col, &cfg.text_color, transparent_bg)?;
        if !detail.is_empty() {
            renderer.draw_text_crisp(&detail, &sub_fmt, D2D_RECT_F { left: pad_x, top: y + text_h + bar_h + 2.0, right: width - pad_x, bottom: y + text_h + bar_h + 2.0 + sub_h }, &cfg.text_color, shadow)?;
        }
        y += 38.0 * scale;
    }

    if cfg.opt_bool("show_gpu", true) {
        let gpus = active_gpus(telemetry);
        if gpus.is_empty() && telemetry.gpus.is_none() {
            renderer.draw_text_crisp("GPU", &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: width - pad_x, bottom: y + text_h }, &cfg.accent_color, shadow)?;
            y += 52.0 * scale;
        } else {
            for (idx, g) in gpus.iter().enumerate() {
                let title = if g.name.is_empty() {
                    format!("GPU {}", idx)
                } else {
                    format!("GPU {}: {}", idx, short_gpu_name(&g.name, 18))
                };
                let load_pct = g.load_percent.unwrap_or(0.0);
                let col = g.load_percent.map(|p| threshold_color(p, &cfg.accent_color)).unwrap_or(&cfg.accent_color);
                let val = g.load_percent.map(|p| format!("{:.0}%", p)).unwrap_or_else(|| "N/A".to_string());

                let mut det1: Vec<String> = Vec::new();
                if let (Some(u), Some(tot)) = (g.memory_used_gb, g.memory_total_gb) {
                    if tot > 0.0 {
                        det1.push(format!("VRAM {:.1}/{:.0} GB", u, tot));
                    }
                } else if let Some(tot) = g.memory_total_gb.filter(|v| *v > 0.0) {
                    det1.push(format!("VRAM {:.0} GB", tot));
                }
                if let Some(t) = g.temp_celsius {
                    det1.push(format!("{:.0}°C", t));
                }

                let mut det2: Vec<String> = Vec::new();
                if let Some(pw) = g.power_w {
                    if let Some(lim) = g.power_limit_w {
                        det2.push(format!("{:.0}/{:.0}W", pw, lim));
                    } else {
                        det2.push(format!("{:.0}W", pw));
                    }
                }
                if let Some(clk) = g.clock_sm_mhz {
                    det2.push(format!("{} MHz", clk));
                }
                if let Some(fan) = g.fan_percent {
                    det2.push(format!("Fan {}%", fan));
                }

                renderer.draw_text_crisp(&title, &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: width - pad_x - 52.0 * scale, bottom: y + text_h }, col, shadow)?;
                renderer.draw_text_crisp(&val, &val_fmt, D2D_RECT_F { left: width - pad_x - 52.0 * scale, top: y, right: width - pad_x, bottom: y + text_h }, &cfg.text_color, shadow)?;
                renderer.draw_progress_bar(D2D_RECT_F { left: pad_x, top: y + text_h + 1.0, right: width - pad_x, bottom: y + text_h + 1.0 + bar_h }, load_pct, col, &cfg.text_color, transparent_bg)?;
                let line1 = det1.join(" · ");
                if !line1.is_empty() {
                    renderer.draw_text_crisp(&line1, &sub_fmt, D2D_RECT_F { left: pad_x, top: y + text_h + bar_h + 2.0, right: width - pad_x, bottom: y + text_h + bar_h + 2.0 + sub_h }, &cfg.text_color, shadow)?;
                }
                let line2 = det2.join(" · ");
                if !line2.is_empty() {
                    renderer.draw_text_crisp(&line2, &sub_fmt, D2D_RECT_F { left: pad_x, top: y + text_h + bar_h + sub_h + 2.0, right: width - pad_x, bottom: y + text_h + bar_h + sub_h * 2.0 + 2.0 }, &cfg.text_color, shadow)?;
                }
                y += 52.0 * scale;
            }
        }
    }

    if cfg.opt_bool("show_network", true) {
        let (rx, tx, rx_gb, tx_gb) = telemetry
            .network
            .as_ref()
            .map(|n| (n.rx_bytes_s, n.tx_bytes_s, n.rx_total_gb, n.tx_total_gb))
            .unwrap_or((0.0, 0.0, 0.0, 0.0));
        let speed_line = format!("▼ {}   ▲ {}", format_speed(rx, &unit), format_speed(tx, &unit));
        let total_line = format!("Session total: ↓ {:.2} GB · ↑ {:.2} GB", rx_gb, tx_gb);
        renderer.draw_text_crisp("NET", &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: pad_x + 48.0 * scale, bottom: y + text_h }, &cfg.download_color, shadow)?;
        renderer.draw_text_crisp(&speed_line, &val_fmt, D2D_RECT_F { left: pad_x + 48.0 * scale, top: y, right: width - pad_x, bottom: y + text_h }, &cfg.text_color, shadow)?;
        renderer.draw_text_crisp(&total_line, &sub_fmt, D2D_RECT_F { left: pad_x, top: y + text_h + 1.0, right: width - pad_x, bottom: y + text_h + 1.0 + sub_h }, &cfg.text_color, shadow)?;
        y += 36.0 * scale;
    }

    if cfg.opt_bool("show_disk", true) {
        let (val, detail, pct) = match telemetry.disk.as_ref() {
            Some(d) => (
                format!("{:.1}%", d.percent),
                format!("{:.0} / {:.0} GB ({:.0} GB free)", d.used_gb, d.total_gb, d.free_gb),
                d.percent,
            ),
            None => ("—".to_string(), String::new(), 0.0),
        };
        let col = threshold_color(pct, &cfg.accent_color);
        renderer.draw_text_crisp("DISK", &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: pad_x + 70.0 * scale, bottom: y + text_h }, col, shadow)?;
        renderer.draw_text_crisp(&val, &val_fmt, D2D_RECT_F { left: pad_x + 70.0 * scale, top: y, right: width - pad_x, bottom: y + text_h }, &cfg.text_color, shadow)?;
        renderer.draw_progress_bar(D2D_RECT_F { left: pad_x, top: y + text_h + 1.0, right: width - pad_x, bottom: y + text_h + 1.0 + bar_h }, pct, col, &cfg.text_color, transparent_bg)?;
        if !detail.is_empty() {
            renderer.draw_text_crisp(&detail, &sub_fmt, D2D_RECT_F { left: pad_x, top: y + text_h + bar_h + 2.0, right: width - pad_x, bottom: y + text_h + bar_h + 2.0 + sub_h }, &cfg.text_color, shadow)?;
        }
        y += 38.0 * scale;
    }

    if cfg.opt_bool("show_top_process", true) {
        let val = telemetry
            .top_processes
            .as_ref()
            .and_then(|v| v.first())
            .map(|p| format!("{} · {:.1}% · {:.0} MB", short_gpu_name(&p.group, 14), p.cpu_percent, p.memory_mb))
            .unwrap_or_else(|| "—".to_string());
        renderer.draw_text_crisp("TOP", &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: pad_x + 48.0 * scale, bottom: y + text_h }, &cfg.upload_color, shadow)?;
        renderer.draw_text_crisp(&val, &val_fmt, D2D_RECT_F { left: pad_x + 48.0 * scale, top: y, right: width - pad_x, bottom: y + text_h }, &cfg.text_color, shadow)?;
        y += 28.0 * scale;
    }

    if cfg.opt_bool("show_fps", false) {
        let fps_txt = format_fps_summary(telemetry.fps.as_ref(), true);
        let col = telemetry
            .fps
            .as_ref()
            .and_then(|f| f.fps)
            .map(|v| fps_color(v, &cfg.upload_color))
            .unwrap_or(&cfg.upload_color);
        renderer.draw_text_crisp("FPS", &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: pad_x + 48.0 * scale, bottom: y + text_h }, col, shadow)?;
        renderer.draw_text_crisp(&fps_txt, &val_fmt, D2D_RECT_F { left: pad_x + 48.0 * scale, top: y, right: width - pad_x, bottom: y + text_h }, &cfg.text_color, shadow)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::GpuTelemetry;

    fn sample_hud_cfg(layout: &str) -> WidgetConfig {
        serde_json::from_value(serde_json::json!({
            "widget_id": "system_hud",
            "kind": "system_hud",
            "label": "System Overview HUD",
            "visible": true,
            "size": "medium",
            "layout": layout,
            "options": {
                "show_cpu": true,
                "show_ram": true,
                "show_gpu": true,
                "show_network": true,
                "show_disk": true,
                "show_top_process": true,
                "show_bars": true
            }
        }))
        .unwrap()
    }

    #[test]
    fn hud_dimensions_grow_with_multiple_gpus() {
        let cfg = sample_hud_cfg("card");
        let t1 = TelemetrySnapshot {
            gpus: Some(vec![GpuTelemetry::default()]),
            ..Default::default()
        };
        let t2 = TelemetrySnapshot {
            gpus: Some(vec![GpuTelemetry::default(), GpuTelemetry::default()]),
            ..Default::default()
        };
        let (w1, h1) = dimensions(&cfg, &t1);
        let (w2, h2) = dimensions(&cfg, &t2);
        assert_eq!(w1, w2);
        assert!(h2 > h1, "2 GPUs must expand card height ({h2} <= {h1})");

        let compact = sample_hud_cfg("compact");
        let (cw1, ch1) = dimensions(&compact, &t1);
        let (cw2, ch2) = dimensions(&compact, &t2);
        assert!(cw2 > cw1, "2 GPUs must widen compact strip ({cw2} <= {cw1})");
        assert_eq!(ch1, ch2);

        let expanded = sample_hud_cfg("expanded");
        let (_ew1, eh1) = dimensions(&expanded, &t1);
        let (_ew2, eh2) = dimensions(&expanded, &t2);
        assert!(eh2 > eh1);
    }
}
