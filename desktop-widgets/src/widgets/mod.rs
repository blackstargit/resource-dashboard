pub mod component_badges;
pub mod composer;
pub mod detail_cards;
pub mod fps_badge;
pub mod history_widgets;
pub mod net_speed;
pub mod system_hud;

use crate::protocol::{TelemetrySnapshot, WidgetConfig};
use crate::renderer::D2DRenderer;
use windows::core::Result;

pub fn widget_dimensions(cfg: &WidgetConfig, telemetry: &TelemetrySnapshot) -> (i32, i32) {
    match cfg.kind.as_str() {
        "custom" => composer::dimensions(cfg, telemetry),
        "net_speed" => net_speed::dimensions(cfg),
        "system_hud" => system_hud::dimensions(cfg, telemetry),
        "cpu_ram_pill" => component_badges::cpu_ram_dimensions(cfg),
        "gpu_pill" => component_badges::gpu_pill_dimensions(cfg),
        "multi_gpu_card" => detail_cards::multi_gpu_dimensions(cfg, telemetry),
        "cpu_cores" => detail_cards::cpu_cores_dimensions(cfg, telemetry),
        "storage_drives" => detail_cards::storage_dimensions(cfg, telemetry),
        "top_processes" => detail_cards::top_processes_dimensions(cfg, telemetry),
        "fps_badge" => fps_badge::dimensions(cfg),
        "live_sparkline" => history_widgets::sparkline_dimensions(cfg),
        "history_summary" => history_widgets::history_summary_dimensions(cfg),
        "top_apps_history" => history_widgets::top_apps_history_dimensions(cfg, telemetry),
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
        "custom" => composer::render(renderer, cfg, telemetry, width, height),
        "net_speed" => net_speed::render(renderer, cfg, telemetry, width, height),
        "system_hud" => system_hud::render(renderer, cfg, telemetry, width, height),
        "cpu_ram_pill" => component_badges::render_cpu_ram(renderer, cfg, telemetry, width, height),
        "gpu_pill" => component_badges::render_gpu_pill(renderer, cfg, telemetry, width, height),
        "multi_gpu_card" => detail_cards::render_multi_gpu(renderer, cfg, telemetry, width, height),
        "cpu_cores" => detail_cards::render_cpu_cores(renderer, cfg, telemetry, width, height),
        "storage_drives" => detail_cards::render_storage(renderer, cfg, telemetry, width, height),
        "top_processes" => detail_cards::render_top_processes(renderer, cfg, telemetry, width, height),
        "fps_badge" => fps_badge::render(renderer, cfg, telemetry, width, height),
        "live_sparkline" => history_widgets::render_sparkline(renderer, cfg, telemetry, width, height),
        "history_summary" => history_widgets::render_history_summary(renderer, cfg, telemetry, width, height),
        "top_apps_history" => history_widgets::render_top_apps_history(renderer, cfg, telemetry, width, height),
        _ => Ok(()),
    }
}
