use crate::protocol::{
    apply_style_preset, default_block, flush_outbound, send_outbound, CpuTelemetry, DiskTelemetry,
    DriveEntry, FpsTelemetry, GpuTelemetry, HistoryAppEntry, HistoryRangeData, InboundMessage,
    OutboundMessage, ProcessEntry, RamTelemetry, StylePreset, SystemTelemetry, TelemetrySnapshot,
    WidgetConfig, WidgetsState,
};
use crate::renderer::D2DRenderer;
use eframe::egui::{
    self, Align, Color32, ColorImage, CornerRadius, FontId, Frame, Layout, Margin, RichText,
    ScrollArea, Sense, Stroke, TextureHandle, TextureOptions, TextureWrapMode, Vec2,
};
use std::collections::{HashSet, VecDeque};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const BG_WINDOW: Color32 = Color32::from_rgb(11, 17, 32); // #0B1120
const BG_PANEL: Color32 = Color32::from_rgb(15, 23, 42); // #0F172A
const BG_CARD: Color32 = Color32::from_rgb(24, 34, 56); // #182238
const BG_CARD_ALT: Color32 = Color32::from_rgb(30, 41, 59); // #1E293B
const BORDER_SUBTLE: Color32 = Color32::from_rgb(51, 65, 85); // #334155
const TEXT_PRIMARY: Color32 = Color32::from_rgb(248, 250, 252); // #F8FAFC
const TEXT_MUTED: Color32 = Color32::from_rgb(148, 163, 184); // #94A3B8
const ACCENT_SKY: Color32 = Color32::from_rgb(56, 189, 248); // #38BDF8
const ACCENT_EMERALD: Color32 = Color32::from_rgb(52, 211, 153); // #34D399
const ACCENT_DANGER: Color32 = Color32::from_rgb(248, 113, 113); // #F87171

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StudioTab {
    Content,
    Style,
    Placement,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StarterTemplate {
    BlankCpuRam,
    VerticalSystemBar,
    HorizontalStatusPill,
    GamingHud,
    TopProcessesMonitor,
    NetworkAndDrives,
    HistoryAndApps,
}

impl StarterTemplate {
    const ALL: &'static [Self] = &[
        Self::BlankCpuRam,
        Self::VerticalSystemBar,
        Self::HorizontalStatusPill,
        Self::GamingHud,
        Self::TopProcessesMonitor,
        Self::NetworkAndDrives,
        Self::HistoryAndApps,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::BlankCpuRam => "Minimal (CPU + RAM)",
            Self::VerticalSystemBar => "Vertical System Sidebar",
            Self::HorizontalStatusPill => "Horizontal Status Strip",
            Self::GamingHud => "Gaming Overlay (FPS + GPU + CPU)",
            Self::TopProcessesMonitor => "Top Processes Monitor",
            Self::NetworkAndDrives => "Network & All Drives",
            Self::HistoryAndApps => "History & Top Apps",
        }
    }

    fn default_layout(self) -> &'static str {
        match self {
            Self::HorizontalStatusPill => "horizontal",
            Self::VerticalSystemBar
            | Self::TopProcessesMonitor
            | Self::NetworkAndDrives
            | Self::HistoryAndApps => "vertical",
            Self::BlankCpuRam | Self::GamingHud => "horizontal",
        }
    }

    fn blocks(self) -> Vec<serde_json::Value> {
        match self {
            Self::BlankCpuRam => vec![default_block("cpu"), default_block("ram")],
            Self::VerticalSystemBar => vec![
                default_block("cpu"),
                default_block("ram"),
                default_block("gpu"),
                default_block("network"),
                default_block("storage"),
            ],
            Self::HorizontalStatusPill => vec![
                default_block("cpu"),
                default_block("ram"),
                default_block("gpu"),
                default_block("network"),
            ],
            Self::GamingHud => vec![
                default_block("fps"),
                default_block("gpu"),
                default_block("cpu"),
            ],
            Self::TopProcessesMonitor => vec![
                default_block("top_processes"),
                default_block("cpu"),
                default_block("ram"),
            ],
            Self::NetworkAndDrives => vec![
                default_block("network"),
                serde_json::json!({
                    "type": "storage",
                    "mode": "all",
                    "max_drives": 4,
                    "show_free": true,
                    "show_bars": true,
                }),
            ],
            Self::HistoryAndApps => vec![
                default_block("history_summary"),
                default_block("top_apps_history"),
            ],
        }
    }
}

struct BlockCatalogEntry {
    kind: &'static str,
    title: &'static str,
    desc: &'static str,
}

const BLOCK_CATALOG: &[BlockCatalogEntry] = &[
    BlockCatalogEntry {
        kind: "cpu",
        title: "CPU",
        desc: "Usage %, GHz clock, thread count, or per-core bars/grid",
    },
    BlockCatalogEntry {
        kind: "ram",
        title: "RAM / Memory",
        desc: "Used/Total GB, percentage, optional Swap usage",
    },
    BlockCatalogEntry {
        kind: "gpu",
        title: "GPU",
        desc: "All GPUs or specific GPU; load, VRAM, temp, power, clocks, fan",
    },
    BlockCatalogEntry {
        kind: "network",
        title: "Network Speed",
        desc: "Live download/upload speed, NIC selector, bytes/bits, totals",
    },
    BlockCatalogEntry {
        kind: "storage",
        title: "Storage / Drives",
        desc: "Primary drive or all mounted drives with free space",
    },
    BlockCatalogEntry {
        kind: "top_processes",
        title: "Top Processes",
        desc: "1–10 live top processes sorted by CPU, RAM, or GPU VRAM",
    },
    BlockCatalogEntry {
        kind: "fps",
        title: "FPS & Frametime",
        desc: "Anti-cheat-safe native ETW FPS, frametime ms, and 1% low",
    },
    BlockCatalogEntry {
        kind: "sparkline",
        title: "Live Sparkline",
        desc: "Real-time scrolling graph (CPU, RAM, GPU, Network, or All)",
    },
    BlockCatalogEntry {
        kind: "history_summary",
        title: "History Summary",
        desc: "SQLite historical curves & averages (1h / 24h / 7d / 30d)",
    },
    BlockCatalogEntry {
        kind: "top_apps_history",
        title: "Top Apps History",
        desc: "Top resource-consuming apps over 1h–30d (1–8 rows)",
    },
    BlockCatalogEntry {
        kind: "system_info",
        title: "System Info",
        desc: "Hostname, system uptime, and battery charge/status",
    },
];

fn block_title(kind: &str) -> &'static str {
    BLOCK_CATALOG
        .iter()
        .find(|e| e.kind == kind)
        .map(|e| e.title)
        .unwrap_or("Metric Block")
}

fn block_summary(blk: &serde_json::Value) -> String {
    let kind = blk.get("type").and_then(|v| v.as_str()).unwrap_or("cpu");
    match kind {
        "cpu" => {
            let mode = blk.get("mode").and_then(|v| v.as_str()).unwrap_or("summary");
            match mode {
                "bars" => "Per-Core Bars".to_string(),
                "grid" => "Per-Core Grid".to_string(),
                _ => "Summary".to_string(),
            }
        }
        "ram" => match blk.get("format").and_then(|v| v.as_str()).unwrap_or("gb_pct") {
            "pct" => "% Only".to_string(),
            "gb" => "GB Only".to_string(),
            _ => "GB + %".to_string(),
        },
        "gpu" => {
            let target = blk.get("target").and_then(|v| v.as_str()).unwrap_or("all");
            if target == "all" {
                "All GPUs".to_string()
            } else {
                format!("GPU {target}")
            }
        }
        "network" => {
            let nic = blk.get("interface").and_then(|v| v.as_str()).unwrap_or("auto");
            let unit = blk.get("unit").and_then(|v| v.as_str()).unwrap_or("bytes");
            let u = if unit == "bits" { "Mbps" } else { "MB/s" };
            format!("{nic} · {u}")
        }
        "storage" => {
            let mode = blk.get("mode").and_then(|v| v.as_str()).unwrap_or("primary");
            if mode == "all" {
                let max_d = blk.get("max_drives").and_then(|v| v.as_u64()).unwrap_or(4);
                format!("All Drives (max {max_d})")
            } else {
                "Primary Drive".to_string()
            }
        }
        "top_processes" => {
            let count = blk.get("count").and_then(|v| v.as_u64()).unwrap_or(5);
            let sort = blk.get("sort_by").and_then(|v| v.as_str()).unwrap_or("cpu");
            let sort_lbl = match sort {
                "memory" => "RAM",
                "gpu_memory" => "VRAM",
                _ => "CPU",
            };
            format!("{count} rows · Sort: {sort_lbl}")
        }
        "fps" => {
            let low = blk.get("show_1pct_low").and_then(|v| v.as_bool()).unwrap_or(true);
            if low {
                "FPS + 1% Low".to_string()
            } else {
                "FPS Only".to_string()
            }
        }
        "sparkline" => {
            let m = blk.get("metric").and_then(|v| v.as_str()).unwrap_or("cpu");
            let h = blk.get("height").and_then(|v| v.as_str()).unwrap_or("compact");
            format!("{} · {}", m.to_uppercase(), h)
        }
        "history_summary" => {
            let r = blk.get("range").and_then(|v| v.as_str()).unwrap_or("24h");
            format!("Range: {r}")
        }
        "top_apps_history" => {
            let r = blk.get("range").and_then(|v| v.as_str()).unwrap_or("24h");
            let c = blk.get("count").and_then(|v| v.as_u64()).unwrap_or(5);
            format!("{c} apps · {r}")
        }
        "system_info" => "Host · Uptime · Battery".to_string(),
        _ => String::new(),
    }
}

pub fn hex_to_rgb(hex: &str) -> [u8; 3] {
    let cleaned = hex.trim().trim_start_matches('#');
    if cleaned.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&cleaned[0..2], 16),
            u8::from_str_radix(&cleaned[2..4], 16),
            u8::from_str_radix(&cleaned[4..6], 16),
        ) {
            return [r, g, b];
        }
    }
    [15, 23, 42]
}

pub fn rgb_to_hex(rgb: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

pub fn slugify_widget_id(label: &str, existing: &HashSet<String>) -> String {
    let mut slug = String::new();
    let mut prev_us = false;
    for ch in label.trim().chars() {
        let low = ch.to_ascii_lowercase();
        if low.is_ascii_alphanumeric() {
            slug.push(low);
            prev_us = false;
        } else if !prev_us && !slug.is_empty() {
            slug.push('_');
            prev_us = true;
        }
        if slug.len() >= 24 {
            break;
        }
    }
    let slug = slug.trim_matches('_');
    let base = if slug.is_empty() {
        "custom_widget".to_string()
    } else {
        format!("custom_{slug}")
    };
    if !existing.contains(&base) {
        return base;
    }
    for n in 2..1000 {
        let cand = format!("{base}_{n}");
        if !existing.contains(&cand) {
            return cand;
        }
    }
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("{base}_{ts}")
}

struct NewWidgetModal {
    open: bool,
    name: String,
    layout: String,
    user_picked_layout: bool,
    template: StarterTemplate,
}

impl Default for NewWidgetModal {
    fn default() -> Self {
        Self {
            open: false,
            name: "Widget Vertical".to_string(),
            layout: "vertical".to_string(),
            user_picked_layout: false,
            template: StarterTemplate::VerticalSystemBar,
        }
    }
}

struct StudioApp {
    state: WidgetsState,
    interfaces: Vec<String>,
    telemetry: TelemetrySnapshot,
    telemetry_gen: u64,
    d2d: Option<D2DRenderer>,
    preview_tex: Option<TextureHandle>,
    preview_px: [usize; 2],
    preview_cache_key: Option<(String, u64, String)>,
    checker_tex: Option<TextureHandle>,
    selected_id: String,
    last_notified_selection: String,
    active_tab: StudioTab,
    expanded_blocks: HashSet<usize>,
    new_modal: NewWidgetModal,
    inbox: Arc<Mutex<VecDeque<InboundMessage>>>,
    ctx_slot: Arc<Mutex<Option<egui::Context>>>,
    dirty_since: Option<Instant>,
    local_seq: u64,
    last_acked_seq: u64,
    status_toast: Option<(String, Instant)>,
}

impl StudioApp {
    fn new(
        focus_widget_id: String,
        inbox: Arc<Mutex<VecDeque<InboundMessage>>>,
        ctx_slot: Arc<Mutex<Option<egui::Context>>>,
    ) -> Self {
        Self {
            state: WidgetsState {
                version: 2,
                revision: 0,
                widgets: Default::default(),
            },
            interfaces: Vec::new(),
            telemetry: TelemetrySnapshot::default(),
            telemetry_gen: 0,
            d2d: D2DRenderer::new().ok(),
            preview_tex: None,
            preview_px: [0, 0],
            preview_cache_key: None,
            checker_tex: None,
            selected_id: focus_widget_id,
            last_notified_selection: String::new(),
            active_tab: StudioTab::Content,
            expanded_blocks: HashSet::new(),
            new_modal: NewWidgetModal::default(),
            inbox,
            ctx_slot,
            dirty_since: None,
            local_seq: 0,
            last_acked_seq: 0,
            status_toast: None,
        }
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.status_toast = Some((msg.into(), Instant::now()));
    }

    fn notify_selection_if_changed(&mut self) {
        if !self.selected_id.is_empty() && self.selected_id != self.last_notified_selection {
            self.last_notified_selection = self.selected_id.clone();
            send_outbound(&OutboundMessage::StudioSelection {
                widget_id: &self.selected_id,
            });
        }
    }

    fn ensure_valid_selection(&mut self) {
        if !self.selected_id.is_empty() && self.state.widgets.contains_key(&self.selected_id) {
            self.notify_selection_if_changed();
            return;
        }
        // Prefer first custom widget, else first built-in widget.
        if let Some(id) = self
            .state
            .widgets
            .iter()
            .find(|(_, w)| !w.builtin)
            .map(|(k, _)| k.clone())
        {
            self.selected_id = id;
        } else if let Some(first) = self.state.widgets.keys().next().cloned() {
            self.selected_id = first;
        }
        self.notify_selection_if_changed();
    }

    fn emit_now(&mut self) {
        self.dirty_since = None;
        self.local_seq = self.local_seq.saturating_add(1);
        send_outbound(&OutboundMessage::StateChanged {
            state: &self.state,
            seq: self.local_seq,
        });
    }

    fn mark_debounced(&mut self) {
        if self.dirty_since.is_none() {
            self.dirty_since = Some(Instant::now());
        }
    }

    fn drain_inbox(&mut self, ctx: &egui::Context) {
        let msgs: Vec<InboundMessage> = {
            let mut q = self.inbox.lock().unwrap();
            q.drain(..).collect()
        };
        for msg in msgs {
            match msg {
                InboundMessage::Config {
                    state,
                    interfaces,
                    ack_seq,
                } => {
                    self.last_acked_seq = self.last_acked_seq.max(ack_seq);
                    if !interfaces.is_empty() {
                        self.interfaces = interfaces;
                    }
                    // Never clobber pending or in-flight Studio edits with an older host snapshot.
                    if self.dirty_since.is_some() || self.last_acked_seq < self.local_seq {
                        for (wid, incoming) in &state.widgets {
                            if let Some(local) = self.state.widgets.get_mut(wid) {
                                local.x = incoming.x;
                                local.y = incoming.y;
                            }
                        }
                    } else {
                        self.state = state;
                    }
                    self.ensure_valid_selection();
                }
                InboundMessage::Telemetry {
                    ts,
                    network,
                    network_by_iface,
                    cpu,
                    ram,
                    gpus,
                    disk,
                    disks,
                    top_processes,
                    top_processes_by_sort,
                    system,
                } => {
                    self.telemetry.ts = ts;
                    if network.is_some() {
                        self.telemetry.network = network;
                    }
                    if let Some(map) = network_by_iface {
                        self.telemetry.network_by_iface = map;
                    }
                    if cpu.is_some() {
                        self.telemetry.cpu = cpu;
                    }
                    if ram.is_some() {
                        self.telemetry.ram = ram;
                    }
                    if gpus.is_some() {
                        self.telemetry.gpus = gpus;
                    }
                    if disk.is_some() {
                        self.telemetry.disk = disk;
                    }
                    if disks.is_some() {
                        self.telemetry.disks = disks;
                    }
                    if top_processes.is_some() {
                        self.telemetry.top_processes = top_processes;
                    }
                    if let Some(map) = top_processes_by_sort {
                        self.telemetry.top_processes_by_sort = map;
                    }
                    if system.is_some() {
                        self.telemetry.system = system;
                    }
                    let snap = self.telemetry.clone();
                    self.telemetry.live_rings.push_snapshot(&snap);
                    self.telemetry_gen = self.telemetry_gen.wrapping_add(1);
                }
                InboundMessage::History(hist) => {
                    if !hist.range.is_empty() {
                        self.telemetry
                            .history_by_range
                            .insert(hist.range.clone(), hist);
                        self.telemetry_gen = self.telemetry_gen.wrapping_add(1);
                    }
                }
                InboundMessage::Cmd { action, widget_id } => match action.as_str() {
                    "focus" | "open_settings" => {
                        if !widget_id.is_empty() && self.state.widgets.contains_key(&widget_id) {
                            self.selected_id = widget_id;
                            self.expanded_blocks.clear();
                            self.notify_selection_if_changed();
                        }
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    "quit" => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    _ => {}
                },
            }
        }
    }

    fn create_custom_widget(&mut self, name: &str, layout: &str, blocks: Vec<serde_json::Value>) {
        let existing: HashSet<String> = self.state.widgets.keys().cloned().collect();
        let clean_name = {
            let t = name.trim();
            if t.is_empty() {
                "Custom Widget".to_string()
            } else {
                t.chars().take(48).collect()
            }
        };
        let wid = slugify_widget_id(&clean_name, &existing);
        let cfg = WidgetConfig {
            widget_id: wid.clone(),
            kind: "custom".to_string(),
            label: clean_name.clone(),
            builtin: false,
            visible: true,
            x: -1,
            y: -1,
            size: "medium".to_string(),
            layout: layout.to_string(),
            bg_color: "#0F172A".to_string(),
            bg_opacity: 84,
            text_color: "#F8FAFC".to_string(),
            accent_color: "#38BDF8".to_string(),
            upload_color: "#34D399".to_string(),
            download_color: "#38BDF8".to_string(),
            font_scale: 1.0,
            corner_radius: 10,
            always_on_top: true,
            pin_above_taskbar: true,
            locked: false,
            click_through: false,
            snap_to_edges: true,
            refresh_ms: 500,
            options: serde_json::json!({}),
            blocks,
        };
        self.state.widgets.insert(wid.clone(), cfg);
        self.selected_id = wid;
        self.active_tab = StudioTab::Content;
        self.expanded_blocks.clear();
        self.emit_now();
        self.set_toast(format!("Created \"{clean_name}\""));
    }

    fn duplicate_selected(&mut self) {
        let Some(src) = self.state.widgets.get(&self.selected_id).cloned() else {
            return;
        };
        let existing: HashSet<String> = self.state.widgets.keys().cloned().collect();
        let new_label = format!("{} Copy", src.label);
        let wid = slugify_widget_id(&new_label, &existing);
        let mut cloned = src;
        cloned.widget_id = wid.clone();
        cloned.kind = "custom".to_string();
        cloned.builtin = false;
        cloned.label = new_label.clone();
        cloned.visible = true;
        cloned.x = -1;
        cloned.y = -1;
        if cloned.blocks.is_empty() {
            cloned.blocks = vec![default_block("cpu"), default_block("ram")];
        }
        self.state.widgets.insert(wid.clone(), cloned);
        self.selected_id = wid;
        self.expanded_blocks.clear();
        self.emit_now();
        self.set_toast(format!("Duplicated as \"{new_label}\""));
    }

    fn delete_selected(&mut self) {
        let can_delete = self
            .state
            .widgets
            .get(&self.selected_id)
            .map(|w| !w.builtin)
            .unwrap_or(false);
        if !can_delete {
            return;
        }
        if let Some(removed) = self.state.widgets.remove(&self.selected_id) {
            self.selected_id.clear();
            self.expanded_blocks.clear();
            self.ensure_valid_selection();
            self.emit_now();
            self.set_toast(format!("Deleted \"{}\"", removed.label));
        }
    }

    fn draw_sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("studio_sidebar")
            .exact_width(248.0)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(BG_PANEL)
                    .inner_margin(Margin::symmetric(14, 14))
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("Widget Studio")
                        .size(19.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new("Create & customize desktop widgets")
                        .size(11.5)
                        .color(TEXT_MUTED),
                );
                ui.add_space(12.0);

                let new_btn = egui::Button::new(
                    RichText::new("+  New Widget")
                        .size(13.5)
                        .strong()
                        .color(BG_WINDOW),
                )
                .fill(ACCENT_SKY)
                .corner_radius(CornerRadius::same(8))
                .min_size(Vec2::new(ui.available_width(), 34.0));
                if ui.add(new_btn).clicked() {
                    self.new_modal.open = true;
                    self.new_modal.user_picked_layout = false;
                }

                ui.add_space(14.0);

                // Split custom widgets first, then built-in presets.
                let mut custom_ids: Vec<(String, String, bool, String, usize)> = Vec::new();
                let mut builtin_ids: Vec<(String, String, bool, String, usize)> = Vec::new();
                for (id, w) in &self.state.widgets {
                    let entry = (
                        id.clone(),
                        w.label.clone(),
                        w.visible,
                        w.layout.clone(),
                        w.blocks.len(),
                    );
                    if w.builtin {
                        builtin_ids.push(entry);
                    } else {
                        custom_ids.push(entry);
                    }
                }

                let bottom_reserve = 78.0;
                ScrollArea::vertical()
                    .id_salt("widget_list_scroll")
                    .max_height((ui.available_height() - bottom_reserve).max(120.0))
                    .show(ui, |ui| {
                        if !custom_ids.is_empty() {
                            ui.label(
                                RichText::new("CUSTOM WIDGETS")
                                    .size(10.5)
                                    .strong()
                                    .color(ACCENT_SKY),
                            );
                            ui.add_space(4.0);
                            for (id, label, vis, layout, nblocks) in &custom_ids {
                                self.draw_sidebar_item(ui, id, label, *vis, layout, *nblocks);
                            }
                            ui.add_space(10.0);
                        }

                        ui.label(
                            RichText::new("BUILT-IN WIDGETS")
                                .size(10.5)
                                .strong()
                                .color(TEXT_MUTED),
                        );
                        ui.add_space(4.0);
                        for (id, label, vis, layout, nblocks) in &builtin_ids {
                            self.draw_sidebar_item(ui, id, label, *vis, layout, *nblocks);
                        }
                    });

                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let w = (ui.available_width() - 6.0) / 2.0;
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Reset Pos").size(11.5))
                                    .fill(BG_CARD)
                                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(6))
                                    .min_size(Vec2::new(w, 28.0)),
                            )
                            .clicked()
                        {
                            for cfg in self.state.widgets.values_mut() {
                                cfg.x = -1;
                                cfg.y = -1;
                            }
                            self.emit_now();
                            self.set_toast("Reset all widget positions");
                        }
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Hide All").size(11.5))
                                    .fill(BG_CARD)
                                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(6))
                                    .min_size(Vec2::new(w, 28.0)),
                            )
                            .clicked()
                        {
                            for cfg in self.state.widgets.values_mut() {
                                cfg.visible = false;
                            }
                            self.emit_now();
                            self.set_toast("Hidden all widgets");
                        }
                    });
                    ui.separator();
                });
            });
    }

    fn draw_sidebar_item(
        &mut self,
        ui: &mut egui::Ui,
        id: &str,
        label: &str,
        visible: bool,
        layout: &str,
        nblocks: usize,
    ) {
        let selected = self.selected_id == id;
        let fill = if selected {
            Color32::from_rgb(30, 58, 95)
        } else {
            Color32::TRANSPARENT
        };
        let stroke = if selected {
            Stroke::new(1.0, ACCENT_SKY)
        } else {
            Stroke::NONE
        };

        let frame = Frame::new()
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(7))
            .inner_margin(Margin::symmetric(8, 6));

        let resp = frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                // Clickable visibility status dot
                let dot_color = if visible { ACCENT_EMERALD } else { BORDER_SUBTLE };
                let (dot_rect, dot_resp) =
                    ui.allocate_exact_size(Vec2::new(14.0, 14.0), Sense::click());
                ui.painter()
                    .circle_filled(dot_rect.center(), 4.5, dot_color);
                if dot_resp
                    .on_hover_text(if visible { "Click to hide" } else { "Click to show" })
                    .clicked()
                {
                    if let Some(w) = self.state.widgets.get_mut(id) {
                        w.visible = !w.visible;
                    }
                    self.emit_now();
                }

                let text_col = if selected { TEXT_PRIMARY } else { Color32::from_rgb(203, 213, 225) };
                ui.add(
                    egui::Label::new(RichText::new(label).size(12.5).color(text_col))
                        .truncate()
                        .selectable(false),
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let tag = match layout {
                        "horizontal" | "compact" => format!("H·{nblocks}"),
                        "expanded" => format!("E·{nblocks}"),
                        _ => format!("V·{nblocks}"),
                    };
                    ui.label(RichText::new(tag).size(10.0).color(TEXT_MUTED));
                });
            });
        });

        if resp.response.interact(Sense::click()).clicked() {
            self.selected_id = id.to_string();
            self.expanded_blocks.clear();
            self.notify_selection_if_changed();
        }
        ui.add_space(2.0);
    }

    fn draw_main_panel(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(BG_WINDOW)
                    .inner_margin(Margin::symmetric(20, 16)),
            )
            .show(ctx, |ui| {
                if self.selected_id.is_empty() || !self.state.widgets.contains_key(&self.selected_id) {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            RichText::new("Loading widgets from Resource Dashboard...")
                                .size(15.0)
                                .color(TEXT_MUTED),
                        );
                    });
                    return;
                }

                let mut immediate_change = false;
                let mut debounced_change = false;
                let mut want_duplicate = false;
                let mut want_delete = false;

                // ── Top Header Bar ────────────────────────────────────────────
                let header_frame = Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(14, 10));

                header_frame.show(ui, |ui| {
                    let Some(cfg) = self.state.widgets.get_mut(&self.selected_id) else {
                        return;
                    };
                    ui.horizontal(|ui| {
                        // Editable widget name
                        let name_edit = egui::TextEdit::singleline(&mut cfg.label)
                            .desired_width(210.0)
                            .font(FontId::proportional(15.0))
                            .char_limit(48);
                        if ui.add(name_edit).changed() {
                            debounced_change = true;
                        }

                        ui.add_space(8.0);

                        // Visible ON/OFF pill button
                        let vis_fill = if cfg.visible { ACCENT_EMERALD } else { BG_CARD_ALT };
                        let vis_txt = if cfg.visible { BG_WINDOW } else { TEXT_MUTED };
                        let vis_lbl = if cfg.visible { "●  Visible" } else { "○  Hidden" };
                        if ui
                            .add(
                                egui::Button::new(RichText::new(vis_lbl).size(12.0).strong().color(vis_txt))
                                    .fill(vis_fill)
                                    .corner_radius(CornerRadius::same(14))
                                    .min_size(Vec2::new(86.0, 26.0)),
                            )
                            .clicked()
                        {
                            cfg.visible = !cfg.visible;
                            immediate_change = true;
                        }

                        ui.add_space(6.0);

                        // Unified orientation toggle (all widgets render through composer.rs)
                        let is_h = matches!(cfg.layout.as_str(), "horizontal" | "compact");
                        let is_e = cfg.layout == "expanded";
                        let is_v = !is_h && !is_e;

                        if ui
                            .selectable_label(is_h, RichText::new("Horizontal").size(12.0))
                            .clicked()
                            && !is_h
                        {
                            cfg.layout = "horizontal".to_string();
                            immediate_change = true;
                        }
                        if ui
                            .selectable_label(is_v, RichText::new("Vertical").size(12.0))
                            .clicked()
                            && (!is_v || cfg.layout != "vertical")
                        {
                            cfg.layout = "vertical".to_string();
                            immediate_change = true;
                        }
                        if ui
                            .selectable_label(is_e, RichText::new("Expanded").size(12.0))
                            .clicked()
                            && !is_e
                        {
                            cfg.layout = "expanded".to_string();
                            immediate_change = true;
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if !cfg.builtin {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("Delete").size(12.0).color(ACCENT_DANGER),
                                        )
                                        .fill(Color32::from_rgb(55, 22, 30))
                                        .stroke(Stroke::new(1.0, Color32::from_rgb(127, 29, 29)))
                                        .corner_radius(CornerRadius::same(6)),
                                    )
                                    .clicked()
                                {
                                    want_delete = true;
                                }
                            } else {
                                ui.label(RichText::new("Built-in").size(11.0).color(TEXT_MUTED));
                            }

                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Duplicate").size(12.0).color(TEXT_PRIMARY),
                                    )
                                    .fill(BG_CARD_ALT)
                                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                                    .corner_radius(CornerRadius::same(6)),
                                )
                                .on_hover_text("Clone into a new editable custom widget")
                                .clicked()
                            {
                                want_duplicate = true;
                            }
                        });
                    });
                });

                if want_duplicate {
                    self.duplicate_selected();
                    return;
                }
                if want_delete {
                    self.delete_selected();
                    return;
                }

                ui.add_space(10.0);

                // ── 3 Clean Tabs + Optional Toast ─────────────────────────────
                ui.horizontal(|ui| {
                    for (tab, label) in [
                        (StudioTab::Content, "Content & Blocks"),
                        (StudioTab::Style, "Style & Colors"),
                        (StudioTab::Placement, "Placement & Refresh"),
                    ] {
                        let active = self.active_tab == tab;
                        let btn = egui::Button::new(
                            RichText::new(label)
                                .size(13.0)
                                .strong()
                                .color(if active { BG_WINDOW } else { TEXT_MUTED }),
                        )
                        .fill(if active { ACCENT_SKY } else { BG_PANEL })
                        .stroke(Stroke::new(
                            1.0,
                            if active { ACCENT_SKY } else { BORDER_SUBTLE },
                        ))
                        .corner_radius(CornerRadius::same(8))
                        .min_size(Vec2::new(138.0, 30.0));
                        if ui.add(btn).clicked() {
                            self.active_tab = tab;
                        }
                    }

                    if let Some((msg, at)) = &self.status_toast {
                        let elapsed = at.elapsed();
                        if elapsed < Duration::from_secs(3) {
                            ui.ctx().request_repaint_after(Duration::from_secs(3) - elapsed);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(msg)
                                        .size(11.5)
                                        .color(ACCENT_EMERALD),
                                );
                            });
                        }
                    }
                });

                ui.add_space(10.0);

                // ── Tab Body ──────────────────────────────────────────────────
                ScrollArea::vertical()
                    .id_salt("studio_tab_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.active_tab {
                        StudioTab::Content => {
                            let (imm, deb) = self.draw_content_tab(ui);
                            immediate_change |= imm;
                            debounced_change |= deb;
                        }
                        StudioTab::Style => {
                            let (imm, deb) = self.draw_style_tab(ui);
                            immediate_change |= imm;
                            debounced_change |= deb;
                        }
                        StudioTab::Placement => {
                            let (imm, deb) = self.draw_placement_tab(ui);
                            immediate_change |= imm;
                            debounced_change |= deb;
                        }
                    });

                if immediate_change {
                    self.emit_now();
                } else if debounced_change {
                    self.mark_debounced();
                }
            });
    }

    /// Build a telemetry snapshot for 1:1 Direct2D preview: uses real live
    /// telemetry for every field that has arrived, and fills only missing fields
    /// with realistic sample values so every block is immediately visible.
    fn preview_telemetry(&self) -> (TelemetrySnapshot, bool) {
        let is_live = self.telemetry.ts > 0.0;
        let mut snap = self.telemetry.clone();
        if snap.cpu.is_none() {
            snap.cpu = Some(CpuTelemetry {
                percent: 24.0,
                count: Some(16),
                freq_mhz: Some(4200.0),
                temp_celsius: None,
                per_core_percent: vec![18.0, 32.0, 26.0, 44.0, 12.0, 22.0, 38.0, 15.0],
            });
        }
        if snap.ram.is_none() {
            snap.ram = Some(RamTelemetry {
                used_gb: 14.2,
                total_gb: 32.0,
                percent: 44.4,
                swap_used_gb: 0.4,
                swap_total_gb: 4.0,
            });
        }
        if snap.gpus.is_none() {
            snap.gpus = Some(vec![GpuTelemetry {
                gpu_id: 0,
                name: "NVIDIA GeForce RTX 4070".to_string(),
                load_percent: Some(38.0),
                memory_used_gb: Some(4.2),
                memory_total_gb: Some(12.0),
                temp_celsius: Some(56.0),
                power_w: Some(115.0),
                power_limit_w: Some(200.0),
                clock_sm_mhz: Some(2475),
                fan_percent: Some(42),
                error: None,
                ..Default::default()
            }]);
        }
        if snap.network.is_none() {
            snap.network = Some(crate::protocol::NetworkTelemetry {
                rx_bytes_s: 71_000.0,
                tx_bytes_s: 587_000.0,
                rx_total_gb: 2.20,
                tx_total_gb: 1.29,
                interface: "Ethernet".to_string(),
            });
        }
        if snap.disk.is_none() {
            snap.disk = Some(DiskTelemetry {
                used_gb: 520.0,
                total_gb: 1000.0,
                free_gb: 480.0,
                percent: 52.0,
                ..Default::default()
            });
        }
        if snap.disks.is_none() {
            snap.disks = Some(vec![
                DriveEntry {
                    mount: "C:\\".to_string(),
                    device: "C:".to_string(),
                    used_gb: 520.0,
                    total_gb: 1000.0,
                    free_gb: 480.0,
                    percent: 52.0,
                    ..Default::default()
                },
                DriveEntry {
                    mount: "D:\\".to_string(),
                    device: "D:".to_string(),
                    used_gb: 340.0,
                    total_gb: 1000.0,
                    free_gb: 660.0,
                    percent: 34.0,
                    ..Default::default()
                },
            ]);
        }
        if snap.top_processes.is_none() {
            snap.top_processes = Some(vec![
                ProcessEntry {
                    pid: 4120,
                    name: "chrome.exe".to_string(),
                    group: "chrome".to_string(),
                    cpu_percent: 11.4,
                    memory_mb: 1420.0,
                    gpu_memory_mb: Some(320.0),
                },
                ProcessEntry {
                    pid: 8824,
                    name: "code.exe".to_string(),
                    group: "vscode".to_string(),
                    cpu_percent: 6.2,
                    memory_mb: 980.0,
                    gpu_memory_mb: Some(140.0),
                },
                ProcessEntry {
                    pid: 1204,
                    name: "python.exe".to_string(),
                    group: "dashboard".to_string(),
                    cpu_percent: 3.1,
                    memory_mb: 210.0,
                    gpu_memory_mb: None,
                },
            ]);
        }
        if snap.fps.is_none() {
            snap.fps = Some(FpsTelemetry {
                fps: Some(144.0),
                frametime_ms: Some(6.9),
                low_1pct: Some(118.0),
                pid: 0,
                needs_admin: false,
                active: true,
            });
        }
        if snap.system.is_none() {
            snap.system = Some(SystemTelemetry {
                hostname: "WORKSTATION".to_string(),
                uptime_seconds: 15_120,
                battery_percent: None,
                battery_plugged: None,
                ..Default::default()
            });
        }
        if snap.live_rings.cpu.is_empty() {
            for v in [18.0, 22.0, 30.0, 26.0, 35.0, 28.0, 24.0, 31.0, 27.0, 24.0] {
                snap.live_rings.cpu.push_back(v);
            }
        }
        if snap.live_rings.ram.is_empty() {
            for v in [42.0, 43.0, 44.0, 44.5, 44.0, 44.4] {
                snap.live_rings.ram.push_back(v);
            }
        }
        if snap.live_rings.gpu.is_empty() {
            for v in [25.0, 32.0, 45.0, 40.0, 36.0, 38.0] {
                snap.live_rings.gpu.push_back(v);
            }
        }
        if snap.live_rings.net_rx.is_empty() {
            for v in [25_000.0, 80_000.0, 140_000.0, 95_000.0, 71_000.0] {
                snap.live_rings.net_rx.push_back(v);
            }
        }
        for rk in ["1h", "24h", "7d", "30d"] {
            snap.history_by_range
                .entry(rk.to_string())
                .or_insert_with(|| HistoryRangeData {
                    range: rk.to_string(),
                    samples: 24,
                    cpu_series: vec![16.0, 22.0, 31.0, 25.0, 42.0, 28.0, 19.0, 24.0],
                    ram_series: vec![42.0, 44.0, 47.0, 46.0, 50.0, 48.0, 45.0, 46.0],
                    gpu_series: vec![10.0, 28.0, 52.0, 44.0, 61.0, 35.0, 18.0, 32.0],
                    cpu_avg: Some(25.0),
                    cpu_peak: Some(42.0),
                    ram_avg: Some(46.0),
                    ram_peak: Some(50.0),
                    gpu_avg: Some(35.0),
                    gpu_peak: Some(61.0),
                    top_apps: vec![
                        HistoryAppEntry {
                            project: "chrome".to_string(),
                            cpu_core_hours: 1.85,
                            gpu_hours: 0.42,
                            ram_avg_mb: 1400.0,
                            gpu_mem_peak_mb: 420.0,
                            active_hours: 3.5,
                        },
                        HistoryAppEntry {
                            project: "vscode".to_string(),
                            cpu_core_hours: 1.12,
                            gpu_hours: 0.0,
                            ram_avg_mb: 960.0,
                            gpu_mem_peak_mb: 0.0,
                            active_hours: 2.8,
                        },
                    ],
                });
        }
        (snap, is_live)
    }

    fn draw_live_preview(&mut self, ui: &mut egui::Ui) {
        let Some(cfg) = self.state.widgets.get(&self.selected_id).cloned() else {
            return;
        };
        let is_live = self.telemetry.ts > 0.0;
        let cfg_sig = serde_json::to_string(&cfg).unwrap_or_default();
        let cache_key = (self.selected_id.clone(), self.telemetry_gen, cfg_sig);
        let needs_render =
            self.preview_tex.is_none() || self.preview_cache_key.as_ref() != Some(&cache_key);

        // Render the exact Direct2D overlay pixels ONLY when the widget config or
        // telemetry generation actually changed (zero D2D/GL work on hover/scroll!).
        if needs_render {
            let (snap, _) = self.preview_telemetry();
            let (w, h) = crate::widgets::widget_dimensions(&cfg, &snap);
            if let Some(d2d) = self.d2d.as_ref() {
                if let Ok(rgba) = d2d.render_to_rgba(w, h, |r, wf, hf| {
                    crate::widgets::render_widget(r, &cfg, &snap, wf, hf)
                }) {
                    let img = ColorImage::from_rgba_premultiplied([w as usize, h as usize], &rgba);
                    let opts = TextureOptions::NEAREST;
                    match self.preview_tex.as_mut() {
                        Some(tex) => tex.set(img, opts),
                        None => {
                            self.preview_tex =
                                Some(ui.ctx().load_texture("d2d_widget_preview", img, opts));
                        }
                    }
                    self.preview_px = [w as usize, h as usize];
                    self.preview_cache_key = Some(cache_key);
                }
            }
        }

        let w = self.preview_px[0] as i32;
        let h = self.preview_px[1] as i32;

        // Lazily create a single 2x2 repeating checkerboard texture (1 quad instead of 4,800!).
        if self.checker_tex.is_none() {
            let a = Color32::from_rgb(18, 26, 44);
            let b = Color32::from_rgb(24, 34, 56);
            let img = ColorImage {
                size: [2, 2],
                pixels: vec![a, b, b, a],
            };
            let opts = TextureOptions {
                magnification: egui::TextureFilter::Nearest,
                minification: egui::TextureFilter::Nearest,
                wrap_mode: TextureWrapMode::Repeat,
                mipmap_mode: None,
            };
            self.checker_tex = Some(ui.ctx().load_texture("studio_checker_2x2", img, opts));
        }

        Frame::new()
            .fill(Color32::from_rgb(13, 20, 36))
            .stroke(Stroke::new(1.0, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("LIVE PREVIEW  (1:1 Direct2D)")
                            .size(10.5)
                            .strong()
                            .color(TEXT_MUTED),
                    );
                    if is_live {
                        ui.label(RichText::new("● LIVE").size(10.0).strong().color(ACCENT_EMERALD));
                    } else {
                        ui.label(RichText::new("○ SAMPLE").size(10.0).color(TEXT_MUTED));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let orient = match cfg.layout.as_str() {
                            "horizontal" | "compact" => "Horizontal",
                            "expanded" => "Expanded Panel",
                            _ => "Vertical",
                        };
                        ui.label(
                            RichText::new(format!(
                                "{orient}  ·  {w}×{h} px  ·  {}  ·  Opacity {}%",
                                cfg.size.to_uppercase(),
                                cfg.bg_opacity
                            ))
                            .size(11.0)
                            .color(TEXT_MUTED),
                        );
                    });
                });
                ui.add_space(10.0);

                if let Some(tex) = &self.preview_tex {
                    let stage_pad = Vec2::new(16.0, 14.0);
                    let nat_w = self.preview_px[0].max(1) as f32;
                    let nat_h = self.preview_px[1].max(1) as f32;
                    let max_w = (ui.available_width() - stage_pad.x * 2.0 - 4.0).max(80.0);
                    let fit = (max_w / nat_w).min(1.0);
                    let disp = Vec2::new((nat_w * fit).round(), (nat_h * fit).round());

                    let (stage_rect, _) = ui.allocate_exact_size(
                        Vec2::new(disp.x + stage_pad.x * 2.0, disp.y + stage_pad.y * 2.0),
                        Sense::hover(),
                    );
                    let painter = ui.painter();
                    painter.rect_filled(stage_rect, CornerRadius::same(8), Color32::from_rgb(18, 26, 44));
                    if cfg.bg_opacity < 100 {
                        if let Some(checker) = &self.checker_tex {
                            let uv = egui::Rect::from_min_max(
                                egui::pos2(0.0, 0.0),
                                egui::pos2(stage_rect.width() / 20.0, stage_rect.height() / 20.0),
                            );
                            painter.image(checker.id(), stage_rect.shrink(1.0), uv, Color32::WHITE);
                        }
                    }
                    painter.rect_stroke(
                        stage_rect,
                        CornerRadius::same(8),
                        Stroke::new(1.0, Color32::from_rgb(38, 52, 76)),
                        egui::StrokeKind::Inside,
                    );

                    let img_rect = egui::Rect::from_center_size(stage_rect.center(), disp);
                    painter.image(
                        tex.id(),
                        img_rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                } else {
                    ui.label(
                        RichText::new("Direct2D preview unavailable on this display.")
                            .size(12.0)
                            .color(TEXT_MUTED),
                    );
                }
            });
    }

    fn draw_content_tab(&mut self, ui: &mut egui::Ui) -> (bool, bool) {
        let mut immediate = false;
        let mut debounced = false;

        self.draw_live_preview(ui);

        ui.add_space(14.0);

        let interfaces = self.interfaces.clone();
        let Some(cfg) = self.state.widgets.get_mut(&self.selected_id) else {
            return (false, false);
        };

        // Blocks header + "+ Add Block" dropdown
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("Metric Blocks ({})", cfg.blocks.len()))
                    .size(14.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.label(
                RichText::new("Click any block to configure its options")
                    .size(11.5)
                    .color(TEXT_MUTED),
            );

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.menu_button(
                    RichText::new("+ Add Block ▾")
                        .size(12.5)
                        .strong()
                        .color(ACCENT_SKY),
                    |ui| {
                        ui.set_min_width(290.0);
                        for entry in BLOCK_CATALOG {
                            let resp = ui.add(
                                egui::Button::new(
                                    RichText::new(format!("{} — {}", entry.title, entry.desc))
                                        .size(11.5),
                                )
                                .frame(false),
                            );
                            if resp.clicked() {
                                if cfg.blocks.len() < 16 {
                                    cfg.blocks.push(default_block(entry.kind));
                                    cfg.kind = "custom".to_string();
                                    let new_idx = cfg.blocks.len() - 1;
                                    self.expanded_blocks.insert(new_idx);
                                    immediate = true;
                                }
                                ui.close_menu();
                            }
                        }
                    },
                );
            });
        });

        ui.add_space(8.0);

        let mut move_up: Option<usize> = None;
        let mut move_down: Option<usize> = None;
        let mut remove_idx: Option<usize> = None;
        let total = cfg.blocks.len();

        for idx in 0..total {
            let btype = cfg.blocks[idx]
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("cpu")
                .to_string();
            let title = block_title(&btype);
            let summary = block_summary(&cfg.blocks[idx]);
            let is_expanded = self.expanded_blocks.contains(&idx);

            Frame::new()
                .fill(BG_CARD)
                .stroke(Stroke::new(
                    1.0,
                    if is_expanded { ACCENT_SKY } else { BORDER_SUBTLE },
                ))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let arrow = if is_expanded { "▾" } else { "▸" };
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(format!("{arrow}  {title}"))
                                        .size(13.0)
                                        .strong()
                                        .color(TEXT_PRIMARY),
                                )
                                .frame(false),
                            )
                            .clicked()
                        {
                            if is_expanded {
                                self.expanded_blocks.remove(&idx);
                            } else {
                                self.expanded_blocks.insert(idx);
                            }
                        }

                        ui.label(RichText::new(format!("·  {summary}")).size(11.5).color(TEXT_MUTED));

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if total > 1
                                && ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("×").size(14.0).color(ACCENT_DANGER),
                                        )
                                        .frame(false),
                                    )
                                    .on_hover_text("Remove block")
                                    .clicked()
                            {
                                remove_idx = Some(idx);
                            }
                            if idx + 1 < total
                                && ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("▼").size(10.5).color(TEXT_MUTED),
                                        )
                                        .frame(false),
                                    )
                                    .on_hover_text("Move down")
                                    .clicked()
                            {
                                move_down = Some(idx);
                            }
                            if idx > 0
                                && ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("▲").size(10.5).color(TEXT_MUTED),
                                        )
                                        .frame(false),
                                    )
                                    .on_hover_text("Move up")
                                    .clicked()
                            {
                                move_up = Some(idx);
                            }
                        });
                    });

                    if is_expanded {
                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(6.0);
                        let (blk_imm, blk_deb) = Self::draw_block_options(
                            ui,
                            idx,
                            &mut cfg.blocks[idx],
                            &interfaces,
                        );
                        if blk_imm || blk_deb {
                            cfg.kind = "custom".to_string();
                        }
                        immediate |= blk_imm;
                        debounced |= blk_deb;
                    }
                });
            ui.add_space(6.0);
        }

        if let Some(i) = move_up {
            cfg.blocks.swap(i - 1, i);
            cfg.kind = "custom".to_string();
            let was_exp = self.expanded_blocks.remove(&i);
            let prev_exp = self.expanded_blocks.remove(&(i - 1));
            if was_exp {
                self.expanded_blocks.insert(i - 1);
            }
            if prev_exp {
                self.expanded_blocks.insert(i);
            }
            immediate = true;
        } else if let Some(i) = move_down {
            cfg.blocks.swap(i, i + 1);
            cfg.kind = "custom".to_string();
            let was_exp = self.expanded_blocks.remove(&i);
            let next_exp = self.expanded_blocks.remove(&(i + 1));
            if was_exp {
                self.expanded_blocks.insert(i + 1);
            }
            if next_exp {
                self.expanded_blocks.insert(i);
            }
            immediate = true;
        } else if let Some(i) = remove_idx {
            cfg.blocks.remove(i);
            cfg.kind = "custom".to_string();
            let shifted: HashSet<usize> = self
                .expanded_blocks
                .iter()
                .filter_map(|&idx| {
                    if idx == i {
                        None
                    } else if idx > i {
                        Some(idx - 1)
                    } else {
                        Some(idx)
                    }
                })
                .collect();
            self.expanded_blocks = shifted;
            immediate = true;
        }

        (immediate, debounced)
    }

    fn draw_block_options(
        ui: &mut egui::Ui,
        idx: usize,
        blk: &mut serde_json::Value,
        interfaces: &[String],
    ) -> (bool, bool) {
        let mut imm = false;
        let mut deb = false;
        let Some(map) = blk.as_object_mut() else {
            return (false, false);
        };
        let kind = map
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("cpu")
            .to_string();

        let get_bool = |m: &serde_json::Map<String, serde_json::Value>, k: &str, d: bool| {
            m.get(k).and_then(|v| v.as_bool()).unwrap_or(d)
        };
        let get_str = |m: &serde_json::Map<String, serde_json::Value>, k: &str, d: &str| {
            m.get(k)
                .and_then(|v| v.as_str())
                .unwrap_or(d)
                .to_string()
        };
        let get_u64 = |m: &serde_json::Map<String, serde_json::Value>, k: &str, d: u64| {
            m.get(k).and_then(|v| v.as_u64()).unwrap_or(d)
        };

        ui.push_id(idx, |ui| match kind.as_str() {
            "cpu" => {
                let mut mode = get_str(map, "mode", "summary");
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Display Mode:").color(TEXT_MUTED));
                    for (val, lbl) in [
                        ("summary", "Summary"),
                        ("bars", "Per-Core Bars"),
                        ("grid", "Per-Core Grid"),
                    ] {
                        if ui.selectable_label(mode == val, lbl).clicked() {
                            mode = val.to_string();
                            map.insert("mode".into(), serde_json::json!(mode));
                            imm = true;
                        }
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    for (key, lbl, def) in [
                        ("show_freq", "Show Clock (GHz)", true),
                        ("show_threads", "Show Threads", false),
                        ("show_bar", "Show Progress Bar", true),
                    ] {
                        let mut v = get_bool(map, key, def);
                        if ui.checkbox(&mut v, lbl).changed() {
                            map.insert(key.into(), serde_json::json!(v));
                            imm = true;
                        }
                    }
                });
            }
            "ram" => {
                let mut fmt = get_str(map, "format", "gb_pct");
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Format:").color(TEXT_MUTED));
                    for (val, lbl) in [("gb_pct", "GB + %"), ("pct", "% Only"), ("gb", "GB Only")] {
                        if ui.selectable_label(fmt == val, lbl).clicked() {
                            fmt = val.to_string();
                            map.insert("format".into(), serde_json::json!(fmt));
                            imm = true;
                        }
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    for (key, lbl, def) in [
                        ("show_swap", "Show Swap Memory", false),
                        ("show_bar", "Show Progress Bar", true),
                    ] {
                        let mut v = get_bool(map, key, def);
                        if ui.checkbox(&mut v, lbl).changed() {
                            map.insert(key.into(), serde_json::json!(v));
                            imm = true;
                        }
                    }
                });
            }
            "gpu" => {
                let mut target = get_str(map, "target", "all");
                ui.horizontal(|ui| {
                    ui.label(RichText::new("GPU Target:").color(TEXT_MUTED));
                    for (val, lbl) in [
                        ("all", "All GPUs"),
                        ("0", "GPU 0"),
                        ("1", "GPU 1"),
                        ("2", "GPU 2"),
                        ("3", "GPU 3"),
                    ] {
                        if ui.selectable_label(target == val, lbl).clicked() {
                            target = val.to_string();
                            map.insert("target".into(), serde_json::json!(target));
                            imm = true;
                        }
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    for (key, lbl, def) in [
                        ("show_load", "Load %", true),
                        ("show_vram", "VRAM", true),
                        ("show_temp", "Temp (°C)", true),
                        ("show_power", "Power (W)", false),
                        ("show_clocks", "Clocks (MHz)", false),
                        ("show_fan", "Fan %", false),
                        ("show_bars", "Progress Bars", true),
                    ] {
                        let mut v = get_bool(map, key, def);
                        if ui.checkbox(&mut v, lbl).changed() {
                            map.insert(key.into(), serde_json::json!(v));
                            imm = true;
                        }
                    }
                });
            }
            "network" => {
                let mut nic = get_str(map, "interface", "auto");
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Adapter:").color(TEXT_MUTED));
                    egui::ComboBox::from_id_salt("net_nic_combo")
                        .selected_text(match nic.as_str() {
                            "auto" => "Auto (Physical NICs)".to_string(),
                            "all" => "All Non-Loopback".to_string(),
                            other => other.to_string(),
                        })
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(nic == "auto", "Auto (Physical NICs)")
                                .clicked()
                            {
                                nic = "auto".to_string();
                                map.insert("interface".into(), serde_json::json!(nic));
                                imm = true;
                            }
                            if ui
                                .selectable_label(nic == "all", "All Non-Loopback")
                                .clicked()
                            {
                                nic = "all".to_string();
                                map.insert("interface".into(), serde_json::json!(nic));
                                imm = true;
                            }
                            for name in interfaces {
                                if ui.selectable_label(nic == *name, name).clicked() {
                                    nic = name.clone();
                                    map.insert("interface".into(), serde_json::json!(nic));
                                    imm = true;
                                }
                            }
                        });

                    ui.add_space(10.0);
                    ui.label(RichText::new("Unit:").color(TEXT_MUTED));
                    let mut unit = get_str(map, "unit", "bytes");
                    for (val, lbl) in [("bytes", "MB/s"), ("bits", "Mbps")] {
                        if ui.selectable_label(unit == val, lbl).clicked() {
                            unit = val.to_string();
                            map.insert("unit".into(), serde_json::json!(unit));
                            imm = true;
                        }
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    for (key, lbl, def) in [
                        ("show_arrows", "Show ↓/↑ Arrows", true),
                        ("show_totals", "Show Session Totals", false),
                    ] {
                        let mut v = get_bool(map, key, def);
                        if ui.checkbox(&mut v, lbl).changed() {
                            map.insert(key.into(), serde_json::json!(v));
                            imm = true;
                        }
                    }
                });
            }
            "storage" => {
                let mut mode = get_str(map, "mode", "primary");
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Drives:").color(TEXT_MUTED));
                    for (val, lbl) in [("primary", "Primary Drive"), ("all", "All Mounted Drives")] {
                        if ui.selectable_label(mode == val, lbl).clicked() {
                            mode = val.to_string();
                            map.insert("mode".into(), serde_json::json!(mode));
                            imm = true;
                        }
                    }
                });
                if mode == "all" {
                    let mut max_d = get_u64(map, "max_drives", 4).clamp(1, 8) as u32;
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Max Drives:").color(TEXT_MUTED));
                        if ui.add(egui::Slider::new(&mut max_d, 1..=8)).changed() {
                            map.insert("max_drives".into(), serde_json::json!(max_d));
                            deb = true;
                        }
                    });
                }
                ui.horizontal_wrapped(|ui| {
                    for (key, lbl, def) in [
                        ("show_free", "Show Free Space", true),
                        ("show_bars", "Show Usage Bars", true),
                    ] {
                        let mut v = get_bool(map, key, def);
                        if ui.checkbox(&mut v, lbl).changed() {
                            map.insert(key.into(), serde_json::json!(v));
                            imm = true;
                        }
                    }
                });
            }
            "top_processes" => {
                let mut count = get_u64(map, "count", 5).clamp(1, 10) as u32;
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Process Count:").color(TEXT_MUTED));
                    if ui
                        .add(egui::Slider::new(&mut count, 1..=10).suffix(" processes"))
                        .changed()
                    {
                        map.insert("count".into(), serde_json::json!(count));
                        deb = true;
                    }
                });
                let mut sort = get_str(map, "sort_by", "cpu");
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Sort By:").color(TEXT_MUTED));
                    for (val, lbl) in [
                        ("cpu", "CPU %"),
                        ("memory", "RAM Usage"),
                        ("gpu_memory", "GPU VRAM"),
                    ] {
                        if ui.selectable_label(sort == val, lbl).clicked() {
                            sort = val.to_string();
                            map.insert("sort_by".into(), serde_json::json!(sort));
                            imm = true;
                        }
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    for (key, lbl, def) in [
                        ("show_ram", "Show RAM", true),
                        ("show_vram", "Show GPU VRAM", false),
                        ("show_pid", "Show PID", false),
                    ] {
                        let mut v = get_bool(map, key, def);
                        if ui.checkbox(&mut v, lbl).changed() {
                            map.insert(key.into(), serde_json::json!(v));
                            imm = true;
                        }
                    }
                });
            }
            "fps" => {
                ui.horizontal_wrapped(|ui| {
                    for (key, lbl, def) in [
                        ("show_frametime", "Show Frametime (ms)", true),
                        ("show_1pct_low", "Show 1% Low FPS", true),
                    ] {
                        let mut v = get_bool(map, key, def);
                        if ui.checkbox(&mut v, lbl).changed() {
                            map.insert(key.into(), serde_json::json!(v));
                            imm = true;
                        }
                    }
                });
                ui.label(
                    RichText::new(
                        "Anti-cheat-safe Windows ETW capture (requires elevated tray or Performance Log Users group).",
                    )
                    .size(10.5)
                    .color(TEXT_MUTED),
                );
            }
            "sparkline" => {
                let mut metric = get_str(map, "metric", "cpu");
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Metric:").color(TEXT_MUTED));
                    for (val, lbl) in [
                        ("cpu", "CPU"),
                        ("ram", "RAM"),
                        ("gpu", "GPU"),
                        ("network", "Network"),
                        ("all", "All (CPU+RAM+GPU)"),
                    ] {
                        if ui.selectable_label(metric == val, lbl).clicked() {
                            metric = val.to_string();
                            map.insert("metric".into(), serde_json::json!(metric));
                            imm = true;
                        }
                    }
                });
                let mut height = get_str(map, "height", "compact");
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Graph Height:").color(TEXT_MUTED));
                    for (val, lbl) in [("compact", "Compact"), ("tall", "Tall")] {
                        if ui.selectable_label(height == val, lbl).clicked() {
                            height = val.to_string();
                            map.insert("height".into(), serde_json::json!(height));
                            imm = true;
                        }
                    }
                });
            }
            "history_summary" => {
                let mut range = get_str(map, "range", "24h");
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Time Range:").color(TEXT_MUTED));
                    for r in ["1h", "24h", "7d", "30d"] {
                        if ui.selectable_label(range == r, r).clicked() {
                            range = r.to_string();
                            map.insert("range".into(), serde_json::json!(range));
                            imm = true;
                        }
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    for (key, lbl, def) in [
                        ("show_cpu", "CPU Curve", true),
                        ("show_ram", "RAM Curve", true),
                        ("show_gpu", "GPU Curve", true),
                    ] {
                        let mut v = get_bool(map, key, def);
                        if ui.checkbox(&mut v, lbl).changed() {
                            map.insert(key.into(), serde_json::json!(v));
                            imm = true;
                        }
                    }
                });
            }
            "top_apps_history" => {
                let mut range = get_str(map, "range", "24h");
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Time Range:").color(TEXT_MUTED));
                    for r in ["1h", "24h", "7d", "30d"] {
                        if ui.selectable_label(range == r, r).clicked() {
                            range = r.to_string();
                            map.insert("range".into(), serde_json::json!(range));
                            imm = true;
                        }
                    }
                });
                let mut count = get_u64(map, "count", 5).clamp(1, 8) as u32;
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Top Apps Count:").color(TEXT_MUTED));
                    if ui
                        .add(egui::Slider::new(&mut count, 1..=8).suffix(" apps"))
                        .changed()
                    {
                        map.insert("count".into(), serde_json::json!(count));
                        deb = true;
                    }
                });
                let mut bars = get_bool(map, "show_bars", true);
                if ui.checkbox(&mut bars, "Show Usage Bars").changed() {
                    map.insert("show_bars".into(), serde_json::json!(bars));
                    imm = true;
                }
            }
            "system_info" => {
                ui.horizontal_wrapped(|ui| {
                    for (key, lbl, def) in [
                        ("show_hostname", "Show Hostname", true),
                        ("show_uptime", "Show Uptime", true),
                        ("show_battery", "Show Battery", true),
                    ] {
                        let mut v = get_bool(map, key, def);
                        if ui.checkbox(&mut v, lbl).changed() {
                            map.insert(key.into(), serde_json::json!(v));
                            imm = true;
                        }
                    }
                });
            }
            _ => {}
        });

        (imm, deb)
    }

    fn draw_style_tab(&mut self, ui: &mut egui::Ui) -> (bool, bool) {
        let mut imm = false;
        let mut deb = false;
        self.draw_live_preview(ui);
        ui.add_space(12.0);
        let Some(cfg) = self.state.widgets.get_mut(&self.selected_id) else {
            return (false, false);
        };

        // ── Style Presets ─────────────────────────────────────────────────────
        Self::section_card(ui, "Quick Style Presets", |ui| {
            ui.horizontal_wrapped(|ui| {
                for (preset, label) in [
                    (StylePreset::Transparent, "Transparent (Text Only)"),
                    (StylePreset::DarkGlass, "Dark Glass"),
                    (StylePreset::SolidDark, "Solid Dark"),
                    (StylePreset::LightGlass, "Light Glass"),
                    (StylePreset::OledBlack, "OLED Black"),
                ] {
                    let btn = egui::Button::new(RichText::new(label).size(12.0))
                        .fill(BG_CARD_ALT)
                        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                        .corner_radius(CornerRadius::same(7));
                    if ui.add(btn).clicked() {
                        apply_style_preset(cfg, preset);
                        imm = true;
                    }
                }
            });
        });

        ui.add_space(10.0);

        // ── Geometry & Typography ─────────────────────────────────────────────
        Self::section_card(ui, "Size, Transparency & Shape", |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Widget Size:").color(TEXT_MUTED));
                for (val, lbl) in [("small", "Small"), ("medium", "Medium"), ("large", "Large")] {
                    if ui.selectable_label(cfg.size == val, lbl).clicked() {
                        cfg.size = val.to_string();
                        imm = true;
                    }
                }
            });
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                ui.label(RichText::new("Background Opacity:").color(TEXT_MUTED));
                let mut op = cfg.bg_opacity as u32;
                if ui
                    .add(egui::Slider::new(&mut op, 0..=100).suffix("%"))
                    .changed()
                {
                    cfg.bg_opacity = op as u8;
                    deb = true;
                }
                if cfg.bg_opacity == 0 {
                    ui.label(RichText::new("(Text Only)").size(11.0).color(ACCENT_SKY));
                }
            });

            ui.horizontal(|ui| {
                ui.label(RichText::new("Font Scale:").color(TEXT_MUTED));
                let mut pct = (cfg.font_scale * 100.0).round().clamp(70.0, 200.0) as u32;
                if ui
                    .add(egui::Slider::new(&mut pct, 70..=200).suffix("%"))
                    .changed()
                {
                    cfg.font_scale = (pct as f32) / 100.0;
                    deb = true;
                }
            });

            ui.horizontal(|ui| {
                ui.label(RichText::new("Corner Radius:").color(TEXT_MUTED));
                let mut rad = cfg.corner_radius.clamp(0, 24);
                if ui
                    .add(egui::Slider::new(&mut rad, 0..=24).suffix(" px"))
                    .changed()
                {
                    cfg.corner_radius = rad;
                    deb = true;
                }
            });
        });

        ui.add_space(10.0);

        // ── Colors ────────────────────────────────────────────────────────────
        Self::section_card(ui, "Color Palette", |ui| {
            egui::Grid::new("color_grid")
                .num_columns(2)
                .spacing([28.0, 10.0])
                .show(ui, |ui| {
                    let mut color_row = |ui: &mut egui::Ui, label: &str, field: &mut String| {
                        ui.horizontal(|ui| {
                            let mut rgb = hex_to_rgb(field);
                            if ui.color_edit_button_srgb(&mut rgb).changed() {
                                *field = rgb_to_hex(rgb);
                                deb = true;
                            }
                            ui.label(RichText::new(label).size(12.5).color(TEXT_PRIMARY));
                            ui.label(RichText::new(field.as_str()).size(11.0).color(TEXT_MUTED));
                        });
                    };

                    color_row(ui, "Background", &mut cfg.bg_color);
                    color_row(ui, "Primary Text", &mut cfg.text_color);
                    ui.end_row();
                    color_row(ui, "Accent / Highlights", &mut cfg.accent_color);
                    color_row(ui, "Download / Secondary", &mut cfg.download_color);
                    ui.end_row();
                    color_row(ui, "Upload / Positive", &mut cfg.upload_color);
                    ui.end_row();
                });
        });

        (imm, deb)
    }

    fn draw_placement_tab(&mut self, ui: &mut egui::Ui) -> (bool, bool) {
        let mut imm = false;
        let Some(cfg) = self.state.widgets.get_mut(&self.selected_id) else {
            return (false, false);
        };

        Self::section_card(ui, "Desktop & Taskbar Behavior", |ui| {
            if ui
                .checkbox(
                    &mut cfg.pin_above_taskbar,
                    "Pin above Windows Taskbar (allows dragging directly onto the taskbar)",
                )
                .changed()
            {
                imm = true;
            }
            if ui
                .checkbox(&mut cfg.always_on_top, "Always on Top of other windows")
                .changed()
            {
                imm = true;
            }
            if ui
                .checkbox(&mut cfg.locked, "Lock Position (prevent accidental dragging)")
                .changed()
            {
                imm = true;
            }
            if ui
                .checkbox(
                    &mut cfg.click_through,
                    "Click-Through (mouse clicks pass right through the widget)",
                )
                .changed()
            {
                imm = true;
            }
            if ui
                .checkbox(&mut cfg.snap_to_edges, "Snap smoothly to screen & taskbar edges")
                .changed()
            {
                imm = true;
            }
        });

        ui.add_space(10.0);

        Self::section_card(ui, "Refresh Rate & Position", |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Update Interval:").color(TEXT_MUTED));
                for (ms, lbl) in [
                    (250_u32, "0.25s (Fast)"),
                    (500, "0.5s (Balanced)"),
                    (1000, "1.0s (Normal)"),
                    (2000, "2.0s (Low CPU)"),
                ] {
                    if ui.selectable_label(cfg.refresh_ms == ms, lbl).clicked() {
                        cfg.refresh_ms = ms;
                        imm = true;
                    }
                }
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let pos_str = if cfg.x == -1 && cfg.y == -1 {
                    "Auto (Default bottom-right)".to_string()
                } else {
                    format!("X: {} px,  Y: {} px", cfg.x, cfg.y)
                };
                ui.label(RichText::new(format!("Coordinates:  {pos_str}")).color(TEXT_MUTED));
                ui.add_space(12.0);
                if ui
                    .add(
                        egui::Button::new(RichText::new("Reset Position").size(12.0))
                            .fill(BG_CARD_ALT)
                            .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                            .corner_radius(CornerRadius::same(6)),
                    )
                    .clicked()
                {
                    cfg.x = -1;
                    cfg.y = -1;
                    imm = true;
                }
            });
        });

        (imm, false)
    }

    fn draw_new_widget_modal(&mut self, ctx: &egui::Context) {
        if !self.new_modal.open {
            return;
        }
        let mut create_now = false;
        let mut close_now = false;

        egui::Window::new("Create Custom Widget")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .fixed_size([440.0, 340.0])
            .frame(
                Frame::new()
                    .fill(BG_PANEL)
                    .stroke(Stroke::new(1.5, ACCENT_SKY))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::same(18)),
            )
            .show(ctx, |ui| {
                ui.label(RichText::new("Widget Name").size(12.5).color(TEXT_MUTED));
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_modal.name)
                        .desired_width(ui.available_width())
                        .hint_text("e.g. Widget Vertical")
                        .char_limit(48),
                );
                ui.add_space(10.0);

                ui.label(RichText::new("Orientation").size(12.5).color(TEXT_MUTED));
                ui.horizontal(|ui| {
                    for (val, lbl) in [
                        ("vertical", "Vertical Stack"),
                        ("horizontal", "Horizontal Strip"),
                        ("expanded", "Expanded Panel"),
                    ] {
                        if ui
                            .selectable_label(self.new_modal.layout == val, lbl)
                            .clicked()
                        {
                            self.new_modal.layout = val.to_string();
                            self.new_modal.user_picked_layout = true;
                        }
                    }
                });
                ui.add_space(10.0);

                ui.label(
                    RichText::new("Starter Template (fully editable after creation)")
                        .size(12.5)
                        .color(TEXT_MUTED),
                );
                ui.add_space(4.0);
                for tmpl in StarterTemplate::ALL {
                    let selected = self.new_modal.template == *tmpl;
                    if ui
                        .selectable_label(selected, RichText::new(tmpl.title()).size(12.5))
                        .clicked()
                    {
                        self.new_modal.template = *tmpl;
                        if !self.new_modal.user_picked_layout {
                            self.new_modal.layout = tmpl.default_layout().to_string();
                        }
                    }
                }

                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Create Widget")
                                        .size(13.0)
                                        .strong()
                                        .color(BG_WINDOW),
                                )
                                .fill(ACCENT_SKY)
                                .corner_radius(CornerRadius::same(7))
                                .min_size(Vec2::new(124.0, 32.0)),
                            )
                            .clicked()
                        {
                            create_now = true;
                        }
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Cancel").size(12.5))
                                    .fill(BG_CARD_ALT)
                                    .corner_radius(CornerRadius::same(7))
                                    .min_size(Vec2::new(80.0, 32.0)),
                            )
                            .clicked()
                        {
                            close_now = true;
                        }
                    });
                });
            });

        if create_now {
            let name = self.new_modal.name.clone();
            let layout = self.new_modal.layout.clone();
            let blocks = self.new_modal.template.blocks();
            self.new_modal.open = false;
            self.create_custom_widget(&name, &layout, blocks);
        } else if close_now {
            self.new_modal.open = false;
        }
    }

    fn section_card(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
        Frame::new()
            .fill(BG_PANEL)
            .stroke(Stroke::new(1.0, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(title)
                        .size(13.5)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.add_space(6.0);
                body(ui);
            });
    }
}

impl eframe::App for StudioApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        {
            let mut slot = self.ctx_slot.lock().unwrap();
            if slot.is_none() {
                *slot = Some(ctx.clone());
            }
        }

        self.drain_inbox(ctx);

        if let Some(since) = self.dirty_since {
            if since.elapsed() >= Duration::from_millis(140) {
                self.emit_now();
            } else {
                ctx.request_repaint_after(Duration::from_millis(80));
            }
        }

        self.draw_sidebar(ctx);
        self.draw_main_panel(ctx);
        self.draw_new_widget_modal(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.dirty_since.is_some() {
            self.emit_now();
        }
        flush_outbound(Duration::from_millis(400));
    }
}

fn configure_dark_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_PANEL;
    visuals.panel_fill = BG_WINDOW;
    visuals.extreme_bg_color = Color32::from_rgb(8, 13, 25);
    visuals.faint_bg_color = BG_CARD;
    visuals.selection.bg_fill = Color32::from_rgb(14, 116, 144);
    visuals.selection.stroke = Stroke::new(1.0, ACCENT_SKY);
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.inactive.bg_fill = BG_CARD_ALT;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(51, 65, 85);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.active.bg_fill = Color32::from_rgb(14, 116, 144);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    ctx.set_style(style);
}

fn find_favicon_png() -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent().map(Path::to_path_buf);
        for _ in 0..7 {
            if let Some(d) = cur {
                dirs.push(d.clone());
                cur = d.parent().map(Path::to_path_buf);
            } else {
                break;
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd);
    }
    for base in dirs {
        for rel in ["frontend/dist/favicon.png", "frontend/public/favicon.png"] {
            let p = base.join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn decode_png_rgba(path: &Path) -> Option<egui::IconData> {
    let file = std::fs::File::open(path).ok()?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let raw = &buf[..info.buffer_size()];
    let (w, h) = (info.width, info.height);
    if w == 0 || h == 0 {
        return None;
    }

    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for px in raw.chunks_exact(3) {
                out.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for px in raw.chunks_exact(2) {
                out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for &g in raw {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        _ => return None,
    };

    // Downscale large icons (e.g. 512x512) cleanly to 64x64 for crisp taskbar display.
    if w > 64 || h > 64 {
        let tw = 64u32;
        let th = 64u32;
        let mut small = vec![0u8; (tw * th * 4) as usize];
        for ty in 0..th {
            let y0 = (ty * h) / th;
            let y1 = (((ty + 1) * h) / th).max(y0 + 1).min(h);
            for tx in 0..tw {
                let x0 = (tx * w) / tw;
                let x1 = (((tx + 1) * w) / tw).max(x0 + 1).min(w);
                let mut acc = [0u32; 4];
                let mut cnt = 0u32;
                for sy in y0..y1 {
                    for sx in x0..x1 {
                        let idx = ((sy * w + sx) * 4) as usize;
                        acc[0] += rgba[idx] as u32;
                        acc[1] += rgba[idx + 1] as u32;
                        acc[2] += rgba[idx + 2] as u32;
                        acc[3] += rgba[idx + 3] as u32;
                        cnt += 1;
                    }
                }
                let dst = ((ty * tw + tx) * 4) as usize;
                let denom = cnt.max(1);
                small[dst] = (acc[0] / denom) as u8;
                small[dst + 1] = (acc[1] / denom) as u8;
                small[dst + 2] = (acc[2] / denom) as u8;
                small[dst + 3] = (acc[3] / denom) as u8;
            }
        }
        return Some(egui::IconData {
            rgba: small,
            width: tw,
            height: th,
        });
    }

    Some(egui::IconData {
        rgba,
        width: w,
        height: h,
    })
}

fn fallback_dashboard_icon() -> egui::IconData {
    let size = 64usize;
    let mut rgba = vec![0u8; size * size * 4];
    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32) - 31.5;
            let dy = (y as f32) - 31.5;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = (y * size + x) * 4;
            if dist <= 30.0 {
                // Dark slate circle with cyan ring & activity bars.
                let col = if dist >= 25.5 {
                    [56, 189, 248, 255]
                } else if (x >= 16 && x <= 22 && y >= 32 && y <= 46)
                    || (x >= 28 && x <= 35 && y >= 20 && y <= 46)
                    || (x >= 41 && x <= 47 && y >= 26 && y <= 46)
                {
                    if x >= 41 {
                        [52, 211, 153, 255]
                    } else {
                        [56, 189, 248, 255]
                    }
                } else {
                    [15, 23, 42, 255]
                };
                rgba[idx..idx + 4].copy_from_slice(&col);
            }
        }
    }
    egui::IconData {
        rgba,
        width: size as u32,
        height: size as u32,
    }
}

pub fn load_app_icon() -> egui::IconData {
    if let Some(path) = find_favicon_png() {
        if let Some(icon) = decode_png_rgba(&path) {
            return icon;
        }
    }
    fallback_dashboard_icon()
}

pub fn run_studio(focus_widget_id: String) {
    let inbox: Arc<Mutex<VecDeque<InboundMessage>>> = Arc::new(Mutex::new(VecDeque::new()));
    let ctx_slot: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));

    // Background stdin JSON-lines reader feeding the egui app.
    let inbox_bg = Arc::clone(&inbox);
    let ctx_bg = Arc::clone(&ctx_slot);
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(raw) => {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    match serde_json::from_str::<InboundMessage>(trimmed) {
                        Ok(msg) => {
                            let is_quit = matches!(&msg, InboundMessage::Cmd { action, .. } if action == "quit");
                            inbox_bg.lock().unwrap().push_back(msg);
                            if let Some(ctx) = ctx_bg.lock().unwrap().as_ref() {
                                ctx.request_repaint();
                            }
                            if is_quit {
                                break;
                            }
                        }
                        Err(err) => {
                            eprintln!("Studio invalid IPC JSON: {err}");
                        }
                    }
                }
                Err(_) => break,
            }
        }
        // Parent closed stdin -> request clean window close.
        inbox_bg.lock().unwrap().push_back(InboundMessage::Cmd {
            action: "quit".to_string(),
            widget_id: String::new(),
        });
        if let Some(ctx) = ctx_bg.lock().unwrap().as_ref() {
            ctx.request_repaint();
        }
    });

    send_outbound(&OutboundMessage::Ready {
        version: env!("CARGO_PKG_VERSION"),
    });

    let app_icon = Arc::new(load_app_icon());
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Resource Dashboard — Widget Studio")
            .with_icon(app_icon)
            .with_inner_size([1080.0, 720.0])
            .with_min_inner_size([860.0, 560.0]),
        centered: true,
        ..Default::default()
    };

    let _ = eframe::run_native(
        "Resource Dashboard — Widget Studio",
        options,
        Box::new(move |cc| {
            configure_dark_theme(&cc.egui_ctx);
            Ok(Box::new(StudioApp::new(focus_widget_id, inbox, ctx_slot)))
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn studio_slugify_and_hex_helpers() {
        let mut existing = HashSet::new();
        let id1 = slugify_widget_id("Widget Vertical", &existing);
        assert_eq!(id1, "custom_widget_vertical");
        existing.insert(id1);
        let id2 = slugify_widget_id("Widget Vertical", &existing);
        assert_eq!(id2, "custom_widget_vertical_2");

        assert_eq!(hex_to_rgb("#38BDF8"), [0x38, 0xBD, 0xF8]);
        assert_eq!(rgb_to_hex([0x38, 0xBD, 0xF8]), "#38BDF8");
    }

    #[test]
    fn studio_templates_produce_valid_blocks() {
        for tmpl in StarterTemplate::ALL {
            let blks = tmpl.blocks();
            assert!(!blks.is_empty());
            for b in &blks {
                assert!(b.get("type").and_then(|v| v.as_str()).is_some());
            }
        }
    }

    #[test]
    fn studio_loads_valid_app_icon() {
        let icon = load_app_icon();
        assert!(icon.width >= 16 && icon.height >= 16);
        assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
        assert!(
            icon.rgba.chunks_exact(4).any(|px| px[3] > 0),
            "app icon must have visible non-transparent pixels"
        );
    }
}
