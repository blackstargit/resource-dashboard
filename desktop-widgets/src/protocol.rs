use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WidgetsState {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub widgets: BTreeMap<String, WidgetConfig>,
}

fn default_version() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WidgetConfig {
    pub widget_id: String,
    pub kind: String,
    pub label: String,
    #[serde(default)]
    pub builtin: bool,
    #[serde(default)]
    pub visible: bool,
    #[serde(default = "default_coord")]
    pub x: i32,
    #[serde(default = "default_coord")]
    pub y: i32,
    #[serde(default = "default_size")]
    pub size: String,
    #[serde(default = "default_layout")]
    pub layout: String,
    #[serde(default = "default_bg_color")]
    pub bg_color: String,
    #[serde(default = "default_bg_opacity")]
    pub bg_opacity: u8,
    #[serde(default = "default_text_color")]
    pub text_color: String,
    #[serde(default = "default_accent_color")]
    pub accent_color: String,
    #[serde(default = "default_upload_color")]
    pub upload_color: String,
    #[serde(default = "default_download_color")]
    pub download_color: String,
    #[serde(default = "default_font_scale")]
    pub font_scale: f32,
    #[serde(default = "default_corner_radius")]
    pub corner_radius: i32,
    #[serde(default = "default_true")]
    pub always_on_top: bool,
    #[serde(default = "default_true")]
    pub pin_above_taskbar: bool,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub click_through: bool,
    #[serde(default = "default_true")]
    pub snap_to_edges: bool,
    #[serde(default = "default_refresh_ms")]
    pub refresh_ms: u32,
    #[serde(default)]
    pub options: serde_json::Value,
    #[serde(default)]
    pub blocks: Vec<serde_json::Value>,
}

fn default_coord() -> i32 {
    -1
}
fn default_size() -> String {
    "small".to_string()
}
fn default_layout() -> String {
    "horizontal".to_string()
}
fn default_bg_color() -> String {
    "#0F172A".to_string()
}
fn default_bg_opacity() -> u8 {
    82
}
fn default_text_color() -> String {
    "#F8FAFC".to_string()
}
fn default_accent_color() -> String {
    "#38BDF8".to_string()
}
fn default_upload_color() -> String {
    "#34D399".to_string()
}
fn default_download_color() -> String {
    "#38BDF8".to_string()
}
fn default_font_scale() -> f32 {
    1.0
}
fn default_corner_radius() -> i32 {
    8
}
fn default_true() -> bool {
    true
}
fn default_refresh_ms() -> u32 {
    500
}

impl WidgetConfig {
    pub fn opt_str(&self, key: &str, default: &str) -> String {
        self.options
            .get(key)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| default.to_string())
    }

    pub fn opt_bool(&self, key: &str, default: bool) -> bool {
        self.options
            .get(key)
            .and_then(|v| v.as_bool())
            .unwrap_or(default)
    }

    pub fn set_opt(&mut self, key: &str, value: serde_json::Value) {
        if !self.options.is_object() {
            self.options = serde_json::json!({});
        }
        if let Some(map) = self.options.as_object_mut() {
            map.insert(key.to_string(), value);
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[allow(dead_code)]
pub struct NetworkTelemetry {
    #[serde(default)]
    pub rx_bytes_s: f64,
    #[serde(default)]
    pub tx_bytes_s: f64,
    #[serde(default)]
    pub rx_total_gb: f64,
    #[serde(default)]
    pub tx_total_gb: f64,
    #[serde(default)]
    pub interface: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[allow(dead_code)]
pub struct CpuTelemetry {
    #[serde(default)]
    pub percent: f64,
    #[serde(default)]
    pub count: Option<u32>,
    #[serde(default)]
    pub freq_mhz: Option<f64>,
    #[serde(default)]
    pub temp_celsius: Option<f64>,
    #[serde(default)]
    pub per_core_percent: Vec<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[allow(dead_code)]
pub struct RamTelemetry {
    #[serde(default)]
    pub total_gb: f64,
    #[serde(default)]
    pub used_gb: f64,
    #[serde(default)]
    pub percent: f64,
    #[serde(default)]
    pub swap_used_gb: f64,
    #[serde(default)]
    pub swap_total_gb: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[allow(dead_code)]
pub struct GpuTelemetry {
    #[serde(default)]
    pub gpu_id: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub load_percent: Option<f64>,
    #[serde(default)]
    pub memory_used_gb: Option<f64>,
    #[serde(default)]
    pub memory_total_gb: Option<f64>,
    #[serde(default)]
    pub memory_percent: Option<f64>,
    #[serde(default)]
    pub temp_celsius: Option<f64>,
    #[serde(default)]
    pub power_w: Option<f64>,
    #[serde(default)]
    pub power_limit_w: Option<f64>,
    #[serde(default)]
    pub clock_sm_mhz: Option<u32>,
    #[serde(default)]
    pub clock_mem_mhz: Option<u32>,
    #[serde(default)]
    pub fan_percent: Option<u32>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[allow(dead_code)]
pub struct DiskTelemetry {
    #[serde(default)]
    pub total_gb: f64,
    #[serde(default)]
    pub used_gb: f64,
    #[serde(default)]
    pub free_gb: f64,
    #[serde(default)]
    pub percent: f64,
    #[serde(default)]
    pub read_mb: Option<f64>,
    #[serde(default)]
    pub write_mb: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[allow(dead_code)]
pub struct DriveEntry {
    #[serde(default)]
    pub mount: String,
    #[serde(default)]
    pub device: String,
    #[serde(default)]
    pub fstype: String,
    #[serde(default)]
    pub total_gb: f64,
    #[serde(default)]
    pub used_gb: f64,
    #[serde(default)]
    pub free_gb: f64,
    #[serde(default)]
    pub percent: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[allow(dead_code)]
pub struct ProcessEntry {
    #[serde(default)]
    pub pid: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub cpu_percent: f64,
    #[serde(default)]
    pub memory_mb: f64,
    #[serde(default)]
    pub gpu_memory_mb: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[allow(dead_code)]
pub struct SystemTelemetry {
    #[serde(default)]
    pub hostname: String,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub uptime_seconds: u64,
    #[serde(default)]
    pub battery_percent: Option<f64>,
    #[serde(default)]
    pub battery_plugged: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[allow(dead_code)]
pub struct FpsTelemetry {
    #[serde(default)]
    pub fps: Option<f64>,
    #[serde(default)]
    pub frametime_ms: Option<f64>,
    #[serde(default)]
    pub low_1pct: Option<f64>,
    #[serde(default)]
    pub pid: u32,
    #[serde(default)]
    pub needs_admin: bool,
    #[serde(default)]
    pub active: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[allow(dead_code)]
pub struct HistoryAppEntry {
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub cpu_core_hours: f64,
    #[serde(default)]
    pub gpu_hours: f64,
    #[serde(default)]
    pub ram_avg_mb: f64,
    #[serde(default)]
    pub gpu_mem_peak_mb: f64,
    #[serde(default)]
    pub active_hours: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[allow(dead_code)]
pub struct HistoryRangeData {
    #[serde(default)]
    pub range: String,
    #[serde(default)]
    pub samples: usize,
    #[serde(default)]
    pub cpu_series: Vec<f64>,
    #[serde(default)]
    pub ram_series: Vec<f64>,
    #[serde(default)]
    pub gpu_series: Vec<f64>,
    #[serde(default)]
    pub cpu_avg: Option<f64>,
    #[serde(default)]
    pub cpu_peak: Option<f64>,
    #[serde(default)]
    pub ram_avg: Option<f64>,
    #[serde(default)]
    pub ram_peak: Option<f64>,
    #[serde(default)]
    pub gpu_avg: Option<f64>,
    #[serde(default)]
    pub gpu_peak: Option<f64>,
    #[serde(default)]
    pub top_apps: Vec<HistoryAppEntry>,
}

const LIVE_RING_CAP: usize = 60;

#[derive(Debug, Clone, Default)]
pub struct LiveRingBuffers {
    pub cpu: VecDeque<f64>,
    pub ram: VecDeque<f64>,
    pub gpu: VecDeque<f64>,
    pub net_rx: VecDeque<f64>,
    pub net_tx: VecDeque<f64>,
}

impl LiveRingBuffers {
    fn push(buf: &mut VecDeque<f64>, val: f64) {
        if !val.is_finite() {
            return;
        }
        if buf.len() >= LIVE_RING_CAP {
            buf.pop_front();
        }
        buf.push_back(val);
    }

    pub fn push_snapshot(&mut self, snap: &TelemetrySnapshot) {
        if let Some(c) = snap.cpu.as_ref() {
            Self::push(&mut self.cpu, c.percent);
        }
        if let Some(r) = snap.ram.as_ref() {
            Self::push(&mut self.ram, r.percent);
        }
        if let Some(gpus) = snap.gpus.as_ref() {
            let loads: Vec<f64> = gpus
                .iter()
                .filter(|g| g.error.is_none())
                .filter_map(|g| g.load_percent)
                .collect();
            if !loads.is_empty() {
                let max_load = loads.into_iter().fold(0.0_f64, f64::max);
                Self::push(&mut self.gpu, max_load);
            }
        }
        if let Some(n) = snap.network.as_ref() {
            Self::push(&mut self.net_rx, n.rx_bytes_s);
            Self::push(&mut self.net_tx, n.tx_bytes_s);
        }
    }
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct TelemetrySnapshot {
    pub ts: f64,
    pub network: Option<NetworkTelemetry>,
    pub cpu: Option<CpuTelemetry>,
    pub ram: Option<RamTelemetry>,
    pub gpus: Option<Vec<GpuTelemetry>>,
    pub disk: Option<DiskTelemetry>,
    pub disks: Option<Vec<DriveEntry>>,
    pub top_processes: Option<Vec<ProcessEntry>>,
    pub system: Option<SystemTelemetry>,
    pub fps: Option<FpsTelemetry>,
    pub live_rings: LiveRingBuffers,
    pub history_by_range: HashMap<String, HistoryRangeData>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InboundMessage {
    Config {
        state: WidgetsState,
        #[serde(default)]
        interfaces: Vec<String>,
    },
    Telemetry {
        #[serde(default)]
        ts: f64,
        #[serde(default)]
        network: Option<NetworkTelemetry>,
        #[serde(default)]
        cpu: Option<CpuTelemetry>,
        #[serde(default)]
        ram: Option<RamTelemetry>,
        #[serde(default)]
        gpus: Option<Vec<GpuTelemetry>>,
        #[serde(default)]
        disk: Option<DiskTelemetry>,
        #[serde(default)]
        disks: Option<Vec<DriveEntry>>,
        #[serde(default)]
        top_processes: Option<Vec<ProcessEntry>>,
        #[serde(default)]
        system: Option<SystemTelemetry>,
    },
    History(HistoryRangeData),
    Cmd {
        action: String,
        #[serde(default)]
        widget_id: String,
    },
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OutboundMessage<'a> {
    Ready { version: &'a str },
    StateChanged { state: &'a WidgetsState },
    SettingsClosed,
    Action { action: &'a str },
}

pub fn send_outbound(msg: &OutboundMessage<'_>) {
    if let Ok(line) = serde_json::to_string(msg) {
        use std::io::Write;
        let stdout = std::io::stdout();
        let mut lock = stdout.lock();
        let _ = writeln!(lock, "{line}");
        let _ = lock.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_inbound_config_and_telemetry() {
        let raw_cfg = r#"{"type":"config","state":{"version":1,"widgets":{"net_speed":{"widget_id":"net_speed","kind":"net_speed","label":"Net Speed Pill","visible":true,"bg_opacity":0,"options":{"unit":"bits","interface":"Ethernet"}}}},"interfaces":["Ethernet","Wi-Fi"]}"#;
        let parsed: InboundMessage = serde_json::from_str(raw_cfg).expect("parse config");
        match parsed {
            InboundMessage::Config { state, interfaces } => {
                assert_eq!(interfaces.len(), 2);
                let w = state.widgets.get("net_speed").expect("net_speed");
                assert!(w.visible);
                assert_eq!(w.bg_opacity, 0);
                assert_eq!(w.opt_str("unit", "bytes"), "bits");
                assert_eq!(w.opt_str("interface", "auto"), "Ethernet");
            }
            _ => panic!("expected Config"),
        }

        let raw_tel = r#"{"type":"telemetry","ts":123.4,"network":{"rx_bytes_s":2048,"tx_bytes_s":1024}}"#;
        let parsed_tel: InboundMessage = serde_json::from_str(raw_tel).expect("parse telemetry");
        match parsed_tel {
            InboundMessage::Telemetry { network, .. } => {
                let net = network.expect("network");
                assert_eq!(net.rx_bytes_s, 2048.0);
                assert_eq!(net.tx_bytes_s, 1024.0);
            }
            _ => panic!("expected Telemetry"),
        }
    }
}
