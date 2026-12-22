"""
app/desktop/widgets/host.py
===========================
Manages the native Rust widget sidecar (`rd-widgets.exe`) and bridges it to
`TelemetryHub`.

Key properties:
  - Zero idle overhead: spawns the overlay `rd-widgets.exe` and subscribes to
    `TelemetryHub` only while at least one widget is visible; Widget Studio
    runs in an isolated on-demand process (`rd-widgets.exe --studio`) with
    0 MB RAM overhead when closed.
  - Non-blocking IPC: each child process has a dedicated coalescing writer
    thread (`_ChildPipeWriter`) that exclusively owns `proc.stdin`, so neither
    `TelemetryHub`, stdout reader threads, nor the tray UI ever block on pipe
    writes or hold locks across I/O.
  - Zero orphan guarantee: binds child processes to Windows Job Objects with
    `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
  - Topic-scoped & multi-widget telemetry: supports per-NIC samplers and
    per-sort top-process lists without blocking `TelemetryHub._run`.
"""
from __future__ import annotations

from collections import deque
import ctypes
import json
import os
from pathlib import Path
import subprocess
import threading
import time
from typing import TYPE_CHECKING, Any, Callable

from app.collectors import gpu as gpu_collector
from app.collectors.network import NetworkSampler, list_network_interfaces
from app.collectors import processes as processes_collector
from app.core import config
from app.core.logging import get_logger
from app.desktop.widgets.store import (
    WidgetConfigStore,
    topics_for_widget,
)
from app.history import store as history_store

if TYPE_CHECKING:
    from app.core.telemetry import Subscription, TelemetryHub

logger = get_logger("desktop.widgets.host")

_JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x00002000
_JOB_OBJECT_EXTENDED_LIMIT_INFO = 9
_VALID_HISTORY_RANGES = ("1h", "24h", "7d", "30d")


def find_widgets_executable(app_dir: Path | None = None) -> Path | None:
    """Locate `rd-widgets.exe` in installed or local Cargo build directories."""
    root = app_dir if app_dir is not None else config.APP_DIR
    candidates = [
        root / "rd-widgets.exe",
        root / "app" / "desktop" / "widgets" / "native" / "target" / "release" / "rd-widgets.exe",
        root / "app" / "desktop" / "widgets" / "native" / "target" / "debug" / "rd-widgets.exe",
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
                ("ActiveProcessLimit", ctypes.DWORD),
                ("Affinity", ctypes.c_size_t),
                ("PriorityClass", ctypes.DWORD),
                ("SchedulingClass", ctypes.DWORD),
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


def _allow_set_foreground(pid: int) -> None:
    """Permit the background `rd-widgets.exe` process to bring its Widget Studio window to the front."""
    if os.name != "nt" or pid <= 0:
        return
    try:
        from ctypes import wintypes

        user32 = ctypes.windll.user32
        user32.AllowSetForegroundWindow.argtypes = [wintypes.DWORD]
        user32.AllowSetForegroundWindow.restype = wintypes.BOOL
        user32.AllowSetForegroundWindow(pid)
    except Exception:
        pass


class _ChildPipeWriter:
    """Single-owner non-blocking coalescing writer thread for one child's `stdin`."""

    def __init__(self, proc: subprocess.Popen[str], name: str) -> None:
        self._proc = proc
        self._lock = threading.Lock()
        self._cond = threading.Condition(self._lock)
        self._cmds: deque[str] = deque(maxlen=64)
        self._latest_config: str | None = None
        self._latest_telemetry: str | None = None
        self._latest_history: dict[str, str] = {}
        self._closed: bool = False
        self._thread = threading.Thread(target=self._run, name=name, daemon=True)
        self._thread.start()

    def send(self, message: dict[str, Any]) -> None:
        """Serialize and enqueue `message` without blocking on OS pipes."""
        try:
            line = json.dumps(message, separators=(",", ":")) + "\n"
        except (TypeError, ValueError):
            return
        msg_type = message.get("type")
        with self._cond:
            if self._closed:
                return
            if msg_type == "config":
                self._latest_config = line
            elif msg_type == "telemetry":
                self._latest_telemetry = line
            elif msg_type == "history":
                rk = str(message.get("range") or "24h")
                self._latest_history[rk] = line
            else:
                self._cmds.append(line)
            self._cond.notify()

    def close(self, *, send_quit: bool = False, join_timeout: float = 0.5) -> None:
        """Stop the writer thread (optionally writing a final `quit` cmd) and close `stdin`."""
        with self._cond:
            if send_quit and not self._closed:
                self._cmds.append('{"type":"cmd","action":"quit"}\n')
            self._closed = True
            self._cond.notify_all()
        if threading.current_thread() is not self._thread:
            self._thread.join(timeout=join_timeout)

    def _pop_next_unlocked(self) -> str | None:
        if self._latest_config is not None:
            line = self._latest_config
            self._latest_config = None
            return line
        if self._cmds:
            return self._cmds.popleft()
        if self._latest_telemetry is not None:
            line = self._latest_telemetry
            self._latest_telemetry = None
            return line
        if self._latest_history:
            rk = next(iter(self._latest_history))
            return self._latest_history.pop(rk)
        return None

    def _run(self) -> None:
        stdin = self._proc.stdin
        try:
            while True:
                with self._cond:
                    line = self._pop_next_unlocked()
                    while line is None and not self._closed:
                        self._cond.wait(timeout=1.0)
                        line = self._pop_next_unlocked()
                    if line is None and self._closed:
                        return
                if stdin is None or line is None:
                    continue
                try:
                    stdin.write(line)
                    stdin.flush()
                except (OSError, ValueError, RuntimeError):
                    with self._cond:
                        self._closed = True
                    return
        finally:
            if stdin is not None:
                try:
                    stdin.close()
                except (OSError, ValueError):
                    pass


def _shutdown_child(
    proc: subprocess.Popen[str] | None,
    job: int | None,
    writer: _ChildPipeWriter | None,
    label: str,
) -> None:
    """Gracefully terminate a child process and release all handles outside any lock."""
    if writer is not None:
        writer.close(send_quit=(proc is not None and proc.poll() is None))
    if proc is None:
        _close_job_handle(job)
        return

    try:
        if proc.poll() is None:
            try:
                proc.wait(timeout=2.0)
            except subprocess.TimeoutExpired:
                proc.terminate()
                try:
                    proc.wait(timeout=2.0)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    try:
                        proc.wait(timeout=1.0)
                    except subprocess.TimeoutExpired:
                        pass
        else:
            try:
                proc.wait(timeout=0)
            except subprocess.TimeoutExpired:
                pass
    except Exception as exc:
        logger.debug("Error stopping %s: %s", label, exc)
    finally:
        for stream in (proc.stdout, proc.stderr):
            if stream is not None:
                try:
                    stream.close()
                except (OSError, ValueError):
                    pass
        _close_job_handle(job)


class RustWidgetHost:
    """Supervises the `rd-widgets.exe` overlay and Studio processes and routes telemetry & commands."""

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
        self._hub: TelemetryHub | None = None
        self._sub: Subscription | None = None
        self._sub_topics: frozenset[str] = frozenset()
        self._sub_interval: float = 1.0

        # Multi-widget telemetry requirements (per-NIC samplers & per-sort top processes).
        self._custom_nic_samplers: dict[str, NetworkSampler] = {}
        self._proc_sorts: dict[str, int] = {}
        self._top_procs_cache: dict[str, list[dict[str, Any]]] = {}
        self._top_procs_mono: dict[str, float] = {}

        # Decoupled telemetry worker so TelemetryHub._run never blocks on psutil or pipes.
        self._telemetry_wake = threading.Event()
        self._telemetry_stop: threading.Event | None = None
        self._telemetry_thread: threading.Thread | None = None
        self._pending_snapshot: dict[str, Any] | None = None

        # Per-thread history poller (never reuses a mutable stop Event across generations).
        self._history_ranges: frozenset[str] = frozenset()
        self._history_stop: threading.Event | None = None
        self._history_wake = threading.Event()
        self._history_thread: threading.Thread | None = None
        self._history_initialized: bool = False

        # Overlay child state
        self._proc: subprocess.Popen[str] | None = None
        self._job_handle: int | None = None
        self._writer: _ChildPipeWriter | None = None

        # On-demand Widget Studio child state
        self._studio_proc: subprocess.Popen[str] | None = None
        self._studio_job_handle: int | None = None
        self._studio_writer: _ChildPipeWriter | None = None
        self._studio_ack_seq: int = 0
        self._studio_selected_id: str = ""

        self._last_telemetry_payload: dict[str, Any] | None = None
        self._stopping: bool = False
        self._restart_attempts: int = 0
        self._last_start_mono: float = 0.0
        self._cached_interfaces: list[str] = []
        self._interfaces_mono: float = 0.0

    def executable_path(self) -> Path | None:
        if self._explicit_exe is not None:
            return self._explicit_exe if self._explicit_exe.is_file() else None
        return find_widgets_executable()

    def is_available(self) -> bool:
        return self.executable_path() is not None

    # ── Interface cache (runs outside self._lock) ─────────────────────────────

    def _get_interfaces(self, *, refresh: bool = False) -> list[str]:
        now = time.monotonic()
        with self._lock:
            cached = list(self._cached_interfaces)
            age = now - self._interfaces_mono
        if not refresh and cached and age < 30.0:
            return cached
        try:
            fresh = [item["name"] for item in list_network_interfaces()]
        except Exception as exc:
            logger.debug("list_network_interfaces failed: %s", exc)
            return cached
        with self._lock:
            self._cached_interfaces = fresh
            self._interfaces_mono = time.monotonic()
        return list(fresh)

    def _make_config_payload(
        self,
        *,
        refresh_interfaces: bool = False,
        include_ack: bool = False,
    ) -> dict[str, Any]:
        interfaces = self._get_interfaces(refresh=refresh_interfaces)
        state = self.store.snapshot()
        payload: dict[str, Any] = {
            "type": "config",
            "state": state,
            "interfaces": interfaces,
        }
        if include_ack:
            with self._lock:
                payload["ack_seq"] = self._studio_ack_seq
        return payload

    def _push_config(
        self,
        *,
        to_overlay: bool = True,
        to_studio: bool = True,
        refresh_interfaces: bool = False,
    ) -> None:
        with self._lock:
            ov_w = self._writer if (to_overlay and self._proc is not None and self._proc.poll() is None) else None
            st_w = self._studio_writer if (to_studio and self._studio_proc is not None and self._studio_proc.poll() is None) else None
            ack_seq = self._studio_ack_seq
        if ov_w is None and st_w is None:
            return
        interfaces = self._get_interfaces(refresh=refresh_interfaces)
        state = self.store.snapshot()
        if ov_w is not None:
            ov_w.send({"type": "config", "state": state, "interfaces": interfaces})
        if st_w is not None:
            st_w.send({
                "type": "config",
                "state": state,
                "interfaces": interfaces,
                "ack_seq": ack_seq,
            })

    # ── Hub lifecycle ─────────────────────────────────────────────────────────

    def attach_hub(self, hub: TelemetryHub) -> None:
        to_stop: list[tuple[subprocess.Popen[str] | None, int | None, _ChildPipeWriter | None, str]] = []
        with self._lock:
            if self._hub is hub and not self._stopping:
                return
            self._hub = hub
            self._stopping = False
            self._reconcile_unlocked(to_stop)
        for proc, job, writer, lbl in to_stop:
            _shutdown_child(proc, job, writer, lbl)

    def detach_hub(self) -> None:
        with self._lock:
            if (
                self._stopping
                and self._hub is None
                and self._proc is None
                and self._studio_proc is None
            ):
                return
            self._stopping = True
            self._unsubscribe_unlocked()
            self._stop_telemetry_worker_unlocked()
            self._stop_history_thread_unlocked()
            self._hub = None
            ov = self._detach_overlay_unlocked()
            st = self._detach_studio_unlocked()
        _shutdown_child(*ov, "rd-widgets.exe")
        _shutdown_child(*st, "Widget Studio")

    # ── Widget actions (called from tray or tests) ────────────────────────────

    def is_widget_visible(self, widget_id: str) -> bool:
        cfg = self.store.get_widget(widget_id)
        return bool(cfg and cfg.get("visible"))

    def list_widgets(self) -> list[tuple[str, str, bool]]:
        """Return [(widget_id, label, visible), ...] across built-in and custom widgets."""
        snap = self.store.snapshot()
        return [
            (wid, str(cfg.get("label") or wid), bool(cfg.get("visible")))
            for wid, cfg in snap.get("widgets", {}).items()
        ]

    def toggle_widget(self, widget_id: str) -> bool:
        cfg = self.store.get_widget(widget_id)
        if cfg is None:
            return False
        return self.set_widget_visible(widget_id, not bool(cfg.get("visible")))

    def set_widget_visible(self, widget_id: str, visible: bool) -> bool:
        updated = self.store.update_widget(widget_id, visible=bool(visible))
        self.sync()
        return bool(updated["visible"])

    def sync(self, *, refresh_interfaces: bool = False) -> None:
        """Reconcile child processes with current store state and push updated config."""
        to_stop: list[tuple[subprocess.Popen[str] | None, int | None, _ChildPipeWriter | None, str]] = []
        with self._lock:
            was_running = self._proc is not None and self._proc.poll() is None
            self._reconcile_unlocked(to_stop)
        for proc, job, writer, lbl in to_stop:
            _shutdown_child(proc, job, writer, lbl)
        self._push_config(
            to_overlay=was_running,
            to_studio=True,
            refresh_interfaces=refresh_interfaces,
        )

    def open_settings(self, widget_id: str | None = None) -> bool:
        """Launch or focus the on-demand `rd-widgets.exe --studio` native UI."""
        exe = self.executable_path()
        if exe is None:
            logger.warning("rd-widgets.exe not found; cannot open Widget Studio.")
            return False

        # Refresh NIC list outside self._lock before launching/focusing Studio.
        interfaces = self._get_interfaces(refresh=True)
        to_stop: list[tuple[subprocess.Popen[str] | None, int | None, _ChildPipeWriter | None, str]] = []

        with self._lock:
            if widget_id:
                self._studio_selected_id = widget_id

            if self._studio_proc is not None and self._studio_proc.poll() is None:
                _allow_set_foreground(self._studio_proc.pid)
                st_w = self._studio_writer
                ack_seq = self._studio_ack_seq
                self._reconcile_unlocked(to_stop)
                if st_w is not None:
                    st_w.send({
                        "type": "config",
                        "state": self.store.snapshot(),
                        "interfaces": interfaces,
                        "ack_seq": ack_seq,
                    })
                    st_w.send({
                        "type": "cmd",
                        "action": "focus",
                        "widget_id": widget_id or "",
                    })
                reuse_ok = True
            else:
                reuse_ok = False
                cmd = [str(exe), "--studio"]
                if widget_id:
                    cmd.extend(["--widget", widget_id])

                kwargs: dict[str, Any] = {}
                if os.name == "nt":
                    kwargs["creationflags"] = getattr(subprocess, "CREATE_NO_WINDOW", 0)

                try:
                    proc = subprocess.Popen(
                        cmd,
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
                    logger.error("Failed launching Widget Studio (%s): %s", exe, exc)
                    return False

                writer = _ChildPipeWriter(proc, name="rd-studio-stdin")
                self._studio_proc = proc
                self._studio_job_handle = _attach_kill_on_close_job(proc)
                self._studio_writer = writer
                self._studio_ack_seq = 0
                _allow_set_foreground(proc.pid)
                logger.info("Started Widget Studio %s --studio (pid=%d)", exe.name, proc.pid)

                # Start reader threads BEFORE enqueueing initial config so stdout never backs up.
                threading.Thread(
                    target=self._read_studio_stdout_loop,
                    args=(proc,),
                    name="rd-studio-stdout",
                    daemon=True,
                ).start()
                threading.Thread(
                    target=self._read_stderr_loop,
                    args=(proc,),
                    name="rd-studio-stderr",
                    daemon=True,
                ).start()

                writer.send({
                    "type": "config",
                    "state": self.store.snapshot(),
                    "interfaces": interfaces,
                    "ack_seq": 0,
                })
                if self._last_telemetry_payload is not None:
                    writer.send(self._last_telemetry_payload)

                self._reconcile_unlocked(to_stop)

        for proc, job, writer, lbl in to_stop:
            _shutdown_child(proc, job, writer, lbl)
        return True if reuse_ok else True

    def hide_all(self) -> None:
        self.store.hide_all()
        self._push_config(to_overlay=True, to_studio=True, refresh_interfaces=False)
        to_stop: list[tuple[subprocess.Popen[str] | None, int | None, _ChildPipeWriter | None, str]] = []
        with self._lock:
            self._reconcile_unlocked(to_stop)
        for proc, job, writer, lbl in to_stop:
            _shutdown_child(proc, job, writer, lbl)

    def reset_positions(self) -> None:
        self.store.reset_positions()
        self._push_config(to_overlay=True, to_studio=True, refresh_interfaces=False)
        with self._lock:
            if self._writer is not None and self._proc is not None and self._proc.poll() is None:
                self._writer.send({"type": "cmd", "action": "reset_positions"})

    # ── Internal orchestration ────────────────────────────────────────────────

    def _needed_telemetry(
        self,
        state: dict[str, Any],
        *,
        studio_alive: bool = False,
        selected_studio_wid: str = "",
    ) -> tuple[frozenset[str], float, frozenset[str], dict[str, int]]:
        """Compute (topics, min_interval_s, net_ifaces, proc_sorts)."""
        topics: set[str] = set()
        min_ms: int | None = None
        net_ifaces: set[str] = set()
        proc_sorts: dict[str, int] = {}

        def _inspect_widget(wid: str, cfg: dict[str, Any], *, include_interval: bool) -> None:
            nonlocal min_ms
            kind = cfg.get("kind", wid)
            topics.update(topics_for_widget(cfg))
            if include_interval:
                ms = int(cfg.get("refresh_ms", 1000))
                min_ms = ms if min_ms is None else min(min_ms, ms)
            opts = cfg.get("options") if isinstance(cfg.get("options"), dict) else {}
            blocks = cfg.get("blocks") if isinstance(cfg.get("blocks"), list) else []
            if blocks:
                for blk in blocks:
                    if not isinstance(blk, dict):
                        continue
                    btype = str(blk.get("type", "")).lower()
                    if btype == "network":
                        iface = str(blk.get("interface", "auto")).strip()
                        if iface and iface != "auto":
                            net_ifaces.add(iface)
                    elif btype == "top_processes":
                        cnt = min(10, max(1, int(blk.get("count", 5))))
                        sort_val = str(blk.get("sort_by", "cpu")).strip().lower()
                        if sort_val not in ("cpu", "memory", "gpu_memory"):
                            sort_val = "cpu"
                        proc_sorts[sort_val] = max(proc_sorts.get(sort_val, 0), cnt)
            elif kind == "net_speed":
                iface = str(opts.get("interface", "auto")).strip()
                if iface and iface != "auto":
                    net_ifaces.add(iface)
            elif kind == "system_hud" and opts.get("show_top_process", False):
                proc_sorts["cpu"] = max(proc_sorts.get("cpu", 0), 3)
            elif kind == "top_processes":
                cnt = min(10, max(1, int(opts.get("max_rows", 5))))
                sort_val = str(opts.get("sort_by", "cpu")).strip().lower()
                if sort_val not in ("cpu", "memory", "gpu_memory"):
                    sort_val = "cpu"
                proc_sorts[sort_val] = max(proc_sorts.get(sort_val, 0), cnt)

        widgets_map = state.get("widgets", {})
        for wid, cfg in widgets_map.items():
            if cfg.get("visible"):
                _inspect_widget(wid, cfg, include_interval=True)

        if studio_alive:
            topics.update({"cpu", "ram", "gpus", "network", "disk", "disks", "system"})
            proc_sorts["cpu"] = max(proc_sorts.get("cpu", 0), 5)
            if selected_studio_wid and selected_studio_wid in widgets_map:
                _inspect_widget(selected_studio_wid, widgets_map[selected_studio_wid], include_interval=False)
            min_ms = min(min_ms, 1000) if min_ms is not None else 1000

        interval_s = max(0.25, (min_ms or 1000) / 1000.0)
        return frozenset(topics), interval_s, frozenset(net_ifaces), proc_sorts

    def _reconcile_unlocked(
        self,
        to_stop: list[tuple[subprocess.Popen[str] | None, int | None, _ChildPipeWriter | None, str]],
    ) -> None:
        """Align overlay child process, telemetry worker, and TelemetryHub subscription."""
        state = self.store.snapshot()
        any_visible = any(w.get("visible") for w in state["widgets"].values())
        studio_alive = self._studio_proc is not None and self._studio_proc.poll() is None
        should_run_overlay = (not self._stopping) and any_visible

        if should_run_overlay:
            if not self._ensure_process_unlocked():
                should_run_overlay = False
        else:
            ov = self._detach_overlay_unlocked()
            if ov[0] is not None or ov[1] is not None or ov[2] is not None:
                to_stop.append((*ov, "rd-widgets.exe"))

        if self._stopping or (not should_run_overlay and not studio_alive):
            self._unsubscribe_unlocked()
            self._stop_telemetry_worker_unlocked()
            self._stop_history_thread_unlocked()
            return

        self._reconcile_history_unlocked(state, studio_alive=studio_alive)

        if self._hub is None:
            self._unsubscribe_unlocked()
            self._stop_telemetry_worker_unlocked()
            return

        topics, interval_s, net_ifaces, proc_sorts = self._needed_telemetry(
            state,
            studio_alive=studio_alive,
            selected_studio_wid=self._studio_selected_id,
        )

        # Invalidate cached sorts whose limit grew.
        for sort_k, limit in proc_sorts.items():
            if limit > self._proc_sorts.get(sort_k, 0):
                self._top_procs_mono[sort_k] = 0.0
        for stale_k in list(self._top_procs_cache.keys()):
            if stale_k not in proc_sorts:
                self._top_procs_cache.pop(stale_k, None)
                self._top_procs_mono.pop(stale_k, None)
        self._proc_sorts = proc_sorts

        # Reconcile per-NIC samplers.
        for stale_nic in list(self._custom_nic_samplers.keys()):
            if stale_nic not in net_ifaces:
                self._custom_nic_samplers.pop(stale_nic, None)
        for iface in net_ifaces:
            if iface not in self._custom_nic_samplers:
                self._custom_nic_samplers[iface] = NetworkSampler(interface=iface)

        want_any = bool(topics or proc_sorts)
        if not want_any:
            self._unsubscribe_unlocked()
            self._stop_telemetry_worker_unlocked()
            return

        self._ensure_telemetry_worker_unlocked()

        needs_resub = (
            self._sub is None
            or self._sub.closed
            or self._sub_topics != topics
            or abs(self._sub_interval - interval_s) > 0.01
        )
        if needs_resub:
            self._unsubscribe_unlocked()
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

    def _ensure_telemetry_worker_unlocked(self) -> None:
        if self._telemetry_thread is not None and self._telemetry_thread.is_alive():
            return
        stop_ev = threading.Event()
        self._telemetry_stop = stop_ev
        self._telemetry_wake.clear()
        t = threading.Thread(
            target=self._telemetry_worker_loop,
            args=(stop_ev,),
            name="rd-widgets-telemetry",
            daemon=True,
        )
        self._telemetry_thread = t
        t.start()

    def _stop_telemetry_worker_unlocked(self) -> None:
        if self._telemetry_stop is not None:
            self._telemetry_stop.set()
            self._telemetry_stop = None
        self._pending_snapshot = None
        self._telemetry_wake.set()
        self._telemetry_thread = None

    def _reconcile_history_unlocked(
        self, state: dict[str, Any], *, studio_alive: bool = False
    ) -> None:
        ranges: set[str] = set()
        widgets_map = state.get("widgets", {})

        def _collect_ranges(wid: str, cfg: dict[str, Any]) -> None:
            blocks = cfg.get("blocks") if isinstance(cfg.get("blocks"), list) else []
            if blocks:
                for blk in blocks:
                    if isinstance(blk, dict) and blk.get("type") in ("history_summary", "top_apps_history"):
                        rk = str(blk.get("range", "24h")).strip()
                        ranges.add(rk if rk in _VALID_HISTORY_RANGES else "24h")
            else:
                kind = cfg.get("kind", wid)
                if kind in ("history_summary", "top_apps_history"):
                    opts = cfg.get("options") if isinstance(cfg.get("options"), dict) else {}
                    rk = str(opts.get("range", "24h")).strip()
                    ranges.add(rk if rk in _VALID_HISTORY_RANGES else "24h")

        for wid, cfg in widgets_map.items():
            if cfg.get("visible"):
                _collect_ranges(wid, cfg)

        if studio_alive:
            ranges.add("24h")
            if self._studio_selected_id and self._studio_selected_id in widgets_map:
                _collect_ranges(self._studio_selected_id, widgets_map[self._studio_selected_id])

        new_ranges = frozenset(ranges)
        if not new_ranges:
            self._stop_history_thread_unlocked()
            return

        changed = new_ranges != self._history_ranges
        self._history_ranges = new_ranges
        if self._history_thread is None or not self._history_thread.is_alive():
            stop_ev = threading.Event()
            self._history_stop = stop_ev
            self._history_wake.set()
            t = threading.Thread(
                target=self._history_loop,
                args=(stop_ev,),
                name="rd-widgets-history",
                daemon=True,
            )
            self._history_thread = t
            t.start()
        elif changed:
            self._history_wake.set()

    def _stop_history_thread_unlocked(self) -> None:
        self._history_ranges = frozenset()
        if self._history_stop is not None:
            self._history_stop.set()
            self._history_stop = None
        self._history_wake.set()
        self._history_thread = None

    def _history_loop(self, stop_event: threading.Event) -> None:
        while not stop_event.is_set():
            self._history_wake.wait(timeout=30.0)
            self._history_wake.clear()
            if stop_event.is_set():
                return
            try:
                with self._lock:
                    ranges = set(self._history_ranges)
                    ov_w = self._writer if (self._proc is not None and self._proc.poll() is None) else None
                    st_w = self._studio_writer if (self._studio_proc is not None and self._studio_proc.poll() is None) else None
                    hub = self._hub
                if not ranges or (ov_w is None and st_w is None):
                    continue
                node_id = hub.node_id if hub is not None else config.NODE_ID
                cpu_count = os.cpu_count() or 1
                try:
                    gpu_count = sum(
                        1 for g in gpu_collector.get_gpu_stats() if gpu_collector.has_gpu_telemetry(g)
                    )
                except Exception:
                    gpu_count = 0
                for rk in sorted(ranges):
                    if stop_event.is_set():
                        return
                    payload = self._build_history_payload(rk, cpu_count, gpu_count, node_id)
                    if payload is not None:
                        if ov_w is not None:
                            ov_w.send(payload)
                        if st_w is not None:
                            st_w.send(payload)
            except Exception:
                logger.exception("Widget history poller iteration failed")

    def _build_history_payload(
        self,
        range_key: str,
        cpu_count: int,
        gpu_count: int,
        node_id: str,
    ) -> dict[str, Any] | None:
        try:
            if not self._history_initialized:
                history_store.init_history()
                self._history_initialized = True
            res = history_store.query_history(
                range_key,
                time.time(),
                cpu_count=cpu_count,
                gpu_count=gpu_count,
                node_id=node_id,
            )
        except Exception as exc:
            logger.debug("Widget history query (%s) failed: %s", range_key, exc)
            return None

        host_rows = res.get("host") or []
        gpu_rows = res.get("gpus") or []
        totals = res.get("totals") or []

        def _downsample(vals: list[float], cap: int = 48) -> list[float]:
            if len(vals) <= cap:
                return [round(v, 1) for v in vals]
            step = len(vals) / cap
            return [round(vals[min(len(vals) - 1, int(i * step))], 1) for i in range(cap)]

        cpu_vals = [float(r.get("cpu_avg") or 0.0) for r in host_rows]
        ram_vals = [float(r.get("ram_avg") or 0.0) for r in host_rows]
        cpu_peak = max((float(r.get("cpu_max") or 0.0) for r in host_rows), default=0.0)
        ram_peak = max((float(r.get("ram_max") or 0.0) for r in host_rows), default=0.0)

        gpu_by_t: dict[int, list[float]] = {}
        gpu_peak = 0.0
        for g in gpu_rows:
            t_val = int(g.get("t") or 0)
            u = float(g.get("util_avg") or 0.0)
            gpu_by_t.setdefault(t_val, []).append(u)
            gpu_peak = max(gpu_peak, float(g.get("util_max") or 0.0))
        gpu_vals = [sum(v) / len(v) for _t, v in sorted(gpu_by_t.items())]

        top_apps = [
            {
                "project": str(row.get("project") or ""),
                "cpu_core_hours": round(float(row.get("cpu_core_hours") or 0.0), 2),
                "gpu_hours": round(float(row.get("gpu_hours") or 0.0), 2),
                "ram_avg_mb": round(float(row.get("ram_avg_mb") or 0.0), 1),
                "gpu_mem_peak_mb": round(float(row.get("gpu_mem_peak_mb") or 0.0), 1),
                "active_hours": round(float(row.get("active_hours") or 0.0), 2),
            }
            for row in totals[:8]
        ]

        return {
            "type": "history",
            "range": range_key,
            "samples": len(host_rows),
            "cpu_series": _downsample(cpu_vals),
            "ram_series": _downsample(ram_vals),
            "gpu_series": _downsample(gpu_vals),
            "cpu_avg": round(sum(cpu_vals) / len(cpu_vals), 1) if cpu_vals else None,
            "cpu_peak": round(cpu_peak, 1) if host_rows else None,
            "ram_avg": round(sum(ram_vals) / len(ram_vals), 1) if ram_vals else None,
            "ram_peak": round(ram_peak, 1) if host_rows else None,
            "gpu_avg": round(sum(gpu_vals) / len(gpu_vals), 1) if gpu_vals else None,
            "gpu_peak": round(gpu_peak, 1) if gpu_vals else None,
            "top_apps": top_apps,
        }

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

        writer = _ChildPipeWriter(proc, name="rd-widgets-stdin")
        self._proc = proc
        self._last_start_mono = time.monotonic()
        self._job_handle = _attach_kill_on_close_job(proc)
        self._writer = writer
        logger.info("Started desktop widget host %s (pid=%d)", exe.name, proc.pid)

        threading.Thread(
            target=self._read_stdout_loop,
            args=(proc,),
            name="rd-widgets-stdout",
            daemon=True,
        ).start()
        threading.Thread(
            target=self._read_stderr_loop,
            args=(proc,),
            name="rd-widgets-stderr",
            daemon=True,
        ).start()

        writer.send({
            "type": "config",
            "state": self.store.snapshot(),
            "interfaces": list(self._cached_interfaces),
        })
        return True

    def _detach_overlay_unlocked(
        self,
    ) -> tuple[subprocess.Popen[str] | None, int | None, _ChildPipeWriter | None]:
        proc = self._proc
        job = self._job_handle
        writer = self._writer
        self._proc = None
        self._job_handle = None
        self._writer = None
        return proc, job, writer

    def _detach_studio_unlocked(
        self,
    ) -> tuple[subprocess.Popen[str] | None, int | None, _ChildPipeWriter | None]:
        proc = self._studio_proc
        job = self._studio_job_handle
        writer = self._studio_writer
        self._studio_proc = None
        self._studio_job_handle = None
        self._studio_writer = None
        return proc, job, writer

    # ── Telemetry delivery (O(1) callback -> dedicated worker thread) ─────────

    def _on_telemetry_snapshot(self, snapshot: dict[str, Any]) -> None:
        """O(1) non-blocking TelemetryHub callback; heavy work runs on `rd-widgets-telemetry`."""
        with self._lock:
            self._pending_snapshot = snapshot
        self._telemetry_wake.set()

    def _telemetry_worker_loop(self, stop_event: threading.Event) -> None:
        while not stop_event.is_set():
            self._telemetry_wake.wait(timeout=1.0)
            self._telemetry_wake.clear()
            if stop_event.is_set():
                return
            try:
                with self._lock:
                    snapshot = self._pending_snapshot
                    self._pending_snapshot = None
                    if snapshot is None:
                        continue
                    ov_w = self._writer if (self._proc is not None and self._proc.poll() is None) else None
                    st_w = self._studio_writer if (self._studio_proc is not None and self._studio_proc.poll() is None) else None
                    nic_samplers = dict(self._custom_nic_samplers)
                    proc_sorts = dict(self._proc_sorts)
                    cached_procs = dict(self._top_procs_cache)
                    cached_mono = dict(self._top_procs_mono)

                if ov_w is None and st_w is None:
                    continue

                payload: dict[str, Any] = {
                    "type": "telemetry",
                    "ts": snapshot.get("timestamp", time.time()),
                }
                for key in ("cpu", "ram", "gpus", "network", "disk", "disks", "system"):
                    if key in snapshot:
                        payload[key] = snapshot[key]

                if nic_samplers:
                    net_map: dict[str, Any] = {}
                    for iface, sampler in nic_samplers.items():
                        try:
                            net_map[iface] = sampler.sample()
                        except Exception as exc:
                            logger.debug("Custom NIC sample (%s) failed: %s", iface, exc)
                    if net_map:
                        payload["network_by_iface"] = net_map

                if proc_sorts:
                    now_mono = time.monotonic()
                    sorts_out: dict[str, list[dict[str, Any]]] = {}
                    updated_cache: dict[str, list[dict[str, Any]]] = {}
                    updated_mono: dict[str, float] = {}
                    for sort_key, limit in proc_sorts.items():
                        last_t = cached_mono.get(sort_key, 0.0)
                        rows = cached_procs.get(sort_key)
                        if rows is None or (now_mono - last_t) >= 2.0 or len(rows) < limit:
                            try:
                                top = processes_collector.get_top_processes(limit=limit, sort_by=sort_key)
                                rows = [
                                    {
                                        "pid": int(p.get("pid", 0)),
                                        "name": str(p.get("name", "")),
                                        "group": str(p.get("group") or p.get("name") or ""),
                                        "cpu_percent": float(p.get("cpu_percent") or 0.0),
                                        "memory_mb": float(p.get("memory_mb") or 0.0),
                                        "gpu_memory_mb": p.get("gpu_memory_mb"),
                                    }
                                    for p in (top.get("processes") or [])[:limit]
                                ]
                                updated_cache[sort_key] = rows
                                updated_mono[sort_key] = now_mono
                            except Exception as exc:
                                logger.debug("Widget top-process sample (%s) failed: %s", sort_key, exc)
                                rows = rows or []
                        sorts_out[sort_key] = rows

                    if updated_cache:
                        with self._lock:
                            self._top_procs_cache.update(updated_cache)
                            self._top_procs_mono.update(updated_mono)

                    payload["top_processes_by_sort"] = sorts_out
                    primary = sorts_out.get("cpu") or next(iter(sorts_out.values()), [])
                    payload["top_processes"] = primary

                self._last_telemetry_payload = payload
                if ov_w is not None:
                    ov_w.send(payload)
                if st_w is not None:
                    st_w.send(payload)
            except Exception:
                logger.exception("Widget telemetry worker iteration failed")

    # ── Stdout / stderr readers (OSError isolated strictly to pipe reads) ─────

    def _read_stderr_loop(self, proc: subprocess.Popen[str]) -> None:
        if proc.stderr is None:
            return
        try:
            for line in proc.stderr:
                msg = line.rstrip()
                if msg:
                    logger.warning("rd-widgets stderr: %s", msg)
        except (OSError, ValueError):
            pass

    def _read_stdout_loop(self, proc: subprocess.Popen[str]) -> None:
        if proc.stdout is None:
            return
        try:
            while True:
                try:
                    raw = proc.stdout.readline()
                except (OSError, ValueError):
                    break
                if not raw:
                    break
                line = raw.strip()
                if not line:
                    continue
                try:
                    msg = json.loads(line)
                except json.JSONDecodeError:
                    logger.warning("Ignoring malformed rd-widgets message: %s", line[:120])
                    continue
                if isinstance(msg, dict):
                    try:
                        self._handle_child_message(msg, from_studio=False)
                    except Exception:
                        logger.exception("Error handling rd-widgets message %r", msg.get("type"))
        finally:
            self._handle_child_exit(proc)

    def _read_studio_stdout_loop(self, proc: subprocess.Popen[str]) -> None:
        if proc.stdout is None:
            return
        try:
            while True:
                try:
                    raw = proc.stdout.readline()
                except (OSError, ValueError):
                    break
                if not raw:
                    break
                line = raw.strip()
                if not line:
                    continue
                try:
                    msg = json.loads(line)
                except json.JSONDecodeError:
                    logger.warning("Ignoring malformed rd-studio message: %s", line[:120])
                    continue
                if isinstance(msg, dict):
                    try:
                        self._handle_child_message(msg, from_studio=True)
                    except Exception:
                        logger.exception("Error handling rd-studio message %r", msg.get("type"))
        finally:
            self._handle_studio_exit(proc)

    def _handle_studio_exit(self, proc: subprocess.Popen[str]) -> None:
        to_stop: list[tuple[subprocess.Popen[str] | None, int | None, _ChildPipeWriter | None, str]] = []
        with self._lock:
            if self._studio_proc is not proc:
                return
            old_proc, old_job, old_writer = self._detach_studio_unlocked()
            logger.info("Widget Studio closed (0 MB idle).")
            if not self._stopping:
                self._reconcile_unlocked(to_stop)
        _shutdown_child(old_proc, old_job, old_writer, "Widget Studio")
        for p, j, w, lbl in to_stop:
            _shutdown_child(p, j, w, lbl)

    def _handle_child_message(self, msg: dict[str, Any], *, from_studio: bool = False) -> None:
        msg_type = msg.get("type")
        if msg_type == "ready":
            if not from_studio:
                self._restart_attempts = 0
            logger.info(
                "%s ready (version=%s)",
                "rd-studio" if from_studio else "rd-widgets",
                msg.get("version", "unknown"),
            )
        elif msg_type == "state_changed":
            new_state = msg.get("state")
            if isinstance(new_state, dict):
                seq = int(msg.get("seq") or 0)
                self.store.replace_state(new_state)
                to_stop: list[tuple[subprocess.Popen[str] | None, int | None, _ChildPipeWriter | None, str]] = []
                with self._lock:
                    if from_studio and seq > self._studio_ack_seq:
                        self._studio_ack_seq = seq
                    was_running = self._proc is not None and self._proc.poll() is None
                    self._reconcile_unlocked(to_stop)
                for p, j, w, lbl in to_stop:
                    _shutdown_child(p, j, w, lbl)
                if from_studio:
                    self._push_config(to_overlay=was_running, to_studio=True, refresh_interfaces=False)
                else:
                    self._push_config(to_overlay=False, to_studio=True, refresh_interfaces=False)
        elif msg_type == "widget_moved":
            wid = str(msg.get("widget_id") or "").strip()
            if wid and "x" in msg and "y" in msg:
                self.store.move_widget(wid, int(msg["x"]), int(msg["y"]))
                self._push_config(to_overlay=False, to_studio=True, refresh_interfaces=False)
        elif msg_type == "widget_patch":
            wid = str(msg.get("widget_id") or "").strip()
            patch = msg.get("patch")
            if wid and isinstance(patch, dict):
                self.store.patch_widget(wid, patch)
                to_stop = []
                with self._lock:
                    self._reconcile_unlocked(to_stop)
                for p, j, w, lbl in to_stop:
                    _shutdown_child(p, j, w, lbl)
                self._push_config(to_overlay=False, to_studio=True, refresh_interfaces=False)
        elif msg_type == "studio_selection":
            wid = str(msg.get("widget_id") or "").strip()
            to_stop = []
            with self._lock:
                if wid != self._studio_selected_id:
                    self._studio_selected_id = wid
                    self._reconcile_unlocked(to_stop)
            for p, j, w, lbl in to_stop:
                _shutdown_child(p, j, w, lbl)
        elif msg_type == "action":
            action = msg.get("action")
            if action == "open_dashboard" and self._on_open_dashboard is not None:
                try:
                    self._on_open_dashboard()
                except Exception:
                    logger.exception("open_dashboard callback failed")
            elif action == "open_studio":
                wid = str(msg.get("widget_id") or "").strip() or None
                threading.Thread(
                    target=self.open_settings,
                    args=(wid,),
                    name="rd-open-studio",
                    daemon=True,
                ).start()

    def _handle_child_exit(self, proc: subprocess.Popen[str]) -> None:
        delay: float | None = None
        with self._lock:
            if self._proc is not proc:
                return
            code = proc.poll()
            old_proc, old_job, old_writer = self._detach_overlay_unlocked()

            if not self._stopping:
                state = self.store.snapshot()
                any_visible = any(w.get("visible") for w in state["widgets"].values())
                studio_alive = self._studio_proc is not None and self._studio_proc.poll() is None
                if not any_visible:
                    if not studio_alive:
                        self._unsubscribe_unlocked()
                        self._stop_telemetry_worker_unlocked()
                        self._stop_history_thread_unlocked()
                else:
                    if (time.monotonic() - self._last_start_mono) > 30.0:
                        self._restart_attempts = 0
                    self._restart_attempts += 1
                    if self._restart_attempts > 3:
                        logger.error(
                            "rd-widgets exited unexpectedly (code=%s) too many times; pausing widgets.",
                            code,
                        )
                        if not studio_alive:
                            self._unsubscribe_unlocked()
                            self._stop_telemetry_worker_unlocked()
                    else:
                        delay = min(5.0, float(self._restart_attempts))
                        logger.warning(
                            "rd-widgets exited (code=%s); restarting in %.1fs.", code, delay
                        )

        _shutdown_child(old_proc, old_job, old_writer, "rd-widgets.exe")

        if delay is not None:
            time.sleep(delay)
            to_stop: list[tuple[subprocess.Popen[str] | None, int | None, _ChildPipeWriter | None, str]] = []
            with self._lock:
                if not self._stopping:
                    self._reconcile_unlocked(to_stop)
            for p, j, w, lbl in to_stop:
                _shutdown_child(p, j, w, lbl)
