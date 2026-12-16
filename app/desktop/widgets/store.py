"""
app/desktop/widgets/store.py
============================
Persistent configuration store for desktop widgets (`widgets.json`).

Stores per-widget visibility, screen coordinates, size/layout, appearance
(background color, 0-100% opacity including transparent text-only mode, text &
accent colors, font scale, corner radius), behavior flags (pin above taskbar,
always on top, lock position, click-through, edge snapping), and widget-specific
options.

Forward-compatible: missing widgets or newly introduced keys are backfilled from
`DEFAULT_WIDGETS` on load, and writes are atomic (`mkstemp` + `os.replace`).
"""
from __future__ import annotations

from copy import deepcopy
import json
import os
from pathlib import Path
import re
import tempfile
import threading
from typing import Any

from app.core import config
from app.core.logging import get_logger

logger = get_logger("desktop.widgets.store")

SCHEMA_VERSION: int = 1
_HEX_COLOR_RE = re.compile(r"^#[0-9A-Fa-f]{6}$")
_VALID_SIZES = frozenset({"small", "medium", "large"})
_VALID_LAYOUTS = frozenset({"horizontal", "stacked", "compact", "card", "expanded"})

DEFAULT_WIDGETS: dict[str, dict[str, Any]] = {
    "net_speed": {
        "widget_id": "net_speed",
        "kind": "net_speed",
        "label": "Net Speed Pill",
        "visible": False,
        "x": -1,
        "y": -1,
        "size": "small",
        "layout": "horizontal",
        "bg_color": "#0F172A",
        "bg_opacity": 82,
        "text_color": "#F8FAFC",
        "accent_color": "#38BDF8",
        "upload_color": "#34D399",
        "download_color": "#38BDF8",
        "font_scale": 1.0,
        "corner_radius": 8,
        "always_on_top": True,
        "pin_above_taskbar": True,
        "locked": False,
        "click_through": False,
        "snap_to_edges": True,
        "refresh_ms": 500,
        "options": {
            "unit": "bytes",
            "interface": "auto",
            "show_arrows": True,
        },
    },
    "system_hud": {
        "widget_id": "system_hud",
        "kind": "system_hud",
        "label": "System Overview HUD",
        "visible": False,
        "x": -1,
        "y": -1,
        "size": "medium",
        "layout": "card",
        "bg_color": "#0F172A",
        "bg_opacity": 84,
        "text_color": "#F8FAFC",
        "accent_color": "#38BDF8",
        "upload_color": "#34D399",
        "download_color": "#38BDF8",
        "font_scale": 1.0,
        "corner_radius": 10,
        "always_on_top": True,
        "pin_above_taskbar": False,
        "locked": False,
        "click_through": False,
        "snap_to_edges": True,
        "refresh_ms": 1000,
        "options": {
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
    },
    "cpu_ram_pill": {
        "widget_id": "cpu_ram_pill",
        "kind": "cpu_ram_pill",
        "label": "CPU + RAM Mini Pill",
        "visible": False,
        "x": -1,
        "y": -1,
        "size": "small",
        "layout": "horizontal",
        "bg_color": "#0F172A",
        "bg_opacity": 82,
        "text_color": "#F8FAFC",
        "accent_color": "#38BDF8",
        "upload_color": "#A78BFA",
        "download_color": "#38BDF8",
        "font_scale": 1.0,
        "corner_radius": 8,
        "always_on_top": True,
        "pin_above_taskbar": True,
        "locked": False,
        "click_through": False,
        "snap_to_edges": True,
        "refresh_ms": 1000,
        "options": {},
    },
    "gpu_pill": {
        "widget_id": "gpu_pill",
        "kind": "gpu_pill",
        "label": "GPU Mini Pill",
        "visible": False,
        "x": -1,
        "y": -1,
        "size": "small",
        "layout": "horizontal",
        "bg_color": "#0F172A",
        "bg_opacity": 82,
        "text_color": "#F8FAFC",
        "accent_color": "#34D399",
        "upload_color": "#F59E0B",
        "download_color": "#38BDF8",
        "font_scale": 1.0,
        "corner_radius": 8,
        "always_on_top": True,
        "pin_above_taskbar": True,
        "locked": False,
        "click_through": False,
        "snap_to_edges": True,
        "refresh_ms": 1000,
        "options": {
            "gpu_index": 0,
        },
    },
    "multi_gpu_card": {
        "widget_id": "multi_gpu_card",
        "kind": "multi_gpu_card",
        "label": "Multi-GPU Detail Card",
        "visible": False,
        "x": -1,
        "y": -1,
        "size": "medium",
        "layout": "card",
        "bg_color": "#0F172A",
        "bg_opacity": 84,
        "text_color": "#F8FAFC",
        "accent_color": "#34D399",
        "upload_color": "#F59E0B",
        "download_color": "#38BDF8",
        "font_scale": 1.0,
        "corner_radius": 10,
        "always_on_top": True,
        "pin_above_taskbar": False,
        "locked": False,
        "click_through": False,
        "snap_to_edges": True,
        "refresh_ms": 1000,
        "options": {},
    },
    "cpu_cores": {
        "widget_id": "cpu_cores",
        "kind": "cpu_cores",
        "label": "CPU Per-Core Bars",
        "visible": False,
        "x": -1,
        "y": -1,
        "size": "medium",
        "layout": "horizontal",
        "bg_color": "#0F172A",
        "bg_opacity": 84,
        "text_color": "#F8FAFC",
        "accent_color": "#38BDF8",
        "upload_color": "#34D399",
        "download_color": "#38BDF8",
        "font_scale": 1.0,
        "corner_radius": 10,
        "always_on_top": True,
        "pin_above_taskbar": False,
        "locked": False,
        "click_through": False,
        "snap_to_edges": True,
        "refresh_ms": 1000,
        "options": {},
    },
    "storage_drives": {
        "widget_id": "storage_drives",
        "kind": "storage_drives",
        "label": "Storage & Drives Card",
        "visible": False,
        "x": -1,
        "y": -1,
        "size": "medium",
        "layout": "card",
        "bg_color": "#0F172A",
        "bg_opacity": 84,
        "text_color": "#F8FAFC",
        "accent_color": "#38BDF8",
        "upload_color": "#34D399",
        "download_color": "#38BDF8",
        "font_scale": 1.0,
        "corner_radius": 10,
        "always_on_top": True,
        "pin_above_taskbar": False,
        "locked": False,
        "click_through": False,
        "snap_to_edges": True,
        "refresh_ms": 2000,
        "options": {},
    },
    "top_processes": {
        "widget_id": "top_processes",
        "kind": "top_processes",
        "label": "Top Processes Monitor",
        "visible": False,
        "x": -1,
        "y": -1,
        "size": "medium",
        "layout": "card",
        "bg_color": "#0F172A",
        "bg_opacity": 84,
        "text_color": "#F8FAFC",
        "accent_color": "#38BDF8",
        "upload_color": "#34D399",
        "download_color": "#38BDF8",
        "font_scale": 1.0,
        "corner_radius": 10,
        "always_on_top": True,
        "pin_above_taskbar": False,
        "locked": False,
        "click_through": False,
        "snap_to_edges": True,
        "refresh_ms": 2000,
        "options": {
            "sort_by": "cpu",
            "max_rows": 5,
        },
    },
    "fps_badge": {
        "widget_id": "fps_badge",
        "kind": "fps_badge",
        "label": "FPS Counter Badge",
        "visible": False,
        "x": -1,
        "y": -1,
        "size": "medium",
        "layout": "horizontal",
        "bg_color": "#0F172A",
        "bg_opacity": 0,
        "text_color": "#F8FAFC",
        "accent_color": "#34D399",
        "upload_color": "#34D399",
        "download_color": "#38BDF8",
        "font_scale": 1.0,
        "corner_radius": 8,
        "always_on_top": True,
        "pin_above_taskbar": True,
        "locked": False,
        "click_through": False,
        "snap_to_edges": True,
        "refresh_ms": 500,
        "options": {},
    },
    "live_sparkline": {
        "widget_id": "live_sparkline",
        "kind": "live_sparkline",
        "label": "Live Sparkline Graph",
        "visible": False,
        "x": -1,
        "y": -1,
        "size": "medium",
        "layout": "card",
        "bg_color": "#0F172A",
        "bg_opacity": 84,
        "text_color": "#F8FAFC",
        "accent_color": "#38BDF8",
        "upload_color": "#34D399",
        "download_color": "#38BDF8",
        "font_scale": 1.0,
        "corner_radius": 10,
        "always_on_top": True,
        "pin_above_taskbar": False,
        "locked": False,
        "click_through": False,
        "snap_to_edges": True,
        "refresh_ms": 1000,
        "options": {
            "metric": "cpu",
        },
    },
    "history_summary": {
        "widget_id": "history_summary",
        "kind": "history_summary",
        "label": "History Summary Card",
        "visible": False,
        "x": -1,
        "y": -1,
        "size": "medium",
        "layout": "card",
        "bg_color": "#0F172A",
        "bg_opacity": 84,
        "text_color": "#F8FAFC",
        "accent_color": "#38BDF8",
        "upload_color": "#34D399",
        "download_color": "#38BDF8",
        "font_scale": 1.0,
        "corner_radius": 10,
        "always_on_top": True,
        "pin_above_taskbar": False,
        "locked": False,
        "click_through": False,
        "snap_to_edges": True,
        "refresh_ms": 2000,
        "options": {
            "range": "24h",
        },
    },
    "top_apps_history": {
        "widget_id": "top_apps_history",
        "kind": "top_apps_history",
        "label": "Top Apps History Card",
        "visible": False,
        "x": -1,
        "y": -1,
        "size": "medium",
        "layout": "card",
        "bg_color": "#0F172A",
        "bg_opacity": 84,
        "text_color": "#F8FAFC",
        "accent_color": "#38BDF8",
        "upload_color": "#34D399",
        "download_color": "#38BDF8",
        "font_scale": 1.0,
        "corner_radius": 10,
        "always_on_top": True,
        "pin_above_taskbar": False,
        "locked": False,
        "click_through": False,
        "snap_to_edges": True,
        "refresh_ms": 2000,
        "options": {
            "range": "24h",
            "max_rows": 5,
        },
    },
}

# Static baseline topics per widget kind (kinds with per-row toggles resolve dynamically).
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


def topics_for_widget(cfg: dict[str, Any]) -> frozenset[str]:
    """Return the exact TelemetryHub topic names required by a widget config."""
    kind = str(cfg.get("kind") or cfg.get("widget_id") or "")
    opts = cfg.get("options") if isinstance(cfg.get("options"), dict) else {}
    if kind == "system_hud":
        topics: set[str] = set()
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


def _sanitize_widget(widget_id: str, raw: dict[str, Any] | None) -> dict[str, Any]:
    base = deepcopy(DEFAULT_WIDGETS[widget_id])
    if not isinstance(raw, dict):
        return base

    base["visible"] = bool(raw.get("visible", base["visible"]))
    base["x"] = _clamp_int(raw.get("x", base["x"]), -32768, 32767, base["x"])
    base["y"] = _clamp_int(raw.get("y", base["y"]), -32768, 32767, base["y"])

    size = str(raw.get("size", base["size"])).strip().lower()
    base["size"] = size if size in _VALID_SIZES else base["size"]

    layout = str(raw.get("layout", base["layout"])).strip().lower()
    base["layout"] = layout if layout in _VALID_LAYOUTS else base["layout"]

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
                    opts[k] = _clamp_int(v, 3, 8, default_v)
                elif k == "gpu_index":
                    opts[k] = _clamp_int(v, 0, 15, default_v)
                else:
                    opts[k] = _clamp_int(v, -1000, 100000, default_v)
            elif isinstance(default_v, str):
                s = str(v).strip()
                if k == "unit" and s not in ("bytes", "bits"):
                    continue
                if k == "sort_by" and s not in ("cpu", "memory"):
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

    return base


def normalize_state(raw: dict[str, Any] | None) -> dict[str, Any]:
    """Validate and merge raw widget state against `DEFAULT_WIDGETS`."""
    raw_widgets = raw.get("widgets") if isinstance(raw, dict) else None
    widgets: dict[str, dict[str, Any]] = {}
    for widget_id in DEFAULT_WIDGETS:
        entry = raw_widgets.get(widget_id) if isinstance(raw_widgets, dict) else None
        widgets[widget_id] = _sanitize_widget(widget_id, entry)
    return {"version": SCHEMA_VERSION, "widgets": widgets}


class WidgetConfigStore:
    """Thread-safe persistent store for desktop widget configuration."""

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

    def _save_unlocked(self) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        payload = json.dumps(self._state, indent=2) + "\n"
        fd, tmp_name = tempfile.mkstemp(prefix=".widgets.", suffix=".tmp", dir=str(self.path.parent))
        try:
            with os.fdopen(fd, "w", encoding="utf-8", newline="\n") as fh:
                fh.write(payload)
            os.replace(tmp_name, self.path)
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
            self._state = normalize_state(raw_state)
            self._save_unlocked()
            return deepcopy(self._state)

    def update_widget(self, widget_id: str, **fields: Any) -> dict[str, Any]:
        with self._lock:
            if widget_id not in self._state["widgets"]:
                raise KeyError(f"Unknown widget {widget_id!r}")
            current = deepcopy(self._state["widgets"][widget_id])
            current.update(fields)
            self._state["widgets"][widget_id] = _sanitize_widget(widget_id, current)
            self._save_unlocked()
            return deepcopy(self._state["widgets"][widget_id])

    def hide_all(self) -> dict[str, Any]:
        with self._lock:
            for wid in self._state["widgets"]:
                self._state["widgets"][wid]["visible"] = False
            self._save_unlocked()
            return deepcopy(self._state)

    def reset_positions(self) -> dict[str, Any]:
        with self._lock:
            for wid in self._state["widgets"]:
                self._state["widgets"][wid]["x"] = -1
                self._state["widgets"][wid]["y"] = -1
            self._save_unlocked()
            return deepcopy(self._state)
