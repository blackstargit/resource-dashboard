"""
app/collectors/network.py
=========================
Aggregate network throughput via psutil. Rates are computed from the delta
between consecutive calls; with network_mode: host these are the host NICs.
"""
import threading
import time
from typing import Any

from app.core.logging import get_logger

logger = get_logger("collectors.network")

try:
    import psutil
    PSUTIL_AVAILABLE = True
except ImportError:
    psutil = None  # type: ignore[assignment]
    PSUTIL_AVAILABLE = False
    logger.warning("psutil not available — network monitoring disabled.")


class NetworkSampler:
    """Stateful per-consumer network throughput sampler.

    Holds its own lock and previous counter snapshot so independent hubs or
    consumers never race on shared module-level state.
    """

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._prev: dict[str, Any] = {"ts": None, "sent": 0, "recv": 0}

    def sample(self) -> dict:
        """Return RX/TX rate (bytes/s) and cumulative totals (GB)."""
        if not PSUTIL_AVAILABLE:
            return {"error": "psutil not available"}

        try:
            with self._lock:
                io = psutil.net_io_counters()
                now = time.monotonic()
                rx_rate = tx_rate = 0.0
                if self._prev["ts"] is not None:
                    dt = now - self._prev["ts"]
                    if dt > 0:
                        # max(0, …) guards against counter resets/wraps going negative.
                        rx_rate = max(0.0, (io.bytes_recv - self._prev["recv"]) / dt)
                        tx_rate = max(0.0, (io.bytes_sent - self._prev["sent"]) / dt)
                self._prev.update(ts=now, sent=io.bytes_sent, recv=io.bytes_recv)
                return {
                    # Raw bytes/sec — the frontend picks the unit, so KB/s traffic
                    # stays visible instead of rounding to 0.00 MB/s.
                    "rx_bytes_s": round(rx_rate),
                    "tx_bytes_s": round(tx_rate),
                    "rx_total_gb": round(io.bytes_recv / (1024**3), 2),
                    "tx_total_gb": round(io.bytes_sent / (1024**3), 2),
                }
        except Exception as exc:
            logger.error("Error getting network stats: %s", exc)
            return {"error": str(exc)}


_default_sampler = NetworkSampler()


def get_network_stats() -> dict:
    """Return RX/TX rate (bytes/s) and cumulative totals (GB)."""
    return _default_sampler.sample()
