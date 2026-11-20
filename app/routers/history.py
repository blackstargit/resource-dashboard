"""
app/routers/history.py
======================
REST endpoints for stored resource history (host and per-project usage).

All routes are prefixed at /api/v1/history.
"""
import time
from typing import Literal

import psutil
from fastapi import APIRouter, Query

from app.collectors.gpu import get_gpu_stats
from app.core.config import API_V1_PREFIX
from app.history.store import query_history, query_processes

router = APIRouter(prefix=f"{API_V1_PREFIX}/history")

Range = Literal["1h", "24h", "7d", "30d", "all"]


def _gpu_count() -> int:
    # Same derivation as the sampler, so per-project GPU-hours use its denominator.
    return len([g for g in get_gpu_stats() if "error" not in g]) or 1


@router.get("")
def get_history(range: Range = "24h"):
    """Host and per-project usage over the given range."""
    return query_history(range, time.time(), psutil.cpu_count() or 1, _gpu_count())


@router.get("/processes")
def get_history_processes(range: Range = "24h", project: str = Query(max_length=128)):
    """Per-process usage for one project over the given range."""
    procs = query_processes(range, project, time.time(), psutil.cpu_count() or 1)
    return {"project": project, "processes": procs}
