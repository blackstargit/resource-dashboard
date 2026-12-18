use crate::protocol::FpsTelemetry;

pub fn fps_color<'a>(fps: f64, good_hex: &'a str) -> &'a str {
    if fps < 30.0 {
        "#EF4444"
    } else if fps < 60.0 {
        "#F59E0B"
    } else {
        good_hex
    }
}

pub fn fps_status_color<'a>(fps: Option<&FpsTelemetry>, good_hex: &'a str) -> &'a str {
    match fps {
        Some(f) if f.needs_admin => "#F59E0B",
        Some(f) => f
            .fps
            .map(|v| fps_color(v, good_hex))
            .unwrap_or(good_hex),
        None => good_hex,
    }
}

/// Format live FPS text honoring `show_frametime` and `show_1pct_low` independently.
pub fn format_fps_summary_opts(
    fps: Option<&FpsTelemetry>,
    show_frametime: bool,
    show_1pct_low: bool,
    compact: bool,
) -> String {
    let Some(f) = fps else {
        return "—".to_string();
    };
    if f.needs_admin {
        return "Run as Admin".to_string();
    }
    let Some(val) = f.fps else {
        return "—".to_string();
    };

    let head = if compact {
        format!("{:.0}", val)
    } else {
        format!("{:.0} FPS", val)
    };

    let mut parts = vec![head];
    if show_frametime {
        if let Some(ms) = f.frametime_ms {
            parts.push(if compact {
                format!("{:.1}ms", ms)
            } else {
                format!("{:.1} ms", ms)
            });
        }
    }
    if show_1pct_low {
        if let Some(low) = f.low_1pct {
            parts.push(format!("1% {:.0}", low));
        }
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fps_formatting_and_colors() {
        assert_eq!(fps_color(120.0, "#34D399"), "#34D399");
        assert_eq!(fps_color(45.0, "#34D399"), "#F59E0B");
        assert_eq!(fps_color(20.0, "#34D399"), "#EF4444");

        let f = FpsTelemetry {
            fps: Some(144.0),
            frametime_ms: Some(6.9),
            low_1pct: Some(118.0),
            pid: 100,
            needs_admin: false,
            active: true,
        };
        assert_eq!(format_fps_summary_opts(Some(&f), false, false, false), "144 FPS");
        assert_eq!(format_fps_summary_opts(Some(&f), true, false, false), "144 FPS · 6.9 ms");
        assert_eq!(format_fps_summary_opts(Some(&f), false, true, false), "144 FPS · 1% 118");
        assert_eq!(
            format_fps_summary_opts(Some(&f), true, true, false),
            "144 FPS · 6.9 ms · 1% 118"
        );

        let admin = FpsTelemetry {
            needs_admin: true,
            ..Default::default()
        };
        assert_eq!(format_fps_summary_opts(Some(&admin), true, true, false), "Run as Admin");
        assert_eq!(fps_status_color(Some(&admin), "#34D399"), "#F59E0B");
    }
}
