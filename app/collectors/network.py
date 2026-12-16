"""
app/collectors/network.py
=========================
Aggregate network throughput via psutil. Rates are computed from the delta
between consecutive calls; with network_mode: host these are the host NICs.

Supports filtering out virtual/loopback/VPN adapters (`interface="auto"`) so
Windows upload/download widgets don't double-count traffic through VPN tunnels
or Hyper-V/WSL switches, while gracefully falling back when only virtual NICs
exist (e.g. minimal containers or VMs).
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

_VIRTUAL_IFACE_KEYWORDS: tuple[str, ...] = (
    "loopback",
    "vethernet",
    "wsl",
    "hyper-v",
    "vmware",
    "virtualbox",
    "vbox",
    "docker",
    "br-",
    "veth",
    "tailscale",
    "wireguard",
    "wintun",
    "tap-",
    "tun",
    "nordlynx",
    "zerotier",
    "hamachi",
    "teredo",
    "isatap",
    "6to4",
    "npcap",
    "bluetooth",
    "miniport",
    "kernel debug",
    "pseudo-interface",
)

_MIN_DELTA_SECONDS: float = 0.05


def is_virtual_interface(name: str) -> bool:
    """Return True if an interface name matches known virtual/loopback/VPN patterns."""
    low = name.strip().lower()
    if low in ("lo", "lo0") or low.startswith("lo:"):
        return True
    return any(kw in low for kw in _VIRTUAL_IFACE_KEYWORDS)


def list_network_interfaces() -> list[dict[str, Any]]:
    """Return discovered network interfaces sorted with active physical NICs first."""
    if not PSUTIL_AVAILABLE:
        return []
    try:
        counters = psutil.net_io_counters(pernic=True) or {}
        stats = psutil.net_if_stats() or {}
    except Exception as exc:
        logger.warning("Failed listing network interfaces: %s", exc)
        return []

    items: list[dict[str, Any]] = []
    for name in counters:
        st = stats.get(name)
        is_up = bool(st.isup) if st is not None else True
        speed = int(st.speed) if (st is not None and st.speed) else 0
        virtual = is_virtual_interface(name)
        items.append({
            "name": name,
            "is_up": is_up,
            "is_virtual": virtual,
            "speed_mbps": speed,
        })

    items.sort(key=lambda item: (item["is_virtual"], not item["is_up"], item["name"].lower()))
    return items


def _select_counters(
    pernic: dict[str, Any],
    stats: dict[str, Any],
    mode: str,
) -> tuple[int, int]:
    """Sum (bytes_recv, bytes_sent) across the interfaces selected by `mode`."""
    if not pernic:
        return 0, 0

    cleaned = (mode or "auto").strip()
    low = cleaned.lower()

    if low == "all":
        selected = [
            io for name, io in pernic.items()
            if name.strip().lower() not in ("lo", "lo0") and "loopback" not in name.lower()
        ]
        if not selected:
            selected = list(pernic.values())
    elif low == "auto":
        physical_up = [
            io for name, io in pernic.items()
            if not is_virtual_interface(name)
            and (name not in stats or bool(stats[name].isup))
        ]
        if physical_up:
            selected = physical_up
        else:
            physical_any = [
                io for name, io in pernic.items()
                if not is_virtual_interface(name)
            ]
            if physical_any:
                selected = physical_any
            else:
                # Minimal container / VM with only virtual NICs: avoid reporting 0.
                selected = [
                    io for name, io in pernic.items()
                    if name.strip().lower() not in ("lo", "lo0") and "loopback" not in name.lower()
                ] or list(pernic.values())
    else:
        if cleaned in pernic:
            selected = [pernic[cleaned]]
        else:
            # Case-insensitive match fallback; if unplugged, return 0 rather than wrong NIC.
            match = next((io for name, io in pernic.items() if name.lower() == low), None)
            selected = [match] if match is not None else []

    total_recv = sum(int(io.bytes_recv) for io in selected)
    total_sent = sum(int(io.bytes_sent) for io in selected)
    return total_recv, total_sent


class NetworkSampler:
    """Stateful per-consumer network throughput sampler.

    Holds its own lock and previous counter snapshot so independent hubs or
    consumers never race on shared module-level state.
    """

    def __init__(self, interface: str = "auto") -> None:
        self._lock = threading.Lock()
        self._interface: str = (interface or "auto").strip() or "auto"
        self._prev: dict[str, Any] = {
            "ts": None,
            "sent": 0,
            "recv": 0,
            "rx_rate": 0.0,
            "tx_rate": 0.0,
        }

    @property
    def interface(self) -> str:
        with self._lock:
            return self._interface

    def set_interface(self, interface: str) -> None:
        """Switch NIC selection (`auto`, `all`, or exact interface name) and reset baseline."""
        cleaned = (interface or "auto").strip() or "auto"
        with self._lock:
            if cleaned == self._interface:
                return
            self._interface = cleaned
            self._prev.update(ts=None, sent=0, recv=0, rx_rate=0.0, tx_rate=0.0)

    def sample(self) -> dict:
        """Return RX/TX rate (bytes/s) and cumulative totals (GB)."""
        if not PSUTIL_AVAILABLE:
            return {"error": "psutil not available"}

        try:
            with self._lock:
                pernic = psutil.net_io_counters(pernic=True)
                if pernic:
                    try:
                        stats = psutil.net_if_stats() or {}
                    except Exception:
                        stats = {}
                    bytes_recv, bytes_sent = _select_counters(pernic, stats, self._interface)
                else:
                    io = psutil.net_io_counters()
                    bytes_recv, bytes_sent = int(io.bytes_recv), int(io.bytes_sent)

                now = time.monotonic()
                rx_rate = self._prev["rx_rate"]
                tx_rate = self._prev["tx_rate"]

                if self._prev["ts"] is None:
                    rx_rate = 0.0
                    tx_rate = 0.0
                    self._prev.update(ts=now, sent=bytes_sent, recv=bytes_recv, rx_rate=0.0, tx_rate=0.0)
                else:
                    dt = now - self._prev["ts"]
                    if dt >= _MIN_DELTA_SECONDS:
                        # max(0, …) guards against counter resets/wraps going negative.
                        rx_rate = max(0.0, (bytes_recv - self._prev["recv"]) / dt)
                        tx_rate = max(0.0, (bytes_sent - self._prev["sent"]) / dt)
                        self._prev.update(
                            ts=now,
                            sent=bytes_sent,
                            recv=bytes_recv,
                            rx_rate=rx_rate,
                            tx_rate=tx_rate,
                        )

                return {
                    # Raw bytes/sec — the frontend/widgets pick the unit, so KB/s traffic
                    # stays visible instead of rounding to 0.00 MB/s.
                    "rx_bytes_s": round(rx_rate),
                    "tx_bytes_s": round(tx_rate),
                    "rx_total_gb": round(bytes_recv / (1024**3), 2),
                    "tx_total_gb": round(bytes_sent / (1024**3), 2),
                    "interface": self._interface,
                }
        except Exception as exc:
            logger.error("Error getting network stats: %s", exc)
            return {"error": str(exc)}


_default_sampler = NetworkSampler()


def get_network_stats() -> dict:
    """Return RX/TX rate (bytes/s) and cumulative totals (GB)."""
    return _default_sampler.sample()
