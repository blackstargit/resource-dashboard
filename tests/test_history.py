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


if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("test_") and callable(fn):
            fn()
    print("history ok")
