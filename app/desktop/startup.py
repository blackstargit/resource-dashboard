"""
app/desktop/startup.py
======================
Manage Windows logon auto-start for the Resource Dashboard desktop tray app.

Primary mechanism (installed by Inno Setup / install-gui.ps1):
  Windows Scheduled Task ("ResourceDashboard-GUI") so elevated installs start
  silently at logon with no UAC prompt.

Fallback mechanism (portable / non-elevated runs without a scheduled task):
  Per-user registry key HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run.
"""
from __future__ import annotations

import os
from pathlib import Path
import subprocess
import sys
import xml.etree.ElementTree as ET

from app.core.config import BASE_DIR, IS_FROZEN
from app.core.logging import get_logger

logger = get_logger("desktop.startup")

DEFAULT_TASK_NAME = "ResourceDashboard-GUI"
RUN_REG_PATH = r"Software\Microsoft\Windows\CurrentVersion\Run"
RUN_REG_VALUE = "ResourceDashboard"


def _subprocess_kwargs() -> dict:
    if os.name == "nt":
        return {"creationflags": getattr(subprocess, "CREATE_NO_WINDOW", 0)}
    return {}


def _run_schtasks(args: list[str], timeout: float = 10.0) -> subprocess.CompletedProcess[str] | None:
    if os.name != "nt":
        return None
    try:
        return subprocess.run(
            ["schtasks.exe", *args],
            capture_output=True,
            text=True,
            timeout=timeout,
            **_subprocess_kwargs(),
        )
    except Exception as exc:
        logger.warning("schtasks %s failed: %s", " ".join(args), exc)
        return None


def _parse_task_enabled_from_xml(xml_text: str) -> bool:
    """Return True unless Task Scheduler XML explicitly sets <Settings><Enabled>false</Enabled>."""
    try:
        root = ET.fromstring(xml_text.lstrip("\ufeff").strip())
    except ET.ParseError:
        return True
    for elem in root.iter():
        tag = elem.tag.rsplit("}", 1)[-1]
        if tag == "Settings":
            for child in elem:
                child_tag = child.tag.rsplit("}", 1)[-1]
                if child_tag == "Enabled" and child.text is not None:
                    return child.text.strip().lower() != "false"
    return True


def _query_task_state(task_name: str = DEFAULT_TASK_NAME) -> tuple[bool, bool]:
    """Return (task_exists, task_enabled) for the named Windows Scheduled Task."""
    proc = _run_schtasks(["/Query", "/TN", task_name, "/XML"])
    if proc is None or proc.returncode != 0:
        return False, False
    return True, _parse_task_enabled_from_xml(proc.stdout)


def _current_launch_command() -> str:
    """Command string used for HKCU Run fallback."""
    if IS_FROZEN:
        return f'"{Path(sys.executable).resolve()}"'
    py_exe = Path(sys.executable).resolve()
    pythonw = py_exe.with_name("pythonw.exe")
    exe = pythonw if pythonw.is_file() else py_exe
    tray_py = (BASE_DIR / "tray.py").resolve()
    return f'"{exe}" "{tray_py}"'


def _is_registry_run_enabled() -> bool:
    if os.name != "nt":
        return False
    import winreg

    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, RUN_REG_PATH, 0, winreg.KEY_READ) as key:
            val, _ = winreg.QueryValueEx(key, RUN_REG_VALUE)
            return bool(str(val).strip())
    except FileNotFoundError:
        return False
    except OSError as exc:
        logger.warning("Failed reading startup registry key: %s", exc)
        return False


def _set_registry_run_enabled(enabled: bool) -> bool:
    if os.name != "nt":
        return False
    import winreg

    try:
        with winreg.OpenKey(
            winreg.HKEY_CURRENT_USER,
            RUN_REG_PATH,
            0,
            winreg.KEY_SET_VALUE | winreg.KEY_READ,
        ) as key:
            if enabled:
                winreg.SetValueEx(key, RUN_REG_VALUE, 0, winreg.REG_SZ, _current_launch_command())
            else:
                try:
                    winreg.DeleteValue(key, RUN_REG_VALUE)
                except FileNotFoundError:
                    pass
        return True
    except OSError as exc:
        logger.warning("Failed updating startup registry key: %s", exc)
        return False


def is_startup_enabled(task_name: str = DEFAULT_TASK_NAME) -> bool:
    """Return True if auto-start at Windows logon is currently enabled."""
    if os.name != "nt":
        return False
    exists, enabled = _query_task_state(task_name)
    if exists and enabled:
        return True
    return _is_registry_run_enabled()


def _run_schtasks_elevated(args: list[str]) -> bool:
    """Prompt UAC once to run `schtasks.exe` elevated when modifying an admin-owned task."""
    if os.name != "nt":
        return False
    try:
        import ctypes

        params = subprocess.list2cmdline(args)
        rc = ctypes.windll.shell32.ShellExecuteW(
            None, "runas", "schtasks.exe", params, None, 0
        )
        return int(rc) > 32
    except Exception as exc:
        logger.warning("Elevated schtasks launch failed: %s", exc)
        return False


def set_startup_enabled(
    enabled: bool,
    task_name: str = DEFAULT_TASK_NAME,
    *,
    allow_elevate: bool = False,
) -> bool:
    """Enable or disable auto-start at Windows logon. Returns True on success."""
    if os.name != "nt":
        return False
    exists, _ = _query_task_state(task_name)
    if exists:
        flag = "/ENABLE" if enabled else "/DISABLE"
        cmd_args = ["/Change", "/TN", task_name, flag]
        proc = _run_schtasks(cmd_args)
        if proc is not None and proc.returncode == 0:
            if not enabled:
                _set_registry_run_enabled(False)
            logger.info("Scheduled task '%s' %s.", task_name, "enabled" if enabled else "disabled")
            return True

        stderr = (proc.stderr or proc.stdout).strip() if proc is not None else "schtasks unavailable"
        if allow_elevate and _run_schtasks_elevated(cmd_args):
            # Poll briefly for elevated schtasks to complete.
            import time

            for _ in range(15):
                time.sleep(0.2)
                _ex, cur_en = _query_task_state(task_name)
                if cur_en == enabled:
                    if not enabled:
                        _set_registry_run_enabled(False)
                    logger.info(
                        "Scheduled task '%s' %s via elevation.",
                        task_name,
                        "enabled" if enabled else "disabled",
                    )
                    return True

        logger.warning(
            "Could not update admin scheduled task '%s' (%s); refusing duplicate HKCU Run fallback.",
            task_name,
            stderr,
        )
        if not enabled:
            _set_registry_run_enabled(False)
        return False

    ok = _set_registry_run_enabled(enabled)
    if ok:
        logger.info("HKCU startup entry %s.", "enabled" if enabled else "disabled")
    return ok
