"""
app/desktop/__init__.py
=======================
Desktop shell package (embedded server controller, Windows tray launcher,
and desktop widget lifecycle interfaces).

Not imported by `main.py` or `app/app.py` so headless server deployments
never pull in desktop-only dependencies.
"""
from app.desktop.server import ServerController, dashboard_url
from app.desktop.tray import quit_running_tray, run_tray
from app.desktop.widgets import DesktopWidget, WidgetManager

__all__ = [
    "DesktopWidget",
    "ServerController",
    "WidgetManager",
    "dashboard_url",
    "quit_running_tray",
    "run_tray",
]
