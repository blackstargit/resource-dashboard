"""
app/routers/history.py
======================
REST endpoints for stored resource history (host and per-project usage)
and the project rules that relabel it.

All routes are prefixed at /api/v1/history.
"""
import time
from typing import Annotated, Literal

import psutil
from fastapi import APIRouter, HTTPException, Query, Request, Response
from pydantic import BaseModel, StringConstraints

from app.collectors.gpu import get_gpu_stats, has_gpu_telemetry
from app.core import config
from app.core.config import API_V1_PREFIX
from app.history.store import add_rule, delete_rule, list_rules, query_history, query_processes

router = APIRouter(prefix=f"{API_V1_PREFIX}/history")

Range = Literal["1h", "24h", "7d", "30d", "all"]


class RuleIn(BaseModel):
    kind: Literal["group", "command"]
    match: Annotated[str, StringConstraints(strip_whitespace=True, min_length=1, max_length=200)]
    project: Annotated[str, StringConstraints(strip_whitespace=True, min_length=1, max_length=64)]


def _gpu_count() -> int:
    # Same derivation as the sampler, so per-project GPU-hours use its denominator.
    return len([g for g in get_gpu_stats() if has_gpu_telemetry(g)]) or 1


def _local_node_id(request: Request) -> str:
    app = getattr(request, "app", None)
    state = getattr(app, "state", None)
    return getattr(state, "node_id", config.NODE_ID) if state is not None else config.NODE_ID


@router.get("")
def get_history(request: Request, range: Range = "24h"):
    """Host and per-project usage over the given range."""
    return query_history(
        range,
        time.time(),
        psutil.cpu_count() or 1,
        _gpu_count(),
        node_id=_local_node_id(request),
    )


@router.get("/processes")
def get_history_processes(
    request: Request,
    range: Range = "24h",
    project: str = Query(max_length=128),
):
    """Per-process usage for one project over the given range."""
    procs = query_processes(
        range,
        project,
        time.time(),
        psutil.cpu_count() or 1,
        node_id=_local_node_id(request),
    )
    return {"project": project, "processes": procs}


@router.get("/rules")
def get_rules(request: Request):
    """All project rules (group rules relabel history; command rules apply to new samples)."""
    return list_rules(node_id=_local_node_id(request))


@router.post("/rules")
def post_rule(rule: RuleIn):
    """Add a rule, or change the project of the existing (kind, match) rule."""
    return add_rule(rule.kind, rule.match, rule.project)


@router.delete("/rules/{rule_id}", status_code=204)
def remove_rule(rule_id: int):
    if not delete_rule(rule_id):
        raise HTTPException(404, "No such rule")
    return Response(status_code=204)
