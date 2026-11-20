"""
app/core/db.py
==============
Shared SQLite connection helper. Each call returns a fresh connection so any
thread can use it; WAL and a busy timeout let concurrent writers wait instead
of failing with "database is locked".
"""
import os
import sqlite3
from contextlib import contextmanager

from app.core.config import DB_PATH


@contextmanager
def connect():
    """Yield a short-lived connection. Commits on clean exit, always closes."""
    os.makedirs(os.path.dirname(os.path.abspath(DB_PATH)) or ".", exist_ok=True)
    conn = sqlite3.connect(DB_PATH)
    try:
        conn.execute("PRAGMA journal_mode=WAL")
        conn.execute("PRAGMA busy_timeout=5000")
        yield conn
        conn.commit()
    finally:
        conn.close()
