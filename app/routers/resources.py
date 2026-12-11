"""
app/routers/resources.py
========================
REST endpoints for system resource statistics.

All routes are prefixed at /api/v1/resources.
"""
import asyncio

from fastapi import APIRouter, HTTPException, Query, Request
from fastapi.responses import JSONResponse

from app.collectors.processes import (
    DEFAULT_PROCESS_LIMIT,
    MAX_PROCESS_LIMIT,
    get_top_processes,
    kill_process,
)
from app.collectors.registry import build_default_registry
from app.core import config
from app.core.config import API_V1_PREFIX, AppFeatures, resolve_features
from app.core.telemetry import TelemetryHub

router = APIRouter(prefix=f"{API_V1_PREFIX}/resources")

_fallback_hub: TelemetryHub | None = None


def _get_fallback_hub() -> TelemetryHub:
    global _fallback_hub
    if _fallback_hub is None:
        _fallback_hub = TelemetryHub(
            registry=build_default_registry(),
            node_id=config.NODE_ID,
        )
    return _fallback_hub


def get_hub(request: Request) -> TelemetryHub:
    """Return the app's TelemetryHub, creating and attaching one if missing."""
    app = getattr(request, "app", None)
    state = getattr(app, "state", None)
    hub = getattr(state, "telemetry_hub", None) if state is not None else None
    if hub is None:
        node_id = getattr(state, "node_id", config.NODE_ID) if state is not None else config.NODE_ID
        hub = TelemetryHub(registry=build_default_registry(), node_id=node_id)
        if state is not None:
            state.telemetry_hub = hub
    return hub


def get_features(request: Request) -> AppFeatures:
    """Return the app's resolved feature flags, falling back to default resolution."""
    app = getattr(request, "app", None)
    state = getattr(app, "state", None)
    features = getattr(state, "features", None) if state is not None else None
    if features is None:
        features = resolve_features()
    return features


def collect_snapshot() -> dict:
    """Collect a full blocking resource snapshot (call via asyncio.to_thread)."""
    return _get_fallback_hub().get_snapshot(max_age=0.0)


@router.get("/stats")
async def get_all_stats(request: Request):
    """Return a single snapshot of all system resource statistics."""
    return await asyncio.to_thread(get_hub(request).get_snapshot)


@router.get("/health")
async def resource_health_check(request: Request):
    """Report active profile, enabled modules, and monitoring capabilities."""
    hub = get_hub(request)
    features = get_features(request)
    return {
        "status": "healthy",
        "node_id": getattr(request.app.state, "node_id", config.NODE_ID),
        "profile": features.profile,
        "modules": {
            "auth": features.enable_auth,
            "ui": features.enable_ui,
            "history": features.enable_history,
            "desktop": features.enable_desktop,
            "nodes_api": features.enable_nodes_api,
        },
        "capabilities": hub.capabilities(),
    }


def query_process_list(
    limit: int = DEFAULT_PROCESS_LIMIT,
    sort_by: str = "cpu",
    search: str = "",
) -> JSONResponse:
    """Shared blocking helper for process listing (used by /resources and /nodes)."""
    if sort_by not in ("cpu", "memory", "gpu_memory"):
        sort_by = "cpu"
    clamped_limit = max(1, min(MAX_PROCESS_LIMIT, limit))
    return JSONResponse(
        content=get_top_processes(limit=clamped_limit, sort_by=sort_by, search=search)
    )


def kill_local_process(pid: int) -> dict:
    """Shared helper for process termination (used by /resources and /nodes)."""
    if not config.ALLOW_PROCESS_KILL:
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
    return query_process_list(limit=limit, sort_by=sort_by, search=search)


@router.delete("/processes/{pid}")
async def terminate_process(pid: int):
    """Terminate a process by PID (SIGTERM). Disabled unless ALLOW_PROCESS_KILL."""
    return kill_local_process(pid)
