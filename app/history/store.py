"""
app/history/store.py
====================
Resource history in the app's SQLite file. The sampler writes one 60-s row
per minute (host, each GPU, each project, top processes per project); an
hourly rollup folds rows older than min(7, retention) days into 900-s rows and drops
anything older than the retention setting (HISTORY_RETENTION_DAYS). Every row keeps an average and a peak.

Queries weight every row by its duration (`res`), so a range that straddles
the 60 s / 900 s seam has no step. Project figures divide by the seconds the
host was actually measured, so sampler downtime is a gap, not idle time.
"""
import json
import math
import sqlite3
import threading
import time
from typing import TypedDict

from app.core import config
from app.core.db import connect

SCHEMA_VERSION = 1
GLOBAL_RULE_NODE = "*"

FINE_MAX_DAYS = 7
FINE_RES = 60
COARSE_RES = 900
TOP_PROCESSES_PER_PROJECT = 3

DAY = 86400

# "all" is computed from retention in _range().
# range key -> (span seconds, bucket seconds)
RANGES: dict[str, tuple[int, int]] = {
    "1h": (3600, 60),
    "24h": (86400, 300),
    "7d": (604800, 1800),
    "30d": (2592000, 7200),
}


def _default_node_id() -> str:
    return config.NODE_ID   # read dynamically per call so tests can override


class MinuteRows(TypedDict):
    host: dict          # cpu_avg, cpu_max, ram_avg, ram_max, rx_avg, rx_max, tx_avg, tx_max
    gpus: list[dict]    # gpu, util_avg, util_max, mem_avg_mb, mem_max_mb, temp_max
    projects: list[dict]   # project, cpu_avg, cpu_max, ram_avg_mb, ram_max_mb, gpu_util_*, gpu_mem_*_mb
    processes: list[dict]  # project, name, cpu_avg, ram_avg_mb, gpu_mem_avg_mb


HOST_COLS = ("cpu_avg", "cpu_max", "ram_avg", "ram_max", "rx_avg", "rx_max", "tx_avg", "tx_max")
GPU_COLS = ("gpu", "util_avg", "util_max", "mem_avg_mb", "mem_max_mb", "temp_max")
PROJECT_COLS = ("project", "cpu_avg", "cpu_max", "ram_avg_mb", "ram_max_mb",
                "gpu_util_avg", "gpu_util_max", "gpu_mem_avg_mb", "gpu_mem_max_mb")
PROCESS_COLS = ("project", "name", "cpu_avg", "ram_avg_mb", "gpu_mem_avg_mb")

_NODES_DDL = """
CREATE TABLE IF NOT EXISTS nodes (
    id           TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    kind         TEXT NOT NULL DEFAULT 'host',
    os           TEXT NOT NULL DEFAULT '',
    profile      TEXT NOT NULL DEFAULT 'standalone',
    cpu_count    INTEGER NOT NULL DEFAULT 1,
    gpu_count    INTEGER NOT NULL DEFAULT 0,
    capabilities TEXT NOT NULL DEFAULT '{}',
    last_seen    REAL NOT NULL DEFAULT 0
)
"""

_HIST_NAMES_DDL = """
CREATE TABLE IF NOT EXISTS hist_names (
    id INTEGER PRIMARY KEY,
    name TEXT UNIQUE NOT NULL
)
"""


def _hist_table_ddls(suffix: str = "") -> tuple[str, ...]:
    return (
        f"""CREATE TABLE IF NOT EXISTS hist_host{suffix} (
            node_id TEXT NOT NULL, res INTEGER NOT NULL, ts INTEGER NOT NULL,
            cpu_avg REAL, cpu_max REAL, ram_avg REAL, ram_max REAL,
            rx_avg REAL, rx_max REAL, tx_avg REAL, tx_max REAL,
            PRIMARY KEY (node_id, res, ts)) WITHOUT ROWID""",
        f"""CREATE TABLE IF NOT EXISTS hist_gpu{suffix} (
            node_id TEXT NOT NULL, res INTEGER NOT NULL, ts INTEGER NOT NULL, gpu INTEGER NOT NULL,
            util_avg REAL, util_max REAL, mem_avg_mb REAL, mem_max_mb REAL, temp_max REAL,
            PRIMARY KEY (node_id, res, ts, gpu)) WITHOUT ROWID""",
        f"""CREATE TABLE IF NOT EXISTS hist_project{suffix} (
            node_id TEXT NOT NULL, res INTEGER NOT NULL, ts INTEGER NOT NULL, project INTEGER NOT NULL,
            cpu_avg REAL, cpu_max REAL, ram_avg_mb REAL, ram_max_mb REAL,
            gpu_util_avg REAL, gpu_util_max REAL, gpu_mem_avg_mb REAL, gpu_mem_max_mb REAL,
            PRIMARY KEY (node_id, res, ts, project)) WITHOUT ROWID""",
        f"""CREATE TABLE IF NOT EXISTS hist_process{suffix} (
            node_id TEXT NOT NULL, res INTEGER NOT NULL, ts INTEGER NOT NULL,
            project INTEGER NOT NULL, name INTEGER NOT NULL,
            cpu_avg REAL, ram_avg_mb REAL, gpu_mem_avg_mb REAL,
            PRIMARY KEY (node_id, res, ts, project, name)) WITHOUT ROWID""",
        f"""CREATE TABLE IF NOT EXISTS hist_rules{suffix} (
            id INTEGER PRIMARY KEY, node_id TEXT NOT NULL DEFAULT '*',
            kind TEXT NOT NULL CHECK (kind IN ('group','command')),
            match TEXT NOT NULL, project TEXT NOT NULL, UNIQUE (node_id, kind, match))""",
    )


def _display(names: str) -> tuple[str, str]:
    """(join, expr) for the display project of `hist_names` alias `names`:
    node-specific group rule > global ('*') group rule > stored group name.
    Single hop, applied at query time; stored rows are never rewritten."""
    join = (
        f"LEFT JOIN hist_rules r_node ON r_node.node_id = :node_id AND r_node.kind = 'group' AND r_node.match = {names}.name "
        f"LEFT JOIN hist_rules r_glob ON r_glob.node_id = '{GLOBAL_RULE_NODE}' AND r_glob.kind = 'group' AND r_glob.match = {names}.name"
    )
    return join, f"COALESCE(r_node.project, r_glob.project, {names}.name)"


def _table_exists(c: sqlite3.Connection, name: str) -> bool:
    row = c.execute("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?", (name,)).fetchone()
    return row is not None


def _migrate_v0_to_v1(c: sqlite3.Connection) -> None:
    """Upgrade a v0 schema (no node_id columns) to v1 in place inside the caller's transaction."""
    default_node = config.DEFAULT_NODE_ID
    c.execute(_NODES_DDL)
    c.execute(_HIST_NAMES_DDL)
    for ddl in _hist_table_ddls("_v1"):
        c.execute(ddl)

    if _table_exists(c, "hist_host"):
        c.execute(
            "INSERT INTO hist_host_v1 (node_id, res, ts, cpu_avg, cpu_max, ram_avg, ram_max, "
            "rx_avg, rx_max, tx_avg, tx_max) "
            "SELECT ?, res, ts, cpu_avg, cpu_max, ram_avg, ram_max, rx_avg, rx_max, tx_avg, tx_max "
            "FROM hist_host",
            (default_node,),
        )
    if _table_exists(c, "hist_gpu"):
        c.execute(
            "INSERT INTO hist_gpu_v1 (node_id, res, ts, gpu, util_avg, util_max, "
            "mem_avg_mb, mem_max_mb, temp_max) "
            "SELECT ?, res, ts, gpu, util_avg, util_max, mem_avg_mb, mem_max_mb, temp_max "
            "FROM hist_gpu",
            (default_node,),
        )
    if _table_exists(c, "hist_project"):
        c.execute(
            "INSERT INTO hist_project_v1 (node_id, res, ts, project, cpu_avg, cpu_max, "
            "ram_avg_mb, ram_max_mb, gpu_util_avg, gpu_util_max, gpu_mem_avg_mb, gpu_mem_max_mb) "
            "SELECT ?, res, ts, project, cpu_avg, cpu_max, ram_avg_mb, ram_max_mb, "
            "gpu_util_avg, gpu_util_max, gpu_mem_avg_mb, gpu_mem_max_mb "
            "FROM hist_project",
            (default_node,),
        )
    if _table_exists(c, "hist_process"):
        c.execute(
            "INSERT INTO hist_process_v1 (node_id, res, ts, project, name, "
            "cpu_avg, ram_avg_mb, gpu_mem_avg_mb) "
            "SELECT ?, res, ts, project, name, cpu_avg, ram_avg_mb, gpu_mem_avg_mb "
            "FROM hist_process",
            (default_node,),
        )
    if _table_exists(c, "hist_rules"):
        c.execute(
            "INSERT INTO hist_rules_v1 (id, node_id, kind, match, project) "
            "SELECT id, ?, kind, match, project FROM hist_rules",
            (GLOBAL_RULE_NODE,),
        )

    for table in ("hist_host", "hist_gpu", "hist_project", "hist_process", "hist_rules"):
        c.execute(f"DROP TABLE IF EXISTS {table}")
        c.execute(f"ALTER TABLE {table}_v1 RENAME TO {table}")

    c.execute(f"PRAGMA user_version = {SCHEMA_VERSION}")


def init_history() -> None:
    """Create or atomically migrate history tables to SCHEMA_VERSION."""
    global _rules
    with connect() as c:
        c.execute("BEGIN IMMEDIATE")
        try:
            user_version = c.execute("PRAGMA user_version").fetchone()[0]
            hist_host_cols = {row[1] for row in c.execute("PRAGMA table_info(hist_host)").fetchall()}
            if not hist_host_cols:
                c.execute(_NODES_DDL)
                c.execute(_HIST_NAMES_DDL)
                for ddl in _hist_table_ddls():
                    c.execute(ddl)
                c.execute(f"PRAGMA user_version = {SCHEMA_VERSION}")
            elif "node_id" not in hist_host_cols:
                _migrate_v0_to_v1(c)
            else:
                c.execute(_NODES_DDL)
                c.execute(_HIST_NAMES_DDL)
                for ddl in _hist_table_ddls():
                    c.execute(ddl)
                if user_version < SCHEMA_VERSION:
                    c.execute(f"PRAGMA user_version = {SCHEMA_VERSION}")
        except Exception:
            c.rollback()
            raise
    with _rules_lock:
        _rules = None


# ── Node Registry CRUD ────────────────────────────────────────────────────────

def _decode_node(row: dict) -> dict:
    out = dict(row)
    raw = out.get("capabilities")
    if isinstance(raw, str):
        out["capabilities"] = json.loads(raw) if raw else {}
    elif raw is None:
        out["capabilities"] = {}
    return out


def upsert_node(
    node_id: str,
    *,
    name: str,
    kind: str = "host",
    os_name: str = "",
    profile: str = "standalone",
    cpu_count: int = 1,
    gpu_count: int = 0,
    capabilities: dict | None = None,
    last_seen: float | None = None,
) -> dict:
    """Insert or update a node in the registry and return the decoded record."""
    caps_json = json.dumps(capabilities if capabilities is not None else {})
    seen = time.time() if last_seen is None else float(last_seen)
    with connect() as c:
        c.execute(
            "INSERT INTO nodes (id, name, kind, os, profile, cpu_count, gpu_count, capabilities, last_seen) "
            "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) "
            "ON CONFLICT(id) DO UPDATE SET "
            "name = excluded.name, kind = excluded.kind, os = excluded.os, profile = excluded.profile, "
            "cpu_count = excluded.cpu_count, gpu_count = excluded.gpu_count, "
            "capabilities = excluded.capabilities, last_seen = excluded.last_seen",
            (node_id, name, kind, os_name, profile, int(cpu_count), int(gpu_count), caps_json, seen),
        )
        row = _all(
            c,
            "SELECT id, name, kind, os, profile, cpu_count, gpu_count, capabilities, last_seen "
            "FROM nodes WHERE id = :id",
            {"id": node_id},
        )[0]
    return _decode_node(row)


def list_nodes() -> list[dict]:
    """Return all registered nodes, local node first then ordered by id."""
    local_id = _default_node_id()
    with connect() as c:
        rows = _all(
            c,
            "SELECT id, name, kind, os, profile, cpu_count, gpu_count, capabilities, last_seen "
            "FROM nodes ORDER BY CASE WHEN id = :local THEN 0 ELSE 1 END, id",
            {"local": local_id},
        )
    return [_decode_node(r) for r in rows]


def get_node(node_id: str) -> dict | None:
    """Return a single registered node by id, or None if not found."""
    with connect() as c:
        rows = _all(
            c,
            "SELECT id, name, kind, os, profile, cpu_count, gpu_count, capabilities, last_seen "
            "FROM nodes WHERE id = :id",
            {"id": node_id},
        )
    return _decode_node(rows[0]) if rows else None


def touch_node(node_id: str, last_seen: float | None = None) -> None:
    """Update last_seen for an existing node (no-op if the node is not registered)."""
    seen = time.time() if last_seen is None else float(last_seen)
    with connect() as c:
        c.execute("UPDATE nodes SET last_seen = ? WHERE id = ?", (seen, node_id))


# ── Rules CRUD ────────────────────────────────────────────────────────────────

# list_rules() cache. The lock spans SELECT+assign and commit+invalidate, so a reader
# can never store a list that predates a write that already dropped the cache.
_rules: list[dict] | None = None
_rules_lock = threading.Lock()


def list_rules(node_id: str | None = None) -> list[dict]:
    """Return effective project rules ordered by (kind, match).

    - node_id == '*': only global '*' rules.
    - node_id is None: global '*' rules + rules for the default local node (node overrides '*').
    - node_id given: global '*' rules + rules for that node (node overrides '*').
    """
    global _rules
    with _rules_lock:
        if _rules is None:
            with connect() as c:
                _rules = _all(
                    c,
                    "SELECT id, node_id, kind, match, project FROM hist_rules ORDER BY kind, match, node_id",
                    {},
                )
        cached = list(_rules)

    if node_id == GLOBAL_RULE_NODE:
        result = [dict(r) for r in cached if r["node_id"] == GLOBAL_RULE_NODE]
        result.sort(key=lambda r: (r["kind"], r["match"]))
        return result

    target = node_id or _default_node_id()
    effective: dict[tuple[str, str], dict] = {}
    for r in cached:
        if r["node_id"] == GLOBAL_RULE_NODE:
            effective[(r["kind"], r["match"])] = dict(r)
    if target != GLOBAL_RULE_NODE:
        for r in cached:
            if r["node_id"] == target:
                effective[(r["kind"], r["match"])] = dict(r)
    return sorted(effective.values(), key=lambda r: (r["kind"], r["match"]))


def add_rule(kind: str, match: str, project: str, node_id: str = GLOBAL_RULE_NODE) -> dict:
    """Insert, or update the project of the existing (node_id, kind, match) rule."""
    global _rules
    nid = node_id or GLOBAL_RULE_NODE
    with _rules_lock:
        with connect() as c:
            c.execute(
                "INSERT INTO hist_rules (node_id, kind, match, project) VALUES (?, ?, ?, ?) "
                "ON CONFLICT (node_id, kind, match) DO UPDATE SET project = excluded.project",
                (nid, kind, match, project),
            )
            row = _all(
                c,
                "SELECT id, node_id, kind, match, project FROM hist_rules "
                "WHERE node_id = :n AND kind = :k AND match = :m",
                {"n": nid, "k": kind, "m": match},
            )[0]
        _rules = None
    return row


def delete_rule(rule_id: int) -> bool:
    global _rules
    with _rules_lock:
        with connect() as c:
            deleted = c.execute("DELETE FROM hist_rules WHERE id = ?", (rule_id,)).rowcount > 0
        _rules = None
    return deleted


# ── History Write, Rollup & Query ─────────────────────────────────────────────

# ponytail: hist_names is never pruned, fine for a few hundred project/process names
def _name_id(c: sqlite3.Connection, name: str) -> int:
    c.execute("INSERT OR IGNORE INTO hist_names (name) VALUES (?)", (name,))
    return c.execute("SELECT id FROM hist_names WHERE name = ?", (name,)).fetchone()[0]


def _insert(
    c: sqlite3.Connection,
    table: str,
    cols: tuple[str, ...],
    node_id: str,
    ts: int,
    items: list[dict],
) -> None:
    sql = (f"INSERT OR REPLACE INTO {table} (node_id, res, ts, {', '.join(cols)}) "
           f"VALUES (:node_id, {FINE_RES}, :ts, {', '.join(':' + k for k in cols)})")
    c.executemany(sql, [{**item, "node_id": node_id, "ts": ts} for item in items])


def write_minute(ts: int, rows: MinuteRows, node_id: str | None = None) -> None:
    """Store one minute for a node. Writing the same (node_id, ts) replaces only that node's minute."""
    nid = node_id or _default_node_id()
    ts = int(ts)
    with connect() as c:
        for table in ("hist_host", "hist_gpu", "hist_project", "hist_process"):
            c.execute(f"DELETE FROM {table} WHERE node_id = ? AND res = {FINE_RES} AND ts = ?", (nid, ts))
        _insert(c, "hist_host", HOST_COLS, nid, ts, [rows["host"]])
        _insert(c, "hist_gpu", GPU_COLS, nid, ts, rows["gpus"])
        _insert(c, "hist_project", PROJECT_COLS, nid, ts,
                [{**p, "project": _name_id(c, p["project"])} for p in rows["projects"]])
        _insert(c, "hist_process", PROCESS_COLS, nid, ts,
                [{**p, "project": _name_id(c, p["project"]), "name": _name_id(c, p["name"])}
                 for p in rows["processes"]])


def retention_days() -> int:
    return config.HISTORY_RETENTION_DAYS   # read per call so tests can override


def rollup(now: float) -> None:
    """Fold complete 15-min buckets older than min(FINE_MAX_DAYS, retention) days into 900-s rows, then apply retention.

    Rolls up every node_id independently. Project/process averages divide by n = minutes
    that node was measured in that bucket, so a minute where a project has no row counts as zero use.
    """
    retention = retention_days()
    p = {"cutoff": int((now - min(FINE_MAX_DAYS, retention) * DAY) // COARSE_RES * COARSE_RES),
         "old": now - retention * DAY, "top": TOP_PROCESSES_PER_PROJECT}
    fine = f"res = {FINE_RES} AND ts < :cutoff"
    bucket = f"ts / {COARSE_RES} * {COARSE_RES}"
    measured = f"n AS (SELECT node_id, {bucket} AS b, COUNT(*) AS n FROM hist_host WHERE {fine} GROUP BY node_id, b)"
    with connect() as c:
        c.execute(f"""
            INSERT OR REPLACE INTO hist_host
            SELECT node_id, {COARSE_RES}, {bucket} AS b, AVG(cpu_avg), MAX(cpu_max), AVG(ram_avg), MAX(ram_max),
                   AVG(rx_avg), MAX(rx_max), AVG(tx_avg), MAX(tx_max)
            FROM hist_host WHERE {fine} GROUP BY node_id, b""", p)
        c.execute(f"""
            INSERT OR REPLACE INTO hist_gpu
            SELECT node_id, {COARSE_RES}, {bucket} AS b, gpu, AVG(util_avg), MAX(util_max),
                   AVG(mem_avg_mb), MAX(mem_max_mb), MAX(temp_max)
            FROM hist_gpu WHERE {fine} GROUP BY node_id, b, gpu""", p)
        c.execute(f"""
            INSERT OR REPLACE INTO hist_project
            WITH {measured}
            SELECT n.node_id, {COARSE_RES}, n.b, project,
                   SUM(cpu_avg) / n.n, MAX(cpu_max), SUM(ram_avg_mb) / n.n, MAX(ram_max_mb),
                   SUM(gpu_util_avg) / n.n, MAX(gpu_util_max), SUM(gpu_mem_avg_mb) / n.n, MAX(gpu_mem_max_mb)
            FROM hist_project JOIN n ON n.node_id = hist_project.node_id AND n.b = {bucket}
            WHERE {fine} GROUP BY n.node_id, n.b, project""", p)
        c.execute(f"""
            INSERT OR REPLACE INTO hist_process
            WITH {measured},
            agg AS (
                SELECT n.node_id, n.b, project, name, SUM(cpu_avg) / n.n AS cpu_avg,
                       SUM(ram_avg_mb) / n.n AS ram_avg_mb, SUM(gpu_mem_avg_mb) / n.n AS gpu_mem_avg_mb
                FROM hist_process JOIN n ON n.node_id = hist_process.node_id AND n.b = {bucket}
                WHERE {fine} GROUP BY n.node_id, n.b, project, name),
            ranked AS (
                SELECT *, ROW_NUMBER() OVER (PARTITION BY node_id, b, project ORDER BY cpu_avg DESC) AS rn FROM agg)
            SELECT node_id, {COARSE_RES}, b, project, name, cpu_avg, ram_avg_mb, gpu_mem_avg_mb
            FROM ranked WHERE rn <= :top""", p)
        for table in ("hist_host", "hist_gpu", "hist_project", "hist_process"):
            c.execute(f"DELETE FROM {table} WHERE {fine}", p)
            c.execute(f"DELETE FROM {table} WHERE ts < :old", p)


def _range(range_key: str) -> tuple[int, int]:
    if range_key == "all":
        span = retention_days() * DAY
        return span, max(COARSE_RES, math.ceil(span / 360 / COARSE_RES) * COARSE_RES)
    if range_key not in RANGES:
        raise ValueError(f"unknown range {range_key!r}")
    return RANGES[range_key]


def _all(c: sqlite3.Connection, sql: str, params: dict) -> list[dict]:
    c.row_factory = sqlite3.Row
    return [dict(r) for r in c.execute(sql, params)]


def query_history(
    range_key: str,
    now: float,
    cpu_count: int,
    gpu_count: int,
    node_id: str | None = None,
) -> dict:
    nid = node_id or _default_node_id()
    span, bucket = _range(range_key)
    p = {"node_id": nid, "since": now - span, "b": bucket, "cpus": cpu_count, "gpus": gpu_count}
    t = "ts / :b * :b"
    # seconds the host was measured, per bucket and over the whole range
    covered = f"cov AS (SELECT {t} AS t, SUM(res) AS s FROM hist_host WHERE node_id = :node_id AND ts >= :since GROUP BY t)"
    covered_total = "(SELECT SUM(res) FROM hist_host WHERE node_id = :node_id AND ts >= :since)"
    active = "(cpu_avg >= 1 OR gpu_util_avg >= 1)"
    join_rule, display = _display("n")
    # project rows merged per (res, ts, display project): averages add, peaks take the max
    merged = f"""prj AS (
        SELECT p.res, p.ts, {display} AS project,
               SUM(cpu_avg) AS cpu_avg, MAX(cpu_max) AS cpu_max, SUM(ram_avg_mb) AS ram_avg_mb,
               MAX(ram_max_mb) AS ram_max_mb, SUM(gpu_util_avg) AS gpu_util_avg, MAX(gpu_util_max) AS gpu_util_max,
               SUM(gpu_mem_avg_mb) AS gpu_mem_avg_mb, MAX(gpu_mem_max_mb) AS gpu_mem_max_mb
        FROM hist_project p JOIN hist_names n ON n.id = p.project {join_rule}
        WHERE p.node_id = :node_id AND p.ts >= :since GROUP BY p.res, p.ts, {display})"""
    with connect() as c:
        host = _all(c, f"""
            SELECT {t} AS t,
                   SUM(cpu_avg * res) / SUM(res) AS cpu_avg, MAX(cpu_max) AS cpu_max,
                   SUM(ram_avg * res) / SUM(res) AS ram_avg, MAX(ram_max) AS ram_max,
                   SUM(rx_avg * res) / SUM(res) AS rx_avg, MAX(rx_max) AS rx_max,
                   SUM(tx_avg * res) / SUM(res) AS tx_avg, MAX(tx_max) AS tx_max
            FROM hist_host WHERE node_id = :node_id AND ts >= :since GROUP BY t ORDER BY t""", p)
        gpus = _all(c, f"""
            SELECT {t} AS t, gpu,
                   SUM(util_avg * res) / SUM(res) AS util_avg, MAX(util_max) AS util_max,
                   SUM(mem_avg_mb * res) / SUM(res) AS mem_avg_mb, MAX(mem_max_mb) AS mem_max_mb,
                   MAX(temp_max) AS temp_max
            FROM hist_gpu WHERE node_id = :node_id AND ts >= :since GROUP BY t, gpu ORDER BY t, gpu""", p)
        projects = _all(c, f"""
            WITH {covered}, {merged}
            SELECT cov.t AS t, prj.project AS project,
                   SUM(cpu_avg * res) / cov.s AS cpu_avg, MAX(cpu_max) AS cpu_max,
                   SUM(ram_avg_mb * res) / cov.s AS ram_avg_mb, MAX(ram_max_mb) AS ram_max_mb,
                   SUM(gpu_util_avg * res) / cov.s AS gpu_util_avg, MAX(gpu_util_max) AS gpu_util_max,
                   SUM(gpu_mem_avg_mb * res) / cov.s AS gpu_mem_avg_mb, MAX(gpu_mem_max_mb) AS gpu_mem_max_mb
            FROM prj JOIN cov ON cov.t = {t}
            GROUP BY cov.t, prj.project ORDER BY cov.t, prj.project""", p)
        totals = _all(c, f"""
            WITH {merged}
            SELECT project,
                   SUM(cpu_avg / 100.0 * :cpus * res) / 3600.0 AS cpu_core_hours,
                   SUM(gpu_util_avg / 100.0 * :gpus * res) / 3600.0 AS gpu_hours,
                   SUM(ram_avg_mb * res) / {covered_total} AS ram_avg_mb,
                   MAX(gpu_mem_max_mb) AS gpu_mem_peak_mb,
                   SUM(CASE WHEN {active} THEN res ELSE 0 END) / 3600.0 AS active_hours,
                   MAX(CASE WHEN {active} THEN ts END) AS last_active
            FROM prj GROUP BY project
            ORDER BY gpu_hours DESC, cpu_core_hours DESC""", p)
    return {"node_id": nid, "range": range_key, "bucket": bucket, "now": now,
            "cpu_count": cpu_count, "gpu_count": gpu_count, "retention_days": retention_days(),
            "host": host, "gpus": gpus, "projects": projects, "totals": totals}


def query_processes(
    range_key: str,
    project: str,
    now: float,
    cpu_count: int,
    node_id: str | None = None,
) -> list[dict]:
    """Top 10 process names of one display project (rules applied) over the range for a node."""
    nid = node_id or _default_node_id()
    span, _ = _range(range_key)
    p = {"node_id": nid, "since": now - span, "project": project, "cpus": cpu_count}
    join_rule, display = _display("prj")
    with connect() as c:
        return _all(c, f"""
            SELECT pn.name AS name,
                   SUM(cpu_avg / 100.0 * :cpus * res) / 3600.0 AS cpu_core_hours,
                   SUM(ram_avg_mb * res) / (SELECT SUM(res) FROM hist_host WHERE node_id = :node_id AND ts >= :since) AS ram_avg_mb,
                   MAX(gpu_mem_avg_mb) AS gpu_mem_peak_mb
            FROM hist_process p
            JOIN hist_names prj ON prj.id = p.project
            JOIN hist_names pn ON pn.id = p.name {join_rule}
            WHERE p.node_id = :node_id AND {display} = :project AND p.ts >= :since
            GROUP BY p.name ORDER BY cpu_core_hours DESC LIMIT 10""", p)
