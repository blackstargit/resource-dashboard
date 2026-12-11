"""
app/routers/stream.py
=====================
Server-Sent Events (SSE) endpoint for real-time resource stats.

All routes are prefixed at /api/v1/resources.
"""
import asyncio
import json
from typing import Optional

from fastapi import APIRouter, Request
from fastapi.responses import StreamingResponse

from app.core.config import API_V1_PREFIX
from app.core.logging import get_logger
from app.core.telemetry import DEFAULT_INTERVAL, MAX_INTERVAL, MIN_INTERVAL, TelemetryHub
from app.routers.resources import get_hub

logger = get_logger("routers.stream")

router = APIRouter(prefix=f"{API_V1_PREFIX}/resources")

_DISCONNECT_POLL_SECONDS: float = 0.5


async def build_sse_response(
    request: Request,
    hub: TelemetryHub,
    interval: Optional[float] = DEFAULT_INTERVAL,
) -> StreamingResponse:
    """Create a StreamingResponse fed by `hub` without spawning a thread per client."""
    raw_interval = float(interval) if interval else DEFAULT_INTERVAL
    clamped_interval = max(MIN_INTERVAL, min(MAX_INTERVAL, raw_interval))

    app = getattr(request, "app", None)
    state = getattr(app, "state", None)
    shutdown_event: asyncio.Event | None = (
        getattr(state, "shutdown_event", None) if state is not None else None
    )

    async def generate():
        loop = asyncio.get_running_loop()
        async_queue: asyncio.Queue[dict] = asyncio.Queue(maxsize=1)

        def _enqueue(payload: dict) -> None:
            try:
                async_queue.put_nowait(payload)
            except asyncio.QueueFull:
                try:
                    async_queue.get_nowait()
                except asyncio.QueueEmpty:
                    pass
                try:
                    async_queue.put_nowait(payload)
                except asyncio.QueueFull:
                    pass

        def _on_snapshot(payload: dict) -> None:
            if loop.is_closed():
                return
            try:
                loop.call_soon_threadsafe(_enqueue, payload)
            except RuntimeError:
                pass

        sub = hub.subscribe(interval=clamped_interval, callback=_on_snapshot)
        shutdown_task: asyncio.Task | None = (
            asyncio.create_task(shutdown_event.wait())
            if shutdown_event is not None
            else None
        )

        try:
            while True:
                if (
                    (shutdown_event is not None and shutdown_event.is_set())
                    or await request.is_disconnected()
                ):
                    break

                get_task = asyncio.create_task(async_queue.get())
                wait_set: set[asyncio.Task] = {get_task}
                if shutdown_task is not None:
                    wait_set.add(shutdown_task)

                try:
                    done, _ = await asyncio.wait(
                        wait_set,
                        timeout=_DISCONNECT_POLL_SECONDS,
                        return_when=asyncio.FIRST_COMPLETED,
                    )
                except BaseException:
                    if not get_task.done():
                        get_task.cancel()
                        try:
                            await get_task
                        except asyncio.CancelledError:
                            pass
                    raise

                if shutdown_task is not None and shutdown_task in done:
                    if not get_task.done():
                        get_task.cancel()
                        try:
                            await get_task
                        except asyncio.CancelledError:
                            pass
                    break

                if get_task in done:
                    payload = get_task.result()
                    if (
                        (shutdown_event is not None and shutdown_event.is_set())
                        or await request.is_disconnected()
                    ):
                        break
                    yield f"data: {json.dumps(payload)}\n\n"
                else:
                    get_task.cancel()
                    try:
                        await get_task
                    except asyncio.CancelledError:
                        pass
                    if sub.closed:
                        break
        except asyncio.CancelledError:
            logger.info("SSE stream cancelled by client.")
        except Exception as exc:
            logger.error("Error in SSE stream: %s", exc)
            yield f"data: {json.dumps({'error': str(exc)})}\n\n"
        finally:
            if shutdown_task is not None and not shutdown_task.done():
                shutdown_task.cancel()
                try:
                    await shutdown_task
                except asyncio.CancelledError:
                    pass
            hub.unsubscribe(sub)

    return StreamingResponse(
        generate(),
        media_type="text/event-stream",
        headers={
            "Cache-Control": "no-cache",
            "Connection": "keep-alive",
            "X-Accel-Buffering": "no",
        },
    )


@router.get("/stats/stream")
async def stream_system_stats(request: Request, interval: Optional[float] = 1.0):
    """
    Stream system resource statistics as Server-Sent Events.

    Query params:
      interval  — poll interval in seconds (clamped to 0.25 – 10.0, default 1.0)
    """
    return await build_sse_response(request, get_hub(request), interval)
