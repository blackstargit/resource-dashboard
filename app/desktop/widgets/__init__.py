"""
app/desktop/widgets/__init__.py
===============================
Desktop widget abstractions, manager, persistent config store, and Rust host.
"""
from app.desktop.widgets.base import DesktopWidget, WidgetManager
from app.desktop.widgets.host import RustWidgetHost, find_widgets_executable
from app.desktop.widgets.store import DEFAULT_WIDGETS, WidgetConfigStore

__all__ = [
    "DEFAULT_WIDGETS",
    "DesktopWidget",
    "RustWidgetHost",
    "WidgetConfigStore",
    "WidgetManager",
    "find_widgets_executable",
]
