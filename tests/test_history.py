"""
Smallest check that the shared DB helper handles concurrent writers.
Run: uv run python -m tests.test_history
"""
import os
import tempfile

os.environ["DB_PATH"] = os.path.join(tempfile.mkdtemp(), "test.db")
# Keep the self-check fast; production uses the config default.
os.environ["PBKDF2_ITERATIONS"] = "1000"

import sqlite3  # noqa: E402
import threading  # noqa: E402
from app.core.db import connect  # noqa: E402  (must follow the env setup above)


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
    [t.start() for t in ts]
    [t.join() for t in ts]
    assert not errors, errors
    with connect() as c:
        assert c.execute("SELECT COUNT(*) FROM t").fetchone()[0] == 400


from app.history.projects import parse_cgroup, resolve_project  # noqa: E402

ID = "3c7a047fac34286d92ed7b21969ea8e3fb22a55ac7156ae816a1f33f172e33ad"


def test_parse_cgroup():
    assert parse_cgroup(f"0::/../docker-{ID}.scope\n") == ("docker", ID)
    assert parse_cgroup(f"0::/system.slice/docker-{ID}.scope\n") == ("docker", ID)
    assert parse_cgroup(f"12:pids:/docker/{ID}\n0::/\n") == ("docker", ID)
    assert parse_cgroup("0::/../llama-server.service\n") == ("unit", "llama-server")
    assert parse_cgroup("0::/user.slice/user-1000.slice/user@1000.service/app.slice/x.service\n") == ("user", "user-1000")
    assert parse_cgroup("0::/../../init.scope\n") == ("system", "system")
    assert parse_cgroup("0::/\n") == ("system", "system")


def test_resolve_missing_pid():
    assert resolve_project(2**22 + 12345) == "other"



from app.history import store  # noqa: E402

DAY = 86400
BASE = 1_700_000_100 - (1_700_000_100 % 900)   # 900-aligned (not 1800-aligned)
TABLES = ("hist_host", "hist_gpu", "hist_project", "hist_process", "hist_names")


def reset():
    store.init_history()
    with connect() as c:
        for t in TABLES + ("hist_rules",):
            c.execute(f"DELETE FROM {t}")
    store._rules = None


def minute(cpu, projects=None, procs=None):
    """projects: {name: cpu}; procs: {project: {process: cpu}}."""
    return {
        "host": dict(cpu_avg=cpu, cpu_max=cpu, ram_avg=50, ram_max=50,
                     rx_avg=1000, rx_max=1000, tx_avg=500, tx_max=500),
        "gpus": [dict(gpu=0, util_avg=cpu, util_max=cpu, mem_avg_mb=1000, mem_max_mb=1000, temp_max=60)],
        "projects": [dict(project=p, cpu_avg=v, cpu_max=v, ram_avg_mb=100, ram_max_mb=100,
                          gpu_util_avg=0, gpu_util_max=0, gpu_mem_avg_mb=0, gpu_mem_max_mb=0)
                     for p, v in (projects or {}).items()],
        "processes": [dict(project=p, name=n, cpu_avg=v, ram_avg_mb=10, gpu_mem_avg_mb=0)
                      for p, ps in (procs or {}).items() for n, v in ps.items()],
    }


def rows(table):
    with connect() as c:
        c.row_factory = sqlite3.Row
        return sorted((dict(r) for r in c.execute(f"SELECT * FROM {table}")), key=lambda r: tuple(r.values()))


def count(table, res=None):
    q, args = f"SELECT COUNT(*) FROM {table}", ()
    if res is not None:
        q, args = q + " WHERE res = ?", (res,)
    with connect() as c:
        return c.execute(q, args).fetchone()[0]


def test_write_minute_idempotent():
    reset()
    store.write_minute(BASE, minute(cpu=10, projects={"a": 20}, procs={"a": {"p": 20}}))
    store.write_minute(BASE, minute(cpu=10, projects={"a": 20}, procs={"a": {"p": 20}}))   # no IntegrityError
    assert [count(t) for t in TABLES] == [1, 1, 1, 1, 2]
    assert rows("hist_host")[0]["cpu_avg"] == 10 and rows("hist_project")[0]["cpu_avg"] == 20


def test_write_minute_rewrite_drops_stale_rows():
    # same ts written with projects {"a", "b"}, then rewritten with only {"a"} -> only "a", second write's values
    reset()
    store.write_minute(BASE, minute(cpu=10, projects={"a": 20, "b": 30}, procs={"a": {"p": 20}, "b": {"q": 30}}))
    store.write_minute(BASE, minute(cpu=15, projects={"a": 25}, procs={"a": {"p": 25}}))
    with connect() as c:
        proj = c.execute("SELECT n.name, p.cpu_avg FROM hist_project p JOIN hist_names n ON n.id = p.project"
                         " WHERE p.res = 60 AND p.ts = ?", (BASE,)).fetchall()
        procs = c.execute("SELECT n.name, p.cpu_avg FROM hist_process p JOIN hist_names n ON n.id = p.name"
                          " WHERE p.res = 60 AND p.ts = ?", (BASE,)).fetchall()
    assert proj == [("a", 25.0)], proj
    assert procs == [("p", 25.0)], procs
    assert [count(t) for t in TABLES[:4]] == [1, 1, 1, 1] and rows("hist_host")[0]["cpu_avg"] == 15

def test_rollup_avg_peak_and_zero_fill():
    # 15 minutes: cpu 10 except one minute at 90; project "a" present in 5 of 15 minutes at cpu 30
    reset()
    for i in range(15):
        store.write_minute(BASE + i * 60, minute(cpu=90 if i == 7 else 10, projects={"a": 30} if i < 5 else {}))
    store.rollup(now=BASE + 8 * DAY)
    host = rows("hist_host")
    assert [(r["res"], r["ts"]) for r in host] == [(900, BASE)]
    assert abs(host[0]["cpu_avg"] - (14 * 10 + 90) / 15) < 1e-6 and host[0]["cpu_max"] == 90
    gpu = rows("hist_gpu")
    assert [(r["res"], r["ts"], r["gpu"]) for r in gpu] == [(900, BASE, 0)]
    assert abs(gpu[0]["util_avg"] - (14 * 10 + 90) / 15) < 1e-6 and gpu[0]["util_max"] == 90
    proj = rows("hist_project")
    assert [(r["res"], r["ts"]) for r in proj] == [(900, BASE)]
    assert abs(proj[0]["cpu_avg"] - 30 * 5 / 15) < 1e-6 and proj[0]["cpu_max"] == 30
    assert abs(proj[0]["ram_avg_mb"] - 100 * 5 / 15) < 1e-6
    assert [count(t, res=60) for t in TABLES[:4]] == [0, 0, 0, 0]


def test_rollup_twice_is_stable():
    reset()
    for i in range(15):
        store.write_minute(BASE + i * 60, minute(cpu=10 + i, projects={"a": i}, procs={"a": {"p": i}}))
    store.rollup(now=BASE + 8 * DAY)
    before = [rows(t) for t in TABLES]
    assert [len(r) for r in before] == [1, 1, 1, 1, 2]
    store.rollup(now=BASE + 8 * DAY)
    assert [rows(t) for t in TABLES] == before


def test_rollup_keeps_top3_processes():
    # 5 processes in one project -> 3 remain, highest cpu
    reset()
    for i in range(15):
        store.write_minute(BASE + i * 60, minute(cpu=10, projects={"a": 15},
                                                 procs={"a": {f"p{k}": k + 1 for k in range(5)}}))
    store.rollup(now=BASE + 8 * DAY)
    with connect() as c:
        got = dict(c.execute("SELECT n.name, p.cpu_avg FROM hist_process p JOIN hist_names n ON n.id = p.name"
                             " WHERE p.res = 900").fetchall())
    assert got == {"p2": 3.0, "p3": 4.0, "p4": 5.0}, got
    assert count("hist_process") == 3


def test_retention():
    reset()
    store.write_minute(BASE, minute(cpu=10, projects={"a": 5}, procs={"a": {"p": 5}}))
    store.write_minute(BASE + 89 * DAY, minute(cpu=10, projects={"a": 5}, procs={"a": {"p": 5}}))
    store.rollup(now=BASE + 91 * DAY)
    assert [count(t) for t in TABLES[:4]] == [1, 1, 1, 1]
    assert rows("hist_host")[0]["ts"] == BASE + 89 * DAY


def _with_retention(days, fn):
    from app.core import config
    saved = config.HISTORY_RETENTION_DAYS
    config.HISTORY_RETENTION_DAYS = days
    try:
        fn()
    finally:
        config.HISTORY_RETENTION_DAYS = saved


def test_retention_setting():
    def run():
        reset()
        store.write_minute(BASE, minute(cpu=10))
        store.write_minute(BASE + 20 * DAY, minute(cpu=10))
        store.rollup(now=BASE + 35 * DAY)   # 35 days old / 15 days old, retention 30
        assert [r["ts"] for r in rows("hist_host")] == [BASE + 20 * DAY]
    _with_retention(30, run)


def test_all_range():
    assert store._range("all") == (7776000, 21600)
    def run():
        span, bucket = store._range("all")
        assert span == 30 * DAY and bucket % 900 == 0 and span / bucket <= 360
    _with_retention(30, run)

    def one_day():
        assert store._range("all")[1] == 900
    _with_retention(1, one_day)


def test_short_retention_deletes_old_rows():
    def run():
        reset()
        for t in (BASE, BASE + 2 * DAY):
            store.write_minute(t, minute(cpu=10))
        store.rollup(now=BASE + 2 * DAY + 3600)   # BASE is 2 days old: not folded to 900 s (fine window = retention = 3 days)
        assert [(r["res"], r["ts"]) for r in rows("hist_host")] == [(60, BASE), (60, BASE + 2 * DAY)]
    _with_retention(3, run)


def test_response_has_retention_days():
    reset()
    assert store.query_history("all", BASE, 1, 1)["retention_days"] == 90


def test_query_mixed_resolution():
    # one 900-s row at cpu 20 + fifteen 60-s rows at cpu 40, same 1800-s bucket -> 30
    reset()
    with connect() as c:
        c.execute("INSERT INTO hist_host VALUES (900, ?, 20, 20, 50, 50, 1000, 1000, 500, 500)", (BASE + 900,))
    for i in range(15):
        store.write_minute(BASE + 1800 + i * 60, minute(cpu=40))
    out = store.query_history("7d", now=BASE + DAY, cpu_count=4, gpu_count=1)
    assert out["bucket"] == 1800 and [h["t"] for h in out["host"]] == [BASE + 900]
    assert abs(out["host"][0]["cpu_avg"] - 30) < 1e-6 and out["host"][0]["cpu_max"] == 40


def test_query_gap_not_idle():
    # project at cpu 50 for 5 measured minutes, sampler down the other 10 minutes of a 15-min bucket
    # project "b" at cpu 50 in only 1 of those 5 measured minutes -> 10 (absent measured minutes = 0)
    reset()
    for i in range(5):
        store.write_minute(BASE + i * 60, minute(cpu=60, projects={"a": 50, "b": 50} if i == 0 else {"a": 50}))
    out = store.query_history("7d", now=BASE + DAY, cpu_count=4, gpu_count=1)
    series = {p["project"]: p for p in out["projects"]}
    assert [p["t"] for p in out["projects"]] == [BASE - 900] * 2   # BASE is in the 2nd half of an 1800-s bucket
    assert abs(series["a"]["cpu_avg"] - 50) < 1e-6 and series["a"]["cpu_max"] == 50
    assert abs(series["b"]["cpu_avg"] - 10) < 1e-6 and series["b"]["cpu_max"] == 50


def test_totals():
    # project at cpu 25 % of a 4-core host for 60 minutes -> 1.0 core-hour; active_hours 1.0
    # project "b" at cpu 0.5 % -> never active
    reset()
    for i in range(60):
        store.write_minute(BASE + i * 60, minute(cpu=30, projects={"a": 25, "b": 0.5}))
    out = store.query_history("24h", now=BASE + 3600, cpu_count=4, gpu_count=1)
    assert out["range"] == "24h" and out["bucket"] == 300 and len(out["host"]) == 12
    a, b = out["totals"]
    assert a["project"] == "a" and b["project"] == "b"
    assert abs(a["cpu_core_hours"] - 1.0) < 1e-9 and abs(a["active_hours"] - 1.0) < 1e-9
    assert a["gpu_hours"] == 0 and a["ram_avg_mb"] == 100 and a["gpu_mem_peak_mb"] == 0
    assert a["last_active"] == BASE + 59 * 60
    assert abs(b["cpu_core_hours"] - 0.02) < 1e-9 and b["active_hours"] == 0 and b["last_active"] is None


def test_query_processes():
    # process "p" at cpu 25 % of a 4-core host for 60 minutes -> 1.0 core-hour; "q" half that
    reset()
    for i in range(60):
        store.write_minute(BASE + i * 60, minute(cpu=30, projects={"a": 37.5},
                                                 procs={"a": {"p": 25, "q": 12.5}, "b": {"z": 99}}))
    out = store.query_processes("24h", "a", now=BASE + 3600, cpu_count=4)
    assert [p["name"] for p in out] == ["p", "q"]
    assert abs(out[0]["cpu_core_hours"] - 1.0) < 1e-9 and abs(out[1]["cpu_core_hours"] - 0.5) < 1e-9
    assert out[0]["ram_avg_mb"] == 10 and out[0]["gpu_mem_peak_mb"] == 0


def test_unknown_range():
    reset()
    try:
        store.query_history("2y", 0, 1, 1)
        assert False
    except ValueError:
        pass
    try:
        store.query_processes("2y", "a", 0, 1)
        assert False
    except ValueError:
        pass


def test_rules_crud():
    reset()
    a = store.add_rule("group", "a", "x")
    c = store.add_rule("command", "python serve.py", "y")
    assert a == {"id": a["id"], "kind": "group", "match": "a", "project": "x"}
    assert store.list_rules() == [c, a]                       # ordered by kind, match
    a2 = store.add_rule("group", "a", "z")                    # same (kind, match) -> update
    assert a2 == {**a, "project": "z"}
    assert store.list_rules() == [c, a2]
    assert store.delete_rule(a["id"]) is True and store.delete_rule(a["id"]) is False
    assert store.list_rules() == [c]
    store.list_rules().clear()                                # callers get copies, cache can't be corrupted
    store.list_rules()[0]["project"] = "junk"
    assert store.list_rules() == [c]
    try:
        store.add_rule("bogus", "a", "x")
        assert False
    except sqlite3.IntegrityError:
        pass


def test_group_rule_single_hop():
    # a -> b and b -> c: a's rows show as b (not c), b's own rows as c
    reset()
    store.write_minute(BASE, minute(cpu=40, projects={"a": 10, "b": 20}))
    store.add_rule("group", "a", "b")
    store.add_rule("group", "b", "c")
    out = store.query_history("24h", now=BASE + 60, cpu_count=4, gpu_count=1)
    assert {p["project"]: p["cpu_avg"] for p in out["projects"]} == {"b": 10, "c": 20}


def test_group_rule_relabels_history():
    # "a" at cpu 25 % of a 4-core host for 60 minutes; rule a -> x relabels series, totals, processes
    reset()
    for i in range(60):
        store.write_minute(BASE + i * 60, minute(cpu=30, projects={"a": 25}, procs={"a": {"p": 25}}))
    stored = rows("hist_project")
    q = lambda: store.query_history("24h", now=BASE + 3600, cpu_count=4, gpu_count=1)  # noqa: E731
    before = q()
    rule = store.add_rule("group", "a", "x")
    out = q()
    assert {p["project"] for p in out["projects"]} == {"x"} and len(out["projects"]) == 12
    assert [{**p, "project": "a"} for p in out["projects"]] == before["projects"]
    assert [t["project"] for t in out["totals"]] == ["x"]
    assert {**out["totals"][0], "project": "a"} == before["totals"][0]
    assert abs(out["totals"][0]["cpu_core_hours"] - 1.0) < 1e-9
    assert [p["name"] for p in store.query_processes("24h", "x", now=BASE + 3600, cpu_count=4)] == ["p"]
    assert store.query_processes("24h", "a", now=BASE + 3600, cpu_count=4) == []
    assert rows("hist_project") == stored                     # stored rows never rewritten
    store.delete_rule(rule["id"])
    assert q() == before


def test_group_rule_merges_projects():
    # a at 25 %, b at 12.5 % of a 4-core host for 60 minutes, both -> x
    reset()
    for i in range(60):
        store.write_minute(BASE + i * 60, minute(cpu=40, projects={"a": 25, "b": 12.5},
                                                 procs={"a": {"p": 25}, "b": {"p": 7.5, "q": 5}}))
    store.add_rule("group", "a", "x")
    store.add_rule("group", "b", "x")
    out = store.query_history("24h", now=BASE + 3600, cpu_count=4, gpu_count=1)
    assert len(out["projects"]) == 12 and {p["project"] for p in out["projects"]} == {"x"}   # one row per bucket
    s = out["projects"][0]
    assert abs(s["cpu_avg"] - 37.5) < 1e-9 and s["cpu_max"] == 25    # averages add, peak = max of peaks
    assert abs(s["ram_avg_mb"] - 200) < 1e-9 and s["ram_max_mb"] == 100
    (x,) = out["totals"]
    assert x["project"] == "x" and abs(x["cpu_core_hours"] - 1.5) < 1e-9 and abs(x["ram_avg_mb"] - 200) < 1e-9
    assert abs(x["active_hours"] - 1.0) < 1e-9 and x["last_active"] == BASE + 59 * 60   # wall time, not 2.0
    procs = store.query_processes("24h", "x", now=BASE + 3600, cpu_count=4)
    assert [p["name"] for p in procs] == ["p", "q"]
    # "p" runs in both members: one row, summed (25 + 7.5 % of 4 cores for 1 h)
    assert abs(procs[0]["cpu_core_hours"] - 1.3) < 1e-9 and abs(procs[1]["cpu_core_hours"] - 0.2) < 1e-9
    assert procs[0]["ram_avg_mb"] == 20


def S(cpu, projects):  # projects: {name: (cpu, ram_mb, gpu_util, gpu_mem_mb, {proc: cpu})}
    from app.history.sampler import Sample
    return Sample(ts=0, cpu=cpu, ram=50, rx=1, tx=2, gpus=[],
                  projects={n: dict(cpu=c, ram_mb=r, gpu_util=gu, gpu_mem_mb=gm,
                                    procs={k: dict(cpu=v, ram_mb=1, gpu_mem_mb=0) for k, v in pr.items()})
                            for n, (c, r, gu, gm, pr) in projects.items()})


def test_aggregate_avg_and_peak():
    from app.history.sampler import aggregate
    rows = aggregate([S(10, {"a": (40, 100, 0, 0, {"p": 40})}), S(30, {})])
    assert rows["host"]["cpu_avg"] == 20 and rows["host"]["cpu_max"] == 30
    a = next(p for p in rows["projects"] if p["project"] == "a")
    assert a["cpu_avg"] == 20 and a["cpu_max"] == 40          # absent sample counts as 0


def test_aggregate_drops_idle_projects():
    from app.history.sampler import aggregate
    rows = aggregate([S(5, {"idle": (0.0, 10, 0, 0, {}), "busy": (1, 10, 0, 0, {})})])
    assert [p["project"] for p in rows["projects"]] == ["busy"]


def test_aggregate_top3_processes():
    from app.history.sampler import aggregate
    procs = {f"p{i}": i for i in range(5)}
    rows = aggregate([S(5, {"a": (10, 100, 0, 0, procs)})])
    assert sorted(p["name"] for p in rows["processes"]) == ["p2", "p3", "p4"]


def test_aggregate_drops_idle_processes():
    from app.history.sampler import Sample, aggregate
    P = lambda cpu, ram, gm: dict(cpu=cpu, ram_mb=ram, gpu_mem_mb=gm)  # noqa: E731
    prj = lambda procs: dict(cpu=5, ram_mb=230, gpu_util=0, gpu_mem_mb=1, procs=procs)  # noqa: E731
    s = Sample(ts=0, cpu=5, ram=50, rx=1, tx=2, projects={
        "a": prj({"idle": P(0, 10, 0), "busy": P(5, 10, 0), "fat": P(0, 200, 0)}),
        "b": prj({"idle": P(0, 10, 0), "gpu": P(0, 10, 1)})})
    kept = sorted((p["project"], p["name"]) for p in aggregate([s])["processes"])
    assert kept == [("a", "busy"), ("a", "fat"), ("b", "gpu")], kept


def test_resolve_project_returns_group():
    from app.history import projects
    import io
    projects.open = lambda *a, **k: io.StringIO("0::/system.slice/llama-server.service\n")  # shadows builtin
    try:
        assert resolve_project(1) == "llama-server"
    finally:
        del projects.open


def test_sampler_tick_survives_exception():
    import time
    from app.history import sampler
    calls, written = [], []

    class Flaky:
        def collect(self):
            calls.append(1)
            if len(calls) == 1:
                raise RuntimeError("boom")
            return sampler.Sample(ts=60.0 * len(calls), cpu=1, ram=1, rx=0, tx=0)

    saved = sampler._Collector, sampler.SAMPLE_SECONDS, sampler.write_minute, sampler.rollup
    sampler._Collector, sampler.SAMPLE_SECONDS = Flaky, 0.01
    sampler.write_minute = lambda ts, rows: written.append(ts)
    sampler.rollup = lambda now: None
    stop = threading.Event()
    t = threading.Thread(target=sampler._run, args=(stop,), daemon=True)
    try:
        t.start()
        deadline = time.time() + 5
        while not written and time.time() < deadline:
            time.sleep(0.01)
        assert t.is_alive() and len(calls) >= 4 and written, (calls, written)
    finally:
        stop.set()
        t.join(5)
        sampler._Collector, sampler.SAMPLE_SECONDS, sampler.write_minute, sampler.rollup = saved


CMD_RULES = [dict(id=1, kind="command", match="serve.py", project="web"),
             dict(id=2, kind="command", match="python serve.py --api", project="api"),
             dict(id=3, kind="group", match="user-1000", project="mine")]


def test_command_project_longest_match():
    from app.history.projects import command_project
    assert command_project("python serve.py --api --port 1", CMD_RULES) == "api"
    assert command_project("node serve.py", CMD_RULES) == "web"
    assert command_project("bash", CMD_RULES) is None
    assert command_project("user-1000", CMD_RULES) is None     # group rules never match commands


def test_describe_precedence():
    from app.history import projects
    saved = projects.resolve_project
    projects.resolve_project = lambda pid: "user-1000"
    try:
        assert projects.describe(1, "node serve.py", CMD_RULES) == {"group": "user-1000", "project": "web"}
        assert projects.describe(1, "bash", CMD_RULES) == {"group": "user-1000", "project": "mine"}
        assert projects.describe(1, "bash", CMD_RULES[:2]) == {"group": "user-1000", "project": "user-1000"}
    finally:
        projects.resolve_project = saved


def test_sampler_command_rules_reresolve():
    import psutil
    from app.history import sampler
    reset()
    me = os.getpid()
    cmd = " ".join(psutil.Process(me).cmdline())
    c = sampler._Collector()
    c.collect()
    group, h = c.procs[me][-1], c.procs[me][0]
    assert group != "selftest"
    store.add_rule("command", cmd, "selftest")
    c.reload_rules()                                          # the once-a-minute seam
    assert c.procs[me][-1] == "selftest"
    assert c.procs[me][0] is h                                # handle (cpu_percent baseline) kept
    s = c.collect()
    assert "selftest" in s.projects and c.procs[me][-1] == "selftest"
    fresh = sampler._Collector()                              # new pid under an existing rule
    fresh.collect()
    assert fresh.procs[me][-1] == "selftest"
    store.delete_rule(store.list_rules()[0]["id"])
    c.reload_rules()
    assert c.procs[me][-1] == group


def test_redact_cmdline():
    from app.history.projects import redact_cmdline as r
    assert r("python main.py") == "python main.py"
    assert r("app --password hunter2 --port 80") == "app --password *** --port 80"
    assert r("app --api-key=abc123 -v") == "app --api-key=*** -v"
    assert r("app --Auth-Token XYZ") == "app --Auth-Token ***"
    assert r("mysql -p s3cret -h db") == "mysql -p *** -h db"
    assert r("env DB_PASSWORD=x GITHUB_TOKEN=y PATH=/bin run") == "env DB_PASSWORD=*** GITHUB_TOKEN=*** PATH=/bin run"
    assert r("worker --broker redis://user:pw@host:6379/0") == "worker --broker redis://user:***@host:6379/0"
    assert r("app --token --verbose") == "app --token --verbose"   # next token is a flag, not a value
    assert r("app " + "a" * 400) == ("app " + "a" * 400)[:300]
    assert r("x " * 200 + "--secret " + "s" * 50) == ("x " * 200 + "--secret ***")[:300]


if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("test_") and callable(fn):
            fn()
    print("history ok")
