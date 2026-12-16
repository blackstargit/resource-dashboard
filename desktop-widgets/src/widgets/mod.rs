pub mod net_speed;
pub mod system_hud;

use crate::protocol::{TelemetrySnapshot, WidgetConfig};
use crate::renderer::D2DRenderer;
use windows::core::Result;

pub fn widget_dimensions(cfg: &WidgetConfig, telemetry: &TelemetrySnapshot) -> (i32, i32) {
    match cfg.kind.as_str() {
        "net_speed" => net_speed::dimensions(cfg),
        "system_hud" => system_hud::dimensions(cfg, telemetry),
        _ => (180, 36),
    }
}

pub fn render_widget(
    renderer: &D2DRenderer,
    cfg: &WidgetConfig,
    telemetry: &TelemetrySnapshot,
    width: f32,
    height: f32,
) -> Result<()> {
    match cfg.kind.as_str() {
        "net_speed" => net_speed::render(renderer, cfg, telemetry, width, height),
        "system_hud" => system_hud::render(renderer, cfg, telemetry, width, height),
        _ => Ok(()),
    }
}
