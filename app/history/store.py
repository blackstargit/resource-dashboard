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
import math
import sqlite3
import threading
from typing import TypedDict

from app.core import config
from app.core.db import connect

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

SCHEMA = """
CREATE TABLE IF NOT EXISTS hist_names (id INTEGER PRIMARY KEY, name TEXT UNIQUE NOT NULL);
CREATE TABLE IF NOT EXISTS hist_host (
    res INTEGER NOT NULL, ts INTEGER NOT NULL,
    cpu_avg REAL, cpu_max REAL, ram_avg REAL, ram_max REAL,
    rx_avg REAL, rx_max REAL, tx_avg REAL, tx_max REAL,
    PRIMARY KEY (res, ts)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS hist_gpu (
    res INTEGER NOT NULL, ts INTEGER NOT NULL, gpu INTEGER NOT NULL,
    util_avg REAL, util_max REAL, mem_avg_mb REAL, mem_max_mb REAL, temp_max REAL,
    PRIMARY KEY (res, ts, gpu)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS hist_project (
    res INTEGER NOT NULL, ts INTEGER NOT NULL, project INTEGER NOT NULL,
    cpu_avg REAL, cpu_max REAL, ram_avg_mb REAL, ram_max_mb REAL,
    gpu_util_avg REAL, gpu_util_max REAL, gpu_mem_avg_mb REAL, gpu_mem_max_mb REAL,
    PRIMARY KEY (res, ts, project)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS hist_process (
    res INTEGER NOT NULL, ts INTEGER NOT NULL, project INTEGER NOT NULL, name INTEGER NOT NULL,
    cpu_avg REAL, ram_avg_mb REAL, gpu_mem_avg_mb REAL,
    PRIMARY KEY (res, ts, project, name)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS hist_rules (
    id INTEGER PRIMARY KEY, kind TEXT NOT NULL CHECK (kind IN ('group','command')),
    match TEXT NOT NULL, project TEXT NOT NULL, UNIQUE (kind, match));
"""


def _display(names: str) -> tuple[str, str]:
    """(join, expr) for the display project of `hist_names` alias `names`: its group rule's project,
    else the stored group name. Single hop, applied at query time; stored rows are never rewritten."""
    return (f"LEFT JOIN hist_rules r ON r.kind = 'group' AND r.match = {names}.name",
            f"COALESCE(r.project, {names}.name)")


def init_history() -> None:
    with connect() as c:
        c.executescript(SCHEMA)


# list_rules() cache. The lock spans SELECT+assign and commit+invalidate, so a reader
# can never store a list that predates a write that already dropped the cache.
_rules: list[dict] | None = None
_rules_lock = threading.Lock()


def list_rules() -> list[dict]:
    global _rules
    with _rules_lock:
        if _rules is None:
            with connect() as c:
                _rules = _all(c, "SELECT id, kind, match, project FROM hist_rules ORDER BY kind, match", {})
        return [dict(r) for r in _rules]   # copies: callers can't corrupt the cache


def add_rule(kind: str, match: str, project: str) -> dict:
    """Insert, or update the project of the existing (kind, match) rule."""
    global _rules
    with _rules_lock:
        with connect() as c:
            c.execute("INSERT INTO hist_rules (kind, match, project) VALUES (?, ?, ?) "
                      "ON CONFLICT (kind, match) DO UPDATE SET project = excluded.project", (kind, match, project))
            row = _all(c, "SELECT id, kind, match, project FROM hist_rules WHERE kind = :k AND match = :m",
                       {"k": kind, "m": match})[0]
        _rules = None
    return row


def delete_rule(rule_id: int) -> bool:
    global _rules
    with _rules_lock:
        with connect() as c:
            deleted = c.execute("DELETE FROM hist_rules WHERE id = ?", (rule_id,)).rowcount > 0
        _rules = None
    return deleted


# ponytail: hist_names is never pruned, fine for a few hundred project/process names
def _name_id(c: sqlite3.Connection, name: str) -> int:
    c.execute("INSERT OR IGNORE INTO hist_names (name) VALUES (?)", (name,))
    return c.execute("SELECT id FROM hist_names WHERE name = ?", (name,)).fetchone()[0]


def _insert(c: sqlite3.Connection, table: str, cols: tuple[str, ...], ts: int, items: list[dict]) -> None:
    sql = (f"INSERT OR REPLACE INTO {table} (res, ts, {', '.join(cols)}) "
           f"VALUES ({FINE_RES}, :ts, {', '.join(':' + k for k in cols)})")
    c.executemany(sql, [{**item, "ts": ts} for item in items])


def write_minute(ts: int, rows: MinuteRows) -> None:
    """Store one minute. Writing the same ts again replaces the whole minute, never double counts."""
    ts = int(ts)
    with connect() as c:
        for table in ("hist_host", "hist_gpu", "hist_project", "hist_process"):
            c.execute(f"DELETE FROM {table} WHERE res = {FINE_RES} AND ts = ?", (ts,))
        _insert(c, "hist_host", HOST_COLS, ts, [rows["host"]])
        _insert(c, "hist_gpu", GPU_COLS, ts, rows["gpus"])
        _insert(c, "hist_project", PROJECT_COLS, ts,
                [{**p, "project": _name_id(c, p["project"])} for p in rows["projects"]])
        _insert(c, "hist_process", PROCESS_COLS, ts,
                [{**p, "project": _name_id(c, p["project"]), "name": _name_id(c, p["name"])}
                 for p in rows["processes"]])


def retention_days() -> int:
    return config.HISTORY_RETENTION_DAYS   # read per call so tests can override


def rollup(now: float) -> None:
    """Fold complete 15-min buckets older than min(FINE_MAX_DAYS, retention) days into 900-s rows, then apply retention.

    Project/process averages divide by n = minutes the host was measured in that
    bucket, so a minute where a project has no row counts as zero use.
    """
    retention = retention_days()
    p = {"cutoff": int((now - min(FINE_MAX_DAYS, retention) * DAY) // COARSE_RES * COARSE_RES),
         "old": now - retention * DAY, "top": TOP_PROCESSES_PER_PROJECT}
    fine = f"res = {FINE_RES} AND ts < :cutoff"
    bucket = f"ts / {COARSE_RES} * {COARSE_RES}"
    measured = f"n AS (SELECT {bucket} AS b, COUNT(*) AS n FROM hist_host WHERE {fine} GROUP BY b)"
    with connect() as c:
        c.execute(f"""
            INSERT OR REPLACE INTO hist_host
            SELECT {COARSE_RES}, {bucket} AS b, AVG(cpu_avg), MAX(cpu_max), AVG(ram_avg), MAX(ram_max),
                   AVG(rx_avg), MAX(rx_max), AVG(tx_avg), MAX(tx_max)
            FROM hist_host WHERE {fine} GROUP BY b""", p)
        c.execute(f"""
            INSERT OR REPLACE INTO hist_gpu
            SELECT {COARSE_RES}, {bucket} AS b, gpu, AVG(util_avg), MAX(util_max),
                   AVG(mem_avg_mb), MAX(mem_max_mb), MAX(temp_max)
            FROM hist_gpu WHERE {fine} GROUP BY b, gpu""", p)
        c.execute(f"""
            INSERT OR REPLACE INTO hist_project
            WITH {measured}
            SELECT {COARSE_RES}, n.b, project,
                   SUM(cpu_avg) / n.n, MAX(cpu_max), SUM(ram_avg_mb) / n.n, MAX(ram_max_mb),
                   SUM(gpu_util_avg) / n.n, MAX(gpu_util_max), SUM(gpu_mem_avg_mb) / n.n, MAX(gpu_mem_max_mb)
            FROM hist_project JOIN n ON n.b = {bucket}
            WHERE {fine} GROUP BY n.b, project""", p)
        c.execute(f"""
            INSERT OR REPLACE INTO hist_process
            WITH {measured},
            agg AS (
                SELECT n.b, project, name, SUM(cpu_avg) / n.n AS cpu_avg,
                       SUM(ram_avg_mb) / n.n AS ram_avg_mb, SUM(gpu_mem_avg_mb) / n.n AS gpu_mem_avg_mb
                FROM hist_process JOIN n ON n.b = {bucket}
                WHERE {fine} GROUP BY n.b, project, name),
            ranked AS (
                SELECT *, ROW_NUMBER() OVER (PARTITION BY b, project ORDER BY cpu_avg DESC) AS rn FROM agg)
            SELECT {COARSE_RES}, b, project, name, cpu_avg, ram_avg_mb, gpu_mem_avg_mb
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


def query_history(range_key: str, now: float, cpu_count: int, gpu_count: int) -> dict:
    span, bucket = _range(range_key)
    p = {"since": now - span, "b": bucket, "cpus": cpu_count, "gpus": gpu_count}
    t = "ts / :b * :b"
    # seconds the host was measured, per bucket and over the whole range
    covered = f"cov AS (SELECT {t} AS t, SUM(res) AS s FROM hist_host WHERE ts >= :since GROUP BY t)"
    covered_total = "(SELECT SUM(res) FROM hist_host WHERE ts >= :since)"
    active = "(cpu_avg >= 1 OR gpu_util_avg >= 1)"
    join_rule, display = _display("n")
    # project rows merged per (res, ts, display project): averages add, peaks take the max
    merged = f"""prj AS (
        SELECT p.res, p.ts, {display} AS project,
               SUM(cpu_avg) AS cpu_avg, MAX(cpu_max) AS cpu_max, SUM(ram_avg_mb) AS ram_avg_mb,
               MAX(ram_max_mb) AS ram_max_mb, SUM(gpu_util_avg) AS gpu_util_avg, MAX(gpu_util_max) AS gpu_util_max,
               SUM(gpu_mem_avg_mb) AS gpu_mem_avg_mb, MAX(gpu_mem_max_mb) AS gpu_mem_max_mb
        FROM hist_project p JOIN hist_names n ON n.id = p.project {join_rule}
        WHERE p.ts >= :since GROUP BY p.res, p.ts, {display})"""
    with connect() as c:
        host = _all(c, f"""
            SELECT {t} AS t,
                   SUM(cpu_avg * res) / SUM(res) AS cpu_avg, MAX(cpu_max) AS cpu_max,
                   SUM(ram_avg * res) / SUM(res) AS ram_avg, MAX(ram_max) AS ram_max,
                   SUM(rx_avg * res) / SUM(res) AS rx_avg, MAX(rx_max) AS rx_max,
                   SUM(tx_avg * res) / SUM(res) AS tx_avg, MAX(tx_max) AS tx_max
            FROM hist_host WHERE ts >= :since GROUP BY t ORDER BY t""", p)
        gpus = _all(c, f"""
            SELECT {t} AS t, gpu,
                   SUM(util_avg * res) / SUM(res) AS util_avg, MAX(util_max) AS util_max,
                   SUM(mem_avg_mb * res) / SUM(res) AS mem_avg_mb, MAX(mem_max_mb) AS mem_max_mb,
                   MAX(temp_max) AS temp_max
            FROM hist_gpu WHERE ts >= :since GROUP BY t, gpu ORDER BY t, gpu""", p)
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
    return {"range": range_key, "bucket": bucket, "now": now, "cpu_count": cpu_count, "gpu_count": gpu_count,
            "retention_days": retention_days(),
            "host": host, "gpus": gpus, "projects": projects, "totals": totals}


def query_processes(range_key: str, project: str, now: float, cpu_count: int) -> list[dict]:
    """Top 10 process names of one display project (rules applied) over the range."""
    span, _ = _range(range_key)
    p = {"since": now - span, "project": project, "cpus": cpu_count}
    join_rule, display = _display("prj")
    with connect() as c:
        return _all(c, f"""
            SELECT pn.name AS name,
                   SUM(cpu_avg / 100.0 * :cpus * res) / 3600.0 AS cpu_core_hours,
                   SUM(ram_avg_mb * res) / (SELECT SUM(res) FROM hist_host WHERE ts >= :since) AS ram_avg_mb,
                   MAX(gpu_mem_avg_mb) AS gpu_mem_peak_mb
            FROM hist_process p
            JOIN hist_names prj ON prj.id = p.project
            JOIN hist_names pn ON pn.id = p.name {join_rule}
            WHERE {display} = :project AND ts >= :since
            GROUP BY p.name ORDER BY cpu_core_hours DESC LIMIT 10""", p)
