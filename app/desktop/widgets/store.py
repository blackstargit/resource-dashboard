"""
app/desktop/widgets/store.py
============================
Persistent configuration store for desktop widgets (`widgets.json`, schema v2).

Supports both built-in preset widgets and unlimited user-created custom widgets
composed from an ordered list of 11 modular `blocks[]`, each with per-block
detail options (e.g. top-process count 1-10, GPU target, NIC adapter, history
range).

Backwards-compatible: v1 `widgets.json` files are automatically migrated to v2
with their saved positions, colors, opacity, visibility, and options intact.
"""
from __future__ import annotations

from copy import deepcopy
import json
import os
from pathlib import Path
import re
import tempfile
import threading
import time
from typing import Any
import uuid

from app.core import config
from app.core.logging import get_logger

logger = get_logger("desktop.widgets.store")

SCHEMA_VERSION: int = 2
_HEX_COLOR_RE = re.compile(r"^#[0-9A-Fa-f]{6}$")
_SAFE_ID_RE = re.compile(r"[^a-z0-9_-]+")
_VALID_SIZES = frozenset({"small", "medium", "large"})
_VALID_LAYOUTS = frozenset({"horizontal", "vertical", "stacked", "compact", "card", "expanded"})


def _normalize_layout(raw_layout: Any, default: str) -> str:
    s = str(raw_layout or "").strip().lower()
    if s in ("horizontal", "compact"):
        return "horizontal"
    if s in ("vertical", "card", "stacked"):
        return "vertical"
    if s == "expanded":
        return "expanded"
    return default

BLOCK_DEFAULTS: dict[str, dict[str, Any]] = {
    "cpu": {
        "type": "cpu",
        "mode": "summary",      # summary | bars | grid
        "show_freq": True,
        "show_threads": False,
        "show_bar": True,
    },
    "ram": {
        "type": "ram",
        "format": "gb_pct",     # gb_pct | pct | gb
        "show_swap": False,
        "show_bar": True,
    },
    "gpu": {
        "type": "gpu",
        "target": "all",        # all | 0 | 1 | 2 | 3
        "show_load": True,
        "show_vram": True,
        "show_temp": True,
        "show_power": False,
        "show_clocks": False,
        "show_fan": False,
        "show_bars": True,
    },
    "network": {
        "type": "network",
        "interface": "auto",    # auto | all | <NIC name>
        "unit": "bytes",        # bytes | bits
        "show_arrows": True,
        "show_totals": False,
    },
    "storage": {
        "type": "storage",
        "mode": "primary",      # primary | all
        "max_drives": 4,        # 1..8
        "show_free": True,
        "show_bars": True,
    },
    "top_processes": {
        "type": "top_processes",
        "count": 5,             # 1..10
        "sort_by": "cpu",       # cpu | memory | gpu_memory
        "show_ram": True,
        "show_vram": False,
        "show_pid": False,
    },
    "fps": {
        "type": "fps",
        "show_frametime": True,
        "show_1pct_low": True,
    },
    "sparkline": {
        "type": "sparkline",
        "metric": "cpu",        # cpu | ram | gpu | network | all
        "height": "compact",    # compact | tall
    },
    "history_summary": {
        "type": "history_summary",
        "range": "24h",         # 1h | 24h | 7d | 30d
        "show_cpu": True,
        "show_ram": True,
        "show_gpu": True,
    },
    "top_apps_history": {
        "type": "top_apps_history",
        "range": "24h",         # 1h | 24h | 7d | 30d
        "count": 5,             # 1..8
        "show_bars": True,
    },
    "system_info": {
        "type": "system_info",
        "show_uptime": True,
        "show_hostname": True,
        "show_battery": True,
    },
}


def make_block(block_type: str, **overrides: Any) -> dict[str, Any]:
    """Create a validated block dict with defaults for `block_type`."""
    if block_type not in BLOCK_DEFAULTS:
        raise ValueError(f"Unknown block type {block_type!r}")
    blk = deepcopy(BLOCK_DEFAULTS[block_type])
    blk.update(overrides)
    return sanitize_block(blk)


def _clamp_int(val: Any, lo: int, hi: int, default: int) -> int:
    try:
        return max(lo, min(hi, int(val)))
    except (TypeError, ValueError):
        return default


def _clamp_float(val: Any, lo: float, hi: float, default: float) -> float:
    try:
        return round(max(lo, min(hi, float(val))), 2)
    except (TypeError, ValueError):
        return default


def _valid_hex(val: Any, default: str) -> str:
    if isinstance(val, str):
        cleaned = val.strip()
        if _HEX_COLOR_RE.match(cleaned):
            return cleaned.upper()
    return default


def sanitize_block(raw: Any) -> dict[str, Any]:
    """Validate and clamp a single composable metric block."""
    if not isinstance(raw, dict):
        return deepcopy(BLOCK_DEFAULTS["cpu"])
    btype = str(raw.get("type", "")).strip().lower()
    if btype not in BLOCK_DEFAULTS:
        return deepcopy(BLOCK_DEFAULTS["cpu"])
    base = deepcopy(BLOCK_DEFAULTS[btype])

    for k, default_v in base.items():
        if k == "type" or k not in raw:
            continue
        v = raw[k]
        if isinstance(default_v, bool):
            base[k] = bool(v)
        elif isinstance(default_v, int):
            if k == "count":
                hi = 10 if btype == "top_processes" else 8
                base[k] = _clamp_int(v, 1, hi, default_v)
            elif k == "max_drives":
                base[k] = _clamp_int(v, 1, 8, default_v)
            else:
                base[k] = _clamp_int(v, 0, 1000, default_v)
        elif isinstance(default_v, str):
            s = str(v).strip()
            if k == "mode":
                allowed = ("summary", "bars", "grid") if btype == "cpu" else ("primary", "all")
                if s in allowed:
                    base[k] = s
            elif k == "format" and s in ("gb_pct", "pct", "gb"):
                base[k] = s
            elif k == "target" and s in ("all", "0", "1", "2", "3"):
                base[k] = s
            elif k == "unit" and s in ("bytes", "bits"):
                base[k] = s
            elif k == "sort_by" and s in ("cpu", "memory", "gpu_memory"):
                base[k] = s
            elif k == "metric" and s in ("cpu", "ram", "gpu", "network", "all"):
                base[k] = s
            elif k == "height" and s in ("compact", "tall"):
                base[k] = s
            elif k == "range" and s in ("1h", "24h", "7d", "30d"):
                base[k] = s
            elif k == "interface" and s:
                base[k] = s
    return base


def _base_widget(
    widget_id: str,
    kind: str,
    label: str,
    *,
    builtin: bool = True,
    size: str = "medium",
    layout: str = "vertical",
    bg_opacity: int = 84,
    accent_color: str = "#38BDF8",
    upload_color: str = "#34D399",
    corner_radius: int = 10,
    pin_above_taskbar: bool = False,
    refresh_ms: int = 1000,
    options: dict[str, Any] | None = None,
    blocks: list[dict[str, Any]] | None = None,
) -> dict[str, Any]:
    return {
        "widget_id": widget_id,
        "kind": kind,
        "label": label,
        "builtin": builtin,
        "visible": False,
        "x": -1,
        "y": -1,
        "size": size,
        "layout": layout,
        "bg_color": "#0F172A",
        "bg_opacity": bg_opacity,
        "text_color": "#F8FAFC",
        "accent_color": accent_color,
        "upload_color": upload_color,
        "download_color": "#38BDF8",
        "font_scale": 1.0,
        "corner_radius": corner_radius,
        "always_on_top": True,
        "pin_above_taskbar": pin_above_taskbar,
        "locked": False,
        "click_through": False,
        "snap_to_edges": True,
        "refresh_ms": refresh_ms,
        "options": deepcopy(options) if options else {},
        "blocks": deepcopy(blocks) if blocks is not None else [],
    }


DEFAULT_WIDGETS: dict[str, dict[str, Any]] = {
    "net_speed": _base_widget(
        "net_speed",
        "net_speed",
        "Net Speed Pill",
        size="small",
        layout="horizontal",
        bg_opacity=82,
        corner_radius=8,
        pin_above_taskbar=True,
        refresh_ms=500,
        options={"unit": "bytes", "interface": "auto", "show_arrows": True},
        blocks=[make_block("network", interface="auto", unit="bytes", show_arrows=True)],
    ),
    "system_hud": _base_widget(
        "system_hud",
        "system_hud",
        "System Overview HUD",
        size="medium",
        layout="vertical",
        refresh_ms=1000,
        options={
            "show_cpu": True,
            "show_ram": True,
            "show_gpu": True,
            "show_network": True,
            "show_disk": True,
            "show_top_process": True,
            "show_fps": False,
            "show_bars": True,
            "unit": "bytes",
        },
        blocks=[
            make_block("cpu", show_freq=True, show_bar=True),
            make_block("ram", format="gb_pct", show_bar=True),
            make_block("gpu", target="all", show_load=True, show_vram=True, show_temp=True, show_bars=True),
            make_block("network", show_arrows=True),
            make_block("storage", mode="primary", show_free=True, show_bars=True),
            make_block("top_processes", count=1, sort_by="cpu", show_ram=False),
        ],
    ),
    "cpu_ram_pill": _base_widget(
        "cpu_ram_pill",
        "cpu_ram_pill",
        "CPU + RAM Mini Pill",
        size="small",
        layout="horizontal",
        bg_opacity=82,
        upload_color="#A78BFA",
        corner_radius=8,
        pin_above_taskbar=True,
        blocks=[
            make_block("cpu", show_freq=False, show_bar=False),
            make_block("ram", format="pct", show_bar=False),
        ],
    ),
    "gpu_pill": _base_widget(
        "gpu_pill",
        "gpu_pill",
        "GPU Mini Pill",
        size="small",
        layout="horizontal",
        bg_opacity=82,
        accent_color="#34D399",
        upload_color="#F59E0B",
        corner_radius=8,
        pin_above_taskbar=True,
        options={"gpu_index": 0},
        blocks=[make_block("gpu", target="0", show_load=True, show_vram=True, show_temp=True, show_bars=False)],
    ),
    "multi_gpu_card": _base_widget(
        "multi_gpu_card",
        "multi_gpu_card",
        "Multi-GPU Detail Card",
        size="medium",
        layout="vertical",
        accent_color="#34D399",
        upload_color="#F59E0B",
        blocks=[
            make_block(
                "gpu",
                target="all",
                show_load=True,
                show_vram=True,
                show_temp=True,
                show_power=True,
                show_clocks=True,
                show_fan=True,
                show_bars=True,
            )
        ],
    ),
    "cpu_cores": _base_widget(
        "cpu_cores",
        "cpu_cores",
        "CPU Per-Core Bars",
        size="medium",
        layout="vertical",
        blocks=[make_block("cpu", mode="bars", show_freq=True, show_bar=False)],
    ),
    "storage_drives": _base_widget(
        "storage_drives",
        "storage_drives",
        "Storage & Drives Card",
        size="medium",
        layout="vertical",
        refresh_ms=2000,
        blocks=[make_block("storage", mode="all", max_drives=6, show_free=True, show_bars=True)],
    ),
    "top_processes": _base_widget(
        "top_processes",
        "top_processes",
        "Top Processes Monitor",
        size="medium",
        layout="vertical",
        refresh_ms=2000,
        options={"sort_by": "cpu", "max_rows": 5},
        blocks=[make_block("top_processes", count=5, sort_by="cpu", show_ram=True)],
    ),
    "fps_badge": _base_widget(
        "fps_badge",
        "fps_badge",
        "FPS Counter Badge",
        size="medium",
        layout="horizontal",
        bg_opacity=0,
        accent_color="#34D399",
        corner_radius=8,
        pin_above_taskbar=True,
        refresh_ms=500,
        blocks=[make_block("fps", show_frametime=True, show_1pct_low=True)],
    ),
    "live_sparkline": _base_widget(
        "live_sparkline",
        "live_sparkline",
        "Live Sparkline Graph",
        size="medium",
        layout="vertical",
        options={"metric": "cpu"},
        blocks=[make_block("sparkline", metric="cpu", height="compact")],
    ),
    "history_summary": _base_widget(
        "history_summary",
        "history_summary",
        "History Summary Card",
        size="medium",
        layout="vertical",
        refresh_ms=2000,
        options={"range": "24h"},
        blocks=[make_block("history_summary", range="24h")],
    ),
    "top_apps_history": _base_widget(
        "top_apps_history",
        "top_apps_history",
        "Top Apps History Card",
        size="medium",
        layout="vertical",
        refresh_ms=2000,
        options={"range": "24h", "max_rows": 5},
        blocks=[make_block("top_apps_history", range="24h", count=5, show_bars=True)],
    ),
}

# Static baseline topics per legacy built-in widget kind.
WIDGET_TOPICS: dict[str, frozenset[str]] = {
    "net_speed": frozenset({"network"}),
    "cpu_ram_pill": frozenset({"cpu", "ram"}),
    "gpu_pill": frozenset({"gpus"}),
    "multi_gpu_card": frozenset({"gpus"}),
    "cpu_cores": frozenset({"cpu"}),
    "storage_drives": frozenset({"disk", "disks"}),
    "top_processes": frozenset(),
    "fps_badge": frozenset(),
    "history_summary": frozenset(),
    "top_apps_history": frozenset(),
}


def topics_for_block(block: dict[str, Any]) -> frozenset[str]:
    """Return TelemetryHub topics required by a single composable block."""
    btype = str(block.get("type", "")).strip().lower()
    if btype == "cpu":
        return frozenset({"cpu"})
    if btype == "ram":
        return frozenset({"ram"})
    if btype == "gpu":
        return frozenset({"gpus"})
    if btype == "network":
        return frozenset({"network"})
    if btype == "storage":
        return frozenset({"disk", "disks"}) if block.get("mode") == "all" else frozenset({"disk"})
    if btype == "sparkline":
        metric = str(block.get("metric", "cpu")).strip().lower()
        if metric == "ram":
            return frozenset({"ram"})
        if metric == "gpu":
            return frozenset({"gpus"})
        if metric == "network":
            return frozenset({"network"})
        if metric == "all":
            return frozenset({"cpu", "ram", "gpus"})
        return frozenset({"cpu"})
    if btype == "system_info":
        return frozenset({"system"})
    return frozenset()


def topics_for_widget(cfg: dict[str, Any]) -> frozenset[str]:
    """Return the exact TelemetryHub topic names required by a widget config."""
    kind = str(cfg.get("kind") or cfg.get("widget_id") or "")
    if kind == "custom":
        topics: set[str] = set()
        for blk in cfg.get("blocks") or []:
            if isinstance(blk, dict):
                topics.update(topics_for_block(blk))
        return frozenset(topics)

    opts = cfg.get("options") if isinstance(cfg.get("options"), dict) else {}
    if kind == "system_hud":
        topics = set()
        if opts.get("show_cpu", True):
            topics.add("cpu")
        if opts.get("show_ram", True):
            topics.add("ram")
        if opts.get("show_gpu", True):
            topics.add("gpus")
        if opts.get("show_network", True):
            topics.add("network")
        if opts.get("show_disk", True):
            topics.add("disk")
        return frozenset(topics)
    if kind == "live_sparkline":
        metric = str(opts.get("metric", "cpu")).strip().lower()
        if metric == "ram":
            return frozenset({"ram"})
        if metric == "gpu":
            return frozenset({"gpus"})
        if metric == "network":
            return frozenset({"network"})
        if metric == "all":
            return frozenset({"cpu", "ram", "gpus"})
        return frozenset({"cpu"})
    return WIDGET_TOPICS.get(kind, frozenset())


def default_widgets_file() -> Path:
    """Resolve the persistent `widgets.json` path (user data dir in frozen mode, data/ in dev)."""
    if config.IS_FROZEN or os.getenv("RESOURCE_DASHBOARD_DATA_DIR", "").strip():
        return config.DATA_DIR / "widgets.json"
    return config.DATA_DIR / "data" / "widgets.json"


def _slugify_widget_id(label: str, existing: set[str]) -> str:
    slug = _SAFE_ID_RE.sub("_", label.strip().lower()).strip("_")[:24] or "widget"
    base = f"custom_{slug}"
    if base not in existing:
        return base
    for n in range(2, 1000):
        cand = f"{base}_{n}"
        if cand not in existing:
            return cand
    return f"custom_{uuid.uuid4().hex[:8]}"


def _project_options_to_blocks(
    widget_id: str,
    opts: dict[str, Any],
    default_blocks: list[dict[str, Any]],
) -> list[dict[str, Any]]:
    """Project migrated v1 `options` onto canonical v2 `blocks[]` so no user settings are dropped."""
    blocks = deepcopy(default_blocks)
    if widget_id == "net_speed" and blocks:
        blocks[0] = sanitize_block({
            **blocks[0],
            "unit": opts.get("unit", blocks[0].get("unit", "bytes")),
            "interface": opts.get("interface", blocks[0].get("interface", "auto")),
            "show_arrows": opts.get("show_arrows", blocks[0].get("show_arrows", True)),
        })
    elif widget_id == "gpu_pill" and blocks:
        blocks[0] = sanitize_block({
            **blocks[0],
            "target": str(opts.get("gpu_index", 0)),
        })
    elif widget_id == "top_processes" and blocks:
        blocks[0] = sanitize_block({
            **blocks[0],
            "sort_by": opts.get("sort_by", blocks[0].get("sort_by", "cpu")),
            "count": opts.get("max_rows", blocks[0].get("count", 5)),
        })
    elif widget_id == "live_sparkline" and blocks:
        blocks[0] = sanitize_block({
            **blocks[0],
            "metric": opts.get("metric", blocks[0].get("metric", "cpu")),
        })
    elif widget_id == "history_summary" and blocks:
        blocks[0] = sanitize_block({
            **blocks[0],
            "range": opts.get("range", blocks[0].get("range", "24h")),
        })
    elif widget_id == "top_apps_history" and blocks:
        blocks[0] = sanitize_block({
            **blocks[0],
            "range": opts.get("range", blocks[0].get("range", "24h")),
            "count": opts.get("max_rows", blocks[0].get("count", 5)),
        })
    elif widget_id == "system_hud":
        show_bars = bool(opts.get("show_bars", True))
        projected: list[dict[str, Any]] = []
        if opts.get("show_cpu", True):
            projected.append(make_block("cpu", show_freq=True, show_bar=show_bars))
        if opts.get("show_ram", True):
            projected.append(make_block("ram", format="gb_pct", show_bar=show_bars))
        if opts.get("show_gpu", True):
            projected.append(
                make_block("gpu", target="all", show_load=True, show_vram=True, show_temp=True, show_bars=show_bars)
            )
        if opts.get("show_network", True):
            projected.append(make_block("network", unit=opts.get("unit", "bytes"), show_arrows=True))
        if opts.get("show_disk", True):
            projected.append(make_block("storage", mode="primary", show_free=True, show_bars=show_bars))
        if opts.get("show_top_process", True):
            projected.append(make_block("top_processes", count=1, sort_by="cpu", show_ram=False))
        if opts.get("show_fps", False):
            projected.append(make_block("fps"))
        if projected:
            blocks = projected
    return blocks


def _sanitize_widget(widget_id: str, raw: dict[str, Any] | None) -> dict[str, Any]:
    if widget_id in DEFAULT_WIDGETS:
        base = deepcopy(DEFAULT_WIDGETS[widget_id])
    else:
        raw_label = str((raw or {}).get("label") or widget_id).strip()[:48] or "Custom Widget"
        base = _base_widget(
            widget_id,
            "custom",
            raw_label,
            builtin=False,
            size="medium",
            layout="vertical",
            blocks=[make_block("cpu"), make_block("ram")],
        )

    if not isinstance(raw, dict):
        return base

    # Allow built-in widgets to be promoted to `kind="custom"` if the user edits their blocks.
    raw_kind = str(raw.get("kind", base["kind"])).strip().lower()
    if raw_kind == "custom":
        base["kind"] = "custom"

    raw_label = str(raw.get("label", base["label"])).strip()[:48]
    if raw_label:
        base["label"] = raw_label

    base["builtin"] = bool(raw.get("builtin", widget_id in DEFAULT_WIDGETS))
    base["visible"] = bool(raw.get("visible", base["visible"]))
    base["x"] = _clamp_int(raw.get("x", base["x"]), -32768, 32767, base["x"])
    base["y"] = _clamp_int(raw.get("y", base["y"]), -32768, 32767, base["y"])

    size = str(raw.get("size", base["size"])).strip().lower()
    base["size"] = size if size in _VALID_SIZES else base["size"]

    base["layout"] = _normalize_layout(raw.get("layout", base["layout"]), base["layout"])

    base["bg_color"] = _valid_hex(raw.get("bg_color"), base["bg_color"])
    base["bg_opacity"] = _clamp_int(raw.get("bg_opacity", base["bg_opacity"]), 0, 100, base["bg_opacity"])
    base["text_color"] = _valid_hex(raw.get("text_color"), base["text_color"])
    base["accent_color"] = _valid_hex(raw.get("accent_color"), base["accent_color"])
    base["upload_color"] = _valid_hex(raw.get("upload_color"), base["upload_color"])
    base["download_color"] = _valid_hex(raw.get("download_color"), base["download_color"])
    base["font_scale"] = _clamp_float(raw.get("font_scale", base["font_scale"]), 0.7, 2.0, base["font_scale"])
    base["corner_radius"] = _clamp_int(raw.get("corner_radius", base["corner_radius"]), 0, 24, base["corner_radius"])

    for flag in ("always_on_top", "pin_above_taskbar", "locked", "click_through", "snap_to_edges"):
        base[flag] = bool(raw.get(flag, base[flag]))

    base["refresh_ms"] = _clamp_int(raw.get("refresh_ms", base["refresh_ms"]), 250, 5000, base["refresh_ms"])

    raw_opts = raw.get("options")
    if isinstance(raw_opts, dict):
        opts = deepcopy(base["options"])
        for k, default_v in base["options"].items():
            if k not in raw_opts:
                continue
            v = raw_opts[k]
            if isinstance(default_v, bool):
                opts[k] = bool(v)
            elif isinstance(default_v, int):
                if k == "max_rows":
                    opts[k] = _clamp_int(v, 1, 10, default_v)
                elif k == "gpu_index":
                    opts[k] = _clamp_int(v, 0, 15, default_v)
                else:
                    opts[k] = _clamp_int(v, -1000, 100000, default_v)
            elif isinstance(default_v, str):
                s = str(v).strip()
                if k == "unit" and s not in ("bytes", "bits"):
                    continue
                if k == "sort_by" and s not in ("cpu", "memory", "gpu_memory"):
                    continue
                if k == "metric" and s not in ("cpu", "ram", "gpu", "network", "all"):
                    continue
                if k == "range" and s not in ("1h", "24h", "7d", "30d"):
                    continue
                if s:
                    opts[k] = s
            else:
                opts[k] = v
        base["options"] = opts

    raw_blocks = raw.get("blocks")
    if isinstance(raw_blocks, list) and raw_blocks:
        base["blocks"] = [sanitize_block(b) for b in raw_blocks[:16] if isinstance(b, dict)]
    elif widget_id in DEFAULT_WIDGETS:
        # V1 -> V2 migration (or missing blocks): project saved legacy `options` into blocks[].
        base["blocks"] = _project_options_to_blocks(
            widget_id, base["options"], DEFAULT_WIDGETS[widget_id]["blocks"]
        )

    return base


def normalize_state(raw: dict[str, Any] | None) -> dict[str, Any]:
    """Validate and merge raw widget state (built-ins + unlimited custom widgets)."""
    raw_widgets = raw.get("widgets") if isinstance(raw, dict) else None
    raw_rev = raw.get("revision", 0) if isinstance(raw, dict) else 0
    revision = _clamp_int(raw_rev, 0, 10**12, 0)
    widgets: dict[str, dict[str, Any]] = {}

    if not isinstance(raw_widgets, dict) or not raw_widgets:
        for widget_id in DEFAULT_WIDGETS:
            widgets[widget_id] = _sanitize_widget(widget_id, None)
        return {"version": SCHEMA_VERSION, "revision": revision, "widgets": widgets}

    # Preserve built-ins (adding any newly added built-ins from upgrades), then custom widgets.
    for widget_id in DEFAULT_WIDGETS:
        entry = raw_widgets.get(widget_id)
        widgets[widget_id] = _sanitize_widget(widget_id, entry)

    for widget_id, entry in raw_widgets.items():
        if widget_id in widgets or not isinstance(widget_id, str) or not widget_id.strip():
            continue
        if isinstance(entry, dict):
            widgets[widget_id] = _sanitize_widget(widget_id, entry)

    return {"version": SCHEMA_VERSION, "revision": revision, "widgets": widgets}


_PATCHABLE_FIELDS = frozenset({
    "label",
    "visible",
    "x",
    "y",
    "size",
    "layout",
    "bg_color",
    "bg_opacity",
    "text_color",
    "accent_color",
    "upload_color",
    "download_color",
    "font_scale",
    "corner_radius",
    "always_on_top",
    "pin_above_taskbar",
    "locked",
    "click_through",
    "snap_to_edges",
    "refresh_ms",
    "options",
    "blocks",
})


class WidgetConfigStore:
    """Thread-safe persistent store for built-in and custom desktop widgets."""

    def __init__(self, path: Path | None = None) -> None:
        self.path: Path = path if path is not None else default_widgets_file()
        self._lock = threading.RLock()
        self._state: dict[str, Any] = self._load_unlocked()

    def _load_unlocked(self) -> dict[str, Any]:
        if not self.path.is_file():
            return normalize_state(None)
        try:
            data = json.loads(self.path.read_text(encoding="utf-8"))
            return normalize_state(data)
        except Exception as exc:
            logger.warning("Failed reading %s (%s); using widget defaults.", self.path, exc)
            return normalize_state(None)

    def _bump_revision_unlocked(self) -> int:
        rev = int(self._state.get("revision", 0)) + 1
        self._state["revision"] = rev
        return rev

    def _save_unlocked(self) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        payload = json.dumps(self._state, indent=2) + "\n"
        fd, tmp_name = tempfile.mkstemp(prefix=".widgets.", suffix=".tmp", dir=str(self.path.parent))
        try:
            with os.fdopen(fd, "w", encoding="utf-8", newline="\n") as fh:
                fh.write(payload)
            last_exc: PermissionError | None = None
            for attempt in range(5):
                try:
                    os.replace(tmp_name, self.path)
                    last_exc = None
                    break
                except PermissionError as exc:
                    last_exc = exc
                    time.sleep(0.02 * (attempt + 1))
            if last_exc is not None:
                raise last_exc
        except BaseException:
            try:
                os.unlink(tmp_name)
            except OSError:
                pass
            raise

    def snapshot(self) -> dict[str, Any]:
        with self._lock:
            return deepcopy(self._state)

    def get_widget(self, widget_id: str) -> dict[str, Any] | None:
        with self._lock:
            item = self._state["widgets"].get(widget_id)
            return deepcopy(item) if item is not None else None

    def replace_state(self, raw_state: dict[str, Any]) -> dict[str, Any]:
        with self._lock:
            prev_rev = int(self._state.get("revision", 0))
            next_state = normalize_state(raw_state)
            next_state["revision"] = max(prev_rev, int(next_state.get("revision", 0))) + 1
            self._state = next_state
            self._save_unlocked()
            return deepcopy(self._state)

    def move_widget(self, widget_id: str, x: int, y: int) -> dict[str, Any] | None:
        """Update ONLY `(x, y)` coordinates for `widget_id` without touching blocks or style."""
        with self._lock:
            item = self._state["widgets"].get(widget_id)
            if item is None:
                return None
            nx = _clamp_int(x, -32768, 32767, item["x"])
            ny = _clamp_int(y, -32768, 32767, item["y"])
            if item["x"] == nx and item["y"] == ny:
                return deepcopy(item)
            item["x"] = nx
            item["y"] = ny
            self._bump_revision_unlocked()
            self._save_unlocked()
            return deepcopy(item)

    def patch_widget(self, widget_id: str, patch: dict[str, Any]) -> dict[str, Any] | None:
        """Apply a whitelisted field-level patch to `widget_id` without clobbering other widgets."""
        if not isinstance(patch, dict):
            return None
        filtered = {k: v for k, v in patch.items() if k in _PATCHABLE_FIELDS}
        if not filtered:
            return self.get_widget(widget_id)
        with self._lock:
            if widget_id not in self._state["widgets"]:
                return None
            current = deepcopy(self._state["widgets"][widget_id])
            current.update(filtered)
            self._state["widgets"][widget_id] = _sanitize_widget(widget_id, current)
            self._bump_revision_unlocked()
            self._save_unlocked()
            return deepcopy(self._state["widgets"][widget_id])

    def create_widget(
        self,
        label: str,
        *,
        layout: str = "vertical",
        blocks: list[dict[str, Any]] | None = None,
        visible: bool = True,
        **extra: Any,
    ) -> dict[str, Any]:
        with self._lock:
            wid = _slugify_widget_id(label, set(self._state["widgets"].keys()))
            raw: dict[str, Any] = {
                "widget_id": wid,
                "kind": "custom",
                "label": label.strip() or "Custom Widget",
                "builtin": False,
                "visible": visible,
                "layout": layout,
                "blocks": blocks if blocks is not None else [make_block("cpu"), make_block("ram")],
                **extra,
            }
            item = _sanitize_widget(wid, raw)
            self._state["widgets"][wid] = item
            self._bump_revision_unlocked()
            self._save_unlocked()
            return deepcopy(item)

    def duplicate_widget(
        self,
        source_id: str,
        *,
        new_label: str | None = None,
        new_layout: str | None = None,
    ) -> dict[str, Any]:
        with self._lock:
            src = self._state["widgets"].get(source_id)
            if src is None:
                raise KeyError(f"Unknown widget {source_id!r}")
            cloned = deepcopy(src)
            label = (new_label or f"{src['label']} Copy").strip()
            wid = _slugify_widget_id(label, set(self._state["widgets"].keys()))
            cloned["widget_id"] = wid
            cloned["kind"] = "custom"
            cloned["builtin"] = False
            cloned["label"] = label
            cloned["x"] = -1
            cloned["y"] = -1
            if new_layout:
                cloned["layout"] = new_layout
            item = _sanitize_widget(wid, cloned)
            self._state["widgets"][wid] = item
            self._bump_revision_unlocked()
            self._save_unlocked()
            return deepcopy(item)

    def delete_widget(self, widget_id: str) -> bool:
        with self._lock:
            item = self._state["widgets"].get(widget_id)
            if item is None or item.get("builtin"):
                return False
            del self._state["widgets"][widget_id]
            self._bump_revision_unlocked()
            self._save_unlocked()
            return True

    def update_widget(self, widget_id: str, **fields: Any) -> dict[str, Any]:
        with self._lock:
            if widget_id not in self._state["widgets"]:
                raise KeyError(f"Unknown widget {widget_id!r}")
            current = deepcopy(self._state["widgets"][widget_id])
            current.update(fields)
            self._state["widgets"][widget_id] = _sanitize_widget(widget_id, current)
            self._bump_revision_unlocked()
            self._save_unlocked()
            return deepcopy(self._state["widgets"][widget_id])

    def hide_all(self) -> dict[str, Any]:
        with self._lock:
            for wid in self._state["widgets"]:
                self._state["widgets"][wid]["visible"] = False
            self._bump_revision_unlocked()
            self._save_unlocked()
            return deepcopy(self._state)

    def reset_positions(self) -> dict[str, Any]:
        with self._lock:
            for wid in self._state["widgets"]:
                self._state["widgets"][wid]["x"] = -1
                self._state["widgets"][wid]["y"] = -1
            self._bump_revision_unlocked()
            self._save_unlocked()
            return deepcopy(self._state)
