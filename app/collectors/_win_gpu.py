"""
app/collectors/_win_gpu.py
==========================
Windows-native GPU discovery (DXGI with winreg fallback) and optional real-time
PDH telemetry (GPU Engine utilization, Adapter/Process dedicated VRAM).

Uses ctypes directly against dxgi.dll and pdh.dll — no subprocesses, no console
flashes, works in both headless Session 0 services and interactive GUI sessions,
and degrades cleanly when PDH performance counters are disabled.
"""
from __future__ import annotations

import ctypes
from ctypes import wintypes
from functools import lru_cache
import os
import re
import threading
import time

from app.core.logging import get_logger

logger = get_logger("collectors._win_gpu")

DXGI_ADAPTER_FLAG_SOFTWARE = 2
PDH_FMT_DOUBLE = 0x00000200
PDH_MORE_DATA = 0x800007D2

_LUID_RE = re.compile(r"luid_(0x[0-9a-fA-F]+_0x[0-9a-fA-F]+)")
_PID_RE = re.compile(r"pid_(\d+)_")
_ENGTYPE_RE = re.compile(r"engtype_([^_]+)$")


# ── DXGI adapter discovery (cached, 64-bit VRAM, filters software adapters) ───

class _GUID(ctypes.Structure):
    _fields_ = [
        ("Data1", wintypes.DWORD),
        ("Data2", wintypes.WORD),
        ("Data3", wintypes.WORD),
        ("Data4", ctypes.c_ubyte * 8),
    ]


class _LUID(ctypes.Structure):
    _fields_ = [("LowPart", wintypes.DWORD), ("HighPart", wintypes.LONG)]


class _DXGI_ADAPTER_DESC1(ctypes.Structure):
    _fields_ = [
        ("Description", wintypes.WCHAR * 128),
        ("VendorId", wintypes.UINT),
        ("DeviceId", wintypes.UINT),
        ("SubSysId", wintypes.UINT),
        ("Revision", wintypes.UINT),
        ("DedicatedVideoMemory", ctypes.c_size_t),
        ("DedicatedSystemMemory", ctypes.c_size_t),
        ("SharedSystemMemory", ctypes.c_size_t),
        ("AdapterLuid", _LUID),
        ("Flags", wintypes.UINT),
    ]


def _format_luid(high: int, low: int) -> str:
    return f"0x{high & 0xffffffff:08x}_0x{low & 0xffffffff:08x}"


def _dxgi_adapters() -> list[dict] | None:
    """Enumerate active hardware GPUs via DXGI CreateDXGIFactory1."""
    try:
        iid = _GUID(
            0x770AAE78,
            0xF26F,
            0x4DBA,
            (ctypes.c_ubyte * 8)(0xA8, 0x29, 0x25, 0x3C, 0x83, 0xD1, 0xB3, 0x87),
        )
        dxgi = ctypes.windll.dxgi
        factory = ctypes.c_void_p()
        if dxgi.CreateDXGIFactory1(ctypes.byref(iid), ctypes.byref(factory)) != 0 or not factory:
            return None
        adapters: list[dict] = []
        vtbl = ctypes.cast(
            ctypes.cast(factory, ctypes.POINTER(ctypes.c_void_p))[0],
            ctypes.POINTER(ctypes.c_void_p),
        )
        enum_fn = ctypes.WINFUNCTYPE(
            ctypes.c_long, ctypes.c_void_p, wintypes.UINT, ctypes.POINTER(ctypes.c_void_p)
        )(vtbl[12])
        rel_factory = ctypes.WINFUNCTYPE(wintypes.ULONG, ctypes.c_void_p)(vtbl[2])
        try:
            idx = 0
            while True:
                adapter = ctypes.c_void_p()
                if enum_fn(factory, idx, ctypes.byref(adapter)) != 0 or not adapter:
                    break
                avtbl = ctypes.cast(
                    ctypes.cast(adapter, ctypes.POINTER(ctypes.c_void_p))[0],
                    ctypes.POINTER(ctypes.c_void_p),
                )
                desc_fn = ctypes.WINFUNCTYPE(
                    ctypes.c_long, ctypes.c_void_p, ctypes.POINTER(_DXGI_ADAPTER_DESC1)
                )(avtbl[10])
                rel_adapter = ctypes.WINFUNCTYPE(wintypes.ULONG, ctypes.c_void_p)(avtbl[2])
                try:
                    desc = _DXGI_ADAPTER_DESC1()
                    if desc_fn(adapter, ctypes.byref(desc)) == 0:
                        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE:
                            idx += 1
                            continue
                        vram = int(desc.DedicatedVideoMemory)
                        if vram == 0:
                            vram = int(desc.SharedSystemMemory)
                        adapters.append({
                            "name": desc.Description.strip() or "Unknown GPU",
                            "vram_bytes": vram,
                            "luid": _format_luid(desc.AdapterLuid.HighPart, desc.AdapterLuid.LowPart).lower(),
                            "vendor_id": int(desc.VendorId),
                        })
                finally:
                    rel_adapter(adapter)
                idx += 1
        finally:
            rel_factory(factory)
        return adapters
    except Exception as exc:
        logger.debug("DXGI adapter enumeration unavailable: %s", exc)
        return None


def _winreg_adapters() -> list[dict]:
    """Fallback adapter discovery from the Display class registry key (64-bit qwMemorySize)."""
    adapters: list[dict] = []
    try:
        import winreg
        base = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}"
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, base) as key:
            i = 0
            while True:
                try:
                    sub = winreg.EnumKey(key, i)
                    i += 1
                except OSError:
                    break
                if not sub.isdigit():
                    continue
                try:
                    with winreg.OpenKey(key, sub) as sk:
                        name = str(winreg.QueryValueEx(sk, "DriverDesc")[0]).strip()
                        if not name or "microsoft basic" in name.lower():
                            continue
                        vram = 0
                        for val_name in ("HardwareInformation.qwMemorySize", "HardwareInformation.MemorySize"):
                            try:
                                raw, _ = winreg.QueryValueEx(sk, val_name)
                                if isinstance(raw, bytes):
                                    vram = int.from_bytes(raw, "little")
                                else:
                                    vram = int(raw) & 0xFFFFFFFFFFFFFFFF
                                break
                            except OSError:
                                continue
                        adapters.append({"name": name, "vram_bytes": vram, "luid": None, "vendor_id": None})
                except OSError:
                    continue
    except Exception as exc:
        logger.debug("Registry GPU discovery unavailable: %s", exc)
    return adapters


@lru_cache(maxsize=1)
def get_win_adapters() -> tuple[dict, ...]:
    """Cached list of physical Windows GPUs (DXGI preferred, winreg fallback)."""
    if os.name != "nt":
        return ()
    found = _dxgi_adapters()
    if found is None:
        found = _winreg_adapters()
    return tuple(found)


# ── PDH real-time GPU telemetry (optional, degrades cleanly) ──────────────────

class _PDH_FMT_COUNTERVALUE_DOUBLE(ctypes.Structure):
    _fields_ = [("CStatus", wintypes.DWORD), ("doubleValue", ctypes.c_double)]


class _PDH_FMT_COUNTERVALUE_ITEM_W(ctypes.Structure):
    _fields_ = [
        ("szName", wintypes.LPCWSTR),
        ("FmtValue", _PDH_FMT_COUNTERVALUE_DOUBLE),
    ]


class _PdhGpuMonitor:
    """Thread-safe PDH reader for Windows 10/11 GPU Engine & Memory counters."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._inited = False
        self._available = False
        self._pdh = None
        self._query = ctypes.c_void_p()
        self._counters: dict[str, ctypes.c_void_p] = {}
        self._last_collect = 0.0
        self._cache: dict = {"adapter_util": {}, "adapter_mem": {}, "proc_mem": {}}

    def _init_locked(self) -> None:
        self._inited = True
        if os.name != "nt":
            return
        try:
            pdh = ctypes.windll.pdh
            q = ctypes.c_void_p()
            if pdh.PdhOpenQueryW(None, 0, ctypes.byref(q)) != 0 or not q:
                return
            paths = {
                "engine": r"\GPU Engine(*)\Utilization Percentage",
                "adapter_mem": r"\GPU Adapter Memory(*)\Dedicated Usage",
                "proc_mem": r"\GPU Process Memory(*)\Dedicated Usage",
            }
            added: dict[str, ctypes.c_void_p] = {}
            for key, path in paths.items():
                ch = ctypes.c_void_p()
                if pdh.PdhAddEnglishCounterW(q, path, 0, ctypes.byref(ch)) == 0 and ch:
                    added[key] = ch
            if not added:
                pdh.PdhCloseQuery(q)
                logger.info("Windows PDH GPU counters unavailable; using static adapter metadata.")
                return
            # Prime rate counters (GPU Engine requires two samples for first delta).
            pdh.PdhCollectQueryData(q)
            self._pdh = pdh
            self._query = q
            self._counters = added
            self._available = True
        except Exception as exc:
            logger.debug("PDH GPU monitor init failed: %s", exc)

    def _read_array_locked(self, counter: ctypes.c_void_p) -> list[tuple[str, float]]:
        buf_size = wintypes.DWORD(0)
        item_count = wintypes.DWORD(0)
        status = self._pdh.PdhGetFormattedCounterArrayW(
            counter, PDH_FMT_DOUBLE, ctypes.byref(buf_size), ctypes.byref(item_count), None
        )
        if (status & 0xFFFFFFFF) != PDH_MORE_DATA or buf_size.value == 0:
            return []
        buf = ctypes.create_string_buffer(buf_size.value)
        status = self._pdh.PdhGetFormattedCounterArrayW(
            counter, PDH_FMT_DOUBLE, ctypes.byref(buf_size), ctypes.byref(item_count), buf
        )
        if status != 0:
            return []
        items = ctypes.cast(buf, ctypes.POINTER(_PDH_FMT_COUNTERVALUE_ITEM_W))
        out: list[tuple[str, float]] = []
        for i in range(item_count.value):
            it = items[i]
            if it.FmtValue.CStatus == 0 and it.szName:
                out.append((it.szName, float(it.FmtValue.doubleValue)))
        return out

    def sample(self) -> dict:
        """Return {'adapter_util': {luid: %}, 'adapter_mem': {luid: bytes}, 'proc_mem': {pid: bytes}}."""
        with self._lock:
            if not self._inited:
                self._init_locked()
            if not self._available:
                return self._cache
            # Throttle PDH collection slightly so SSE + sampler + processes share fresh readings.
            now = time.monotonic()
            if now - self._last_collect < 0.4:
                return self._cache
            if self._pdh.PdhCollectQueryData(self._query) != 0:
                return self._cache

            adapter_util: dict[str, float] = {}
            if "engine" in self._counters:
                # Task Manager formula: sum per (luid, engtype), then take max across engtypes.
                by_luid_eng: dict[tuple[str, str], float] = {}
                for name, val in self._read_array_locked(self._counters["engine"]):
                    m_luid = _LUID_RE.search(name)
                    if not m_luid:
                        continue
                    luid = m_luid.group(1).lower()
                    m_eng = _ENGTYPE_RE.search(name)
                    eng = m_eng.group(1).lower() if m_eng else "other"
                    by_luid_eng[(luid, eng)] = by_luid_eng.get((luid, eng), 0.0) + max(0.0, val)
                for (luid, _eng), total in by_luid_eng.items():
                    clamped = min(100.0, total)
                    if clamped > adapter_util.get(luid, 0.0):
                        adapter_util[luid] = round(clamped, 1)

            adapter_mem: dict[str, float] = {}
            if "adapter_mem" in self._counters:
                for name, val in self._read_array_locked(self._counters["adapter_mem"]):
                    m_luid = _LUID_RE.search(name)
                    if m_luid:
                        luid = m_luid.group(1).lower()
                        adapter_mem[luid] = adapter_mem.get(luid, 0.0) + max(0.0, val)

            proc_mem: dict[int, float] = {}
            if "proc_mem" in self._counters:
                for name, val in self._read_array_locked(self._counters["proc_mem"]):
                    if val <= 0:
                        continue
                    m_pid = _PID_RE.search(name)
                    if m_pid:
                        pid = int(m_pid.group(1))
                        proc_mem[pid] = proc_mem.get(pid, 0.0) + val

            self._cache = {
                "adapter_util": adapter_util,
                "adapter_mem": adapter_mem,
                "proc_mem": proc_mem,
            }
            self._last_collect = now
            return self._cache


_pdh_monitor = _PdhGpuMonitor()


def get_win_gpu_telemetry() -> dict:
    """Return latest Windows PDH GPU telemetry (empty dicts if unavailable)."""
    if os.name != "nt":
        return {"adapter_util": {}, "adapter_mem": {}, "proc_mem": {}}
    return _pdh_monitor.sample()
