"""
app/core/db.py
==============
Shared SQLite connection helper. Each call returns a fresh connection so any
thread can use it; WAL and a busy timeout let concurrent writers wait instead
of failing with "database is locked".
"""
import os
import sqlite3
import threading
from contextlib import contextmanager

from app.core.config import DB_PATH

_wal_initialized: set[str] = set()
_wal_lock = threading.Lock()


@contextmanager
def connect():
    """Yield a short-lived connection. Commits on clean exit, always closes."""
    abs_path = os.path.abspath(DB_PATH)
    os.makedirs(os.path.dirname(abs_path) or ".", exist_ok=True)
    conn = sqlite3.connect(abs_path)
    try:
        conn.execute("PRAGMA busy_timeout=5000")
        if abs_path not in _wal_initialized:
            with _wal_lock:
                if abs_path not in _wal_initialized:
                    conn.execute("PRAGMA journal_mode=WAL")
                    _wal_initialized.add(abs_path)
        yield conn
        conn.commit()
    finally:
        conn.close()
