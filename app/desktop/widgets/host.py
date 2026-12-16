"""
app/desktop/widgets/host.py
===========================
Manages the native Rust widget sidecar (`rd-widgets.exe`) and bridges it to
`TelemetryHub` and `WidgetManager`.

Key properties:
  - Zero idle overhead: spawns `rd-widgets.exe` and subscribes to `TelemetryHub`
    only while at least one widget is visible or the Settings window is open.
  - Zero orphan guarantee: binds the child process to a Windows Job Object with
    `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
  - Topic-scoped telemetry: requests only the collectors needed by currently
    visible widgets, and supports per-widget NIC selection without interfering
    with the web dashboard's default sampler.
"""
from __future__ import annotations

import ctypes
import json
import os
from pathlib import Path
import subprocess
import threading
import time
from typing import TYPE_CHECKING, Any, Callable

from app.collectors.network import NetworkSampler, list_network_interfaces
from app.collectors import processes as processes_collector
from app.core import config
from app.core.logging import get_logger
from app.desktop.widgets.base import DesktopWidget
from app.desktop.widgets.store import (
    DEFAULT_WIDGETS,
    WidgetConfigStore,
    topics_for_widget,
)

if TYPE_CHECKING:
    from app.core.telemetry import Subscription, TelemetryHub

logger = get_logger("desktop.widgets.host")

_JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x00002000
_JOB_OBJECT_EXTENDED_LIMIT_INFO = 9


def find_widgets_executable(app_dir: Path | None = None) -> Path | None:
    """Locate `rd-widgets.exe` in installed or local Cargo build directories."""
    root = app_dir if app_dir is not None else config.APP_DIR
    candidates = [
        root / "rd-widgets.exe",
        root / "desktop-widgets" / "target" / "release" / "rd-widgets.exe",
        root / "desktop-widgets" / "target" / "debug" / "rd-widgets.exe",
    ]
    for path in candidates:
        if path.is_file():
            return path
    return None


def _attach_kill_on_close_job(proc: subprocess.Popen) -> int | None:
    """Bind `proc` to a Windows Job Object so it exits automatically if parent dies."""
    if os.name != "nt":
        return None
    try:
        from ctypes import wintypes

        kernel32 = ctypes.windll.kernel32
        kernel32.CreateJobObjectW.argtypes = [ctypes.c_void_p, wintypes.LPCWSTR]
        kernel32.CreateJobObjectW.restype = wintypes.HANDLE
        kernel32.SetInformationJobObject.argtypes = [
            wintypes.HANDLE,
            ctypes.c_int,
            ctypes.c_void_p,
            wintypes.DWORD,
        ]
        kernel32.SetInformationJobObject.restype = wintypes.BOOL
        kernel32.AssignProcessToJobObject.argtypes = [wintypes.HANDLE, wintypes.HANDLE]
        kernel32.AssignProcessToJobObject.restype = wintypes.BOOL
        kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
        kernel32.CloseHandle.restype = wintypes.BOOL

        class _IO_COUNTERS(ctypes.Structure):
            _fields_ = [(name, ctypes.c_uint64) for name in (
                "ReadOperationCount", "WriteOperationCount", "OtherOperationCount",
                "ReadTransferCount", "WriteTransferCount", "OtherTransferCount",
            )]

        class _BASIC_LIMIT(ctypes.Structure):
            _fields_ = [
                ("PerProcessUserTimeLimit", ctypes.c_int64),
                ("PerJobUserTimeLimit", ctypes.c_int64),
                ("LimitFlags", wintypes.DWORD),
                ("MinimumWorkingSetSize", ctypes.c_size_t),
                ("MaximumWorkingSetSize", ctypes.c_size_t),
                ("ActiveProcessLimit", wintypes.DWORD),
                ("Affinity", ctypes.c_size_t),
                ("PriorityClass", wintypes.DWORD),
                ("SchedulingClass", wintypes.DWORD),
            ]

        class _EXTENDED_LIMIT(ctypes.Structure):
            _fields_ = [
                ("BasicLimitInformation", _BASIC_LIMIT),
                ("IoInfo", _IO_COUNTERS),
                ("ProcessMemoryLimit", ctypes.c_size_t),
                ("JobMemoryLimit", ctypes.c_size_t),
                ("PeakProcessMemoryUsed", ctypes.c_size_t),
                ("PeakJobMemoryUsed", ctypes.c_size_t),
            ]

        job = kernel32.CreateJobObjectW(None, None)
        if not job:
            return None

        info = _EXTENDED_LIMIT()
        info.BasicLimitInformation.LimitFlags = _JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        if not kernel32.SetInformationJobObject(
            job,
            _JOB_OBJECT_EXTENDED_LIMIT_INFO,
            ctypes.byref(info),
            ctypes.sizeof(info),
        ):
            kernel32.CloseHandle(job)
            return None

        proc_handle = getattr(proc, "_handle", None)
        if proc_handle and not kernel32.AssignProcessToJobObject(job, int(proc_handle)):
            kernel32.CloseHandle(job)
            return None

        return int(job)
    except Exception as exc:
        logger.debug("Could not attach Windows Job Object to rd-widgets.exe: %s", exc)
        return None


def _close_job_handle(job_handle: int | None) -> None:
    if os.name != "nt" or not job_handle:
        return
    try:
        ctypes.windll.kernel32.CloseHandle(ctypes.c_void_p(job_handle))
    except Exception:
        pass


class RustWidgetHost:
    """Supervises the `rd-widgets.exe` process and routes telemetry & commands."""

    def __init__(
        self,
        store: WidgetConfigStore | None = None,
        exe_path: Path | None = None,
        on_open_dashboard: Callable[[], None] | None = None,
    ) -> None:
        self.store: WidgetConfigStore = store if store is not None else WidgetConfigStore()
        self._explicit_exe: Path | None = exe_path
        self._on_open_dashboard = on_open_dashboard

        self._lock = threading.RLock()
        self._write_lock = threading.Lock()
        self._hub: TelemetryHub | None = None
        self._sub: Subscription | None = None
        self._sub_topics: frozenset[str] = frozenset()
        self._sub_interval: float = 1.0
        self._custom_nic_sampler: NetworkSampler | None = None
        self._want_top_processes: bool = False
        self._top_procs_limit: int = 3
        self._top_procs_sort: str = "cpu"
        self._top_procs_cache: list[dict[str, Any]] = []
        self._top_procs_mono: float = 0.0

        self._proc: subprocess.Popen[str] | None = None
        self._job_handle: int | None = None
        self._reader_thread: threading.Thread | None = None
        self._settings_open: bool = False
        self._stopping: bool = False
        self._restart_attempts: int = 0
        self._last_start_mono: float = 0.0

    def executable_path(self) -> Path | None:
        if self._explicit_exe is not None:
            return self._explicit_exe if self._explicit_exe.is_file() else None
        return find_widgets_executable()

    def is_available(self) -> bool:
        return self.executable_path() is not None

    def make_widgets(self) -> list[DesktopWidget]:
        """Return `DesktopWidget` proxy instances for every registered widget kind."""
        return [
            _HostedWidgetProxy(self, wid, spec["label"])
            for wid, spec in DEFAULT_WIDGETS.items()
        ]

    # ── Hub lifecycle ─────────────────────────────────────────────────────────

    def attach_hub(self, hub: TelemetryHub) -> None:
        with self._lock:
            if self._hub is hub and not self._stopping:
                return
            self._hub = hub
            self._stopping = False
            self._reconcile_unlocked()

    def detach_hub(self) -> None:
        with self._lock:
            if self._stopping and self._hub is None and self._proc is None:
                return
            self._stopping = True
            self._unsubscribe_unlocked()
            self._hub = None
            self._settings_open = False
        self._terminate_process()

    # ── Widget actions (called from tray or proxies) ──────────────────────────

    def is_widget_visible(self, widget_id: str) -> bool:
        cfg = self.store.get_widget(widget_id)
        return bool(cfg and cfg.get("visible"))

    def set_widget_visible(self, widget_id: str, visible: bool) -> bool:
        updated = self.store.update_widget(widget_id, visible=bool(visible))
        with self._lock:
            self._reconcile_unlocked()
            if self._proc is not None and self._proc.poll() is None:
                self._send_config_unlocked()
        return bool(updated["visible"])

    def open_settings(self, widget_id: str | None = None) -> bool:
        with self._lock:
            if not self.is_available():
                logger.warning("rd-widgets.exe not found; cannot open Widget Settings.")
                return False
            self._settings_open = True
            if not self._ensure_process_unlocked():
                self._settings_open = False
                return False
            self._send_config_unlocked()
            self._send_unlocked({
                "type": "cmd",
                "action": "open_settings",
                "widget_id": widget_id or "",
            })
            return True

    def hide_all(self) -> None:
        self.store.hide_all()
        with self._lock:
            if self._proc is not None and self._proc.poll() is None:
                self._send_config_unlocked()
            self._reconcile_unlocked()

    def reset_positions(self) -> None:
        self.store.reset_positions()
        with self._lock:
            if self._proc is not None and self._proc.poll() is None:
                self._send_config_unlocked()
                self._send_unlocked({"type": "cmd", "action": "reset_positions"})

    # ── Internal orchestration ────────────────────────────────────────────────

    def _needed_telemetry(
        self, state: dict[str, Any]
    ) -> tuple[frozenset[str], float, str, bool, int, str]:
        """Compute (topics, min_interval_s, net_interface, want_procs, proc_limit, proc_sort)."""
        topics: set[str] = set()
        min_ms: int | None = None
        net_iface = "auto"
        want_procs = False
        proc_limit = 3
        proc_sort = "cpu"

        for wid, cfg in state.get("widgets", {}).items():
            if not cfg.get("visible"):
                continue
            kind = cfg.get("kind", wid)
            topics.update(topics_for_widget(cfg))
            ms = int(cfg.get("refresh_ms", 1000))
            min_ms = ms if min_ms is None else min(min_ms, ms)
            opts = cfg.get("options") if isinstance(cfg.get("options"), dict) else {}
            if kind == "net_speed":
                net_iface = str(opts.get("interface", "auto"))
            elif kind == "system_hud" and opts.get("show_top_process", False):
                want_procs = True
            elif kind == "top_processes":
                want_procs = True
                proc_limit = max(proc_limit, int(opts.get("max_rows", 5)))
                sort_val = str(opts.get("sort_by", "cpu")).strip().lower()
                if sort_val in ("cpu", "memory"):
                    proc_sort = sort_val

        interval_s = max(0.25, (min_ms or 1000) / 1000.0)
        return frozenset(topics), interval_s, net_iface, want_procs, proc_limit, proc_sort

    def _reconcile_unlocked(self) -> None:
        """Align child process and TelemetryHub subscription with current widget state."""
        state = self.store.snapshot()
        any_visible = any(w.get("visible") for w in state["widgets"].values())
        should_run = (not self._stopping) and (any_visible or self._settings_open)

        if not should_run:
            self._unsubscribe_unlocked()
            self._terminate_process_unlocked()
            return

        if not self._ensure_process_unlocked():
            self._unsubscribe_unlocked()
            return

        if not any_visible or self._hub is None:
            self._unsubscribe_unlocked()
            return

        topics, interval_s, net_iface, want_procs, proc_limit, proc_sort = self._needed_telemetry(state)
        if proc_sort != self._top_procs_sort or proc_limit != self._top_procs_limit:
            self._top_procs_mono = 0.0
        self._want_top_processes = want_procs
        self._top_procs_limit = proc_limit
        self._top_procs_sort = proc_sort
        if not want_procs:
            self._top_procs_cache = []
            self._top_procs_mono = 0.0
        if net_iface != "auto":
            if self._custom_nic_sampler is None:
                self._custom_nic_sampler = NetworkSampler(interface=net_iface)
            else:
                self._custom_nic_sampler.set_interface(net_iface)
        else:
            self._custom_nic_sampler = None

        needs_resub = (
            self._sub is None
            or self._sub.closed
            or self._sub_topics != topics
            or abs(self._sub_interval - interval_s) > 0.01
        )
        if needs_resub:
            self._unsubscribe_unlocked()
            if topics or want_procs:
                effective_topics = topics if topics else frozenset({"cpu"})
                self._sub_topics = topics
                self._sub_interval = interval_s
                self._sub = self._hub.subscribe(
                    interval=interval_s,
                    callback=self._on_telemetry_snapshot,
                    topics=effective_topics,
                )

    def _unsubscribe_unlocked(self) -> None:
        if self._sub is not None and self._hub is not None:
            try:
                self._hub.unsubscribe(self._sub)
            except Exception:
                logger.exception("Failed unsubscribing RustWidgetHost from TelemetryHub")
        self._sub = None
        self._sub_topics = frozenset()

    def _ensure_process_unlocked(self) -> bool:
        if self._proc is not None and self._proc.poll() is None:
            return True

        exe = self.executable_path()
        if exe is None:
            logger.debug("rd-widgets.exe not built/installed yet; desktop widgets inactive.")
            return False

        kwargs: dict[str, Any] = {}
        if os.name == "nt":
            kwargs["creationflags"] = getattr(subprocess, "CREATE_NO_WINDOW", 0)

        try:
            proc = subprocess.Popen(
                [str(exe)],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                encoding="utf-8",
                errors="replace",
                bufsize=1,
                cwd=str(exe.parent),
                **kwargs,
            )
        except Exception as exc:
            logger.error("Failed launching %s: %s", exe, exc)
            return False

        self._proc = proc
        self._last_start_mono = time.monotonic()
        self._job_handle = _attach_kill_on_close_job(proc)
        logger.info("Started desktop widget host %s (pid=%d)", exe.name, proc.pid)

        self._send_config_unlocked()

        t = threading.Thread(
            target=self._read_stdout_loop,
            args=(proc,),
            name="rd-widgets-stdout",
            daemon=True,
        )
        self._reader_thread = t
        t.start()

        threading.Thread(
            target=self._read_stderr_loop,
            args=(proc,),
            name="rd-widgets-stderr",
            daemon=True,
        ).start()
        return True

    def _terminate_process(self) -> None:
        with self._lock:
            self._terminate_process_unlocked()

    def _terminate_process_unlocked(self) -> None:
        proc = self._proc
        job = self._job_handle
        self._proc = None
        self._job_handle = None

        if proc is None:
            _close_job_handle(job)
            return

        try:
            if proc.poll() is None:
                self._send_to_proc(proc, {"type": "cmd", "action": "quit"})
                try:
                    proc.wait(timeout=2.0)
                except subprocess.TimeoutExpired:
                    proc.terminate()
                    try:
                        proc.wait(timeout=2.0)
                    except subprocess.TimeoutExpired:
                        proc.kill()
        except Exception as exc:
            logger.debug("Error stopping rd-widgets.exe: %s", exc)
        finally:
            for stream in (proc.stdin, proc.stdout, proc.stderr):
                if stream is not None:
                    try:
                        stream.close()
                    except OSError:
                        pass
            _close_job_handle(job)

    def _send_config_unlocked(self) -> None:
        state = self.store.snapshot()
        interfaces = [item["name"] for item in list_network_interfaces()]
        self._send_unlocked({
            "type": "config",
            "state": state,
            "interfaces": interfaces,
        })

    def _send_unlocked(self, message: dict[str, Any]) -> None:
        proc = self._proc
        if proc is None or proc.poll() is not None:
            return
        self._send_to_proc(proc, message)

    def _send_to_proc(self, proc: subprocess.Popen[str], message: dict[str, Any]) -> None:
        if proc.stdin is None:
            return
        line = json.dumps(message, separators=(",", ":")) + "\n"
        with self._write_lock:
            try:
                proc.stdin.write(line)
                proc.stdin.flush()
            except OSError:
                pass

    def _on_telemetry_snapshot(self, snapshot: dict[str, Any]) -> None:
        with self._lock:
            proc = self._proc
            custom_sampler = self._custom_nic_sampler
            want_procs = self._want_top_processes
            proc_limit = self._top_procs_limit
            proc_sort = self._top_procs_sort
            last_procs_mono = self._top_procs_mono
            cached_procs = self._top_procs_cache
        if proc is None or proc.poll() is not None:
            return

        payload: dict[str, Any] = {
            "type": "telemetry",
            "ts": snapshot.get("timestamp", time.time()),
        }
        for key in ("cpu", "ram", "gpus", "network", "disk", "disks", "system"):
            if key in snapshot:
                payload[key] = snapshot[key]

        if custom_sampler is not None and "network" in payload:
            payload["network"] = custom_sampler.sample()

        if want_procs:
            now_mono = time.monotonic()
            if (now_mono - last_procs_mono) >= 2.0 or not cached_procs:
                try:
                    top = processes_collector.get_top_processes(limit=proc_limit, sort_by=proc_sort)
                    rows = [
                        {
                            "pid": int(p.get("pid", 0)),
                            "name": str(p.get("name", "")),
                            "group": str(p.get("group") or p.get("name") or ""),
                            "cpu_percent": float(p.get("cpu_percent") or 0.0),
                            "memory_mb": float(p.get("memory_mb") or 0.0),
                            "gpu_memory_mb": p.get("gpu_memory_mb"),
                        }
                        for p in (top.get("processes") or [])[:proc_limit]
                    ]
                    with self._lock:
                        self._top_procs_cache = rows
                        self._top_procs_mono = now_mono
                    cached_procs = rows
                except Exception as exc:
                    logger.debug("Widget top-process sample failed: %s", exc)
            payload["top_processes"] = cached_procs

        self._send_to_proc(proc, payload)

    def _read_stderr_loop(self, proc: subprocess.Popen[str]) -> None:
        if proc.stderr is None:
            return
        try:
            for line in proc.stderr:
                msg = line.rstrip()
                if msg:
                    logger.warning("rd-widgets stderr: %s", msg)
        except OSError:
            pass

    def _read_stdout_loop(self, proc: subprocess.Popen[str]) -> None:
        if proc.stdout is None:
            return
        try:
            for raw in proc.stdout:
                line = raw.strip()
                if not line:
                    continue
                try:
                    msg = json.loads(line)
                except json.JSONDecodeError:
                    logger.warning("Ignoring malformed rd-widgets message: %s", line[:120])
                    continue
                if isinstance(msg, dict):
                    self._handle_child_message(msg)
        except OSError:
            pass
        finally:
            self._handle_child_exit(proc)

    def _handle_child_message(self, msg: dict[str, Any]) -> None:
        msg_type = msg.get("type")
        if msg_type == "ready":
            self._restart_attempts = 0
            logger.info("rd-widgets ready (version=%s)", msg.get("version", "unknown"))
        elif msg_type == "state_changed":
            new_state = msg.get("state")
            if isinstance(new_state, dict):
                self.store.replace_state(new_state)
                with self._lock:
                    self._reconcile_unlocked()
        elif msg_type == "settings_closed":
            with self._lock:
                self._settings_open = False
                self._reconcile_unlocked()
        elif msg_type == "action":
            if msg.get("action") == "open_dashboard" and self._on_open_dashboard is not None:
                try:
                    self._on_open_dashboard()
                except Exception:
                    logger.exception("open_dashboard callback failed")

    def _handle_child_exit(self, proc: subprocess.Popen[str]) -> None:
        with self._lock:
            if self._proc is not proc:
                return
            code = proc.poll()
            self._proc = None
            _close_job_handle(self._job_handle)
            self._job_handle = None
            self._settings_open = False

            if self._stopping:
                return

            state = self.store.snapshot()
            any_visible = any(w.get("visible") for w in state["widgets"].values())
            if not any_visible:
                self._unsubscribe_unlocked()
                return

            # Bounded auto-restart on unexpected crash (e.g. GPU driver reset).
            if (time.monotonic() - self._last_start_mono) > 30.0:
                self._restart_attempts = 0
            self._restart_attempts += 1
            if self._restart_attempts > 3:
                logger.error("rd-widgets exited unexpectedly (code=%s) too many times; pausing widgets.", code)
                self._unsubscribe_unlocked()
                return

            delay = min(5.0, float(self._restart_attempts))
            logger.warning("rd-widgets exited (code=%s); restarting in %.1fs.", code, delay)

        time.sleep(delay)
        with self._lock:
            if not self._stopping:
                self._reconcile_unlocked()


class _HostedWidgetProxy(DesktopWidget):
    """Bridges an individual widget entry in `RustWidgetHost` to `WidgetManager`."""

    def __init__(self, host: RustWidgetHost, widget_id: str, label: str) -> None:
        self._host = host
        self.widget_id = widget_id
        self.label = label

    def is_visible(self) -> bool:
        return self._host.is_widget_visible(self.widget_id)

    def start(self, hub: TelemetryHub) -> None:
        self._host.attach_hub(hub)

    def stop(self) -> None:
        self._host.detach_hub()

    def show(self) -> None:
        self._host.set_widget_visible(self.widget_id, True)

    def hide(self) -> None:
        self._host.set_widget_visible(self.widget_id, False)
