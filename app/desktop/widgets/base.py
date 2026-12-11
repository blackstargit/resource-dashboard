"""
app/desktop/widgets/base.py
===========================
Minimal contract and lifecycle manager for desktop widgets hosted inside
the Windows tray process.

Widgets subscribe directly to the embedded `TelemetryHub` when attached and
release their subscriptions when detached (on server restart or app exit).
"""
from __future__ import annotations

from abc import ABC, abstractmethod
import threading
from typing import TYPE_CHECKING

from app.core.logging import get_logger

if TYPE_CHECKING:
    from app.core.telemetry import TelemetryHub

logger = get_logger("desktop.widgets")


class DesktopWidget(ABC):
    """Abstract base contract for an optional native desktop widget."""

    widget_id: str
    label: str

    @abstractmethod
    def is_visible(self) -> bool:
        """Return True while the widget is currently shown."""

    @abstractmethod
    def start(self, hub: TelemetryHub) -> None:
        """Attach to `hub` and start consuming telemetry snapshots."""

    @abstractmethod
    def stop(self) -> None:
        """Detach from telemetry and release widget resources (should be idempotent)."""

    @abstractmethod
    def show(self) -> None:
        """Show the widget."""

    @abstractmethod
    def hide(self) -> None:
        """Hide the widget."""

    def toggle(self) -> bool:
        """Toggle visibility and return the new visibility state."""
        if self.is_visible():
            self.hide()
        else:
            self.show()
        return self.is_visible()


class WidgetManager:
    """Manages registered `DesktopWidget` instances in registration order."""

    def __init__(self) -> None:
        self._lock = threading.RLock()
        self._widgets: dict[str, DesktopWidget] = {}

    def register(self, widget: DesktopWidget) -> None:
        """Register a widget by its unique `widget_id`."""
        widget_id = getattr(widget, "widget_id", "")
        if not isinstance(widget_id, str) or not widget_id.strip():
            raise ValueError("DesktopWidget.widget_id must be a non-empty string")
        with self._lock:
            if widget_id in self._widgets:
                raise ValueError(f"Desktop widget {widget_id!r} is already registered")
            self._widgets[widget_id] = widget

    def widgets(self) -> list[DesktopWidget]:
        """Return all registered widgets in registration order."""
        with self._lock:
            return list(self._widgets.values())

    def get(self, widget_id: str) -> DesktopWidget | None:
        """Look up a registered widget by `widget_id`, or return None."""
        with self._lock:
            return self._widgets.get(widget_id)

    def attach_hub(self, hub: TelemetryHub) -> None:
        """Attach every registered widget to `hub`, isolating per-widget errors."""
        for widget in self.widgets():
            try:
                widget.start(hub)
            except Exception:
                logger.exception(
                    "Failed to start desktop widget %r", widget.widget_id
                )

    def detach_hub(self) -> None:
        """Stop every registered widget safely, isolating per-widget errors."""
        for widget in self.widgets():
            try:
                widget.stop()
            except Exception:
                logger.exception(
                    "Failed to stop desktop widget %r", widget.widget_id
                )

    def toggle(self, widget_id: str) -> bool:
        """Toggle a widget's visibility by ID safely; return its visibility state."""
        widget = self.get(widget_id)
        if widget is None:
            logger.warning("Cannot toggle unknown desktop widget %r", widget_id)
            return False
        try:
            return bool(widget.toggle())
        except Exception:
            logger.exception(
                "Failed to toggle desktop widget %r", widget_id
            )
            try:
                return bool(widget.is_visible())
            except Exception:
                return False
