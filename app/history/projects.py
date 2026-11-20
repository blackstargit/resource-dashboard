"""
app/history/projects.py
=======================
Map a host PID to a project name via its cgroup, so usage can be grouped.
Docker containers resolve to their compose project (or container name);
systemd services to the unit name; everything else to user-<uid> / system.
"""
import json
import re
from app.core import config
from app.core.config import parse_project_map  # noqa: F401  (re-exported)

_DOCKER_SCOPE = re.compile(r"^docker-([0-9a-f]{64})\.scope$")
_HEX64 = re.compile(r"^[0-9a-f]{64}$")
_USER_SLICE = re.compile(r"^user-(\d+)\.slice$")

# ponytail: unbounded id cache, fine for a handful of containers
_docker_names: dict[str, str] = {}


def parse_cgroup(text: str) -> tuple[str, str]:
    # Scan every hierarchy line (v2 has just "0::"); each rule runs over all paths.
    paths = [ln.split(":", 2)[2] for ln in text.splitlines() if ln.count(":") >= 2]
    all_segs = [[s for s in p.split("/") if s and s != ".."] for p in paths]
    for segs in all_segs:
        for i, seg in enumerate(segs):
            m = _DOCKER_SCOPE.match(seg)
            if m:
                return "docker", m.group(1)
            if seg == "docker" and i + 1 < len(segs) and _HEX64.match(segs[i + 1]):
                return "docker", segs[i + 1]
    for segs in all_segs:
        for seg in segs:
            m = _USER_SLICE.match(seg)
            if m:
                return "user", f"user-{m.group(1)}"
    for segs in all_segs:
        if segs and segs[-1].endswith(".service"):
            return "unit", segs[-1][: -len(".service")]
    return "system", "system"


def _docker_name(cid: str) -> str:
    if cid not in _docker_names:
        try:
            with open(f"{config.DOCKER_CONTAINERS_DIR}/{cid}/config.v2.json") as f:
                meta = json.load(f)
            labels = (meta.get("Config") or {}).get("Labels") or {}
            name = labels.get("com.docker.compose.project") or meta["Name"].lstrip("/")
            _docker_names[cid] = name or f"docker-{cid[:12]}"
        except Exception:
            _docker_names[cid] = f"docker-{cid[:12]}"
    return _docker_names[cid]


def resolve_project(pid: int) -> str:
    try:
        with open(f"/proc/{pid}/cgroup") as f:
            kind, name = parse_cgroup(f.read())
    except OSError:
        return "other"
    if kind == "docker":
        name = _docker_name(name)
    return config.PROJECT_MAP.get(name, name)
