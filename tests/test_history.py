"""
Smallest check that the shared DB helper handles concurrent writers.
Run: uv run python -m tests.test_history
"""
import os
import tempfile

os.environ["DB_PATH"] = os.path.join(tempfile.mkdtemp(), "test.db")
# Keep the self-check fast; production uses the config default.
os.environ["PBKDF2_ITERATIONS"] = "1000"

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


from app.history.projects import parse_cgroup, parse_project_map, resolve_project  # noqa: E402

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


if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("test_") and callable(fn):
            fn()
    print("history ok")
