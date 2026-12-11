"""
app/routers/nodes.py
====================
Multi-node discovery and node-scoped live telemetry & history endpoints.

All routes are prefixed at /api/v1/nodes.
"""
import asyncio
import platform
import socket
import time
from typing import Optional

import psutil
from fastapi import APIRouter, HTTPException, Query, Request, Response

from app.collectors.gpu import get_gpu_stats, has_gpu_telemetry
from app.collectors.processes import DEFAULT_PROCESS_LIMIT
from app.collectors.registry import build_default_registry
from app.collectors.system import get_system_stats
from app.core import config
from app.core.config import API_V1_PREFIX
from app.history import store
from app.routers.history import Range, RuleIn, _gpu_count
from app.routers.resources import (
    get_features,
    get_hub,
    kill_local_process,
    query_process_list,
)
from app.routers.stream import build_sse_response

router = APIRouter(prefix=f"{API_V1_PREFIX}/nodes")

_REMOTE_ONLINE_WINDOW_SECONDS: float = 180.0


def _local_node_id(request_or_app) -> str:
    app = getattr(request_or_app, "app", request_or_app)
    state = getattr(app, "state", None)
    return getattr(state, "node_id", config.NODE_ID) if state is not None else config.NODE_ID


def _is_local_node(request: Request, node_id: str) -> bool:
    local_id = _local_node_id(request)
    return node_id == local_id or (node_id == config.DEFAULT_NODE_ID and local_id == config.DEFAULT_NODE_ID)


def _remote_status(row: dict) -> str:
    last_seen = float(row.get("last_seen") or 0.0)
    if last_seen > 0 and (time.time() - last_seen) <= _REMOTE_ONLINE_WINDOW_SECONDS:
        return "online"
    return "offline"


def build_local_node_info(request_or_app) -> dict:
    """Build live metadata for the local host node."""
    app = getattr(request_or_app, "app", request_or_app)
    state = getattr(app, "state", None)
    node_id = _local_node_id(app)

    features = getattr(state, "features", None) if state is not None else None
    if features is None:
        features = config.resolve_features()

    hub = getattr(state, "telemetry_hub", None) if state is not None else None
    capabilities = hub.capabilities() if hub is not None else build_default_registry().capabilities()

    sys_info = get_system_stats()
    hostname = (sys_info.get("hostname") if isinstance(sys_info, dict) else None) or socket.gethostname() or node_id
    os_name = (sys_info.get("os") if isinstance(sys_info, dict) else None) or platform.system()
    gpu_count = len([g for g in get_gpu_stats() if has_gpu_telemetry(g)])

    return {
        "id": node_id,
        "name": hostname,
        "kind": "host",
        "os": os_name,
        "profile": features.profile,
        "cpu_count": psutil.cpu_count() or 1,
        "gpu_count": gpu_count,
        "capabilities": capabilities,
        "last_seen": time.time(),
        "local": True,
        "status": "online",
    }


def _check_live_node_sync(request: Request, node_id: str) -> None:
    if _is_local_node(request, node_id):
        return
    if get_features(request).enable_history and store.get_node(node_id) is not None:
        raise HTTPException(
            501,
            f"Live proxy for remote node {node_id!r} is not implemented yet",
        )
    raise HTTPException(404, f"Unknown node {node_id!r}")


async def _check_live_node_async(request: Request, node_id: str) -> None:
    if _is_local_node(request, node_id):
        return
    if get_features(request).enable_history:
        existing = await asyncio.to_thread(store.get_node, node_id)
        if existing is not None:
            raise HTTPException(
                501,
                f"Live proxy for remote node {node_id!r} is not implemented yet",
            )
    raise HTTPException(404, f"Unknown node {node_id!r}")


def _resolve_history_node(request: Request, node_id: str) -> tuple[int, int]:
    """Validate history access for `node_id` and return (cpu_count, gpu_count)."""
    if not get_features(request).enable_history:
        raise HTTPException(404, "History module is disabled for this profile")

    if _is_local_node(request, node_id):
        return (psutil.cpu_count() or 1, _gpu_count())

    node = store.get_node(node_id)
    if node is None:
        raise HTTPException(404, f"Unknown node {node_id!r}")
    return (int(node.get("cpu_count") or 1), int(node.get("gpu_count") or 1))


# -- Node discovery -----------------------------------------------------------

@router.get("")
def list_all_nodes(request: Request):
    """Return the local node first, followed by any remote nodes registered in history."""
    local_node = build_local_node_info(request)
    nodes = [local_node]
    if get_features(request).enable_history:
        for row in store.list_nodes():
            if row["id"] == local_node["id"]:
                continue
            nodes.append({**row, "local": False, "status": _remote_status(row)})
    return {"nodes": nodes}


@router.get("/{node_id}")
def get_single_node(request: Request, node_id: str):
    """Return metadata for a single node."""
    if _is_local_node(request, node_id):
        return build_local_node_info(request)
    if get_features(request).enable_history:
        row = store.get_node(node_id)
        if row is not None:
            return {**row, "local": False, "status": _remote_status(row)}
    raise HTTPException(404, f"Unknown node {node_id!r}")


# -- Node-scoped live telemetry -----------------------------------------------

@router.get("/{node_id}/stats")
async def get_node_stats(request: Request, node_id: str):
    """Return a single live resource snapshot for `node_id`."""
    await _check_live_node_async(request, node_id)
    return await asyncio.to_thread(get_hub(request).get_snapshot)


@router.get("/{node_id}/stats/stream")
async def stream_node_stats(
    request: Request,
    node_id: str,
    interval: Optional[float] = 1.0,
):
    """Stream live resource statistics as SSE for `node_id`."""
    await _check_live_node_async(request, node_id)
    return await build_sse_response(request, get_hub(request), interval)


@router.get("/{node_id}/processes")
def get_node_processes(
    request: Request,
    node_id: str,
    limit: int = DEFAULT_PROCESS_LIMIT,
    sort_by: str = "cpu",
    search: str = Query(default="", max_length=100),
):
    """Return top processes for `node_id`."""
    _check_live_node_sync(request, node_id)
    return query_process_list(limit=limit, sort_by=sort_by, search=search)


@router.delete("/{node_id}/processes/{pid}")
async def terminate_node_process(request: Request, node_id: str, pid: int):
    """Terminate a process by PID on `node_id`."""
    await _check_live_node_async(request, node_id)
    return kill_local_process(pid)


# -- Node-scoped history ------------------------------------------------------

@router.get("/{node_id}/history")
def get_node_history(request: Request, node_id: str, range: Range = "24h"):
    """Host and per-project usage over the given range for `node_id`."""
    cpu_count, gpu_count = _resolve_history_node(request, node_id)
    return store.query_history(range, time.time(), cpu_count, gpu_count, node_id=node_id)


@router.get("/{node_id}/history/processes")
def get_node_history_processes(
    request: Request,
    node_id: str,
    range: Range = "24h",
    project: str = Query(max_length=128),
):
    """Per-process usage for one project over the given range for `node_id`."""
    cpu_count, _gpu_cnt = _resolve_history_node(request, node_id)
    procs = store.query_processes(range, project, time.time(), cpu_count, node_id=node_id)
    return {"project": project, "processes": procs}


@router.get("/{node_id}/history/rules")
def get_node_history_rules(request: Request, node_id: str):
    """Effective project rules for `node_id` (node-specific rules override global '*')."""
    _resolve_history_node(request, node_id)
    return store.list_rules(node_id=node_id)


@router.post("/{node_id}/history/rules")
def post_node_history_rule(request: Request, node_id: str, rule: RuleIn):
    """Add or update a node-scoped project rule for `node_id`."""
    _resolve_history_node(request, node_id)
    return store.add_rule(rule.kind, rule.match, rule.project, node_id=node_id)


@router.delete("/{node_id}/history/rules/{rule_id}", status_code=204)
def remove_node_history_rule(request: Request, node_id: str, rule_id: int):
    """Delete a project rule by ID."""
    _resolve_history_node(request, node_id)
    if not store.delete_rule(rule_id):
        raise HTTPException(404, "No such rule")
    return Response(status_code=204)
