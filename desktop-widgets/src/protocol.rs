use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
pub struct TelemetrySnapshot {
    #[serde(default)]
    pub ts: f64,
    #[serde(default)]
    pub network: Option<NetworkTelemetry>,
    #[serde(default)]
    pub cpu: Option<serde_json::Value>,
    #[serde(default)]
    pub ram: Option<serde_json::Value>,
    #[serde(default)]
    pub gpus: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    pub disk: Option<serde_json::Value>,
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
        cpu: Option<serde_json::Value>,
        #[serde(default)]
        ram: Option<serde_json::Value>,
        #[serde(default)]
        gpus: Option<Vec<serde_json::Value>>,
        #[serde(default)]
        disk: Option<serde_json::Value>,
    },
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
