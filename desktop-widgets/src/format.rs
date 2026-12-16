/// Format raw bytes/sec into compact human-readable strings for taskbar pills.
///
/// - `unit == "bits"` formats as `bps`, `Kbps`, `Mbps`, `Gbps`.
/// - otherwise formats as `B/s`, `KB/s`, `MB/s`, `GB/s`.
pub fn format_speed(bytes_per_sec: f64, unit: &str) -> String {
    let clamped = if bytes_per_sec.is_finite() && bytes_per_sec > 0.0 {
        bytes_per_sec
    } else {
        0.0
    };

    if unit.eq_ignore_ascii_case("bits") {
        let bits = clamped * 8.0;
        if bits < 1_000.0 {
            format!("{:.0} bps", bits)
        } else if bits < 1_000_000.0 {
            let v = bits / 1_000.0;
            if v < 100.0 {
                format!("{:.1} Kbps", v)
            } else {
                format!("{:.0} Kbps", v)
            }
        } else if bits < 1_000_000_000.0 {
            let v = bits / 1_000_000.0;
            if v < 100.0 {
                format!("{:.1} Mbps", v)
            } else {
                format!("{:.0} Mbps", v)
            }
        } else {
            format!("{:.2} Gbps", bits / 1_000_000_000.0)
        }
    } else if clamped < 1_024.0 {
        format!("{:.0} B/s", clamped)
    } else if clamped < 1_024.0 * 1_024.0 {
        let v = clamped / 1_024.0;
        if v < 100.0 {
            format!("{:.1} KB/s", v)
        } else {
            format!("{:.0} KB/s", v)
        }
    } else if clamped < 1_024.0 * 1_024.0 * 1_024.0 {
        let v = clamped / (1_024.0 * 1_024.0);
        if v < 100.0 {
            format!("{:.1} MB/s", v)
        } else {
            format!("{:.0} MB/s", v)
        }
    } else {
        format!("{:.2} GB/s", clamped / (1_024.0 * 1_024.0 * 1_024.0))
    }
}

/// Compact speed string without spaces for tight horizontal ribbons (`1.2M`, `240K`, `0B`).
pub fn format_speed_compact(bytes_per_sec: f64, unit: &str) -> String {
    let clamped = if bytes_per_sec.is_finite() && bytes_per_sec > 0.0 {
        bytes_per_sec
    } else {
        0.0
    };
    if unit.eq_ignore_ascii_case("bits") {
        let bits = clamped * 8.0;
        if bits < 1_000.0 {
            format!("{:.0}b", bits)
        } else if bits < 1_000_000.0 {
            format!("{:.0}K", bits / 1_000.0)
        } else if bits < 1_000_000_000.0 {
            format!("{:.1}M", bits / 1_000_000.0)
        } else {
            format!("{:.1}G", bits / 1_000_000_000.0)
        }
    } else if clamped < 1_024.0 {
        format!("{:.0}B", clamped)
    } else if clamped < 1_024.0 * 1_024.0 {
        format!("{:.0}K", clamped / 1_024.0)
    } else if clamped < 1_024.0 * 1_024.0 * 1_024.0 {
        format!("{:.1}M", clamped / (1_024.0 * 1_024.0))
    } else {
        format!("{:.1}G", clamped / (1_024.0 * 1_024.0 * 1_024.0))
    }
}

/// Choose accent / amber / red threshold color for a utilization percentage.
pub fn threshold_color<'a>(percent: f64, normal_hex: &'a str) -> &'a str {
    if percent >= 90.0 {
        "#EF4444"
    } else if percent >= 75.0 {
        "#F59E0B"
    } else {
        normal_hex
    }
}

/// Shorten a GPU model name (`NVIDIA GeForce RTX 4070 Laptop GPU` -> `RTX 4070 Laptop`).
pub fn short_gpu_name(name: &str, max_chars: usize) -> String {
    let mut s = name.trim().to_string();
    for prefix in [
        "NVIDIA GeForce ",
        "NVIDIA ",
        "AMD Radeon(TM) ",
        "AMD Radeon ",
        "Intel(R) ",
        "Intel ",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim().to_string();
            break;
        }
    }
    if let Some(rest) = s.strip_suffix(" GPU") {
        s = rest.trim().to_string();
    }
    if s.chars().count() > max_chars && max_chars >= 4 {
        let truncated: String = s.chars().take(max_chars - 1).collect();
        format!("{truncated}…")
    } else {
        s
    }
}

/// Parse `#RRGGBB` into normalized `(r, g, b)` floats in `0.0..=1.0`.
pub fn parse_hex_rgb(hex: &str, fallback: (f32, f32, f32)) -> (f32, f32, f32) {
    let trimmed = hex.trim().trim_start_matches('#');
    if trimmed.len() != 6 {
        return fallback;
    }
    let Ok(r) = u8::from_str_radix(&trimmed[0..2], 16) else {
        return fallback;
    };
    let Ok(g) = u8::from_str_radix(&trimmed[2..4], 16) else {
        return fallback;
    };
    let Ok(b) = u8::from_str_radix(&trimmed[4..6], 16) else {
        return fallback;
    };
    (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)
}

/// Parse `#RRGGBB` into Win32 `COLORREF` (`0x00BBGGRR`).
pub fn hex_to_colorref(hex: &str, fallback: u32) -> u32 {
    let trimmed = hex.trim().trim_start_matches('#');
    if trimmed.len() != 6 {
        return fallback;
    }
    let (Ok(r), Ok(g), Ok(b)) = (
        u8::from_str_radix(&trimmed[0..2], 16),
        u8::from_str_radix(&trimmed[2..4], 16),
        u8::from_str_radix(&trimmed[4..6], 16),
    ) else {
        return fallback;
    };
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

/// Convert Win32 `COLORREF` (`0x00BBGGRR`) to `#RRGGBB`.
pub fn colorref_to_hex(cr: u32) -> String {
    let r = cr & 0xFF;
    let g = (cr >> 8) & 0xFF;
    let b = (cr >> 16) & 0xFF;
    format!("#{:02X}{:02X}{:02X}", r, g, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_formatting_bytes_and_bits() {
        assert_eq!(format_speed(0.0, "bytes"), "0 B/s");
        assert_eq!(format_speed(-50.0, "bytes"), "0 B/s");
        assert_eq!(format_speed(512.0, "bytes"), "512 B/s");
        assert_eq!(format_speed(1536.0, "bytes"), "1.5 KB/s");
        assert_eq!(format_speed(250.0 * 1024.0, "bytes"), "250 KB/s");
        assert_eq!(format_speed(12.5 * 1024.0 * 1024.0, "bytes"), "12.5 MB/s");
        assert_eq!(format_speed(125_000.0, "bits"), "1.0 Mbps");
        assert_eq!(format_speed(12_500_000.0, "bits"), "100 Mbps");
    }

    #[test]
    fn compact_speed_and_gpu_shortening() {
        assert_eq!(format_speed_compact(1_572_864.0, "bytes"), "1.5M");
        assert_eq!(format_speed_compact(125_000.0, "bits"), "1.0M");
        assert_eq!(threshold_color(50.0, "#38BDF8"), "#38BDF8");
        assert_eq!(threshold_color(80.0, "#38BDF8"), "#F59E0B");
        assert_eq!(threshold_color(95.0, "#38BDF8"), "#EF4444");
        assert_eq!(short_gpu_name("NVIDIA GeForce RTX 4070 GPU", 20), "RTX 4070");
    }

    #[test]
    fn hex_and_colorref_roundtrip() {
        let cr = hex_to_colorref("#0F172A", 0);
        assert_eq!(colorref_to_hex(cr), "#0F172A");
        let (r, g, b) = parse_hex_rgb("#FF8000", (0.0, 0.0, 0.0));
        assert!((r - 1.0).abs() < 0.01);
        assert!((g - 0.502).abs() < 0.01);
        assert!(b.abs() < 0.01);
    }
}
