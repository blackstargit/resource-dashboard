"""
app/history/projects.py
=======================
Map a host PID to a project name via its cgroup, so usage can be grouped.
Docker containers resolve to their compose project (or container name);
systemd services to the unit name; everything else to user-<uid> / system.
That cgroup name is the process's "group"; rules (store.hist_rules) can map
it, or a command line, to another project name.
"""
import json
import re

import psutil

from app.core import config

_DOCKER_SCOPE = re.compile(r"^docker-([0-9a-f]{64})\.scope$")
_HEX64 = re.compile(r"^[0-9a-f]{64}$")
_USER_SLICE = re.compile(r"^user-(\d+)\.slice$")
_SECRET = re.compile(r"pass|token|key|secret|auth|cred", re.I)
_URL_CRED = re.compile(r"(://[^\s/:@]+):[^\s/@]+@")
MASK = "***"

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
    """The pid's cgroup group (not its final project: rules are applied by the caller)."""
    try:
        with open(f"/proc/{pid}/cgroup") as f:
            kind, name = parse_cgroup(f.read())
    except OSError:
        return "other"
    if kind == "docker":
        name = _docker_name(name)
    return name


def read_cmdline(proc: psutil.Process) -> str:
    """Full command line; the process name when it's unreadable or empty (kernel threads)."""
    try:
        return " ".join(proc.cmdline()) or proc.name()
    except psutil.AccessDenied:
        return proc.name()


def redact_cmdline(cmd: str, limit: int = 300) -> str:
    """Mask likely secrets before a cmdline leaves the backend, then truncate.
    Masks values of secret-looking flags (`--flag v`, `--flag=v`, `-p v`), secret-looking
    NAME=value pairs and URL passwords. Rules always match the raw cmdline, never this."""
    # ponytail: name heuristic; secrets in positional args or innocuous-named flags still show
    out, mask_next = [], False
    for tok in _URL_CRED.sub(rf"\1:{MASK}@", cmd).split(" "):
        name, eq, _ = tok.partition("=")
        if mask_next and tok and not tok.startswith("-"):
            tok = MASK
        elif eq and _SECRET.search(name):
            tok = f"{name}={MASK}"
        mask_next = tok.startswith("-") and not eq and (tok == "-p" or bool(_SECRET.search(tok)))
        out.append(tok)
    return " ".join(out)[:limit]


def command_project(cmdline: str, rules: list[dict]) -> str | None:
    """Project of the longest command rule whose match is a substring of cmdline.
    On equal length, the first rule in list_rules() (kind, match) order wins."""
    hits = [r for r in rules if r["kind"] == "command" and r["match"] in cmdline]
    return max(hits, key=lambda r: len(r["match"]))["project"] if hits else None


def describe(pid: int, cmdline: str, rules: list[dict]) -> dict:
    """Group and effective project: command rule, then group rule, then the group itself."""
    group = resolve_project(pid)
    by_group = next((r["project"] for r in rules if r["kind"] == "group" and r["match"] == group), None)
    return {"group": group, "project": command_project(cmdline, rules) or by_group or group}
