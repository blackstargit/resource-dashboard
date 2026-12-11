"""
app/collectors/processes.py
===========================
System process list and backend-process self-monitoring.

The module-level _process_cache retains psutil.Process objects between
requests so that cpu_percent() has a meaningful prior-interval baseline
(first call always returns 0.0 — subsequent calls return real deltas).
"""
import os
import sqlite3
import threading
import time
from typing import Any, Dict

from app.core import config
from app.core.logging import get_logger
from app.collectors.gpu import NVML_AVAILABLE, get_gpu_process_info
from app.history.projects import apply_rules, read_cmdline, redact_cmdline, resolve_project
from app.history.store import list_rules

logger = get_logger("collectors.processes")

try:
    import psutil
    PSUTIL_AVAILABLE = True
except ImportError:
    psutil = None  # type: ignore[assignment]
    PSUTIL_AVAILABLE = False
    logger.warning("psutil not available — process monitoring disabled.")

DEFAULT_PROCESS_LIMIT = 25
MAX_PROCESS_LIMIT = 100

# Retained between requests to give cpu_percent() a valid baseline.
_process_cache: Dict[int, Any] = {}
# Immutable per-PID metadata: pid -> (grouping_mode, raw_cmdline, redacted_cmdline, group).
_meta_cache: Dict[int, tuple[str, str, str, str]] = {}

_self_proc_lock = threading.Lock()
_self_proc: Any = None
if PSUTIL_AVAILABLE:
    try:
        _self_proc = psutil.Process()
        _self_proc.cpu_percent(interval=None)
    except Exception as exc:
        logger.debug("Initial self-process CPU prime failed: %s", exc)
        _self_proc = None


def get_process_stats() -> dict:
    """Return CPU and memory stats for the current (backend) process."""
    if not PSUTIL_AVAILABLE:
        return {"error": "psutil not available"}

    try:
        global _self_proc
        with _self_proc_lock:
            if _self_proc is None:
                _self_proc = psutil.Process()
                _self_proc.cpu_percent(interval=None)
            proc = _self_proc
            cpu_pct = proc.cpu_percent(interval=None)
            mem_info = proc.memory_info()
            mem_pct = proc.memory_percent()
            num_threads = proc.num_threads()
            if hasattr(proc, "num_fds"):
                open_handles = proc.num_fds()
            elif hasattr(proc, "num_handles"):
                open_handles = proc.num_handles()
            else:
                open_handles = None
        return {
            "cpu_percent": round(cpu_pct, 2),
            "memory_mb": round(mem_info.rss / (1024**2), 2),
            "memory_percent": round(mem_pct, 2),
            "num_threads": num_threads,
            "num_fds": open_handles,
        }
    except Exception as exc:
        logger.error("Error getting process stats: %s", exc)
        return {"error": str(exc)}


def get_top_processes(
    limit: int = DEFAULT_PROCESS_LIMIT,
    sort_by: str = "cpu",
    search: str = "",
) -> Dict[str, Any]:
    """
    Return the top N processes sorted by cpu, memory, or gpu_memory.

    When `search` is non-empty, filters all live host processes by case-insensitive
    substring match on name or PID before slicing to `limit`, keeping wire payload
    and per-PID cmdline/project lookups bounded to at most `limit` rows.
    """
    if not PSUTIL_AVAILABLE:
        return {
            "processes": [],
            "total_shown": 0,
            "total_matched": 0,
            "sort_by": sort_by,
            "gpu_available": NVML_AVAILABLE,
            "timestamp": 0.0,
        }

    gpu_map = get_gpu_process_info()
    cpu_count = psutil.cpu_count() or 1
    processes: list = []
    seen_pids: set = set()
    is_windows = os.name == "nt"

    try:
        for proc in psutil.process_iter():
            try:
                pid = proc.pid
                if is_windows and pid == 0:
                    continue
                seen_pids.add(pid)

                # Reuse cached Process object for a valid cpu_percent baseline,
                # replacing it if the OS reused the PID for a new process.
                cached = _process_cache.get(pid)
                if cached is None or cached != proc:
                    _process_cache[pid] = proc
                    _meta_cache.pop(pid, None)
                    cached = proc

                with cached.oneshot():
                    if not is_windows and cached.status() == psutil.STATUS_ZOMBIE:
                        continue
                    raw_cpu = cached.cpu_percent(interval=None)
                    mem_info = cached.memory_info()
                    name = cached.name()
                    mem_pct = cached.memory_percent()

                gpu_info = gpu_map.get(pid)

                processes.append({
                    "pid": pid,
                    "name": name,
                    "cpu_percent": round(raw_cpu / cpu_count, 2),
                    "memory_mb": round(mem_info.rss / (1024**2), 2),
                    "memory_percent": round(mem_pct, 2),
                    "gpu_memory_mb": gpu_info["gpu_memory_mb"] if gpu_info else None,
                    "gpu_id": gpu_info["gpu_id"] if gpu_info else None,
                })
            except (psutil.NoSuchProcess, psutil.AccessDenied, psutil.ZombieProcess):
                continue
    except Exception as exc:
        logger.error("Error iterating processes: %s", exc)

    # Evict dead PIDs from caches
    for pid in set(_process_cache) - seen_pids:
        _process_cache.pop(pid, None)
        _meta_cache.pop(pid, None)

    query = search.strip().lower()
    if query:
        processes = [
            p for p in processes
            if query in p["name"].lower() or query in str(p["pid"])
        ]
    total_matched = len(processes)

    sort_key = {
        "cpu": lambda p: p["cpu_percent"],
        "memory": lambda p: p["memory_mb"],
        "gpu_memory": lambda p: p["gpu_memory_mb"] or 0.0,
    }.get(sort_by, lambda p: p["cpu_percent"])

    processes.sort(key=sort_key, reverse=True)

    # Project info only for the returned rows; immutable per-PID cmdline/group are cached
    # across polls while project rules are applied live on every call.
    top = processes[:limit]
    try:
        rules = list_rules()
    except sqlite3.Error:
        logger.exception("reading project rules failed; live list shows groups only")
        rules = []
    grouping_mode = getattr(config, "WINDOWS_PROCESS_GROUPING", "app") if is_windows else ""
    for p in top:
        pid = p["pid"]
        meta = _meta_cache.get(pid)
        if meta is None or meta[0] != grouping_mode:
            try:
                cmd = read_cmdline(_process_cache[pid])
                cacheable = True
            except (KeyError, psutil.Error):
                cmd = p["name"]
                cacheable = False
            group = resolve_project(pid)
            redacted = redact_cmdline(cmd)
            if cacheable:
                _meta_cache[pid] = (grouping_mode, cmd, redacted, group)
        else:
            _, cmd, redacted, group = meta
        # Rules match the raw cmdline; only the redacted form leaves the backend (plain HTTP).
        p.update(apply_rules(group, cmd, rules), cmdline=redacted)

    return {
        "processes": top,
        "total_shown": len(top),
        "total_matched": total_matched,
        "sort_by": sort_by,
        "gpu_available": NVML_AVAILABLE or bool(gpu_map),
        "timestamp": time.time(),
    }


def kill_process(pid: int) -> None:
    """
    Terminate a process by PID (SIGTERM).

    Raises ProcessLookupError if the PID doesn't exist, PermissionError if
    denied or if the PID is this backend's own process.
    """
    if not PSUTIL_AVAILABLE:
        raise RuntimeError("psutil not available")
    if pid <= 0:
        raise PermissionError(f"Refusing to terminate system pid {pid}.")
    if pid == os.getpid():
        raise PermissionError("Refusing to terminate the monitoring backend itself.")

    try:
        psutil.Process(pid).terminate()
    except psutil.NoSuchProcess:
        raise ProcessLookupError(f"No process with pid {pid}")
    except psutil.AccessDenied:
        raise PermissionError(f"Access denied to terminate pid {pid}")
