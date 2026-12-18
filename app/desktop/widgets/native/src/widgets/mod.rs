pub mod composer;
pub mod fps_badge;

use crate::protocol::{TelemetrySnapshot, WidgetConfig};
use crate::renderer::D2DRenderer;
use windows::core::Result;

pub fn widget_dimensions(cfg: &WidgetConfig, telemetry: &TelemetrySnapshot) -> (i32, i32) {
    composer::dimensions(cfg, telemetry)
}

pub fn render_widget(
    renderer: &D2DRenderer,
    cfg: &WidgetConfig,
    telemetry: &TelemetrySnapshot,
    width: f32,
    height: f32,
) -> Result<()> {
    composer::render(renderer, cfg, telemetry, width, height)
}
