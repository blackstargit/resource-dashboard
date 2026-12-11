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
from app.routers.resources import collect_snapshot

logger = get_logger("routers.stream")

router = APIRouter(prefix=f"{API_V1_PREFIX}/resources")


@router.get("/stats/stream")
async def stream_system_stats(request: Request, interval: Optional[float] = 1.0):
    """
    Stream system resource statistics as Server-Sent Events.

    Query params:
      interval  — poll interval in seconds (clamped to 0.1 – 10.0, default 1.0)
    """
    interval = max(0.1, min(10.0, interval or 1.0))
    shutdown_event: asyncio.Event | None = getattr(request.app.state, "shutdown_event", None)

    async def generate():
        try:
            while True:
                if (shutdown_event and shutdown_event.is_set()) or await request.is_disconnected():
                    break
                payload = await asyncio.to_thread(collect_snapshot)
                yield f"data: {json.dumps(payload)}\n\n"
                if shutdown_event is not None:
                    try:
                        await asyncio.wait_for(shutdown_event.wait(), timeout=interval)
                        break
                    except asyncio.TimeoutError:
                        pass
                else:
                    await asyncio.sleep(interval)
        except asyncio.CancelledError:
            logger.info("SSE stream cancelled by client.")
        except Exception as exc:
            logger.error("Error in SSE stream: %s", exc)
            yield f"data: {json.dumps({'error': str(exc)})}\n\n"

    return StreamingResponse(
        generate(),
        media_type="text/event-stream",
        headers={
            "Cache-Control": "no-cache",
            "Connection": "keep-alive",
            "X-Accel-Buffering": "no",
        },
    )
