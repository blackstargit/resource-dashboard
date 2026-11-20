# Metrics History Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. **Never commit** — each task ends with a checkpoint where the user is handed the commit message (RULES.md hard limit). Load the `dataviz` skill before writing any chart code (Tasks 7–8).

**Goal:** Keep 90 days of host CPU / RAM / GPU / network history plus *which project* consumed CPU, RAM and GPU, shown on a new History page and a summary card on the live dashboard.

**Architecture:** A daemon thread inside the existing backend samples every 10 s, folds samples into 1-minute rows (average + peak) and writes them to the existing SQLite file (`DB_PATH`). An hourly pass folds rows older than 7 days into 15-minute rows and deletes anything older than 90 days. Each process is attributed to a *project* via `/proc/<pid>/cgroup` (Docker compose project or systemd unit), merged by a `PROJECT_MAP` env var. Two signed GET endpoints serve bucketed series; the frontend adds a hash-routed History page.

**Tech Stack:** Python 3.12, FastAPI, psutil, pynvml, sqlite3 (stdlib, SQLite 3.46 in the image); React 19, RTK Query, recharts (all already installed — no new dependencies).

**Spec:** none by decision (CLAUDE.md: design agreed in chat, no separate spec doc). The decisions are recorded below.

## Decisions (agreed in chat, 2026-11-20)

- **Why:** see *which project uses this VM and when*, plus long-term trends (e.g. overall GPU use). Later, per-user sessions reported by the projects themselves will be lined up against this — **not built now**, but `project` is a first-class dimension so it can be.
- **Storage:** existing SQLite DB, no TimescaleDB/Postgres (one write per minute; zero extra RAM/containers).
- **Resolution:** 1-minute rows for 7 days, then 15-minute rows to 90 days. Every row keeps **avg and peak**.
- **Network:** host totals only (RX/TX). Per-process network needs eBPF/root tooling — out of scope.
- **Attribution:** Docker processes → compose project label (fallback: container name); native → systemd unit name without `.service`; user sessions → `user-<uid>`; everything else → `system`. `PROJECT_MAP` merges names, e.g. `llama-server=omnibreach,server=omnibreach` (on sadiq-ai `llama-server.service` runs natively and `omnibreach-server` is compose project `server`).
- **Sampler independence:** the sampler keeps its own CPU/network/process baselines; it never calls collectors that hold shared delta state (`get_cpu_stats`, `get_network_stats`, `get_top_processes`).

## Global Constraints

- No new Python or npm dependencies.
- Footprint targets: sampler < 1 % of one core; DB growth ≤ ~30 MB at steady state (90 days).
- Fixed values (constants in code, not config): `SAMPLE_SECONDS = 10`, `FINE_DAYS = 7`, `RETENTION_DAYS = 90`, `FINE_RES = 60`, `COARSE_RES = 900`, `TOP_PROCESSES_PER_PROJECT = 3`.
- Project row kept only if `cpu_avg ≥ 0.1` or `ram_avg_mb ≥ 50` or `gpu_mem_avg_mb > 0` (drops dozens of idle system units).
- New env vars, also passed through `docker-compose.yml` `environment:`: `PROJECT_MAP` (default empty), `DOCKER_CONTAINERS_DIR` (default `/var/lib/docker/containers`; compose sets `/host/var/lib/docker/containers`).
- Tests are plain assert scripts run as `uv run python -m tests.test_history` (no pytest), mirroring `tests/test_auth.py`.
- `frontend/` is a separate repo: frontend tasks are committed there, then the submodule pointer here.

## Review Focus

1. **Sampler and auth writing SQLite at the same moment** → expected: neither raises `database is locked` (Task 1: `busy_timeout`, two-thread write test).
2. **Sampler downtime (deploys, restarts)** → expected: charts show a gap, not a drop to zero, and project averages aren't diluted by minutes nobody measured (Task 3: covered-seconds test).
3. **A range that straddles the 7-day boundary** (mix of 60 s and 900 s rows) → expected: averages weighted by row duration, no spike or dip at the seam (Task 3: mixed-resolution test).
4. **Restart inside the same minute / rollup run twice** → expected: no duplicate-key crash, no double counting (Task 3: write-twice and rollup-twice tests).
5. **Processes vanishing or unreadable mid-sample** (and non-Linux hosts with no `/proc`) → expected: skipped or attributed to `other`, sampler keeps running (Task 2: missing-pid test; Task 4: tick survives exception).

---

## File Structure

| File | Responsibility |
|---|---|
| `app/core/db.py` (create) | `connect()` — the one SQLite connection helper (moved out of `auth.py`), WAL + busy timeout |
| `app/history/__init__.py` (create) | empty |
| `app/history/projects.py` (create) | pid → project name (cgroup parse, Docker label lookup, `PROJECT_MAP`) |
| `app/history/store.py` (create) | schema, `write_minute`, `rollup`, `query_history`, `query_processes` |
| `app/history/sampler.py` (create) | `Sample` collection, `aggregate()` (pure), background thread |
| `app/collectors/gpu.py` (modify) | add `get_gpu_process_util()` |
| `app/routers/history.py` (create) | `GET /api/v1/history`, `GET /api/v1/history/processes` |
| `app/app.py` (modify) | lifespan starts/stops the sampler; include router |
| `app/core/auth.py` (modify) | use `app.core.db.connect` |
| `app/core/config.py`, `.env.example`, `docker-compose.yml` (modify) | new env vars |
| `tests/test_history.py` (create) | all backend checks |
| `frontend/src/types.ts`, `store/api.ts`, `App.tsx` (modify) | types, endpoints, `#/history` route + nav |
| `frontend/src/components/history/HistoryPage.tsx`, `ProjectStack.tsx`, `ProjectTable.tsx` (create) | History page |
| `frontend/src/components/HistoryCard.tsx` (create) | 24 h card on the live dashboard |

---

### Task 1: Shared DB connection helper

**Files:** Create `app/core/db.py`; Modify `app/core/auth.py:54-63`; Test `tests/test_history.py`

**Interfaces:**
- Produces: `app.core.db.connect() -> ContextManager[sqlite3.Connection]` — new connection per call, `PRAGMA journal_mode=WAL`, `PRAGMA busy_timeout=5000`, commits on clean exit, always closes. Creates the DB directory like today's `_db()`.

- [ ] **Step 1: Write the failing test** — new `tests/test_history.py` with the same env preamble as `tests/test_auth.py` (temp `DB_PATH`, set *before* importing `app.*`), then:

```python
import threading
from app.core.db import connect

def test_concurrent_writes():
    with connect() as c:
        c.execute("CREATE TABLE t (x INTEGER)")
    errors = []
    def writer():
        try:
            for i in range(200):
                with connect() as c:
                    c.execute("INSERT INTO t VALUES (?)", (i,))
        except Exception as e:
            errors.append(e)
    ts = [threading.Thread(target=writer) for _ in range(2)]
    [t.start() for t in ts]; [t.join() for t in ts]
    assert not errors, errors
    with connect() as c:
        assert c.execute("SELECT COUNT(*) FROM t").fetchone()[0] == 400
```

End the file with a `__main__`-style runner: call every `test_*` function in definition order, print `history ok`.

- [ ] **Step 2: Run it, expect FAIL** — `uv run python -m tests.test_history` → `ModuleNotFoundError: app.core.db`.
- [ ] **Step 3: Implement `connect()`** in `app/core/db.py`; in `auth.py` delete `_db` and `from app.core.db import connect as _db` (keeps every call site unchanged).
- [ ] **Step 4: Run both tests, expect PASS** — `uv run python -m tests.test_history` → `history ok`; `uv run python -m tests.test_auth` → `auth ok`.
- [ ] **Step 5: Checkpoint** — hand the user: `refactor: share SQLite connection helper with busy timeout`.

---

### Task 2: Project attribution

**Files:** Create `app/history/__init__.py`, `app/history/projects.py`; Modify `app/core/config.py`, `.env.example`, `docker-compose.yml`; Test `tests/test_history.py`

**Interfaces:**
- Produces:
  - `parse_cgroup(text: str) -> tuple[str, str]` → `("docker", <64-hex id>)` | `("unit", "<name without .service>")` | `("user", "user-<uid>")` | `("system", "system")`
  - `parse_project_map(raw: str) -> dict[str, str]`
  - `resolve_project(pid: int) -> str` — final project name, `PROJECT_MAP` applied; `"other"` if `/proc/<pid>/cgroup` can't be read.
- Config: `PROJECT_MAP: dict[str, str] = parse_project_map(os.getenv("PROJECT_MAP", ""))` — put `parse_project_map` in `config.py` itself to avoid a config→history import, and re-export it from `projects.py`. `DOCKER_CONTAINERS_DIR: str` (default `/var/lib/docker/containers`).

`parse_cgroup` rules, in order (use the `0::` line on cgroup v2, otherwise scan all lines): any path segment matching `docker-([0-9a-f]{64})\.scope` or a `/docker/<64hex>` pair → docker; any segment `user-(\d+)\.slice` → user; last segment ending `.service` → unit; else system. Paths may start with `/../` (seen inside the container).

Docker id → name: read `{DOCKER_CONTAINERS_DIR}/{id}/config.v2.json`, use `Config.Labels["com.docker.compose.project"]`, else `Name.lstrip("/")`, else `docker-<id[:12]>` on any error. Cache in a module dict (`# ponytail: unbounded id cache, fine for a handful of containers`).

- [ ] **Step 1: Write failing tests**

```python
from app.history.projects import parse_cgroup, parse_project_map, resolve_project
ID = "3c7a047fac34286d92ed7b21969ea8e3fb22a55ac7156ae816a1f33f172e33ad"

def test_parse_cgroup():
    assert parse_cgroup(f"0::/../docker-{ID}.scope\n") == ("docker", ID)
    assert parse_cgroup(f"0::/system.slice/docker-{ID}.scope\n") == ("docker", ID)
    assert parse_cgroup(f"12:pids:/docker/{ID}\n0::/\n") == ("docker", ID)
    assert parse_cgroup("0::/../llama-server.service\n") == ("unit", "llama-server")
    assert parse_cgroup("0::/user.slice/user-1000.slice/user@1000.service/app.slice/x.service\n") == ("user", "user-1000")
    assert parse_cgroup("0::/../../init.scope\n") == ("system", "system")
    assert parse_cgroup("0::/\n") == ("system", "system")

def test_parse_project_map():
    assert parse_project_map("llama-server=omnibreach, server=omnibreach") == {"llama-server": "omnibreach", "server": "omnibreach"}
    assert parse_project_map("") == {}
    assert parse_project_map("junk,a=b") == {"a": "b"}

def test_resolve_missing_pid():
    assert resolve_project(2**22 + 12345) == "other"
```

- [ ] **Step 2: Run, expect FAIL** (`ModuleNotFoundError: app.history`).
- [ ] **Step 3: Implement** `projects.py` and the config additions. `.env.example` gets a commented block: `# Merge processes into named projects (cgroup name = project). e.g. llama-server=omnibreach,server=omnibreach` and `PROJECT_MAP=`. `docker-compose.yml` `environment:` gets `PROJECT_MAP: ${PROJECT_MAP:-}` and `DOCKER_CONTAINERS_DIR: /host/var/lib/docker/containers`.
- [ ] **Step 4: Run, expect PASS** — `history ok`.
- [ ] **Step 5: Live check** — `docker compose exec resource-dashboard /app/.venv/bin/python -c "from app.history.projects import resolve_project as r; print(r(1))"` only after the next deploy; until then run natively: `uv run python -c "from app.history.projects import resolve_project as r; import os; print(r(os.getpid()))"` → a `user-…` name.
- [ ] **Step 6: Checkpoint** — `feat(history): attribute processes to projects via cgroups`.

---

### Task 3: History store (schema, write, rollup, queries)

**Files:** Create `app/history/store.py`; Test `tests/test_history.py`

**Interfaces:**
- Consumes: `app.core.db.connect`.
- Produces:
  - `MinuteRows = TypedDict` with keys `host: dict`, `gpus: list[dict]`, `projects: list[dict]`, `processes: list[dict]` (field names = column names below, minus `res`/`ts`; `projects`/`processes` carry `project: str` and `name: str` instead of ids).
  - `init_history() -> None`
  - `write_minute(ts: int, rows: MinuteRows) -> None` — `res = 60`, `INSERT OR REPLACE`.
  - `rollup(now: float) -> None`
  - `RANGES: dict[str, tuple[int, int]] = {"1h": (3600, 60), "24h": (86400, 300), "7d": (604800, 1800), "30d": (2592000, 7200), "90d": (7776000, 21600)}` (span seconds, bucket seconds)
  - `query_history(range_key: str, now: float, cpu_count: int, gpu_count: int) -> dict` — raises `ValueError` on unknown range.
  - `query_processes(range_key: str, project: str, now: float, cpu_count: int) -> list[dict]`

Schema (all `WITHOUT ROWID`, primary key `(res, ts, …)`; `ts` = bucket start, integer epoch seconds):

```sql
hist_names   (id INTEGER PRIMARY KEY, name TEXT UNIQUE NOT NULL)   -- project + process names
hist_host    (res, ts, cpu_avg, cpu_max, ram_avg, ram_max, rx_avg, rx_max, tx_avg, tx_max, PK(res, ts))
hist_gpu     (res, ts, gpu, util_avg, util_max, mem_avg_mb, mem_max_mb, temp_max, PK(res, ts, gpu))
hist_project (res, ts, project, cpu_avg, cpu_max, ram_avg_mb, ram_max_mb,
              gpu_util_avg, gpu_util_max, gpu_mem_avg_mb, gpu_mem_max_mb, PK(res, ts, project))
hist_process (res, ts, project, name, cpu_avg, ram_avg_mb, gpu_mem_avg_mb, PK(res, ts, project, name))
```
`cpu_*` and `gpu_util_*` are % of *host* capacity (0–100); RAM in % for host, MB for projects; network in bytes/s.

`rollup(now)`, one transaction: `cutoff = floor((now - 7d) / 900) * 900`. For every complete 15-min bucket with `res = 60 AND ts < cutoff`:
- `n` = count of `hist_host` 60-s rows in that bucket (minutes actually measured).
- host & gpu: `AVG(*_avg)`, `MAX(*_max)`.
- project: `SUM(*_avg) / n` (absent minutes = zero use), `MAX(*_max)`.
- process: same `SUM/n`, then keep only the top 3 per `(bucket, project)` by `cpu_avg` (`ROW_NUMBER() OVER (PARTITION BY …)`).
- Insert with `res = 900`, delete the consumed 60-s rows. Then delete every row with `ts < now - 90d` in all four tables.

`query_history`: rows with `ts >= now - span`, grouped by `ts / bucket * bucket`:
- host/gpu: `SUM(x_avg * res) / SUM(res)`, `MAX(x_max)`.
- project series: `SUM(x_avg * res) / covered(bucket)`, where `covered` = `SUM(res)` of `hist_host` in that bucket (so downtime isn't counted as idle).
- `totals` per project over the whole range: `cpu_core_hours = SUM(cpu_avg/100 * cpu_count * res)/3600`, `gpu_hours = SUM(gpu_util_avg/100 * gpu_count * res)/3600`, `ram_avg_mb` (duration-weighted), `gpu_mem_peak_mb = MAX(gpu_mem_max_mb)`, `active_hours = SUM(res WHERE cpu_avg >= 1 OR gpu_util_avg >= 1)/3600`, `last_active` (max `ts` of such a row or null). Sort by `gpu_hours` desc, then `cpu_core_hours` desc.
- Returns `{"range", "bucket", "now", "cpu_count", "gpu_count", "host": [...], "gpus": [...], "projects": [...], "totals": [...]}`; series items carry `t`.

`query_processes`: top 10 process names in that project over the range: `cpu_core_hours`, `ram_avg_mb`, `gpu_mem_peak_mb`, sorted by `cpu_core_hours` desc.

- [ ] **Step 1: Write failing tests** (a helper `minute(cpu, projects)` building a `MinuteRows` keeps these short):

```python
from app.history import store
DAY = 86400
BASE = 1_700_000_100 - (1_700_000_100 % 900)   # 900-aligned

def test_write_minute_idempotent():
    store.init_history()
    store.write_minute(BASE, minute(cpu=10, projects={"a": 20}))
    store.write_minute(BASE, minute(cpu=10, projects={"a": 20}))   # no IntegrityError

def test_rollup_avg_peak_and_zero_fill():
    # 15 minutes: cpu 10 except one minute at 90; project "a" present in 5 of 15 minutes at cpu 30
    ...write 15 minutes from BASE...
    store.rollup(now=BASE + 8 * DAY)
    host = rows("hist_host"); assert [(r["res"], r["ts"]) for r in host] == [(900, BASE)]
    assert abs(host[0]["cpu_avg"] - (14*10 + 90) / 15) < 1e-6 and host[0]["cpu_max"] == 90
    proj = rows("hist_project"); assert abs(proj[0]["cpu_avg"] - 30 * 5 / 15) < 1e-6
    assert count("hist_host", res=60) == 0

def test_rollup_twice_is_stable():
    before = rows("hist_host"); store.rollup(now=BASE + 8 * DAY); assert rows("hist_host") == before

def test_rollup_keeps_top3_processes(): ...   # 5 processes in one project → 3 remain, highest cpu

def test_retention():
    store.rollup(now=BASE + 91 * DAY); assert count("hist_host") == 0

def test_query_mixed_resolution():
    # one 900-s row at cpu 20 + fifteen 60-s rows at cpu 40, same 1800-s bucket → 30
    ...; out = store.query_history("7d", now=..., cpu_count=4, gpu_count=1)
    assert abs(out["host"][0]["cpu_avg"] - 30) < 1e-6

def test_query_gap_not_idle():
    # project at cpu 50 for 5 measured minutes, sampler down the other 10 minutes of a 15-min bucket
    ...; assert abs(series_for("a")[0]["cpu_avg"] - 50) < 1e-6

def test_totals():
    # project at cpu 25 % of a 4-core host for 60 minutes → 1.0 core-hour; active_hours 1.0
    ...

def test_unknown_range():
    try: store.query_history("2y", 0, 1, 1); assert False
    except ValueError: pass
```
Each test resets the tables first (`DELETE FROM` all `hist_*`). Fill in the `...` setup with literal values matching the comments.

- [ ] **Step 2: Run, expect FAIL.**
- [ ] **Step 3: Implement `store.py`.** Name ids via `INSERT OR IGNORE INTO hist_names` + `SELECT id`; queries join back to names.
- [ ] **Step 4: Run, expect PASS.**
- [ ] **Step 5: Checkpoint** — `feat(history): SQLite store with 1-min/15-min rollup and 90-day retention`.

---

### Task 4: Sampler

**Files:** Create `app/history/sampler.py`; Modify `app/collectors/gpu.py`, `app/app.py`; Test `tests/test_history.py`

**Interfaces:**
- Consumes: `resolve_project`, `store.write_minute/rollup/init_history`, `get_gpu_stats()` (stateless), `get_gpu_process_info()` (pid → `{"gpu_memory_mb", "gpu_id"}`).
- Produces:
  - in `gpu.py`: `get_gpu_process_util(since_us: int) -> dict[int, float]` — pid → `smUtil` summed over GPUs via `nvmlDeviceGetProcessUtilization(handle, since_us)` (max per pid per GPU); `NVMLError_NotFound` = no samples → `{}`; any other error → `{}` for that GPU. `{}` when NVML is unavailable.
  - `Sample` dataclass: `ts: float, cpu: float, ram: float, rx: float, tx: float, gpus: list[dict]` (`gpu, util, mem_mb, temp`), `projects: dict[str, dict]` (`cpu, ram_mb, gpu_util, gpu_mem_mb, procs: dict[str, dict]` with `cpu, ram_mb, gpu_mem_mb`).
  - `aggregate(samples: list[Sample]) -> MinuteRows` — pure: avg = sum / `len(samples)` (a project absent from a sample counts as 0), max over samples; applies the project-keep threshold and top-3 processes.
  - `start_sampler() -> Callable[[], None]` — starts a daemon thread, returns `stop()` (sets an Event, joins ≤ 5 s).

Thread loop: every `SAMPLE_SECONDS` call `_collect()`; first tick after start is discarded (psutil baselines are zero). When `int(ts // 60)` changes, `write_minute(minute_start, aggregate(buffer))` and clear the buffer. Once per hour (and once at start) `rollup(time.time())`. Every tick is wrapped in `try/except Exception` → log and continue. `_collect()` keeps its *own* state: previous `psutil.cpu_times()` (host CPU = 1 − Δ(idle+iowait)/Δtotal), previous `net_io_counters()`, and its own `dict[pid, psutil.Process]` (evict dead pids). Process CPU = `cpu_percent(None) / cpu_count`; GPU util per project = summed `smUtil` / `gpu_count`. Shutdown drops the partial minute (`# ponytail: ≤1 min lost per restart`).

- [ ] **Step 1: Write failing tests**

```python
from app.history.sampler import Sample, aggregate

def S(cpu, projects):  # projects: {name: (cpu, ram_mb, gpu_util, gpu_mem_mb, {proc: cpu})}
    ...

def test_aggregate_avg_and_peak():
    rows = aggregate([S(10, {"a": (40, 100, 0, 0, {"p": 40})}), S(30, {})])
    assert rows["host"]["cpu_avg"] == 20 and rows["host"]["cpu_max"] == 30
    a = next(p for p in rows["projects"] if p["project"] == "a")
    assert a["cpu_avg"] == 20 and a["cpu_max"] == 40          # absent sample counts as 0

def test_aggregate_drops_idle_projects():
    rows = aggregate([S(5, {"idle": (0.0, 10, 0, 0, {}), "busy": (1, 10, 0, 0, {})})])
    assert [p["project"] for p in rows["projects"]] == ["busy"]

def test_aggregate_top3_processes():
    procs = {f"p{i}": i for i in range(5)}
    rows = aggregate([S(5, {"a": (10, 100, 0, 0, procs)})])
    assert sorted(p["name"] for p in rows["processes"]) == ["p2", "p3", "p4"]
```

- [ ] **Step 2: Run, expect FAIL.**
- [ ] **Step 3: Implement** `get_gpu_process_util`, `sampler.py`, and in `app/app.py` a FastAPI `lifespan` (`asynccontextmanager`) that calls `init_history()` then `stop = start_sampler()`, yields, then `stop()`; pass `lifespan=` to `FastAPI(...)`.
- [ ] **Step 4: Run, expect PASS** — `history ok`, `auth ok`.
- [ ] **Step 5: Live check (native)** — `uv run python main.py` for 3 minutes, then `uv run python -c "from app.core.db import connect; c=connect().__enter__(); print(c.execute('select count(*), max(cpu_max) from hist_host').fetchone(), c.execute('select n.name, p.cpu_avg from hist_project p join hist_names n on n.id=p.project order by p.ts desc, p.cpu_avg desc limit 5').fetchall())"` → ≥ 2 host rows and plausible top projects. `top -p <backend pid>` shows the sampler well under 1 % of a core averaged.
- [ ] **Step 6: Checkpoint** — `feat(history): background sampler writing per-minute host and project usage`.

---

### Task 5: History API + docs

**Files:** Create `app/routers/history.py`; Modify `app/app.py` (include router), `README.md` (API Endpoints), `CLAUDE.md` (Architecture paragraph + env vars note), `TODO.md` (remove the "Metrics history database" item)

**Interfaces:**
- Consumes: `query_history`, `query_processes`, `RANGES`.
- Produces (both behind the existing signature middleware automatically, since they're under `/api/`):
  - `GET /api/v1/history?range=1h|24h|7d|30d|90d` (default `24h`) → `query_history(...)` JSON. Use `Literal[...]` for `range` so FastAPI returns 422 on anything else.
  - `GET /api/v1/history/processes?range=…&project=<str, max 128>` → `{"project", "processes": [...]}`.
  - `cpu_count = psutil.cpu_count() or 1`; `gpu_count` = number of `get_gpu_stats()` entries without `"error"` (min 1). Plain `def` handlers (FastAPI threadpool — sqlite is blocking).

- [ ] **Step 1: Implement** the router and include it in `create_app()`.
- [ ] **Step 2: Verify** — run natively; with the browser logged in, open DevTools and run `fetch` through the app, or simply check the History page in Task 7. Unsigned: `curl -s -o /dev/null -w '%{http_code}' localhost:8202/api/v1/history` → `401`.
- [ ] **Step 3: Docs** — README API list gets the two endpoints; CLAUDE.md Architecture gets a **History** paragraph (sampler thread, tables, rollup, attribution, `PROJECT_MAP`); delete the TODO item and add `[next]` "per-user sessions from projects" stub only if the user asks.
- [ ] **Step 4: Run tests** — `history ok`, `auth ok`.
- [ ] **Step 5: Checkpoint** — `feat(history): history API endpoints`.

---

### Task 6: Frontend plumbing (types, API, route)

**Files (frontend repo):** Modify `src/types.ts`, `src/store/api.ts`, `src/App.tsx`

**Interfaces:**
- Produces:
  - `type HistoryRange = "1h" | "24h" | "7d" | "30d" | "90d"`; `interface HistoryResponse` mirroring Task 3's return shape; `interface ProjectTotal`, `interface HistoryProcess`.
  - RTK endpoints `getHistory: build.query<HistoryResponse, HistoryRange>` (`/history?range=…`) and `getHistoryProcesses: build.query<{project: string; processes: HistoryProcess[]}, {range: HistoryRange; project: string}>`. Signing already strips the query string (`signedBaseQuery`).
  - In `App.tsx`: a `useHashRoute(): "live" | "history"` (listens to `hashchange`; `#/history` → history) and header nav links **Live** / **History**. `Dashboard` renders `<HistoryPage />` when the route is history, keeping the header and the SSE hook mounted.

- [ ] **Step 1: Implement** (stub `HistoryPage` returning a heading).
- [ ] **Step 2: Verify** — `cd frontend && pnpm build && pnpm lint` → no errors; clicking History changes the URL to `#/history` and back.
- [ ] **Step 3: Checkpoint** — frontend repo: `feat: history route and API client`.

---

### Task 7: History page

**Files (frontend repo):** Create `src/components/history/HistoryPage.tsx`, `ProjectStack.tsx`, `ProjectTable.tsx`; Modify `src/lib/colors.ts`

Layout (top to bottom), range selector `1h 24h 7d 30d 90d` (default 24h, remembered in `localStorage` with try/catch):

```
[ GPU utilization: one line per GPU (avg), peak as a faint band ] [ CPU & RAM: avg lines, peak band ]
[ Who used the GPU — stacked area by project (gpu_util_avg)                                    ]
[ Who used the CPU — stacked area by project (cpu_avg)                                         ]
[ Network RX / TX (fmtRate)                                                                     ]
[ Projects: project | GPU-hours | core-hours | peak VRAM | avg RAM | active | last active  → row click opens top processes ]
```

**Interfaces:**
- `ProjectStack({series, metric, colorFor})` — pivots `HistoryResponse.projects` to recharts rows keyed by `t`; projects beyond the top 6 by total are summed into "other".
- `projectColor(name: string): string` in `lib/colors.ts` — stable categorical color per project (hash into the palette the `dataviz` skill validates; works in the existing dark theme).
- `ProjectTable({totals, range})` — click a row → `getHistoryProcesses` → inline list under the row.
- Gaps: points missing from the series must render as gaps (`connectNulls={false}`, fill missing buckets with `null` on the client by stepping `bucket` from the first to last `t`).

- [ ] **Step 1: Load the `dataviz` skill**, then implement.
- [ ] **Step 2: Verify** — `pnpm build && pnpm lint`; run backend natively with ≥ 10 minutes of data; with Playwright, log in, open `#/history`, screenshot each range; confirm stacked areas sum to roughly the host line, a stopped backend shows a gap, and a project row expands its processes.
- [ ] **Step 3: Checkpoint** — frontend repo: `feat: history page with per-project usage`.

---

### Task 8: Dashboard summary card

**Files (frontend repo):** Create `src/components/HistoryCard.tsx`; Modify `src/App.tsx` (place directly above `<LoadChart>`)

One card, "Last 24 h": two sparklines (GPU util avg across GPUs, CPU avg) and the top 3 projects by GPU-hours (then core-hours) with their figures, plus a "History →" link to `#/history`. Data: `getHistory("24h")` with `pollingInterval: 300_000`. Hidden when `totals` is empty (fresh install).

- [ ] **Step 1: Implement.**
- [ ] **Step 2: Verify** — `pnpm build && pnpm lint`; Playwright screenshot of the live dashboard showing the card; card absent with an empty DB.
- [ ] **Step 3: Checkpoint** — frontend repo: `feat: 24h history card on dashboard`; then main repo: bump `frontend` submodule pointer, `chore: update frontend (history UI)`.

---

### Rollout (user runs)

1. Add to production `.env` on sadiq-ai: `PROJECT_MAP=llama-server=omnibreach,server=omnibreach`.
2. `git submodule update --init --recursive && docker compose -f docker-compose.yml -f docker-compose.gpu.yml up -d --build` — drops open live streams; logins survive.
3. After ~10 minutes, open History → 1h and check that narrative-monitoring and omnibreach both appear.
