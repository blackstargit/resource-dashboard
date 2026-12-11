"""
app/core/logging.py
===================
Shared logging configuration. Call setup_logging() once at startup,
then use get_logger(name) throughout the app.

Safe for windowless Windows execution (pythonw.exe, Task Scheduler, Session 0):
guards None stdout/stderr and automatically enables a rotating UTF-8 log file
when running without a console or when LOG_FILE is configured.
"""
import logging
from logging.handlers import RotatingFileHandler
import os
import sys

from app.core.config import DEFAULT_LOG_FILE, LOG_FILE

_configured = False
_active_log_file: str | None = None
_LOG_FORMAT = "%(asctime)s - %(name)s - %(levelname)s - %(message)s"


def is_windowless() -> bool:
    """True when running without an attached console (e.g. pythonw.exe or Windows service)."""
    return sys.stdout is None or sys.stderr is None


def ensure_stdio() -> None:
    """Replace None stdio streams with devnull so libraries calling .isatty()/.write() never crash."""
    if sys.stdout is None:
        sys.stdout = open(os.devnull, "w", encoding="utf-8")
    if sys.stderr is None:
        sys.stderr = open(os.devnull, "w", encoding="utf-8")


def get_log_file() -> str | None:
    """Return the active rotating log file path, if file logging is enabled."""
    return _active_log_file


def setup_logging(level: int = logging.INFO, log_file: str | None = None) -> None:
    """Configure the root logger. Safe to call multiple times."""
    global _configured, _active_log_file
    if _configured:
        return

    windowless = is_windowless()
    ensure_stdio()

    handlers: list[logging.Handler] = []
    if not windowless:
        handlers.append(logging.StreamHandler(sys.stderr))

    target_log = log_file or LOG_FILE or (DEFAULT_LOG_FILE if windowless else "")
    if target_log:
        try:
            os.makedirs(os.path.dirname(os.path.abspath(target_log)) or ".", exist_ok=True)
            handlers.append(
                RotatingFileHandler(
                    target_log,
                    maxBytes=5 * 1024 * 1024,
                    backupCount=3,
                    encoding="utf-8",
                )
            )
            _active_log_file = target_log
        except OSError:
            if not handlers:
                handlers.append(logging.NullHandler())

    if not handlers:
        handlers.append(logging.NullHandler())

    logging.basicConfig(level=level, format=_LOG_FORMAT, handlers=handlers, force=True)
    _configured = True


def get_logger(name: str) -> logging.Logger:
    """Return a named logger, ensuring the root config is applied."""
    setup_logging()
    return logging.getLogger(name)
