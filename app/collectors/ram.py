"""
app/collectors/ram.py
=====================
RAM and swap memory statistics via psutil, with a Win32 GlobalMemoryStatusEx
fallback when Windows PDH swap counters are unavailable.
"""
import ctypes
import os

from app.core.logging import get_logger

logger = get_logger("collectors.ram")

try:
    import psutil
    PSUTIL_AVAILABLE = True
except ImportError:
    psutil = None  # type: ignore[assignment]
    PSUTIL_AVAILABLE = False
    logger.warning("psutil not available — RAM monitoring disabled.")

_swap_fallback_logged = False


class _MemoryStatusEx(ctypes.Structure):
    _fields_ = [
        ("dwLength", ctypes.c_ulong),
        ("dwMemoryLoad", ctypes.c_ulong),
        ("ullTotalPhys", ctypes.c_ulonglong),
        ("ullAvailPhys", ctypes.c_ulonglong),
        ("ullTotalPageFile", ctypes.c_ulonglong),
        ("ullAvailPageFile", ctypes.c_ulonglong),
        ("ullTotalVirtual", ctypes.c_ulonglong),
        ("ullAvailVirtual", ctypes.c_ulonglong),
        ("ullAvailExtendedVirtual", ctypes.c_ulonglong),
    ]


def _win_swap_fallback() -> tuple[float, float, float] | None:
    """Estimate pagefile total/used via GlobalMemoryStatusEx when PDH fails."""
    if os.name != "nt":
        return None
    try:
        mem = _MemoryStatusEx()
        mem.dwLength = ctypes.sizeof(mem)
        if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(mem)):
            return None
        total = max(0, mem.ullTotalPageFile - mem.ullTotalPhys)
        if total == 0:
            return 0.0, 0.0, 0.0
        commit_used = max(0, mem.ullTotalPageFile - mem.ullAvailPageFile)
        phys_used = max(0, mem.ullTotalPhys - mem.ullAvailPhys)
        used = min(total, max(0, commit_used - phys_used))
        pct = round((used / total) * 100.0, 2)
        return round(total / (1024**3), 2), round(used / (1024**3), 2), pct
    except Exception:
        return None


def _swap_stats() -> tuple[float, float, float]:
    """Return (swap_total_gb, swap_used_gb, swap_percent), never failing RAM."""
    global _swap_fallback_logged
    try:
        swap = psutil.swap_memory()
        return (
            round(swap.total / (1024**3), 2),
            round(swap.used / (1024**3), 2),
            round(swap.percent, 2),
        )
    except Exception as exc:
        if not _swap_fallback_logged:
            logger.warning("Swap stats unavailable via psutil (%s); using fallback.", exc)
            _swap_fallback_logged = True
        fb = _win_swap_fallback()
        return fb if fb is not None else (0.0, 0.0, 0.0)


def get_ram_stats() -> dict:
    """Return physical RAM and swap usage in GB and as a percentage."""
    if not PSUTIL_AVAILABLE:
        return {"error": "psutil not available"}

    try:
        ram = psutil.virtual_memory()
        swap_total, swap_used, swap_percent = _swap_stats()
        return {
            "total_gb": round(ram.total / (1024**3), 2),
            "available_gb": round(ram.available / (1024**3), 2),
            "used_gb": round(ram.used / (1024**3), 2),
            "percent": round(ram.percent, 2),
            "swap_total_gb": swap_total,
            "swap_used_gb": swap_used,
            "swap_percent": swap_percent,
        }
    except Exception as exc:
        logger.error("Error getting RAM stats: %s", exc)
        return {"error": str(exc)}
