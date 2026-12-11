"""
app/history/projects.py
=======================
Map a host PID to a project name so usage can be grouped.
On Linux: cgroup resolves Docker containers to their compose project (or
container name), systemd services to the unit name, and everything else to
user-<uid> / system.
On Windows: resolves dedicated Windows services to their service name, kernel
processes to system, and everything else by executable/app name (default) or
user-<username> when WINDOWS_PROCESS_GROUPING=user.
Rules (store.hist_rules) can map any group or command line to a project name.
"""
import json
import os
import re
import threading
import time

import psutil

from app.core import config

_DOCKER_SCOPE = re.compile(r"^docker-([0-9a-f]{64})\.scope$")
_HEX64 = re.compile(r"^[0-9a-f]{64}$")
_USER_SLICE = re.compile(r"^user-(\d+)\.slice$")
_SECRET = re.compile(r"pass|token|key|secret|auth|cred", re.I)
_URL_CRED = re.compile(r"(://[^\s/:@]+):[^\s/@]+@")
MASK = "***"

_WIN_SYSTEM_PROCS = {"system", "registry", "memory compression", "secure system", "system interrupts"}
_WIN_SYSTEM_USERS = {"system", "local service", "network service"}
_WIN_SVC_TTL = 30.0

# ponytail: unbounded id cache, fine for a handful of containers
_docker_names: dict[str, str] = {}
_win_svc_lock = threading.Lock()
_win_svc_map: dict[int, str] = {}
_win_svc_ts: float = 0.0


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


def _win_service_map() -> dict[int, str]:
    """Cached {pid: service_name} for running single-service Windows processes."""
    global _win_svc_map, _win_svc_ts
    now = time.monotonic()
    with _win_svc_lock:
        if now - _win_svc_ts < _WIN_SVC_TTL:
            return _win_svc_map
        counts: dict[int, list[str]] = {}
        try:
            for svc in psutil.win_service_iter():
                try:
                    info = svc.as_dict()
                    pid = info.get("pid")
                    if pid and info.get("status") == "running":
                        counts.setdefault(int(pid), []).append(svc.name().lower())
                except (psutil.Error, OSError):
                    continue
        except (PermissionError, OSError, psutil.Error):
            pass
        # Only attribute PIDs that host a single service; shared svchost PIDs fall through.
        _win_svc_map = {pid: names[0] for pid, names in counts.items() if len(names) == 1}
        _win_svc_ts = now
        return _win_svc_map


def _normalize_app_name(name: str) -> str:
    clean = name.strip()
    if clean.lower().endswith(".exe"):
        clean = clean[:-4]
    return clean.lower() or "other"


def _resolve_windows_project(pid: int) -> str:
    """Resolve a Windows PID to a group: service name, system, app name, or user-<name>."""
    if pid in (0, 4):
        return "system"
    svc = _win_service_map().get(pid)
    if svc:
        return svc
    try:
        proc = psutil.Process(pid)
        name = proc.name()
    except (psutil.NoSuchProcess, psutil.AccessDenied, psutil.ZombieProcess, OSError):
        return "other"

    if name.lower() in _WIN_SYSTEM_PROCS:
        return "system"

    mode = getattr(config, "WINDOWS_PROCESS_GROUPING", "app")
    if mode == "user":
        try:
            raw_user = proc.username() or ""
            user = raw_user.split("\\")[-1].strip().lower()
            if user in _WIN_SYSTEM_USERS:
                return "system"
            if user:
                return f"user-{user}"
        except (psutil.NoSuchProcess, psutil.AccessDenied, psutil.ZombieProcess, OSError):
            pass

    return _normalize_app_name(name)


def resolve_project(pid: int) -> str:
    """The pid's group (not its final project: rules are applied by the caller)."""
    try:
        with open(f"/proc/{pid}/cgroup") as f:
            kind, name = parse_cgroup(f.read())
    except OSError:
        if os.name == "nt":
            return _resolve_windows_project(pid)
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


def apply_rules(group: str, cmdline: str, rules: list[dict]) -> dict:
    """Resolve group and effective project from already-known group and raw cmdline."""
    by_group = next((r["project"] for r in rules if r["kind"] == "group" and r["match"] == group), None)
    return {"group": group, "project": command_project(cmdline, rules) or by_group or group}


def describe(pid: int, cmdline: str, rules: list[dict]) -> dict:
    """Group and effective project: command rule, then group rule, then the group itself."""
    return apply_rules(resolve_project(pid), cmdline, rules)
