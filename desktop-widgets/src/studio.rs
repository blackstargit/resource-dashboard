use crate::format::{format_speed_compact, short_gpu_name};
use crate::protocol::{
    apply_style_preset, default_block, send_outbound, InboundMessage, OutboundMessage, StylePreset,
    TelemetrySnapshot, WidgetConfig, WidgetsState,
};
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Frame, Layout, Margin, RichText, ScrollArea,
    Sense, Stroke, Vec2,
};
use std::collections::{HashSet, VecDeque};
use std::io::BufRead;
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

fn hex_to_color32(hex: &str, alpha_pct: u8) -> Color32 {
    let [r, g, b] = hex_to_rgb(hex);
    let a = ((alpha_pct.min(100) as f32 / 100.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(r, g, b, a)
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
    format!("{base}_new")
}

struct NewWidgetModal {
    open: bool,
    name: String,
    layout: String,
    template: StarterTemplate,
}

impl Default for NewWidgetModal {
    fn default() -> Self {
        Self {
            open: false,
            name: "Widget Vertical".to_string(),
            layout: "vertical".to_string(),
            template: StarterTemplate::VerticalSystemBar,
        }
    }
}

struct StudioApp {
    state: WidgetsState,
    interfaces: Vec<String>,
    telemetry: TelemetrySnapshot,
    selected_id: String,
    active_tab: StudioTab,
    expanded_blocks: HashSet<usize>,
    new_modal: NewWidgetModal,
    inbox: Arc<Mutex<VecDeque<InboundMessage>>>,
    ctx_slot: Arc<Mutex<Option<egui::Context>>>,
    dirty_since: Option<Instant>,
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
                widgets: Default::default(),
            },
            interfaces: Vec::new(),
            telemetry: TelemetrySnapshot::default(),
            selected_id: focus_widget_id,
            active_tab: StudioTab::Content,
            expanded_blocks: HashSet::new(),
            new_modal: NewWidgetModal::default(),
            inbox,
            ctx_slot,
            dirty_since: None,
            status_toast: None,
        }
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.status_toast = Some((msg.into(), Instant::now()));
    }

    fn ensure_valid_selection(&mut self) {
        if !self.selected_id.is_empty() && self.state.widgets.contains_key(&self.selected_id) {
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
    }

    fn emit_now(&mut self) {
        self.dirty_since = None;
        send_outbound(&OutboundMessage::StateChanged { state: &self.state });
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
                InboundMessage::Config { state, interfaces } => {
                    self.state = state;
                    if !interfaces.is_empty() {
                        self.interfaces = interfaces;
                    }
                    self.ensure_valid_selection();
                }
                InboundMessage::Telemetry {
                    ts,
                    network,
                    cpu,
                    ram,
                    gpus,
                    disk,
                    disks,
                    top_processes,
                    system,
                } => {
                    self.telemetry.ts = ts;
                    if network.is_some() {
                        self.telemetry.network = network;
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
                    if system.is_some() {
                        self.telemetry.system = system;
                    }
                    let snap = self.telemetry.clone();
                    self.telemetry.live_rings.push_snapshot(&snap);
                }
                InboundMessage::History(hist) => {
                    if !hist.range.is_empty() {
                        self.telemetry
                            .history_by_range
                            .insert(hist.range.clone(), hist);
                    }
                }
                InboundMessage::Cmd { action, widget_id } => match action.as_str() {
                    "focus" | "open_settings" => {
                        if !widget_id.is_empty() && self.state.widgets.contains_key(&widget_id) {
                            self.selected_id = widget_id;
                            self.expanded_blocks.clear();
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

                        // Quick orientation toggle (promotes to custom composer if needed)
                        let is_h = matches!(cfg.layout.as_str(), "horizontal" | "compact");
                        let is_e = cfg.layout == "expanded";
                        let is_v = !is_h && !is_e;

                        if ui
                            .selectable_label(is_h, RichText::new("Horizontal").size(12.0))
                            .clicked()
                            && !is_h
                        {
                            cfg.layout = "horizontal".to_string();
                            if !matches!(
                                cfg.kind.as_str(),
                                "net_speed" | "cpu_ram_pill" | "gpu_pill" | "fps_badge" | "cpu_cores"
                            ) {
                                cfg.kind = "custom".to_string();
                            }
                            immediate_change = true;
                        }
                        if ui
                            .selectable_label(is_v, RichText::new("Vertical").size(12.0))
                            .clicked()
                            && !is_v
                        {
                            cfg.layout = "vertical".to_string();
                            cfg.kind = "custom".to_string();
                            immediate_change = true;
                        }
                        if ui
                            .selectable_label(is_e, RichText::new("Expanded").size(12.0))
                            .clicked()
                            && !is_e
                        {
                            cfg.layout = "expanded".to_string();
                            if cfg.kind != "system_hud" {
                                cfg.kind = "custom".to_string();
                            }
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
                        if at.elapsed() < Duration::from_secs(3) {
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

    fn draw_live_preview(ui: &mut egui::Ui, cfg: &WidgetConfig, tel: &TelemetrySnapshot) {
        Frame::new()
            .fill(Color32::from_rgb(13, 20, 36))
            .stroke(Stroke::new(1.0, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("LIVE PREVIEW")
                            .size(10.5)
                            .strong()
                            .color(TEXT_MUTED),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let orient = match cfg.layout.as_str() {
                            "horizontal" | "compact" => "Horizontal",
                            "expanded" => "Expanded Panel",
                            _ => "Vertical",
                        };
                        ui.label(
                            RichText::new(format!(
                                "{orient}  ·  {}  ·  Opacity {}%",
                                cfg.size.to_uppercase(),
                                cfg.bg_opacity
                            ))
                            .size(11.0)
                            .color(TEXT_MUTED),
                        );
                    });
                });
                ui.add_space(8.0);

                // Simulated widget surface using real colors, opacity, and radius.
                let bg = if cfg.bg_opacity == 0 {
                    Color32::TRANSPARENT
                } else {
                    hex_to_color32(&cfg.bg_color, cfg.bg_opacity)
                };
                let text_col = hex_to_color32(&cfg.text_color, 100);
                let accent_col = hex_to_color32(&cfg.accent_color, 100);
                let dl_col = hex_to_color32(&cfg.download_color, 100);
                let ul_col = hex_to_color32(&cfg.upload_color, 100);
                let border = if cfg.bg_opacity == 0 {
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(148, 163, 184, 70))
                } else {
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 35))
                };

                let is_horiz = matches!(cfg.layout.as_str(), "horizontal" | "compact");

                Frame::new()
                    .fill(bg)
                    .stroke(border)
                    .corner_radius(CornerRadius::same(cfg.corner_radius.clamp(0, 24) as u8))
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        let blocks: Vec<serde_json::Value> = if cfg.blocks.is_empty() {
                            vec![default_block("cpu")]
                        } else {
                            cfg.blocks.clone()
                        };

                        if is_horiz {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 12.0;
                                for (idx, blk) in blocks.iter().enumerate() {
                                    if idx > 0 {
                                        ui.label(
                                            RichText::new("|")
                                                .size(12.0)
                                                .color(Color32::from_rgba_unmultiplied(
                                                    148, 163, 184, 110,
                                                )),
                                        );
                                    }
                                    Self::draw_preview_block_inline(
                                        ui, blk, tel, text_col, accent_col, dl_col, ul_col,
                                    );
                                }
                            });
                        } else {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 4.0;
                                for blk in &blocks {
                                    Self::draw_preview_block_vertical(
                                        ui, blk, tel, text_col, accent_col, dl_col, ul_col,
                                    );
                                }
                            });
                        }
                    });
            });
    }

    fn draw_preview_block_inline(
        ui: &mut egui::Ui,
        blk: &serde_json::Value,
        tel: &TelemetrySnapshot,
        text_col: Color32,
        accent_col: Color32,
        dl_col: Color32,
        ul_col: Color32,
    ) {
        let kind = blk.get("type").and_then(|v| v.as_str()).unwrap_or("cpu");
        match kind {
            "cpu" => {
                let pct = tel.cpu.as_ref().map(|c| c.percent).unwrap_or(24.0);
                ui.label(RichText::new(format!("CPU {pct:.0}%")).size(12.5).strong().color(accent_col));
            }
            "ram" => {
                let (u, t) = tel
                    .ram
                    .as_ref()
                    .map(|r| (r.used_gb, r.total_gb))
                    .unwrap_or((14.2, 32.0));
                ui.label(RichText::new(format!("RAM {u:.1}/{t:.0}G")).size(12.5).color(text_col));
            }
            "gpu" => {
                let (load, temp) = tel
                    .gpus
                    .as_ref()
                    .and_then(|gs| gs.first())
                    .map(|g| (g.load_percent.unwrap_or(38.0), g.temp_celsius.unwrap_or(56.0)))
                    .unwrap_or((38.0, 56.0));
                ui.label(
                    RichText::new(format!("GPU {load:.0}% {temp:.0}°C"))
                        .size(12.5)
                        .color(accent_col),
                );
            }
            "network" => {
                let unit = blk.get("unit").and_then(|v| v.as_str()).unwrap_or("bytes");
                let (rx, tx) = tel
                    .network
                    .as_ref()
                    .map(|n| (n.rx_bytes_s, n.tx_bytes_s))
                    .unwrap_or((12_400_000.0, 1_850_000.0));
                ui.label(
                    RichText::new(format!("↓{}", format_speed_compact(rx, unit)))
                        .size(12.5)
                        .strong()
                        .color(dl_col),
                );
                ui.label(
                    RichText::new(format!("↑{}", format_speed_compact(tx, unit)))
                        .size(12.5)
                        .strong()
                        .color(ul_col),
                );
            }
            "storage" => {
                let pct = tel.disk.as_ref().map(|d| d.percent).unwrap_or(52.0);
                ui.label(RichText::new(format!("SSD {pct:.0}%")).size(12.5).color(text_col));
            }
            "top_processes" => {
                let top_name = tel
                    .top_processes
                    .as_ref()
                    .and_then(|p| p.first())
                    .map(|p| format!("{} {:.1}%", p.name, p.cpu_percent))
                    .unwrap_or_else(|| "chrome.exe 11.4%".to_string());
                ui.label(RichText::new(format!("TOP {top_name}")).size(12.0).color(text_col));
            }
            "fps" => {
                let fps = tel.fps.as_ref().and_then(|f| f.fps).unwrap_or(144.0);
                ui.label(RichText::new(format!("{fps:.0} FPS")).size(12.5).strong().color(ul_col));
            }
            "sparkline" => {
                let m = blk.get("metric").and_then(|v| v.as_str()).unwrap_or("cpu");
                ui.label(
                    RichText::new(format!("~ {} Graph", m.to_uppercase()))
                        .size(12.0)
                        .color(accent_col),
                );
            }
            "history_summary" => {
                let r = blk.get("range").and_then(|v| v.as_str()).unwrap_or("24h");
                ui.label(RichText::new(format!("HIST {r}")).size(12.0).color(accent_col));
            }
            "top_apps_history" => {
                let r = blk.get("range").and_then(|v| v.as_str()).unwrap_or("24h");
                ui.label(RichText::new(format!("APPS {r}")).size(12.0).color(text_col));
            }
            "system_info" => {
                let host = tel
                    .system
                    .as_ref()
                    .map(|s| s.hostname.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("WORKSTATION");
                ui.label(RichText::new(host).size(12.0).color(text_col));
            }
            _ => {}
        }
    }

    fn draw_preview_block_vertical(
        ui: &mut egui::Ui,
        blk: &serde_json::Value,
        tel: &TelemetrySnapshot,
        text_col: Color32,
        accent_col: Color32,
        dl_col: Color32,
        ul_col: Color32,
    ) {
        let kind = blk.get("type").and_then(|v| v.as_str()).unwrap_or("cpu");
        match kind {
            "cpu" => {
                let pct = tel.cpu.as_ref().map(|c| c.percent).unwrap_or(24.0);
                let ghz = tel
                    .cpu
                    .as_ref()
                    .and_then(|c| c.freq_mhz)
                    .map(|m| format!(" · {:.1} GHz", m / 1000.0))
                    .unwrap_or_else(|| " · 4.2 GHz".to_string());
                let freq = if blk.get("show_freq").and_then(|v| v.as_bool()).unwrap_or(true) {
                    ghz
                } else {
                    String::new()
                };
                ui.label(
                    RichText::new(format!("CPU   {pct:.0}%{freq}"))
                        .size(12.5)
                        .strong()
                        .color(accent_col),
                );
            }
            "ram" => {
                let (u, t, p) = tel
                    .ram
                    .as_ref()
                    .map(|r| (r.used_gb, r.total_gb, r.percent))
                    .unwrap_or((14.2, 32.0, 44.0));
                ui.label(
                    RichText::new(format!("RAM   {u:.1} / {t:.0} GB ({p:.0}%)"))
                        .size(12.5)
                        .color(text_col),
                );
            }
            "gpu" => {
                let gname = tel
                    .gpus
                    .as_ref()
                    .and_then(|gs| gs.first())
                    .map(|g| short_gpu_name(&g.name, 16))
                    .unwrap_or_else(|| "RTX 4070".to_string());
                let load = tel
                    .gpus
                    .as_ref()
                    .and_then(|gs| gs.first())
                    .and_then(|g| g.load_percent)
                    .unwrap_or(38.0);
                let temp = tel
                    .gpus
                    .as_ref()
                    .and_then(|gs| gs.first())
                    .and_then(|g| g.temp_celsius)
                    .unwrap_or(56.0);
                ui.label(
                    RichText::new(format!("GPU   {gname}  {load:.0}%  {temp:.0}°C"))
                        .size(12.5)
                        .color(accent_col),
                );
            }
            "network" => {
                let unit = blk.get("unit").and_then(|v| v.as_str()).unwrap_or("bytes");
                let (rx, tx) = tel
                    .network
                    .as_ref()
                    .map(|n| (n.rx_bytes_s, n.tx_bytes_s))
                    .unwrap_or((12_400_000.0, 1_850_000.0));
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("↓ {}", format_speed_compact(rx, unit)))
                            .size(12.5)
                            .strong()
                            .color(dl_col),
                    );
                    ui.label(
                        RichText::new(format!("↑ {}", format_speed_compact(tx, unit)))
                            .size(12.5)
                            .strong()
                            .color(ul_col),
                    );
                });
            }
            "storage" => {
                let pct = tel.disk.as_ref().map(|d| d.percent).unwrap_or(52.0);
                let free = tel.disk.as_ref().map(|d| d.free_gb).unwrap_or(480.0);
                ui.label(
                    RichText::new(format!("DISK  C: {pct:.0}% used · {free:.0} GB free"))
                        .size(12.0)
                        .color(text_col),
                );
            }
            "top_processes" => {
                let count = blk.get("count").and_then(|v| v.as_u64()).unwrap_or(5) as usize;
                let shown = count.min(3);
                ui.label(
                    RichText::new(format!("TOP PROCESSES (showing {count})"))
                        .size(10.5)
                        .strong()
                        .color(accent_col),
                );
                let samples = [
                    ("chrome.exe", 11.4_f64, 1420.0_f64),
                    ("code.exe", 6.2, 980.0),
                    ("python.exe", 3.1, 210.0),
                ];
                for i in 0..shown {
                    if let Some(p) = tel.top_processes.as_ref().and_then(|v| v.get(i)) {
                        ui.label(
                            RichText::new(format!(
                                "  {}  {:.1}%  {:.0} MB",
                                p.name, p.cpu_percent, p.memory_mb
                            ))
                            .size(11.5)
                            .color(text_col),
                        );
                    } else {
                        let (n, c, m) = samples[i % samples.len()];
                        ui.label(
                            RichText::new(format!("  {n}  {c:.1}%  {m:.0} MB"))
                                .size(11.5)
                                .color(text_col),
                        );
                    }
                }
            }
            "fps" => {
                let fps = tel.fps.as_ref().and_then(|f| f.fps).unwrap_or(144.0);
                ui.label(
                    RichText::new(format!("FPS   {fps:.0} FPS  ·  6.9 ms"))
                        .size(12.5)
                        .strong()
                        .color(ul_col),
                );
            }
            "sparkline" => {
                let m = blk.get("metric").and_then(|v| v.as_str()).unwrap_or("cpu");
                ui.label(
                    RichText::new(format!("LIVE SPARKLINE ({})", m.to_uppercase()))
                        .size(11.5)
                        .color(accent_col),
                );
            }
            "history_summary" => {
                let r = blk.get("range").and_then(|v| v.as_str()).unwrap_or("24h");
                ui.label(
                    RichText::new(format!("HISTORY ({r})  CPU avg 22% · RAM avg 48%"))
                        .size(11.5)
                        .color(accent_col),
                );
            }
            "top_apps_history" => {
                let r = blk.get("range").and_then(|v| v.as_str()).unwrap_or("24h");
                let c = blk.get("count").and_then(|v| v.as_u64()).unwrap_or(5);
                ui.label(
                    RichText::new(format!("TOP APPS ({r}) · {c} rows"))
                        .size(11.5)
                        .color(text_col),
                );
            }
            "system_info" => {
                let host = tel
                    .system
                    .as_ref()
                    .map(|s| s.hostname.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("WORKSTATION");
                ui.label(
                    RichText::new(format!("SYS   {host}  ·  Up 4h 12m"))
                        .size(11.5)
                        .color(text_col),
                );
            }
            _ => {}
        }
    }

    fn draw_content_tab(&mut self, ui: &mut egui::Ui) -> (bool, bool) {
        let mut immediate = false;
        let mut debounced = false;

        if let Some(cfg) = self.state.widgets.get(&self.selected_id) {
            Self::draw_live_preview(ui, cfg, &self.telemetry);
        }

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
            self.expanded_blocks.clear();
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
                let pos_str = if cfg.x < 0 && cfg.y < 0 {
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
                        self.new_modal.layout = tmpl.default_layout().to_string();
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
        send_outbound(&OutboundMessage::SettingsClosed);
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
                    if let Ok(msg) = serde_json::from_str::<InboundMessage>(trimmed) {
                        let is_quit =
                            matches!(&msg, InboundMessage::Cmd { action, .. } if action == "quit");
                        inbox_bg.lock().unwrap().push_back(msg);
                        if let Some(ctx) = ctx_bg.lock().unwrap().as_ref() {
                            ctx.request_repaint();
                        }
                        if is_quit {
                            break;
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

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Resource Dashboard — Widget Studio")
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
}
