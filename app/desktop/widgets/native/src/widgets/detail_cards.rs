use crate::format::{short_gpu_name, threshold_color};
use crate::protocol::{DriveEntry, GpuTelemetry, TelemetrySnapshot, WidgetConfig};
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

// ── Multi-GPU Detail Card ─────────────────────────────────────────────────────

fn valid_gpus(telemetry: &TelemetrySnapshot) -> Vec<&GpuTelemetry> {
    telemetry
        .gpus
        .as_ref()
        .map(|list| list.iter().filter(|g| g.error.is_none()).collect())
        .unwrap_or_default()
}

pub fn multi_gpu_dimensions(cfg: &WidgetConfig, telemetry: &TelemetrySnapshot) -> (i32, i32) {
    let s = card_scale(cfg);
    let count = valid_gpus(telemetry).len().max(1);
    let w = (284.0 * s).round().max(210.0) as i32;
    let h = ((34.0 + (count as f32) * 74.0) * s).round().max(96.0) as i32;
    (w, h)
}

pub fn render_multi_gpu(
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

    let hdr_fmt = renderer.create_text_format("Segoe UI", (10.5 * s).clamp(8.5, 20.0), true, false)?;
    let name_fmt = renderer.create_text_format("Segoe UI", (11.5 * s).clamp(9.0, 22.0), true, false)?;
    let val_fmt = renderer.create_text_format("Cascadia Mono", (11.5 * s).clamp(9.0, 22.0), true, true)?;
    let sub_fmt = renderer.create_text_format("Segoe UI", (10.0 * s).clamp(8.5, 18.0), false, false)?;

    let mut y = 8.0 * s;
    renderer.draw_text_crisp("GPU MONITOR", &hdr_fmt, D2D_RECT_F { left: pad_x, top: y, right: width - pad_x, bottom: y + 16.0 * s }, &cfg.accent_color, shadow)?;
    y += 18.0 * s;
    renderer.draw_divider(pad_x, width - pad_x, y, &cfg.text_color, if transparent_bg { 0.28 } else { 0.14 })?;
    y += 6.0 * s;

    let gpus = valid_gpus(telemetry);
    if gpus.is_empty() {
        renderer.draw_text_crisp("No GPUs detected", &sub_fmt, D2D_RECT_F { left: pad_x, top: y + 10.0 * s, right: width - pad_x, bottom: y + 30.0 * s }, &cfg.text_color, shadow)?;
        return Ok(());
    }

    let text_h = 17.0 * s;
    let bar_h = 4.5 * s;
    let sub_h = 14.0 * s;

    for (idx, g) in gpus.iter().enumerate() {
        let title = if g.name.is_empty() {
            format!("GPU {}", idx)
        } else {
            format!("GPU {}: {}", idx, short_gpu_name(&g.name, 20))
        };
        let load = g.load_percent;
        let col = load.map(|p| threshold_color(p, &cfg.accent_color)).unwrap_or(&cfg.accent_color);
        let load_txt = load.map(|p| format!("{:.0}%", p)).unwrap_or_else(|| "N/A".to_string());

        renderer.draw_text_crisp(&title, &name_fmt, D2D_RECT_F { left: pad_x, top: y, right: width - pad_x - 48.0 * s, bottom: y + text_h }, col, shadow)?;
        renderer.draw_text_crisp(&load_txt, &val_fmt, D2D_RECT_F { left: width - pad_x - 48.0 * s, top: y, right: width - pad_x, bottom: y + text_h }, &cfg.text_color, shadow)?;
        renderer.draw_progress_bar(D2D_RECT_F { left: pad_x, top: y + text_h + 1.0, right: width - pad_x, bottom: y + text_h + 1.0 + bar_h }, load.unwrap_or(0.0), col, &cfg.text_color, transparent_bg)?;

        // VRAM line + bar
        let vram_y = y + text_h + bar_h + 4.0 * s;
        let (vram_txt, vram_pct) = match (g.memory_used_gb, g.memory_total_gb) {
            (Some(u), Some(t)) if t > 0.0 => (format!("VRAM {:.1} / {:.1} GB", u, t), (u / t) * 100.0),
            (_, Some(t)) if t > 0.0 => (format!("VRAM {:.1} GB total", t), 0.0),
            _ => ("VRAM N/A".to_string(), 0.0),
        };
        let vram_col = threshold_color(vram_pct, &cfg.upload_color);
        renderer.draw_text_crisp(&vram_txt, &sub_fmt, D2D_RECT_F { left: pad_x, top: vram_y, right: width - pad_x, bottom: vram_y + sub_h }, &cfg.text_color, shadow)?;
        renderer.draw_progress_bar(D2D_RECT_F { left: pad_x, top: vram_y + sub_h + 1.0, right: width - pad_x, bottom: vram_y + sub_h + 1.0 + bar_h }, vram_pct, vram_col, &cfg.text_color, transparent_bg)?;

        // Telemetry details line (Temp, Power, Clocks, Fan)
        let mut details: Vec<String> = Vec::new();
        if let Some(t) = g.temp_celsius {
            details.push(format!("{:.0}°C", t));
        }
        if let Some(pw) = g.power_w {
            if let Some(lim) = g.power_limit_w {
                details.push(format!("{:.0}/{:.0}W", pw, lim));
            } else {
                details.push(format!("{:.0}W", pw));
            }
        }
        if let Some(sm) = g.clock_sm_mhz {
            details.push(format!("{} MHz", sm));
        }
        if let Some(fan) = g.fan_percent {
            details.push(format!("Fan {}%", fan));
        }
        let det_y = vram_y + sub_h + bar_h + 3.0 * s;
        let det_str = if details.is_empty() {
            "Static adapter telemetry".to_string()
        } else {
            details.join(" · ")
        };
        renderer.draw_text_crisp(&det_str, &sub_fmt, D2D_RECT_F { left: pad_x, top: det_y, right: width - pad_x, bottom: det_y + sub_h }, &cfg.text_color, shadow)?;

        y += 74.0 * s;
    }

    Ok(())
}

// ── CPU Per-Core Bars / Heatmap Grid ──────────────────────────────────────────

pub fn cpu_cores_dimensions(cfg: &WidgetConfig, telemetry: &TelemetrySnapshot) -> (i32, i32) {
    let s = card_scale(cfg);
    let core_count = telemetry
        .cpu
        .as_ref()
        .map(|c| c.per_core_percent.len())
        .unwrap_or(8)
        .max(2);

    if cfg.layout.eq_ignore_ascii_case("stacked") {
        // Core heatmap grid: 4 columns (or 8 for >= 16 threads)
        let cols = if core_count >= 16 { 8 } else { 4 };
        let rows = core_count.div_ceil(cols);
        let w = ((24.0 + (cols as f32) * 38.0) * s).round().max(180.0) as i32;
        let h = ((36.0 + (rows as f32) * 24.0) * s).round().max(72.0) as i32;
        (w, h)
    } else {
        // Equalizer vertical bars
        let w = ((24.0 + (core_count.min(32) as f32) * 13.0).clamp(210.0, 440.0) * s).round() as i32;
        let h = (92.0 * s).round().max(72.0) as i32;
        (w, h)
    }
}

pub fn render_cpu_cores(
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
    let pad_x = 11.0 * s;

    let hdr_fmt = renderer.create_text_format("Segoe UI", (10.5 * s).clamp(8.5, 20.0), true, false)?;
    let val_fmt = renderer.create_text_format("Cascadia Mono", (11.0 * s).clamp(8.5, 20.0), true, true)?;
    let cell_fmt = renderer.create_text_format("Cascadia Mono", (9.5 * s).clamp(8.0, 16.0), true, true)?;

    let (total_pct, freq_txt, cores) = match telemetry.cpu.as_ref() {
        Some(c) => {
            let f = c
                .freq_mhz
                .filter(|v| *v > 0.0)
                .map(|v| format!(" · {:.1} GHz", v / 1000.0))
                .unwrap_or_default();
            (c.percent, f, c.per_core_percent.as_slice())
        }
        None => (0.0, String::new(), &[][..]),
    };

    let col = threshold_color(total_pct, &cfg.accent_color);
    let header_h = 18.0 * s;
    renderer.draw_text_crisp(
        &format!("CPU CORES ({})", cores.len()),
        &hdr_fmt,
        D2D_RECT_F { left: pad_x, top: 7.0 * s, right: width * 0.62, bottom: 7.0 * s + header_h },
        col,
        shadow,
    )?;
    renderer.draw_text_crisp(
        &format!("{:.0}%{}", total_pct, freq_txt),
        &val_fmt,
        D2D_RECT_F { left: width * 0.55, top: 7.0 * s, right: width - pad_x, bottom: 7.0 * s + header_h },
        &cfg.text_color,
        shadow,
    )?;

    if cores.is_empty() {
        return Ok(());
    }

    let top_y = 28.0 * s;
    let usable_w = (width - pad_x * 2.0).max(20.0);
    let usable_h = (height - top_y - 10.0 * s).max(18.0);

    if cfg.layout.eq_ignore_ascii_case("stacked") {
        let cols = if cores.len() >= 16 { 8 } else { 4 };
        let rows = cores.len().div_ceil(cols);
        let gap = 4.0 * s;
        let cell_w = ((usable_w - gap * (cols as f32 - 1.0)) / cols as f32).max(16.0);
        let cell_h = ((usable_h - gap * (rows as f32 - 1.0)) / rows as f32).max(14.0);

        for (idx, pct) in cores.iter().enumerate() {
            let r = idx / cols;
            let c = idx % cols;
            let x0 = pad_x + (c as f32) * (cell_w + gap);
            let y0 = top_y + (r as f32) * (cell_h + gap);
            let rect = D2D_RECT_F {
                left: x0,
                top: y0,
                right: x0 + cell_w,
                bottom: y0 + cell_h,
            };
            let tile_col = threshold_color(*pct, &cfg.accent_color);
            let intensity = (0.14 + ((*pct as f32) / 100.0) * 0.66).clamp(0.14, 0.85);
            renderer.draw_tinted_tile(rect, tile_col, intensity, 4.0 * s)?;
            renderer.draw_text_crisp(
                &format!("{:.0}", pct),
                &cell_fmt,
                D2D_RECT_F { left: x0 + 2.0, top: y0, right: x0 + cell_w - 3.0, bottom: y0 + cell_h },
                &cfg.text_color,
                shadow,
            )?;
        }
    } else {
        let gap = (3.0 * s).min(usable_w / (cores.len() as f32 * 3.0));
        let bar_w = ((usable_w - gap * (cores.len() as f32 - 1.0)) / cores.len() as f32).max(3.0);
        for (idx, pct) in cores.iter().enumerate() {
            let x0 = pad_x + (idx as f32) * (bar_w + gap);
            let rect = D2D_RECT_F {
                left: x0,
                top: top_y,
                right: x0 + bar_w,
                bottom: top_y + usable_h,
            };
            let bar_col = threshold_color(*pct, &cfg.accent_color);
            renderer.draw_vertical_bar(rect, *pct, bar_col, &cfg.text_color, transparent_bg)?;
        }
    }

    Ok(())
}

// ── Storage & All Drives Card ─────────────────────────────────────────────────

fn visible_drives(telemetry: &TelemetrySnapshot) -> Vec<&DriveEntry> {
    telemetry
        .disks
        .as_ref()
        .map(|list| list.iter().take(6).collect())
        .unwrap_or_default()
}

pub fn storage_dimensions(cfg: &WidgetConfig, telemetry: &TelemetrySnapshot) -> (i32, i32) {
    let s = card_scale(cfg);
    let count = visible_drives(telemetry).len().max(1);
    let w = (264.0 * s).round().max(200.0) as i32;
    let h = ((36.0 + (count as f32) * 32.0) * s).round().max(72.0) as i32;
    (w, h)
}

pub fn render_storage(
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

    let hdr_fmt = renderer.create_text_format("Segoe UI", (10.5 * s).clamp(8.5, 20.0), true, false)?;
    let lbl_fmt = renderer.create_text_format("Segoe UI", (11.5 * s).clamp(9.0, 20.0), true, false)?;
    let val_fmt = renderer.create_text_format("Cascadia Mono", (11.0 * s).clamp(8.5, 20.0), true, true)?;

    let mut y = 8.0 * s;
    renderer.draw_text_crisp("STORAGE", &hdr_fmt, D2D_RECT_F { left: pad_x, top: y, right: width - pad_x, bottom: y + 16.0 * s }, &cfg.accent_color, shadow)?;
    y += 18.0 * s;
    renderer.draw_divider(pad_x, width - pad_x, y, &cfg.text_color, if transparent_bg { 0.28 } else { 0.14 })?;
    y += 6.0 * s;

    let drives = visible_drives(telemetry);
    if drives.is_empty() {
        if let Some(d) = telemetry.disk.as_ref() {
            let col = threshold_color(d.percent, &cfg.accent_color);
            renderer.draw_text_crisp("System", &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: pad_x + 70.0 * s, bottom: y + 17.0 * s }, col, shadow)?;
            renderer.draw_text_crisp(&format!("{:.0}/{:.0} GB ({:.0}%)", d.used_gb, d.total_gb, d.percent), &val_fmt, D2D_RECT_F { left: pad_x + 70.0 * s, top: y, right: width - pad_x, bottom: y + 17.0 * s }, &cfg.text_color, shadow)?;
            renderer.draw_progress_bar(D2D_RECT_F { left: pad_x, top: y + 19.0 * s, right: width - pad_x, bottom: y + 23.5 * s }, d.percent, col, &cfg.text_color, transparent_bg)?;
        }
        return Ok(());
    }

    for drv in drives {
        let col = threshold_color(drv.percent, &cfg.accent_color);
        let mount = if drv.mount.is_empty() { &drv.device } else { &drv.mount };
        let label = short_gpu_name(mount, 10);
        let val = format!("{:.0}/{:.0} GB · {:.0}%", drv.used_gb, drv.total_gb, drv.percent);
        renderer.draw_text_crisp(&label, &lbl_fmt, D2D_RECT_F { left: pad_x, top: y, right: pad_x + 72.0 * s, bottom: y + 17.0 * s }, col, shadow)?;
        renderer.draw_text_crisp(&val, &val_fmt, D2D_RECT_F { left: pad_x + 72.0 * s, top: y, right: width - pad_x, bottom: y + 17.0 * s }, &cfg.text_color, shadow)?;
        renderer.draw_progress_bar(D2D_RECT_F { left: pad_x, top: y + 19.0 * s, right: width - pad_x, bottom: y + 23.5 * s }, drv.percent, col, &cfg.text_color, transparent_bg)?;
        y += 32.0 * s;
    }

    Ok(())
}

// ── Top Processes Mini-Monitor ────────────────────────────────────────────────

pub fn top_processes_dimensions(cfg: &WidgetConfig, telemetry: &TelemetrySnapshot) -> (i32, i32) {
    let s = card_scale(cfg);
    let max_rows = cfg
        .options
        .get("max_rows")
        .and_then(|v| v.as_u64())
        .unwrap_or(5) as usize;
    let count = telemetry
        .top_processes
        .as_ref()
        .map(|v| v.len().min(max_rows))
        .unwrap_or(max_rows)
        .max(1);
    let w = (264.0 * s).round().max(205.0) as i32;
    let h = ((38.0 + (count as f32) * 22.0) * s).round().max(64.0) as i32;
    (w, h)
}

pub fn render_top_processes(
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

    let sort_by = cfg.opt_str("sort_by", "cpu");
    let max_rows = cfg
        .options
        .get("max_rows")
        .and_then(|v| v.as_u64())
        .unwrap_or(5) as usize;

    let hdr_fmt = renderer.create_text_format("Segoe UI", (10.5 * s).clamp(8.5, 20.0), true, false)?;
    let name_fmt = renderer.create_text_format("Segoe UI", (11.0 * s).clamp(9.0, 20.0), false, false)?;
    let val_fmt = renderer.create_text_format("Cascadia Mono", (11.0 * s).clamp(8.5, 20.0), true, true)?;

    let mut y = 8.0 * s;
    let hdr = if sort_by == "memory" {
        "TOP PROCESSES (RAM)"
    } else {
        "TOP PROCESSES (CPU)"
    };
    renderer.draw_text_crisp(hdr, &hdr_fmt, D2D_RECT_F { left: pad_x, top: y, right: width - pad_x, bottom: y + 16.0 * s }, &cfg.accent_color, shadow)?;
    y += 18.0 * s;
    renderer.draw_divider(pad_x, width - pad_x, y, &cfg.text_color, if transparent_bg { 0.28 } else { 0.14 })?;
    y += 6.0 * s;

    let procs = telemetry
        .top_processes
        .as_ref()
        .map(|v| &v[..v.len().min(max_rows)])
        .unwrap_or(&[]);

    if procs.is_empty() {
        renderer.draw_text_crisp("Sampling processes…", &name_fmt, D2D_RECT_F { left: pad_x, top: y, right: width - pad_x, bottom: y + 18.0 * s }, &cfg.text_color, shadow)?;
        return Ok(());
    }

    for p in procs {
        let name = short_gpu_name(if p.group.is_empty() { &p.name } else { &p.group }, 16);
        let mem_str = if p.memory_mb >= 1024.0 {
            format!("{:.1}G", p.memory_mb / 1024.0)
        } else {
            format!("{:.0}M", p.memory_mb)
        };
        let stat_str = format!("{:.1}% · {}", p.cpu_percent, mem_str);
        let col = threshold_color(p.cpu_percent, &cfg.text_color);

        renderer.draw_text_crisp(&name, &name_fmt, D2D_RECT_F { left: pad_x, top: y, right: width - pad_x - 106.0 * s, bottom: y + 18.0 * s }, &cfg.text_color, shadow)?;
        renderer.draw_text_crisp(&stat_str, &val_fmt, D2D_RECT_F { left: width - pad_x - 108.0 * s, top: y, right: width - pad_x, bottom: y + 18.0 * s }, col, shadow)?;
        y += 22.0 * s;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{CpuTelemetry, DriveEntry, GpuTelemetry, ProcessEntry};

    fn mk_cfg(kind: &str, layout: &str) -> WidgetConfig {
        serde_json::from_value(serde_json::json!({
            "widget_id": kind,
            "kind": kind,
            "label": kind,
            "layout": layout,
            "size": "medium",
            "options": { "max_rows": 5, "sort_by": "cpu" }
        }))
        .unwrap()
    }

    #[test]
    fn detail_card_dimensions_scale_with_items() {
        let t1 = TelemetrySnapshot {
            gpus: Some(vec![GpuTelemetry::default()]),
            cpu: Some(CpuTelemetry { per_core_percent: vec![10.0; 4], ..Default::default() }),
            disks: Some(vec![DriveEntry::default()]),
            top_processes: Some(vec![ProcessEntry::default(); 2]),
            ..Default::default()
        };
        let t2 = TelemetrySnapshot {
            gpus: Some(vec![GpuTelemetry::default(), GpuTelemetry::default()]),
            cpu: Some(CpuTelemetry { per_core_percent: vec![10.0; 16], ..Default::default() }),
            disks: Some(vec![DriveEntry::default(); 4]),
            top_processes: Some(vec![ProcessEntry::default(); 5]),
            ..Default::default()
        };

        assert!(multi_gpu_dimensions(&mk_cfg("multi_gpu_card", "card"), &t2).1 > multi_gpu_dimensions(&mk_cfg("multi_gpu_card", "card"), &t1).1);
        assert!(cpu_cores_dimensions(&mk_cfg("cpu_cores", "horizontal"), &t2).0 > cpu_cores_dimensions(&mk_cfg("cpu_cores", "horizontal"), &t1).0);
        assert!(cpu_cores_dimensions(&mk_cfg("cpu_cores", "stacked"), &t2).1 > cpu_cores_dimensions(&mk_cfg("cpu_cores", "stacked"), &t1).1);
        assert!(storage_dimensions(&mk_cfg("storage_drives", "card"), &t2).1 > storage_dimensions(&mk_cfg("storage_drives", "card"), &t1).1);
        assert!(top_processes_dimensions(&mk_cfg("top_processes", "card"), &t2).1 > top_processes_dimensions(&mk_cfg("top_processes", "card"), &t1).1);
    }
}
