"""
app/win_tray.py
===============
Compatibility shim re-exporting the desktop server controller and Windows
system tray helpers from `app.desktop.server` and `app.desktop.tray`.
"""
from app.desktop.server import ServerController, dashboard_url
from app.desktop.tray import _setup_win32_types, load_tray_icon, run_tray

__all__ = [
    "ServerController",
    "dashboard_url",
    "load_tray_icon",
    "run_tray",
    "_setup_win32_types",
]
