"""
app/app.py
==========
FastAPI application factory.

Call create_app() to get a fully wired application instance.
This keeps application setup out of main.py so it is easy to
import in tests or other entry points without running the server.
"""
import asyncio
from contextlib import asynccontextmanager

from fastapi import FastAPI
from fastapi.responses import FileResponse, PlainTextResponse
from fastapi.staticfiles import StaticFiles

from app.collectors.registry import CollectorRegistry
from app.core import auth, config
from app.core.config import FRONTEND_DIST, resolve_features
from app.core.logging import get_logger, install_access_log_filter, setup_logging
from app.core.telemetry import TelemetryHub
from app.history.sampler import start_sampler
from app.history.store import init_history, upsert_node
from app.routers import auth as auth_router
from app.routers import history, nodes, resources, stream

logger = get_logger("app")

# Everything else under /api/ must carry a valid request signature.
PUBLIC_PATHS = auth.PUBLIC_API_PATHS


@asynccontextmanager
async def lifespan(app: FastAPI):
    install_access_log_filter()
    app.state.shutdown_event = asyncio.Event()

    features = app.state.features
    hub: TelemetryHub = app.state.telemetry_hub
    stop_sampler = None

    if features.enable_history:
        init_history()
        try:
            info = nodes.build_local_node_info(app)
            upsert_node(
                info["id"],
                name=info["name"],
                kind=info["kind"],
                os_name=info["os"],
                profile=info["profile"],
                cpu_count=info["cpu_count"],
                gpu_count=info["gpu_count"],
                capabilities=info["capabilities"],
                last_seen=info["last_seen"],
            )
        except Exception:
            logger.warning("Failed to register local node on startup", exc_info=True)
        stop_sampler = start_sampler()

    try:
        yield
    finally:
        app.state.shutdown_event.set()
        hub.stop()
        if stop_sampler is not None:
            stop_sampler()


def create_app(
    profile: str | None = None,
    *,
    enable_history: bool | None = None,
    enable_ui: bool | None = None,
    registry: CollectorRegistry | None = None,
    node_id: str | None = None,
) -> FastAPI:
    """Construct and return the FastAPI application."""
    setup_logging()

    features = resolve_features(
        profile,
        enable_history=enable_history,
        enable_ui=enable_ui,
    )
    active_node_id = node_id or config.NODE_ID
    hub = TelemetryHub(registry=registry, node_id=active_node_id)

    app = FastAPI(
        title="AI Resource Monitor",
        description=(
            "Unified system resource monitoring dashboard. "
            "Streams real-time CPU, RAM, Disk, and GPU statistics."
        ),
        version=config.APP_VERSION,
        lifespan=lifespan,
    )

    app.state.features = features
    app.state.node_id = active_node_id
    app.state.telemetry_hub = hub
    app.state.shutdown_event = asyncio.Event()

    if features.enable_auth:
        logger.info("Auth: %s", auth.seed_admin())
        auth.install_auth_middleware(app)

    # -- Routers --------------------------------------------------------------
    app.include_router(auth_router.router)
    app.include_router(resources.router)
    app.include_router(stream.router)
    if features.enable_history:
        app.include_router(history.router)
    if features.enable_nodes_api:
        app.include_router(nodes.router)

    # -- Frontend (SPA) -------------------------------------------------------
    # The root route serves index.html explicitly so React handles its own routing.
    # StaticFiles is mounted AFTER all API routes so /api/v1/* is matched first.
    if features.enable_ui:
        @app.get("/")
        async def serve_root():
            """Serve the React application entry point."""
            index = FRONTEND_DIST / "index.html"
            if not index.is_file():
                return PlainTextResponse(
                    "Frontend build not found. Run `pnpm build` inside frontend/ first.",
                    status_code=503,
                )
            return FileResponse(index)

        if FRONTEND_DIST.is_dir():
            app.mount(
                "/",
                StaticFiles(directory=str(FRONTEND_DIST), html=True),
                name="frontend",
            )
        else:
            logger.warning(
                "Frontend dist not found at %s. "
                "Run `pnpm build` inside frontend/ first.",
                FRONTEND_DIST,
            )

    return app
