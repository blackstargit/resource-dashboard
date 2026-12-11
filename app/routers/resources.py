"""
app/routers/resources.py
========================
REST endpoints for system resource statistics.

All routes are prefixed at /api/v1/resources.
"""
import asyncio
import os
import time

from fastapi import APIRouter, HTTPException, Query
from fastapi.responses import JSONResponse

from app.core.config import ALLOW_PROCESS_KILL, API_V1_PREFIX
from app.collectors.cpu import get_cpu_stats, PSUTIL_AVAILABLE
from app.collectors.ram import get_ram_stats
from app.collectors.disk import get_disk_stats, get_all_disks
from app.collectors.gpu import get_gpu_stats, NVML_AVAILABLE
from app.collectors._win_gpu import get_win_adapters
from app.collectors.network import get_network_stats
from app.collectors.processes import (
    DEFAULT_PROCESS_LIMIT,
    MAX_PROCESS_LIMIT,
    get_process_stats,
    get_top_processes,
    kill_process,
)
from app.collectors.system import get_system_stats

router = APIRouter(prefix=f"{API_V1_PREFIX}/resources")


def collect_snapshot() -> dict:
    """Collect a full blocking resource snapshot (call via asyncio.to_thread)."""
    return {
        "cpu": get_cpu_stats(),
        "ram": get_ram_stats(),
        "disk": get_disk_stats(),
        "disks": get_all_disks(),
        "gpus": get_gpu_stats(),
        "network": get_network_stats(),
        "process": get_process_stats(),
        "system": get_system_stats(),
        "timestamp": time.time(),
    }


@router.get("/stats")
async def get_all_stats():
    """Return a single snapshot of all system resource statistics."""
    return await asyncio.to_thread(collect_snapshot)


@router.get("/health")
async def resource_health_check():
    """Report which monitoring capabilities are available on this host."""
    gpu_ok = NVML_AVAILABLE or (os.name == "nt" and bool(get_win_adapters()))
    return {
        "status": "healthy",
        "capabilities": {
            "cpu_monitoring": PSUTIL_AVAILABLE,
            "ram_monitoring": PSUTIL_AVAILABLE,
            "disk_monitoring": PSUTIL_AVAILABLE,
            "gpu_monitoring": gpu_ok,
            "process_kill": ALLOW_PROCESS_KILL,
        },
    }


@router.get("/processes")
def get_process_list(
    limit: int = DEFAULT_PROCESS_LIMIT,
    sort_by: str = "cpu",
    search: str = Query(default="", max_length=100),
):
    """Return the top N processes sorted by cpu, memory, or gpu_memory.

    Plain `def` on purpose: the process walk, cgroup/cmdline reads and `list_rules()`
    (SQLite) are blocking, so FastAPI runs this in its threadpool, off the event loop.
    """
    if sort_by not in ("cpu", "memory", "gpu_memory"):
        sort_by = "cpu"
    limit = max(1, min(MAX_PROCESS_LIMIT, limit))
    return JSONResponse(content=get_top_processes(limit=limit, sort_by=sort_by, search=search))


@router.delete("/processes/{pid}")
async def terminate_process(pid: int):
    """Terminate a process by PID (SIGTERM). Disabled unless ALLOW_PROCESS_KILL."""
    if not ALLOW_PROCESS_KILL:
        raise HTTPException(
            status_code=403,
            detail="Process termination is disabled. Set ALLOW_PROCESS_KILL=true.",
        )
    try:
        kill_process(pid)
    except ProcessLookupError as exc:
        raise HTTPException(status_code=404, detail=str(exc))
    except PermissionError as exc:
        raise HTTPException(status_code=403, detail=str(exc))
    return {"pid": pid, "terminated": True}
