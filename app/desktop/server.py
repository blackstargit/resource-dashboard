"""
app/desktop/server.py
=====================
Embedded uvicorn server controller for the desktop shell.

Runs the FastAPI app (defaulting to the `"desktop"` profile) on a background
thread and notifies desktop lifecycle hooks (`on_hub_ready`, `on_stopping`) so
widgets can attach to and detach from the active `TelemetryHub` cleanly across
start, restart, and shutdown.
"""
from __future__ import annotations

import threading
from typing import TYPE_CHECKING, Callable

import uvicorn

from app.core.config import HOST, PORT
from app.core.logging import get_logger

if TYPE_CHECKING:
    from fastapi import FastAPI

    from app.core.telemetry import TelemetryHub

logger = get_logger("desktop.server")


def dashboard_url(host: str = HOST, port: int = PORT) -> str:
    """Browser-reachable URL for the local dashboard."""
    browser_host = "127.0.0.1" if host in ("0.0.0.0", "::", "") else host
    return f"http://{browser_host}:{port}"


class _ThreadedUvicorn(uvicorn.Server):
    """uvicorn.Server subclass safe to run on a non-main thread."""

    def install_signal_handlers(self) -> None:
        return


class ServerController:
    """Manages the embedded uvicorn server lifecycle on a background thread."""

    def __init__(
        self,
        host: str = HOST,
        port: int = PORT,
        profile: str = "desktop",
        on_hub_ready: Callable[[TelemetryHub], None] | None = None,
        on_stopping: Callable[[], None] | None = None,
    ) -> None:
        self.host = host
        self.port = port
        self.profile = profile
        self._on_hub_ready = on_hub_ready
        self._on_stopping = on_stopping
        self._lock = threading.Lock()
        self._lifecycle_lock = threading.Lock()
        self._app: FastAPI | None = None
        self._server: _ThreadedUvicorn | None = None
        self._thread: threading.Thread | None = None
        self._error: str | None = None

    @property
    def telemetry_hub(self) -> TelemetryHub | None:
        """Return the active FastAPI app's TelemetryHub while running, else None."""
        with self._lock:
            app = self._app
        if app is None:
            return None
        return getattr(app.state, "telemetry_hub", None)

    @property
    def status_text(self) -> str:
        with self._lock:
            if self._error:
                return f"Error: {self._error[:60]}"
            if self._server and self._server.started:
                return f"Running on {dashboard_url(self.host, self.port)}"
            if self._thread and self._thread.is_alive():
                return "Starting…"
            return "Stopped"

    def start(self) -> None:
        with self._lifecycle_lock:
            self._start_locked()

    def _start_locked(self) -> None:
        hub: TelemetryHub | None = None
        with self._lock:
            if self._thread and self._thread.is_alive():
                return
            self._error = None
            from app.app import create_app

            try:
                fastapi_app = create_app(profile=self.profile)
            except BaseException as exc:
                self._error = str(exc)
                logger.error("Failed to create app: %s", exc)
                return

            cfg = uvicorn.Config(
                fastapi_app,
                host=self.host,
                port=self.port,
                reload=False,
                log_config=None,
            )
            server = _ThreadedUvicorn(cfg)
            self._app = fastapi_app
            self._server = server

            def _run() -> None:
                crashed = False
                try:
                    server.run()
                except BaseException as exc:
                    crashed = True
                    with self._lock:
                        self._error = str(exc)
                    logger.exception("Embedded uvicorn server stopped with error")
                finally:
                    if crashed and self._on_stopping is not None:
                        try:
                            self._on_stopping()
                        except Exception:
                            logger.exception("on_stopping callback failed after server error")

            thread = threading.Thread(target=_run, name="uvicorn-tray", daemon=True)
            self._thread = thread
            thread.start()
            hub = getattr(fastapi_app.state, "telemetry_hub", None)

        if hub is not None and self._on_hub_ready is not None:
            try:
                self._on_hub_ready(hub)
            except Exception:
                logger.exception("on_hub_ready callback failed")

    def stop(self, timeout: float = 6.0) -> None:
        with self._lifecycle_lock:
            self._stop_locked(timeout=timeout)

    def _stop_locked(self, timeout: float = 6.0) -> None:
        with self._lock:
            server = self._server
            thread = self._thread
            had_active = (
                self._app is not None
                or server is not None
                or thread is not None
            )

        if had_active and self._on_stopping is not None:
            try:
                self._on_stopping()
            except Exception:
                logger.exception("on_stopping callback failed")

        if server is not None:
            server.should_exit = True
        if thread is not None and thread.is_alive():
            thread.join(timeout=timeout)
        with self._lock:
            self._server = None
            self._thread = None
            self._app = None

    def restart(self) -> None:
        logger.info("Restarting Resource Dashboard server from tray")
        with self._lifecycle_lock:
            self._stop_locked()
            self._start_locked()
