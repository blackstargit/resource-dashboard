//! Unified Direct2D Block Composer for all built-in and custom desktop widgets.
//!
//! Renders any ordered `cfg.blocks[]` list across all 11 block types in:
//!   - `horizontal` (sleek single-row strip with exact proportional slot widths)
//!   - `vertical`   (genuinely vertical, content-sized stack — narrow for pills, card-width for panels)
//!   - `expanded`   (titled detailed panel with divider and extended metadata)
//!
//! Both the live desktop overlays and Widget Studio's 1:1 preview execute this
//! exact module via `D2DRenderer`, making preview/widget drift structurally impossible.

use crate::format::{
    format_speed, format_speed_compact, short_gpu_name, threshold_color, truncate_ellipsis,
};
use crate::protocol::{
    default_block, GpuTelemetry, NetworkTelemetry, ProcessEntry, TelemetrySnapshot, WidgetConfig,
};
use crate::renderer::D2DRenderer;
use crate::widgets::fps_badge::{format_fps_summary_opts, fps_status_color};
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

/// Resolve the active blocks for any widget (synthesizing defaults for legacy
/// configs that have `blocks: []` and honoring `system_hud` module toggles).
pub fn effective_blocks(cfg: &WidgetConfig) -> Vec<Value> {
    if !cfg.blocks.is_empty() {
        if cfg.kind == "system_hud" {
            return cfg
                .blocks
                .iter()
                .filter(|blk| match b_str(blk, "type", "") {
                    "cpu" => cfg.opt_bool("show_cpu", true),
                    "ram" => cfg.opt_bool("show_ram", true),
                    "gpu" => cfg.opt_bool("show_gpu", true),
                    "network" => cfg.opt_bool("show_network", true),
                    "storage" => cfg.opt_bool("show_disk", true),
                    "top_processes" => cfg.opt_bool("show_top_process", true),
                    "fps" => cfg.opt_bool("show_fps", false),
                    _ => true,
                })
                .cloned()
                .collect();
        }
        return cfg.blocks.clone();
    }

    match cfg.kind.as_str() {
        "net_speed" => vec![serde_json::json!({
            "type": "network",
            "interface": cfg.opt_str("interface", "auto"),
            "unit": cfg.opt_str("unit", "bytes"),
            "show_arrows": cfg.opt_bool("show_arrows", true),
            "show_totals": false,
        })],
        "cpu_ram_pill" => vec![
            serde_json::json!({"type": "cpu", "mode": "summary", "show_freq": false, "show_threads": false, "show_bar": false}),
            serde_json::json!({"type": "ram", "format": "pct", "show_swap": false, "show_bar": false}),
        ],
        "gpu_pill" => vec![serde_json::json!({
            "type": "gpu",
            "target": cfg.options.get("gpu_index").and_then(|v| v.as_u64()).map(|i| i.to_string()).unwrap_or_else(|| "0".to_string()),
            "show_load": true,
            "show_vram": true,
            "show_temp": true,
            "show_bars": false,
        })],
        "multi_gpu_card" => vec![serde_json::json!({
            "type": "gpu",
            "target": "all",
            "show_load": true,
            "show_vram": true,
            "show_temp": true,
            "show_power": true,
            "show_clocks": true,
            "show_fan": true,
            "show_bars": true,
        })],
        "cpu_cores" => vec![serde_json::json!({
            "type": "cpu",
            "mode": if cfg.layout == "stacked" { "grid" } else { "bars" },
            "show_freq": true,
            "show_bar": false,
        })],
        "storage_drives" => vec![serde_json::json!({
            "type": "storage",
            "mode": "all",
            "max_drives": 6,
            "show_free": true,
            "show_bars": true,
        })],
        "top_processes" => vec![serde_json::json!({
            "type": "top_processes",
            "count": cfg.options.get("max_rows").and_then(|v| v.as_u64()).unwrap_or(5).clamp(1, 10),
            "sort_by": cfg.opt_str("sort_by", "cpu"),
            "show_ram": true,
        })],
        "fps_badge" => vec![default_block("fps")],
        "live_sparkline" => vec![serde_json::json!({
            "type": "sparkline",
            "metric": cfg.opt_str("metric", "cpu"),
            "height": "compact",
        })],
        "history_summary" => vec![serde_json::json!({
            "type": "history_summary",
            "range": cfg.opt_str("range", "24h"),
            "show_cpu": true,
            "show_ram": true,
            "show_gpu": true,
        })],
        "top_apps_history" => vec![serde_json::json!({
            "type": "top_apps_history",
            "range": cfg.opt_str("range", "24h"),
            "count": cfg.options.get("max_rows").and_then(|v| v.as_u64()).unwrap_or(5).clamp(1, 8),
            "show_bars": true,
        })],
        "system_hud" => {
            let mut out = Vec::new();
            if cfg.opt_bool("show_cpu", true) {
                out.push(default_block("cpu"));
            }
            if cfg.opt_bool("show_ram", true) {
                out.push(default_block("ram"));
            }
            if cfg.opt_bool("show_gpu", true) {
                out.push(default_block("gpu"));
            }
            if cfg.opt_bool("show_network", true) {
                out.push(default_block("network"));
            }
            if cfg.opt_bool("show_disk", true) {
                out.push(default_block("storage"));
            }
            if cfg.opt_bool("show_top_process", true) {
                out.push(serde_json::json!({"type": "top_processes", "count": 1, "sort_by": "cpu", "show_ram": false}));
            }
            if cfg.opt_bool("show_fps", false) {
                out.push(default_block("fps"));
            }
            out
        }
        _ => Vec::new(),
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

fn network_for_block<'a>(blk: &Value, telemetry: &'a TelemetrySnapshot) -> Option<&'a NetworkTelemetry> {
    let iface = b_str(blk, "interface", "auto").trim();
    if !iface.is_empty() && iface != "auto" {
        if let Some(net) = telemetry.network_by_iface.get(iface) {
            return Some(net);
        }
    }
    telemetry.network.as_ref()
}

fn top_procs_for_block<'a>(blk: &Value, telemetry: &'a TelemetrySnapshot) -> Option<&'a [ProcessEntry]> {
    let sort = b_str(blk, "sort_by", "cpu");
    if let Some(list) = telemetry.top_processes_by_sort.get(sort) {
        return Some(list.as_slice());
    }
    telemetry.top_processes.as_deref()
}

/// Exact proportional unscaled width for one block in Horizontal orientation.
/// Shared by `dimensions()` and `render_horizontal()` so slots never clip or drift.
fn horizontal_block_width(blk: &Value, telemetry: &TelemetrySnapshot) -> f32 {
    match b_str(blk, "type", "cpu") {
        "network" => 176.0,
        "gpu" => {
            let n = select_gpus(blk, telemetry).len().max(1) as f32;
            let mut per = 84.0;
            if b_bool(blk, "show_temp", true) {
                per += 34.0;
            }
            if b_bool(blk, "show_vram", true) {
                per += 40.0;
            }
            n * per
        }
        "cpu" => {
            let mut w = 84.0;
            if b_bool(blk, "show_freq", true) {
                w += 42.0;
            }
            w
        }
        "ram" => match b_str(blk, "format", "gb_pct") {
            "pct" => 84.0,
            _ => 114.0,
        },
        "storage" => 88.0,
        "top_processes" => 156.0,
        "fps" => {
            let ft = b_bool(blk, "show_frametime", true);
            let low = b_bool(blk, "show_1pct_low", true);
            match (ft, low) {
                (true, true) => 196.0,
                (true, false) | (false, true) => 148.0,
                (false, false) => 104.0,
            }
        }
        "sparkline" => {
            if b_str(blk, "metric", "cpu") == "network" {
                122.0
            } else {
                96.0
            }
        }
        "history_summary" | "top_apps_history" => 122.0,
        "system_info" => 144.0,
        _ => 96.0,
    }
}

/// Content-fitted unscaled width for Vertical/Expanded orientation so compact
/// vertical widgets (e.g. Net Speed or Net + FPS) stay genuinely sleek & narrow,
/// while rich cards (Top Processes, Sparklines, Multi-GPU) get ample room.
fn vertical_base_width(blocks: &[Value], expanded: bool) -> f32 {
    if expanded {
        return 296.0;
    }
    let mut min_w = 122.0_f32;
    for blk in blocks {
        let req = match b_str(blk, "type", "cpu") {
            "network" => {
                if b_bool(blk, "show_totals", false) {
                    196.0
                } else {
                    124.0
                }
            }
            "fps" => {
                let ft = b_bool(blk, "show_frametime", true);
                let low = b_bool(blk, "show_1pct_low", true);
                match (ft, low) {
                    (true, true) => 228.0,
                    (true, false) | (false, true) => 186.0,
                    (false, false) => 136.0,
                }
            }
            "cpu" => {
                let mode = b_str(blk, "mode", "summary");
                if mode == "bars" || mode == "grid" {
                    246.0
                } else if b_bool(blk, "show_freq", true) || b_bool(blk, "show_threads", false) {
                    188.0
                } else {
                    136.0
                }
            }
            "ram" => {
                if b_str(blk, "format", "gb_pct") == "pct" && !b_bool(blk, "show_swap", false) {
                    136.0
                } else {
                    214.0
                }
            }
            "gpu" => {
                let extra = b_bool(blk, "show_power", false)
                    || b_bool(blk, "show_clocks", false)
                    || b_bool(blk, "show_fan", false);
                if extra {
                    264.0
                } else {
                    224.0
                }
            }
            "storage" => 224.0,
            "top_processes" | "sparkline" | "history_summary" | "top_apps_history" => 260.0,
            "system_info" => 216.0,
            _ => 180.0,
        };
        if req > min_w {
            min_w = req;
        }
    }
    min_w
}

fn block_height_vertical(blk: &Value, telemetry: &TelemetrySnapshot, expanded: bool) -> f32 {
    let btype = b_str(blk, "type", "cpu");
    match btype {
        "cpu" => {
            let mode = b_str(blk, "mode", "summary");
            if mode == "bars" {
                74.0
            } else if mode == "grid" {
                let cores = telemetry
                    .cpu
                    .as_ref()
                    .map(|c| c.per_core_percent.len())
                    .unwrap_or(8)
                    .max(4);
                let cols = if cores >= 16 { 8 } else { 4 };
                let rows = cores.div_ceil(cols);
                24.0 + (rows as f32) * 22.0
            } else if b_bool(blk, "show_bar", true) {
                27.0
            } else {
                20.0
            }
        }
        "ram" => {
            let mut h = if b_bool(blk, "show_bar", true) { 27.0 } else { 20.0 };
            let has_swap = telemetry
                .ram
                .as_ref()
                .map(|r| r.swap_total_gb > 0.05)
                .unwrap_or(false);
            if has_swap && (b_bool(blk, "show_swap", false) || expanded) {
                h += 13.0;
            }
            h
        }
        "gpu" => {
            let count = select_gpus(blk, telemetry).len().max(1) as f32;
            let show_bars = b_bool(blk, "show_bars", true);
            let extra_details = b_bool(blk, "show_power", false)
                || b_bool(blk, "show_clocks", false)
                || b_bool(blk, "show_fan", false)
                || expanded;
            let per_gpu = if extra_details {
                if show_bars { 52.0 } else { 44.0 }
            } else if show_bars {
                29.0
            } else {
                21.0
            };
            count * per_gpu
        }
        "network" => {
            // Truly vertical: Download row + Upload row, plus optional Totals row only when checked.
            if b_bool(blk, "show_totals", false) {
                50.0
            } else {
                36.0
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
            let per = if b_bool(blk, "show_bars", true) { 28.0 } else { 21.0 };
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
            18.0 + (actual as f32) * 19.0
        }
        "fps" => 21.0,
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
            if b_bool(blk, "show_cpu", true) {
                curves += 1;
            }
            if b_bool(blk, "show_ram", true) {
                curves += 1;
            }
            if b_bool(blk, "show_gpu", true) {
                curves += 1;
            }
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
            let per = if b_bool(blk, "show_bars", true) { 26.0 } else { 19.0 };
            18.0 + (actual as f32) * per
        }
        "system_info" => 21.0,
        _ => 21.0,
    }
}

pub fn is_horizontal_layout(layout: &str) -> bool {
    layout.eq_ignore_ascii_case("horizontal") || layout.eq_ignore_ascii_case("compact")
}

pub fn dimensions(cfg: &WidgetConfig, telemetry: &TelemetrySnapshot) -> (i32, i32) {
    let s = scale_of(cfg);
    let blocks = effective_blocks(cfg);
    if blocks.is_empty() {
        return ((200.0 * s).round() as i32, (34.0 * s).round() as i32);
    }

    if is_horizontal_layout(&cfg.layout) {
        let mut total_w = 18.0_f32;
        for (i, blk) in blocks.iter().enumerate() {
            if i > 0 {
                total_w += 10.0; // separator gap
            }
            total_w += horizontal_block_width(blk, telemetry);
        }
        let w = (total_w * s).round().clamp(112.0, 1480.0) as i32;
        let h = (30.0 * s).round().max(24.0) as i32;
        return (w, h);
    }

    let expanded = cfg.layout.eq_ignore_ascii_case("expanded");
    let mut h = if expanded { 34.0 } else { 14.0 };
    for (i, blk) in blocks.iter().enumerate() {
        if i > 0 {
            h += 5.0;
        }
        h += block_height_vertical(blk, telemetry, expanded);
    }
    let base_w = vertical_base_width(&blocks, expanded);
    (
        (base_w * s).round().max(104.0) as i32,
        (h * s).round().max(38.0) as i32,
    )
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

    let blocks = effective_blocks(cfg);
    if blocks.is_empty() {
        let fmt = renderer.create_text_format("Segoe UI", 12.0, true, false)?;
        return renderer.draw_text_crisp(
            "Empty widget — add blocks in Studio",
            &fmt,
            D2D_RECT_F {
                left: 10.0,
                top: 0.0,
                right: width - 10.0,
                bottom: height,
            },
            &cfg.text_color,
            cfg.bg_opacity < 30,
        );
    }

    if is_horizontal_layout(&cfg.layout) {
        render_horizontal(renderer, cfg, &blocks, telemetry, width, height)
    } else {
        render_vertical(
            renderer,
            cfg,
            &blocks,
            telemetry,
            width,
            height,
            cfg.layout.eq_ignore_ascii_case("expanded"),
        )
    }
}

fn render_horizontal(
    renderer: &D2DRenderer,
    cfg: &WidgetConfig,
    blocks: &[Value],
    telemetry: &TelemetrySnapshot,
    width: f32,
    height: f32,
) -> Result<()> {
    let s = scale_of(cfg);
    let shadow = cfg.bg_opacity < 30;
    let font_size = (11.8 * s).clamp(9.2, 24.0);
    let lbl_fmt = renderer.create_text_format("Segoe UI", font_size * 0.90, true, false)?;
    let val_fmt = renderer.create_text_format("Cascadia Mono", font_size, true, false)?;
    let val_r_fmt = renderer.create_text_format("Cascadia Mono", font_size, true, true)?;
    let sep_fmt = renderer.create_text_format("Segoe UI", font_size * 0.85, false, false)?;

    let pad_x = 9.0 * s;
    let sep_w = 10.0 * s;
    let raw_widths: Vec<f32> = blocks
        .iter()
        .map(|b| horizontal_block_width(b, telemetry) * s)
        .collect();
    let total_raw: f32 = raw_widths.iter().sum();
    let avail = (width - pad_x * 2.0 - sep_w * (blocks.len().saturating_sub(1) as f32)).max(40.0);
    let ratio = if total_raw > 0.0 {
        (avail / total_raw).min(1.15)
    } else {
        1.0
    };

    let mut x = pad_x;
    for (idx, blk) in blocks.iter().enumerate() {
        if idx > 0 {
            renderer.draw_text_crisp(
                "|",
                &sep_fmt,
                D2D_RECT_F {
                    left: x + 2.0 * s,
                    top: 0.0,
                    right: x + sep_w,
                    bottom: height,
                },
                &cfg.text_color,
                shadow,
            )?;
            x += sep_w;
        }
        let slot_w = (raw_widths[idx] * ratio).max(40.0);
        let x1 = (x + slot_w).min(width - pad_x);

        match b_str(blk, "type", "cpu") {
            "network" => {
                let unit = b_str(blk, "unit", "bytes");
                let arrows = b_bool(blk, "show_arrows", true);
                let (rx, tx) = network_for_block(blk, telemetry)
                    .map(|n| (n.rx_bytes_s, n.tx_bytes_s))
                    .unwrap_or((0.0, 0.0));
                let dn = if arrows {
                    format!("↓ {}", format_speed(rx, unit))
                } else {
                    format_speed(rx, unit)
                };
                let up = if arrows {
                    format!("↑ {}", format_speed(tx, unit))
                } else {
                    format_speed(tx, unit)
                };
                let mid = x + slot_w * 0.5;
                renderer.draw_text_crisp(
                    &dn,
                    &val_fmt,
                    D2D_RECT_F {
                        left: x,
                        top: 0.0,
                        right: mid - 2.0 * s,
                        bottom: height,
                    },
                    &cfg.download_color,
                    shadow,
                )?;
                renderer.draw_text_crisp(
                    &up,
                    &val_r_fmt,
                    D2D_RECT_F {
                        left: mid + 2.0 * s,
                        top: 0.0,
                        right: x1,
                        bottom: height,
                    },
                    &cfg.upload_color,
                    shadow,
                )?;
            }
            "fps" => {
                let show_ft = b_bool(blk, "show_frametime", true);
                let show_1pct = b_bool(blk, "show_1pct_low", true);
                let txt = format_fps_summary_opts(telemetry.fps.as_ref(), show_ft, show_1pct, false);
                let col = fps_status_color(telemetry.fps.as_ref(), &cfg.upload_color);
                let lw = 28.0 * s;
                renderer.draw_text_crisp(
                    "FPS",
                    &lbl_fmt,
                    D2D_RECT_F {
                        left: x,
                        top: 0.0,
                        right: x + lw,
                        bottom: height,
                    },
                    &cfg.text_color,
                    shadow,
                )?;
                renderer.draw_text_crisp(
                    &txt,
                    &val_fmt,
                    D2D_RECT_F {
                        left: x + lw + 2.0 * s,
                        top: 0.0,
                        right: x1,
                        bottom: height,
                    },
                    col,
                    shadow,
                )?;
            }
            "cpu" => {
                let pct = telemetry.cpu.as_ref().map(|c| c.percent);
                let mut val = pct
                    .map(|p| format!("{:.0}%", p))
                    .unwrap_or_else(|| "—".to_string());
                if b_bool(blk, "show_freq", true) {
                    if let Some(f) = telemetry
                        .cpu
                        .as_ref()
                        .and_then(|c| c.freq_mhz)
                        .filter(|v| *v > 0.0)
                    {
                        val.push_str(&format!(" {:.1}G", f / 1000.0));
                    }
                }
                let col = pct
                    .map(|p| threshold_color(p, &cfg.accent_color))
                    .unwrap_or(&cfg.accent_color);
                let lw = 28.0 * s;
                renderer.draw_text_crisp(
                    "CPU",
                    &lbl_fmt,
                    D2D_RECT_F { left: x, top: 0.0, right: x + lw, bottom: height },
                    &cfg.text_color,
                    shadow,
                )?;
                renderer.draw_text_crisp(
                    &val,
                    &val_fmt,
                    D2D_RECT_F { left: x + lw + 2.0 * s, top: 0.0, right: x1, bottom: height },
                    col,
                    shadow,
                )?;
            }
            "ram" => {
                let pct = telemetry.ram.as_ref().map(|r| r.percent);
                let val = match telemetry.ram.as_ref() {
                    Some(r) => match b_str(blk, "format", "gb_pct") {
                        "pct" => format!("{:.0}%", r.percent),
                        "gb" => format!("{:.1}/{:.0}G", r.used_gb, r.total_gb),
                        _ => format!("{:.1}G ({:.0}%)", r.used_gb, r.percent),
                    },
                    None => "—".to_string(),
                };
                let col = pct
                    .map(|p| threshold_color(p, &cfg.accent_color))
                    .unwrap_or(&cfg.accent_color);
                let lw = 31.0 * s;
                renderer.draw_text_crisp(
                    "RAM",
                    &lbl_fmt,
                    D2D_RECT_F { left: x, top: 0.0, right: x + lw, bottom: height },
                    &cfg.text_color,
                    shadow,
                )?;
                renderer.draw_text_crisp(
                    &val,
                    &val_fmt,
                    D2D_RECT_F { left: x + lw + 2.0 * s, top: 0.0, right: x1, bottom: height },
                    col,
                    shadow,
                )?;
            }
            "gpu" => {
                let gpus = select_gpus(blk, telemetry);
                if gpus.is_empty() {
                    let lw = 30.0 * s;
                    renderer.draw_text_crisp(
                        "GPU",
                        &lbl_fmt,
                        D2D_RECT_F { left: x, top: 0.0, right: x + lw, bottom: height },
                        &cfg.text_color,
                        shadow,
                    )?;
                    renderer.draw_text_crisp(
                        "N/A",
                        &val_fmt,
                        D2D_RECT_F { left: x + lw + 2.0 * s, top: 0.0, right: x1, bottom: height },
                        &cfg.accent_color,
                        shadow,
                    )?;
                } else {
                    let sub_w = slot_w / (gpus.len() as f32);
                    let multi = gpus.len() > 1;
                    for (gi, (orig_idx, g)) in gpus.iter().enumerate() {
                        let gx = x + (gi as f32) * sub_w;
                        let gx1 = (gx + sub_w - 4.0 * s).min(x1);
                        let lbl = if multi {
                            format!("G{orig_idx}")
                        } else {
                            "GPU".to_string()
                        };
                        let mut parts = Vec::new();
                        if b_bool(blk, "show_load", true) {
                            parts.push(
                                g.load_percent
                                    .map(|p| format!("{:.0}%", p))
                                    .unwrap_or_else(|| "N/A".to_string()),
                            );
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
                        let col = g
                            .load_percent
                            .map(|p| threshold_color(p, &cfg.accent_color))
                            .unwrap_or(&cfg.accent_color);
                        let lw = if multi { 22.0 * s } else { 30.0 * s };
                        renderer.draw_text_crisp(
                            &lbl,
                            &lbl_fmt,
                            D2D_RECT_F { left: gx, top: 0.0, right: gx + lw, bottom: height },
                            &cfg.text_color,
                            shadow,
                        )?;
                        renderer.draw_text_crisp(
                            &parts.join(" "),
                            &val_fmt,
                            D2D_RECT_F { left: gx + lw + 2.0 * s, top: 0.0, right: gx1, bottom: height },
                            col,
                            shadow,
                        )?;
                    }
                }
            }
            "storage" => {
                let pct = telemetry.disk.as_ref().map(|d| d.percent);
                let val = pct
                    .map(|p| format!("{:.0}%", p))
                    .unwrap_or_else(|| "—".to_string());
                let col = pct
                    .map(|p| threshold_color(p, &cfg.accent_color))
                    .unwrap_or(&cfg.accent_color);
                let lw = 30.0 * s;
                renderer.draw_text_crisp(
                    "DSK",
                    &lbl_fmt,
                    D2D_RECT_F { left: x, top: 0.0, right: x + lw, bottom: height },
                    &cfg.text_color,
                    shadow,
                )?;
                renderer.draw_text_crisp(
                    &val,
                    &val_fmt,
                    D2D_RECT_F { left: x + lw + 2.0 * s, top: 0.0, right: x1, bottom: height },
                    col,
                    shadow,
                )?;
            }
            "top_processes" => {
                let sort = b_str(blk, "sort_by", "cpu");
                let val = top_procs_for_block(blk, telemetry)
                    .and_then(|v| v.first())
                    .map(|p| {
                        let nm = if p.group.is_empty() { &p.name } else { &p.group };
                        let metric = match sort {
                            "memory" => {
                                if p.memory_mb >= 1024.0 {
                                    format!("{:.1}G", p.memory_mb / 1024.0)
                                } else {
                                    format!("{:.0}M", p.memory_mb)
                                }
                            }
                            "gpu_memory" => p
                                .gpu_memory_mb
                                .map(|gm| format!("{:.0}M", gm))
                                .unwrap_or_else(|| format!("{:.0}%", p.cpu_percent)),
                            _ => format!("{:.0}%", p.cpu_percent),
                        };
                        format!("{} {}", truncate_ellipsis(nm, 10), metric)
                    })
                    .unwrap_or_else(|| "—".to_string());
                let lw = 30.0 * s;
                renderer.draw_text_crisp(
                    "TOP",
                    &lbl_fmt,
                    D2D_RECT_F { left: x, top: 0.0, right: x + lw, bottom: height },
                    &cfg.text_color,
                    shadow,
                )?;
                renderer.draw_text_crisp(
                    &val,
                    &val_fmt,
                    D2D_RECT_F { left: x + lw + 2.0 * s, top: 0.0, right: x1, bottom: height },
                    &cfg.accent_color,
                    shadow,
                )?;
            }
            "sparkline" => {
                let m = b_str(blk, "metric", "cpu");
                let (lbl, val, col) = match m {
                    "ram" => (
                        "RAM",
                        telemetry
                            .live_rings
                            .ram
                            .back()
                            .or_else(|| telemetry.ram.as_ref().map(|r| &r.percent))
                            .map(|v| format!("{:.0}%", v))
                            .unwrap_or_else(|| "—".to_string()),
                        cfg.upload_color.as_str(),
                    ),
                    "gpu" => (
                        "GPU",
                        telemetry
                            .live_rings
                            .gpu
                            .back()
                            .map(|v| format!("{:.0}%", v))
                            .unwrap_or_else(|| "—".to_string()),
                        cfg.download_color.as_str(),
                    ),
                    "network" => (
                        "NET",
                        format!(
                            "↓{}",
                            format_speed_compact(
                                telemetry
                                    .live_rings
                                    .net_rx
                                    .back()
                                    .copied()
                                    .or_else(|| telemetry.network.as_ref().map(|n| n.rx_bytes_s))
                                    .unwrap_or(0.0),
                                "bytes"
                            )
                        ),
                        cfg.download_color.as_str(),
                    ),
                    _ => (
                        "CPU",
                        telemetry
                            .live_rings
                            .cpu
                            .back()
                            .or_else(|| telemetry.cpu.as_ref().map(|c| &c.percent))
                            .map(|v| format!("{:.0}%", v))
                            .unwrap_or_else(|| "—".to_string()),
                        cfg.accent_color.as_str(),
                    ),
                };
                let lw = 30.0 * s;
                renderer.draw_text_crisp(
                    lbl,
                    &lbl_fmt,
                    D2D_RECT_F { left: x, top: 0.0, right: x + lw, bottom: height },
                    &cfg.text_color,
                    shadow,
                )?;
                renderer.draw_text_crisp(
                    &val,
                    &val_fmt,
                    D2D_RECT_F { left: x + lw + 2.0 * s, top: 0.0, right: x1, bottom: height },
                    col,
                    shadow,
                )?;
            }
            "history_summary" | "top_apps_history" => {
                let r = b_str(blk, "range", "24h");
                let val = telemetry
                    .history_by_range
                    .get(r)
                    .and_then(|h| h.cpu_avg)
                    .map(|v| format!("avg {:.0}%", v))
                    .unwrap_or_else(|| "—".to_string());
                let lw = 30.0 * s;
                renderer.draw_text_crisp(
                    &r.to_uppercase(),
                    &lbl_fmt,
                    D2D_RECT_F { left: x, top: 0.0, right: x + lw, bottom: height },
                    &cfg.text_color,
                    shadow,
                )?;
                renderer.draw_text_crisp(
                    &val,
                    &val_fmt,
                    D2D_RECT_F { left: x + lw + 2.0 * s, top: 0.0, right: x1, bottom: height },
                    &cfg.accent_color,
                    shadow,
                )?;
            }
            "system_info" => {
                let mut parts = Vec::new();
                if let Some(sys) = telemetry.system.as_ref() {
                    if b_bool(blk, "show_hostname", true) && !sys.hostname.is_empty() {
                        parts.push(truncate_ellipsis(&sys.hostname, 10));
                    }
                    if b_bool(blk, "show_uptime", true) {
                        parts.push(format_uptime(sys.uptime_seconds));
                    }
                    if b_bool(blk, "show_battery", true) {
                        if let Some(bp) = sys.battery_percent {
                            parts.push(format!("{:.0}%", bp));
                        }
                    }
                }
                let val = if parts.is_empty() {
                    "—".to_string()
                } else {
                    parts.join(" · ")
                };
                let lw = 28.0 * s;
                renderer.draw_text_crisp(
                    "SYS",
                    &lbl_fmt,
                    D2D_RECT_F { left: x, top: 0.0, right: x + lw, bottom: height },
                    &cfg.text_color,
                    shadow,
                )?;
                renderer.draw_text_crisp(
                    &val,
                    &val_fmt,
                    D2D_RECT_F { left: x + lw + 2.0 * s, top: 0.0, right: x1, bottom: height },
                    &cfg.accent_color,
                    shadow,
                )?;
            }
            _ => {}
        }

        x += slot_w;
    }

    Ok(())
}

fn render_vertical(
    renderer: &D2DRenderer,
    cfg: &WidgetConfig,
    blocks: &[Value],
    telemetry: &TelemetrySnapshot,
    width: f32,
    _height: f32,
    expanded: bool,
) -> Result<()> {
    let s = scale_of(cfg);
    let shadow = cfg.bg_opacity < 30;
    let transparent_bg = cfg.bg_opacity < 25;
    let pad_x = 11.0 * s;

    let hdr_fmt = renderer.create_text_format("Segoe UI", (10.5 * s).clamp(8.5, 20.0), true, false)?;
    let lbl_fmt = renderer.create_text_format("Segoe UI", (11.2 * s).clamp(9.0, 22.0), true, false)?;
    let val_fmt = renderer.create_text_format("Cascadia Mono", (11.2 * s).clamp(8.5, 22.0), true, true)?;
    let sub_fmt = renderer.create_text_format("Segoe UI", (9.8 * s).clamp(8.5, 18.0), false, false)?;
    let cell_fmt = renderer.create_text_format("Cascadia Mono", (9.2 * s).clamp(8.0, 16.0), true, true)?;

    let mut y = 7.0 * s;
    if expanded {
        renderer.draw_text_crisp(
            &cfg.label.to_uppercase(),
            &hdr_fmt,
            D2D_RECT_F {
                left: pad_x,
                top: y,
                right: width - pad_x,
                bottom: y + 16.0 * s,
            },
            &cfg.accent_color,
            shadow,
        )?;
        y += 18.0 * s;
        renderer.draw_divider(
            pad_x,
            width - pad_x,
            y,
            &cfg.text_color,
            if transparent_bg { 0.28 } else { 0.14 },
        )?;
        y += 6.0 * s;
    }

    let text_h = 17.0 * s;
    let bar_h = 4.5 * s;
    let sub_h = 13.0 * s;

    for (blk_idx, blk) in blocks.iter().enumerate() {
        if blk_idx > 0 {
            y += 5.0 * s;
        }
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
                    let freq = cpu
                        .and_then(|c| c.freq_mhz)
                        .filter(|f| *f > 0.0)
                        .map(|f| format!(" · {:.1}G", f / 1000.0))
                        .unwrap_or_default();
                    renderer.draw_text_crisp(
                        &format!("CPU ({})", cores.len()),
                        &lbl_fmt,
                        D2D_RECT_F { left: pad_x, top: y, right: width * 0.55, bottom: y + text_h },
                        &cfg.text_color,
                        shadow,
                    )?;
                    renderer.draw_text_crisp(
                        &format!("{:.0}%{}", pct, freq),
                        &val_fmt,
                        D2D_RECT_F { left: width * 0.45, top: y, right: width - pad_x, bottom: y + text_h },
                        col,
                        shadow,
                    )?;
                    let plot_y = y + text_h + 3.0 * s;
                    let plot_h = (block_h - text_h - 6.0 * s).max(16.0);
                    let usable_w = (width - pad_x * 2.0).max(20.0);
                    if !cores.is_empty() {
                        if mode == "bars" {
                            let gap = (2.5 * s).min(usable_w / (cores.len() as f32 * 3.0));
                            let bw = ((usable_w - gap * (cores.len() as f32 - 1.0)) / cores.len() as f32).max(2.5);
                            for (i, p) in cores.iter().enumerate() {
                                let x0 = pad_x + (i as f32) * (bw + gap);
                                renderer.draw_vertical_bar(
                                    D2D_RECT_F { left: x0, top: plot_y, right: x0 + bw, bottom: plot_y + plot_h },
                                    *p,
                                    threshold_color(*p, &cfg.accent_color),
                                    &cfg.text_color,
                                    transparent_bg,
                                )?;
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
                                renderer.draw_text_crisp(
                                    &format!("{:.0}", p),
                                    &cell_fmt,
                                    D2D_RECT_F { left: x0 + 1.0, top: y0, right: x0 + cw - 2.0, bottom: y0 + ch },
                                    &cfg.text_color,
                                    shadow,
                                )?;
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
                    renderer.draw_text_crisp(
                        "CPU",
                        &lbl_fmt,
                        D2D_RECT_F { left: pad_x, top: y, right: pad_x + 42.0 * s, bottom: y + text_h },
                        &cfg.text_color,
                        shadow,
                    )?;
                    renderer.draw_text_crisp(
                        &parts.join(" · "),
                        &val_fmt,
                        D2D_RECT_F { left: pad_x + 42.0 * s, top: y, right: width - pad_x, bottom: y + text_h },
                        col,
                        shadow,
                    )?;
                    if b_bool(blk, "show_bar", true) {
                        renderer.draw_progress_bar(
                            D2D_RECT_F {
                                left: pad_x,
                                top: y + text_h + 2.0 * s,
                                right: width - pad_x,
                                bottom: y + text_h + 2.0 * s + bar_h,
                            },
                            pct,
                            col,
                            &cfg.text_color,
                            transparent_bg,
                        )?;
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
                renderer.draw_text_crisp(
                    "RAM",
                    &lbl_fmt,
                    D2D_RECT_F { left: pad_x, top: y, right: pad_x + 42.0 * s, bottom: y + text_h },
                    &cfg.text_color,
                    shadow,
                )?;
                renderer.draw_text_crisp(
                    &val,
                    &val_fmt,
                    D2D_RECT_F { left: pad_x + 42.0 * s, top: y, right: width - pad_x, bottom: y + text_h },
                    col,
                    shadow,
                )?;
                if b_bool(blk, "show_bar", true) {
                    renderer.draw_progress_bar(
                        D2D_RECT_F {
                            left: pad_x,
                            top: y + text_h + 2.0 * s,
                            right: width - pad_x,
                            bottom: y + text_h + 2.0 * s + bar_h,
                        },
                        pct,
                        col,
                        &cfg.text_color,
                        transparent_bg,
                    )?;
                }
                if let Some(sw) = swap_txt {
                    let sy = y + text_h + if b_bool(blk, "show_bar", true) { bar_h + 3.0 * s } else { 2.0 * s };
                    renderer.draw_text_crisp(
                        &sw,
                        &sub_fmt,
                        D2D_RECT_F { left: pad_x, top: sy, right: width - pad_x, bottom: sy + sub_h },
                        &cfg.text_color,
                        shadow,
                    )?;
                }
            }
            "gpu" => {
                let gpus = select_gpus(blk, telemetry);
                let show_bars = b_bool(blk, "show_bars", true);
                let extra_details = b_bool(blk, "show_power", false)
                    || b_bool(blk, "show_clocks", false)
                    || b_bool(blk, "show_fan", false)
                    || expanded;
                let step = (if extra_details {
                    if show_bars { 52.0 } else { 44.0 }
                } else if show_bars {
                    29.0
                } else {
                    21.0
                }) * s;
                if gpus.is_empty() {
                    renderer.draw_text_crisp(
                        "GPU",
                        &lbl_fmt,
                        D2D_RECT_F { left: pad_x, top: y, right: pad_x + 44.0 * s, bottom: y + text_h },
                        &cfg.text_color,
                        shadow,
                    )?;
                    renderer.draw_text_crisp(
                        "N/A",
                        &val_fmt,
                        D2D_RECT_F { left: pad_x + 44.0 * s, top: y, right: width - pad_x, bottom: y + text_h },
                        &cfg.accent_color,
                        shadow,
                    )?;
                } else {
                    let mut gy = y;
                    for (idx, g) in gpus {
                        let col = g
                            .load_percent
                            .map(|p| threshold_color(p, &cfg.accent_color))
                            .unwrap_or(&cfg.accent_color);
                        let lbl = if extra_details && !g.name.is_empty() {
                            format!("GPU {idx}: {}", short_gpu_name(&g.name, 16))
                        } else {
                            format!("GPU {idx}")
                        };
                        let mut main_parts = Vec::new();
                        if b_bool(blk, "show_load", true) {
                            main_parts.push(
                                g.load_percent
                                    .map(|p| format!("{:.0}%", p))
                                    .unwrap_or_else(|| "N/A".to_string()),
                            );
                        }
                        if b_bool(blk, "show_temp", true) {
                            if let Some(t) = g.temp_celsius {
                                main_parts.push(format!("{:.0}°C", t));
                            }
                        }
                        if b_bool(blk, "show_vram", true) && !extra_details {
                            if let (Some(u), Some(t)) = (g.memory_used_gb, g.memory_total_gb) {
                                if t > 0.0 {
                                    main_parts.push(format!("{:.1}/{:.0}G", u, t));
                                }
                            }
                        }
                        let split = if extra_details {
                            width - pad_x - 86.0 * s
                        } else {
                            pad_x + 52.0 * s
                        };
                        renderer.draw_text_crisp(
                            &lbl,
                            &lbl_fmt,
                            D2D_RECT_F { left: pad_x, top: gy, right: split, bottom: gy + text_h },
                            &cfg.text_color,
                            shadow,
                        )?;
                        renderer.draw_text_crisp(
                            &main_parts.join(" · "),
                            &val_fmt,
                            D2D_RECT_F { left: split, top: gy, right: width - pad_x, bottom: gy + text_h },
                            col,
                            shadow,
                        )?;
                        if show_bars {
                            renderer.draw_progress_bar(
                                D2D_RECT_F {
                                    left: pad_x,
                                    top: gy + text_h + 2.0 * s,
                                    right: width - pad_x,
                                    bottom: gy + text_h + 2.0 * s + bar_h,
                                },
                                g.load_percent.unwrap_or(0.0),
                                col,
                                &cfg.text_color,
                                transparent_bg,
                            )?;
                        }
                        if extra_details {
                            let mut det = Vec::new();
                            if b_bool(blk, "show_vram", true) {
                                if let (Some(u), Some(t)) = (g.memory_used_gb, g.memory_total_gb) {
                                    if t > 0.0 {
                                        det.push(format!("VRAM {:.1}/{:.0}G", u, t));
                                    }
                                }
                            }
                            if b_bool(blk, "show_power", false) {
                                if let Some(pw) = g.power_w {
                                    det.push(format!("{:.0}W", pw));
                                }
                            }
                            if b_bool(blk, "show_clocks", false) {
                                if let Some(clk) = g.clock_sm_mhz {
                                    det.push(format!("{clk} MHz"));
                                }
                            }
                            if b_bool(blk, "show_fan", false) {
                                if let Some(fan) = g.fan_percent {
                                    det.push(format!("Fan {fan}%"));
                                }
                            }
                            if !det.is_empty() {
                                let dy = gy + text_h + if show_bars { bar_h + 4.0 * s } else { 2.0 * s };
                                renderer.draw_text_crisp(
                                    &det.join(" · "),
                                    &sub_fmt,
                                    D2D_RECT_F { left: pad_x, top: dy, right: width - pad_x, bottom: dy + sub_h },
                                    &cfg.text_color,
                                    shadow,
                                )?;
                            }
                        }
                        gy += step;
                    }
                }
            }
            "network" => {
                // Truly vertical stacked network rows with full download_color & upload_color theming.
                let unit = b_str(blk, "unit", "bytes");
                let arrows = b_bool(blk, "show_arrows", true);
                let (rx, tx, rx_gb, tx_gb) = network_for_block(blk, telemetry)
                    .map(|n| (n.rx_bytes_s, n.tx_bytes_s, n.rx_total_gb, n.tx_total_gb))
                    .unwrap_or((0.0, 0.0, 0.0, 0.0));
                let row_h = 17.5 * s;
                let dn_lbl = if arrows { "↓" } else { "DN" };
                let up_lbl = if arrows { "↑" } else { "UP" };
                let lbl_w = if arrows { 16.0 * s } else { 26.0 * s };

                renderer.draw_text_crisp(
                    dn_lbl,
                    &lbl_fmt,
                    D2D_RECT_F { left: pad_x, top: y, right: pad_x + lbl_w, bottom: y + row_h },
                    &cfg.download_color,
                    shadow,
                )?;
                renderer.draw_text_crisp(
                    &format_speed(rx, unit),
                    &val_fmt,
                    D2D_RECT_F { left: pad_x + lbl_w, top: y, right: width - pad_x, bottom: y + row_h },
                    &cfg.download_color,
                    shadow,
                )?;

                let y2 = y + row_h + 1.0 * s;
                renderer.draw_text_crisp(
                    up_lbl,
                    &lbl_fmt,
                    D2D_RECT_F { left: pad_x, top: y2, right: pad_x + lbl_w, bottom: y2 + row_h },
                    &cfg.upload_color,
                    shadow,
                )?;
                renderer.draw_text_crisp(
                    &format_speed(tx, unit),
                    &val_fmt,
                    D2D_RECT_F { left: pad_x + lbl_w, top: y2, right: width - pad_x, bottom: y2 + row_h },
                    &cfg.upload_color,
                    shadow,
                )?;

                if b_bool(blk, "show_totals", false) {
                    let y3 = y2 + row_h + 1.5 * s;
                    renderer.draw_text_crisp(
                        &format!("Total: ↓ {:.2} GB · ↑ {:.2} GB", rx_gb, tx_gb),
                        &sub_fmt,
                        D2D_RECT_F { left: pad_x, top: y3, right: width - pad_x, bottom: y3 + sub_h },
                        &cfg.text_color,
                        shadow,
                    )?;
                }
            }
            "storage" => {
                let mode = b_str(blk, "mode", "primary");
                let show_free = b_bool(blk, "show_free", true);
                let show_bars = b_bool(blk, "show_bars", true);
                let step = (if show_bars { 28.0 } else { 21.0 }) * s;
                if mode == "all" {
                    let max_d = b_usize(blk, "max_drives", 4, 1, 8);
                    let mut dy = y;
                    if let Some(list) = telemetry.disks.as_ref() {
                        for drv in list.iter().take(max_d) {
                            let col = threshold_color(drv.percent, &cfg.accent_color);
                            let lbl = truncate_ellipsis(
                                if drv.mount.is_empty() { &drv.device } else { &drv.mount },
                                10,
                            );
                            let val = if show_free {
                                format!("{:.0}% ({:.0}G free)", drv.percent, drv.free_gb)
                            } else {
                                format!("{:.0}/{:.0} GB", drv.used_gb, drv.total_gb)
                            };
                            renderer.draw_text_crisp(
                                &lbl,
                                &lbl_fmt,
                                D2D_RECT_F { left: pad_x, top: dy, right: pad_x + 58.0 * s, bottom: dy + text_h },
                                &cfg.text_color,
                                shadow,
                            )?;
                            renderer.draw_text_crisp(
                                &val,
                                &val_fmt,
                                D2D_RECT_F { left: pad_x + 58.0 * s, top: dy, right: width - pad_x, bottom: dy + text_h },
                                col,
                                shadow,
                            )?;
                            if show_bars {
                                renderer.draw_progress_bar(
                                    D2D_RECT_F {
                                        left: pad_x,
                                        top: dy + text_h + 2.0 * s,
                                        right: width - pad_x,
                                        bottom: dy + text_h + 2.0 * s + bar_h,
                                    },
                                    drv.percent,
                                    col,
                                    &cfg.text_color,
                                    transparent_bg,
                                )?;
                            }
                            dy += step;
                        }
                    }
                } else {
                    let (val, pct) = match telemetry.disk.as_ref() {
                        Some(d) => (
                            if show_free {
                                format!("{:.0}% ({:.0} GB free)", d.percent, d.free_gb)
                            } else {
                                format!("{:.0}/{:.0} GB", d.used_gb, d.total_gb)
                            },
                            d.percent,
                        ),
                        None => ("—".to_string(), 0.0),
                    };
                    let col = threshold_color(pct, &cfg.accent_color);
                    renderer.draw_text_crisp(
                        "DISK",
                        &lbl_fmt,
                        D2D_RECT_F { left: pad_x, top: y, right: pad_x + 48.0 * s, bottom: y + text_h },
                        &cfg.text_color,
                        shadow,
                    )?;
                    renderer.draw_text_crisp(
                        &val,
                        &val_fmt,
                        D2D_RECT_F { left: pad_x + 48.0 * s, top: y, right: width - pad_x, bottom: y + text_h },
                        col,
                        shadow,
                    )?;
                    if show_bars {
                        renderer.draw_progress_bar(
                            D2D_RECT_F {
                                left: pad_x,
                                top: y + text_h + 2.0 * s,
                                right: width - pad_x,
                                bottom: y + text_h + 2.0 * s + bar_h,
                            },
                            pct,
                            col,
                            &cfg.text_color,
                            transparent_bg,
                        )?;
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
                renderer.draw_text_crisp(
                    &title,
                    &hdr_fmt,
                    D2D_RECT_F { left: pad_x, top: y, right: width - pad_x, bottom: y + 15.0 * s },
                    &cfg.accent_color,
                    shadow,
                )?;
                let mut py = y + 17.0 * s;
                if let Some(procs) = top_procs_for_block(blk, telemetry) {
                    for p in procs.iter().take(count) {
                        let base_name = if p.group.is_empty() { &p.name } else { &p.group };
                        let name = if show_pid {
                            format!("{} [{}]", truncate_ellipsis(base_name, 11), p.pid)
                        } else {
                            truncate_ellipsis(base_name, 14)
                        };
                        let ram_str = if p.memory_mb >= 1024.0 {
                            format!("{:.1}G", p.memory_mb / 1024.0)
                        } else {
                            format!("{:.0}M", p.memory_mb)
                        };
                        let mut metrics = Vec::new();
                        match sort {
                            "memory" => {
                                metrics.push(ram_str.clone());
                                metrics.push(format!("{:.1}%", p.cpu_percent));
                                if show_vram {
                                    if let Some(gm) = p.gpu_memory_mb {
                                        metrics.push(format!("V:{:.0}M", gm));
                                    }
                                }
                            }
                            "gpu_memory" => {
                                if let Some(gm) = p.gpu_memory_mb {
                                    metrics.push(format!("V:{:.0}M", gm));
                                } else {
                                    metrics.push("V:0M".to_string());
                                }
                                metrics.push(format!("{:.1}%", p.cpu_percent));
                                if show_ram {
                                    metrics.push(ram_str.clone());
                                }
                            }
                            _ => {
                                metrics.push(format!("{:.1}%", p.cpu_percent));
                                if show_ram {
                                    metrics.push(ram_str.clone());
                                }
                                if show_vram {
                                    if let Some(gm) = p.gpu_memory_mb {
                                        metrics.push(format!("V:{:.0}M", gm));
                                    }
                                }
                            }
                        }
                        let metric_col = match sort {
                            "memory" | "gpu_memory" => cfg.accent_color.as_str(),
                            _ => threshold_color(p.cpu_percent, &cfg.accent_color),
                        };
                        renderer.draw_text_crisp(
                            &name,
                            &sub_fmt,
                            D2D_RECT_F {
                                left: pad_x,
                                top: py,
                                right: width - pad_x - 108.0 * s,
                                bottom: py + 16.0 * s,
                            },
                            &cfg.text_color,
                            shadow,
                        )?;
                        renderer.draw_text_crisp(
                            &metrics.join(" · "),
                            &val_fmt,
                            D2D_RECT_F {
                                left: width - pad_x - 112.0 * s,
                                top: py,
                                right: width - pad_x,
                                bottom: py + 16.0 * s,
                            },
                            metric_col,
                            shadow,
                        )?;
                        py += 19.0 * s;
                    }
                }
            }
            "fps" => {
                let show_ft = b_bool(blk, "show_frametime", true);
                let show_1pct = b_bool(blk, "show_1pct_low", true);
                let txt = format_fps_summary_opts(telemetry.fps.as_ref(), show_ft, show_1pct, false);
                let col = fps_status_color(telemetry.fps.as_ref(), &cfg.upload_color);
                let lw = 36.0 * s;
                renderer.draw_text_crisp(
                    "FPS",
                    &lbl_fmt,
                    D2D_RECT_F { left: pad_x, top: y, right: pad_x + lw, bottom: y + text_h },
                    &cfg.text_color,
                    shadow,
                )?;
                renderer.draw_text_crisp(
                    &txt,
                    &val_fmt,
                    D2D_RECT_F { left: pad_x + lw, top: y, right: width - pad_x, bottom: y + text_h },
                    col,
                    shadow,
                )?;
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
                        let txt = vals
                            .last()
                            .map(|v| format!("{:.0}%", v))
                            .unwrap_or_else(|| "—".to_string());
                        renderer.draw_text_crisp(
                            t,
                            &hdr_fmt,
                            D2D_RECT_F { left: pad_x, top: sy, right: pad_x + 44.0 * s, bottom: sy + 14.0 * s },
                            &cfg.text_color,
                            shadow,
                        )?;
                        renderer.draw_text_crisp(
                            &txt,
                            &val_fmt,
                            D2D_RECT_F { left: pad_x + 44.0 * s, top: sy, right: width - pad_x, bottom: sy + 14.0 * s },
                            c,
                            shadow,
                        )?;
                        renderer.draw_sparkline(
                            D2D_RECT_F {
                                left: pad_x,
                                top: sy + 15.0 * s,
                                right: width - pad_x,
                                bottom: sy + band - 3.0 * s,
                            },
                            &vals,
                            100.0,
                            c,
                            &cfg.text_color,
                            transparent_bg,
                        )?;
                        sy += band;
                    }
                } else {
                    let (t, vals, max_v, txt, c) = match metric {
                        "ram" => {
                            let v: Vec<f64> = telemetry.live_rings.ram.iter().copied().collect();
                            let s_txt = v
                                .last()
                                .map(|p| format!("{:.0}%", p))
                                .unwrap_or_else(|| "—".to_string());
                            ("RAM LIVE", v, 100.0, s_txt, cfg.upload_color.as_str())
                        }
                        "gpu" => {
                            let v: Vec<f64> = telemetry.live_rings.gpu.iter().copied().collect();
                            let s_txt = v
                                .last()
                                .map(|p| format!("{:.0}%", p))
                                .unwrap_or_else(|| "N/A".to_string());
                            ("GPU LIVE", v, 100.0, s_txt, cfg.download_color.as_str())
                        }
                        "network" => {
                            let v: Vec<f64> = telemetry.live_rings.net_rx.iter().copied().collect();
                            let peak = v.iter().copied().fold(1024.0_f64, f64::max);
                            let s_txt = format!(
                                "↓ {}",
                                format_speed(v.last().copied().unwrap_or(0.0), "bytes")
                            );
                            ("NET LIVE", v, peak * 1.1, s_txt, cfg.download_color.as_str())
                        }
                        _ => {
                            let v: Vec<f64> = telemetry.live_rings.cpu.iter().copied().collect();
                            let s_txt = v
                                .last()
                                .map(|p| format!("{:.0}%", p))
                                .unwrap_or_else(|| "—".to_string());
                            ("CPU LIVE", v, 100.0, s_txt, cfg.accent_color.as_str())
                        }
                    };
                    renderer.draw_text_crisp(
                        t,
                        &hdr_fmt,
                        D2D_RECT_F { left: pad_x, top: y, right: width * 0.55, bottom: y + 15.0 * s },
                        &cfg.text_color,
                        shadow,
                    )?;
                    renderer.draw_text_crisp(
                        &txt,
                        &val_fmt,
                        D2D_RECT_F { left: width * 0.45, top: y, right: width - pad_x, bottom: y + 15.0 * s },
                        c,
                        shadow,
                    )?;
                    renderer.draw_sparkline(
                        D2D_RECT_F {
                            left: pad_x,
                            top: y + 17.0 * s,
                            right: width - pad_x,
                            bottom: y + block_h - 3.0 * s,
                        },
                        &vals,
                        max_v,
                        c,
                        &cfg.text_color,
                        transparent_bg,
                    )?;
                }
            }
            "history_summary" => {
                let range = b_str(blk, "range", "24h");
                renderer.draw_text_crisp(
                    &format!("HISTORY ({})", range.to_uppercase()),
                    &hdr_fmt,
                    D2D_RECT_F { left: pad_x, top: y, right: width - pad_x, bottom: y + 15.0 * s },
                    &cfg.accent_color,
                    shadow,
                )?;
                let mut hy = y + 17.0 * s;
                if let Some(hist) = telemetry.history_by_range.get(range) {
                    let specs = [
                        (b_bool(blk, "show_cpu", true), "CPU", &hist.cpu_series, hist.cpu_avg, hist.cpu_peak, &cfg.accent_color),
                        (b_bool(blk, "show_ram", true), "RAM", &hist.ram_series, hist.ram_avg, hist.ram_peak, &cfg.upload_color),
                        (b_bool(blk, "show_gpu", true), "GPU", &hist.gpu_series, hist.gpu_avg, hist.gpu_peak, &cfg.download_color),
                    ];
                    for (enabled, title, series, avg, peak, col) in specs {
                        if !enabled {
                            continue;
                        }
                        let st = match (avg, peak) {
                            (Some(a), Some(p)) => format!("avg {:.0}% · pk {:.0}%", a, p),
                            _ => "N/A".to_string(),
                        };
                        renderer.draw_text_crisp(
                            title,
                            &sub_fmt,
                            D2D_RECT_F { left: pad_x, top: hy, right: pad_x + 40.0 * s, bottom: hy + 13.0 * s },
                            &cfg.text_color,
                            shadow,
                        )?;
                        renderer.draw_text_crisp(
                            &st,
                            &val_fmt,
                            D2D_RECT_F { left: pad_x + 40.0 * s, top: hy, right: width - pad_x, bottom: hy + 13.0 * s },
                            col,
                            shadow,
                        )?;
                        renderer.draw_sparkline(
                            D2D_RECT_F { left: pad_x, top: hy + 15.0 * s, right: width - pad_x, bottom: hy + 41.0 * s },
                            series,
                            100.0,
                            col,
                            &cfg.text_color,
                            transparent_bg,
                        )?;
                        hy += 44.0 * s;
                    }
                }
            }
            "top_apps_history" => {
                let range = b_str(blk, "range", "24h");
                let count = b_usize(blk, "count", 5, 1, 8);
                let show_bars = b_bool(blk, "show_bars", true);
                renderer.draw_text_crisp(
                    &format!("TOP APPS ({})", range.to_uppercase()),
                    &hdr_fmt,
                    D2D_RECT_F { left: pad_x, top: y, right: width - pad_x, bottom: y + 15.0 * s },
                    &cfg.accent_color,
                    shadow,
                )?;
                let mut ay = y + 17.0 * s;
                if let Some(hist) = telemetry.history_by_range.get(range) {
                    let slice = &hist.top_apps[..hist.top_apps.len().min(count)];
                    let max_sc = slice
                        .iter()
                        .map(|a| a.gpu_hours * 2.0 + a.cpu_core_hours)
                        .fold(0.01_f64, f64::max);
                    for a in slice {
                        let stat = if a.gpu_hours >= 0.01 {
                            format!("{:.2}h GPU", a.gpu_hours)
                        } else {
                            format!("{:.2}h CPU", a.cpu_core_hours)
                        };
                        renderer.draw_text_crisp(
                            &truncate_ellipsis(&a.project, 15),
                            &sub_fmt,
                            D2D_RECT_F {
                                left: pad_x,
                                top: ay,
                                right: width - pad_x - 80.0 * s,
                                bottom: ay + 15.0 * s,
                            },
                            &cfg.text_color,
                            shadow,
                        )?;
                        renderer.draw_text_crisp(
                            &stat,
                            &val_fmt,
                            D2D_RECT_F {
                                left: width - pad_x - 82.0 * s,
                                top: ay,
                                right: width - pad_x,
                                bottom: ay + 15.0 * s,
                            },
                            &cfg.upload_color,
                            shadow,
                        )?;
                        if show_bars {
                            let pct = ((a.gpu_hours * 2.0 + a.cpu_core_hours) / max_sc) * 100.0;
                            renderer.draw_progress_bar(
                                D2D_RECT_F {
                                    left: pad_x,
                                    top: ay + 16.0 * s,
                                    right: width - pad_x,
                                    bottom: ay + 20.0 * s,
                                },
                                pct,
                                &cfg.accent_color,
                                &cfg.text_color,
                                transparent_bg,
                            )?;
                        }
                        ay += (if show_bars { 26.0 } else { 19.0 }) * s;
                    }
                }
            }
            "system_info" => {
                let mut parts = Vec::new();
                if let Some(sys) = telemetry.system.as_ref() {
                    if b_bool(blk, "show_hostname", true) && !sys.hostname.is_empty() {
                        parts.push(truncate_ellipsis(&sys.hostname, 12));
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
                renderer.draw_text_crisp(
                    "SYS",
                    &lbl_fmt,
                    D2D_RECT_F { left: pad_x, top: y, right: pad_x + 38.0 * s, bottom: y + text_h },
                    &cfg.accent_color,
                    shadow,
                )?;
                renderer.draw_text_crisp(
                    &if parts.is_empty() {
                        "—".to_string()
                    } else {
                        parts.join(" · ")
                    },
                    &val_fmt,
                    D2D_RECT_F { left: pad_x + 38.0 * s, top: y, right: width - pad_x, bottom: y + text_h },
                    &cfg.text_color,
                    shadow,
                )?;
            }
            _ => {}
        }
        y += block_h;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{FpsTelemetry, NetworkTelemetry, ProcessEntry};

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
        assert!(hw > vw && vh > hh, "hw={hw} hh={hh} vw={vw} vh={vh}");
        assert!(vh >= 160, "6 top processes should expand vertical height, got {vh}");
    }

    #[test]
    fn net_speed_vertical_is_narrower_and_taller_than_horizontal() {
        let h_net: WidgetConfig = serde_json::from_value(serde_json::json!({
            "widget_id": "net_speed",
            "kind": "net_speed",
            "label": "Net Speed Pill",
            "size": "small",
            "layout": "horizontal",
            "blocks": [{"type": "network", "show_arrows": true, "show_totals": false}]
        }))
        .unwrap();
        let mut v_net = h_net.clone();
        v_net.layout = "vertical".to_string();

        let snap = TelemetrySnapshot::default();
        let (hw, hh) = dimensions(&h_net, &snap);
        let (vw, vh) = dimensions(&v_net, &snap);
        assert!(vw < hw, "vertical net pill ({vw}) must be narrower than horizontal ({hw})");
        assert!(vh > hh, "vertical net pill ({vh}) must be taller than horizontal ({hh})");
    }

    #[test]
    fn d2d_offscreen_render_uses_theme_colors_and_not_all_white() {
        let renderer = D2DRenderer::new().expect("Direct2D init");
        let cfg: WidgetConfig = serde_json::from_value(serde_json::json!({
            "widget_id": "net_fps_v",
            "kind": "custom",
            "label": "Net + FPS",
            "layout": "vertical",
            "bg_color": "#0F172A",
            "bg_opacity": 90,
            "text_color": "#F8FAFC",
            "download_color": "#00D4FF",
            "upload_color": "#22C55E",
            "blocks": [
                {"type": "network", "unit": "bytes", "show_arrows": true, "show_totals": false},
                {"type": "fps", "show_frametime": true, "show_1pct_low": false}
            ]
        }))
        .unwrap();
        let snap = TelemetrySnapshot {
            network: Some(NetworkTelemetry {
                rx_bytes_s: 71_000.0,
                tx_bytes_s: 587_000.0,
                rx_total_gb: 2.2,
                tx_total_gb: 1.3,
                interface: "Ethernet".to_string(),
            }),
            fps: Some(FpsTelemetry {
                fps: Some(144.0),
                frametime_ms: Some(6.9),
                low_1pct: Some(118.0),
                pid: 1234,
                needs_admin: false,
                active: true,
            }),
            ..Default::default()
        };
        let (w, h) = dimensions(&cfg, &snap);
        let rgba = renderer
            .render_to_rgba(w, h, |r, wf, hf| render(r, &cfg, &snap, wf, hf))
            .expect("render_to_rgba");
        assert_eq!(rgba.len(), (w as usize) * (h as usize) * 4);

        // Verify cyan-ish download pixels and green-ish upload/FPS pixels actually rendered.
        let mut cyan_px = 0usize;
        let mut green_px = 0usize;
        for px in rgba.chunks_exact(4) {
            let (r, g, b, a) = (px[0], px[1], px[2], px[3]);
            if a > 120 && b > 150 && g > 120 && r < 90 {
                cyan_px += 1;
            }
            if a > 120 && g > 130 && r < 90 && b < 120 {
                green_px += 1;
            }
        }
        assert!(cyan_px > 10, "expected cyan download pixels in rendered bitmap, got {cyan_px}");
        assert!(green_px > 10, "expected green upload/FPS pixels in rendered bitmap, got {green_px}");
    }

    #[test]
    fn per_block_network_and_top_processes_routing() {
        let mut snap = TelemetrySnapshot::default();
        snap.network = Some(NetworkTelemetry {
            rx_bytes_s: 100.0,
            tx_bytes_s: 50.0,
            rx_total_gb: 0.0,
            tx_total_gb: 0.0,
            interface: "auto".to_string(),
        });
        snap.network_by_iface.insert(
            "Ethernet".to_string(),
            NetworkTelemetry {
                rx_bytes_s: 99_000.0,
                tx_bytes_s: 12_000.0,
                rx_total_gb: 1.0,
                tx_total_gb: 0.5,
                interface: "Ethernet".to_string(),
            },
        );
        snap.top_processes_by_sort.insert(
            "memory".to_string(),
            vec![crate::protocol::ProcessEntry {
                pid: 42,
                name: "rust-analyzer".to_string(),
                group: "rust-analyzer".to_string(),
                cpu_percent: 3.0,
                memory_mb: 2048.0,
                gpu_memory_mb: None,
            }],
        );
        snap.top_processes_by_sort.insert(
            "gpu_memory".to_string(),
            vec![crate::protocol::ProcessEntry {
                pid: 99,
                name: "blender".to_string(),
                group: "blender".to_string(),
                cpu_percent: 12.0,
                memory_mb: 1024.0,
                gpu_memory_mb: Some(4096.0),
            }],
        );

        let eth_blk = serde_json::json!({"type": "network", "interface": "Ethernet"});
        let auto_blk = serde_json::json!({"type": "network", "interface": "auto"});
        assert_eq!(network_for_block(&eth_blk, &snap).unwrap().rx_bytes_s, 99_000.0);
        assert_eq!(network_for_block(&auto_blk, &snap).unwrap().rx_bytes_s, 100.0);

        let mem_blk = serde_json::json!({"type": "top_processes", "sort_by": "memory"});
        let vram_blk = serde_json::json!({"type": "top_processes", "sort_by": "gpu_memory"});
        assert_eq!(top_procs_for_block(&mem_blk, &snap).unwrap()[0].name, "rust-analyzer");
        assert_eq!(top_procs_for_block(&vram_blk, &snap).unwrap()[0].name, "blender");

        // Ensure rendering a sort_by="memory" & "gpu_memory" widget via D2D succeeds cleanly.
        let renderer = D2DRenderer::new().expect("Direct2D init");
        let cfg: WidgetConfig = serde_json::from_value(serde_json::json!({
            "widget_id": "procs_test",
            "kind": "custom",
            "label": "Procs",
            "layout": "vertical",
            "blocks": [
                {"type": "top_processes", "count": 3, "sort_by": "memory"},
                {"type": "top_processes", "count": 3, "sort_by": "gpu_memory", "show_vram": true}
            ]
        }))
        .unwrap();
        let (w, h) = dimensions(&cfg, &snap);
        let rgba = renderer
            .render_to_rgba(w, h, |r, wf, hf| render(r, &cfg, &snap, wf, hf))
            .expect("render top_processes");
        assert_eq!(rgba.len(), (w as usize) * (h as usize) * 4);
    }
}
