"""
app/collectors/gpu.py
=====================
NVIDIA GPU statistics via pynvml, with a native Windows DXGI/winreg + PDH
path for non-NVIDIA GPUs (Intel/AMD) and WDDM per-process VRAM attribution.
"""
import os
from app.core.logging import get_logger
from app.collectors._win_gpu import get_win_adapters, get_win_gpu_telemetry

logger = get_logger("collectors.gpu")

# ── pynvml availability ───────────────────────────────────────────────────────
try:
    from pynvml import (
        nvmlInit,
        nvmlDeviceGetCount,
        nvmlDeviceGetHandleByIndex,
        nvmlDeviceGetMemoryInfo,
        nvmlDeviceGetUtilizationRates,
        nvmlDeviceGetTemperature,
        nvmlDeviceGetName,
        nvmlDeviceGetPowerUsage,
        nvmlDeviceGetEnforcedPowerLimit,
        nvmlDeviceGetClockInfo,
        nvmlDeviceGetFanSpeed,
        nvmlDeviceGetComputeRunningProcesses,
        nvmlDeviceGetGraphicsRunningProcesses,
        nvmlDeviceGetProcessUtilization,
        NVML_TEMPERATURE_GPU,
        NVML_CLOCK_SM,
        NVML_CLOCK_MEM,
        NVMLError,
        NVMLError_NotFound,
    )
    NVML_AVAILABLE = True
    try:
        nvmlInit()
    except Exception as exc:
        logger.warning("Failed to initialise NVML: %s", exc)
        NVML_AVAILABLE = False
except ImportError:
    NVML_AVAILABLE = False
    logger.warning("pynvml not available — GPU monitoring disabled.")


# ── Public helpers ────────────────────────────────────────────────────────────

def has_gpu_telemetry(gpu: dict) -> bool:
    """True when a GPU dict has no error and reports live load or VRAM usage."""
    return (
        "error" not in gpu
        and (gpu.get("load_percent") is not None or gpu.get("memory_used_gb") is not None)
    )


def get_gpu_stats() -> list:
    """
    Return a list of GPU stat dicts, one per device.

    NVIDIA GPUs are sourced from NVML (full data).
    On Windows, non-NVIDIA GPUs are added via a WMI query
    (name and VRAM only — no utilisation data available).
    """
    gpu_stats: list = []
    nvml_gpu_names: set = set()

    # 1. NVML — best data, NVIDIA only
    if NVML_AVAILABLE:
        try:
            for i in range(nvmlDeviceGetCount()):
                try:
                    handle = nvmlDeviceGetHandleByIndex(i)
                    info = nvmlDeviceGetMemoryInfo(handle)
                    util = nvmlDeviceGetUtilizationRates(handle)
                    temp = nvmlDeviceGetTemperature(handle, NVML_TEMPERATURE_GPU)
                    name = nvmlDeviceGetName(handle)

                    if isinstance(name, bytes):
                        name = name.decode("utf-8")
                    nvml_gpu_names.add(name)

                    # Optional per-device metrics: not every board/driver
                    # supports each, so a failure means "N/A", not an error.
                    def _opt(fn, *args):
                        try:
                            return fn(handle, *args)
                        except NVMLError:
                            return None

                    power = _opt(nvmlDeviceGetPowerUsage)          # milliwatts
                    limit = _opt(nvmlDeviceGetEnforcedPowerLimit)  # milliwatts
                    sm_clk = _opt(nvmlDeviceGetClockInfo, NVML_CLOCK_SM)
                    mem_clk = _opt(nvmlDeviceGetClockInfo, NVML_CLOCK_MEM)
                    fan = _opt(nvmlDeviceGetFanSpeed)

                    gpu_stats.append({
                        "gpu_id": i,
                        "name": name,
                        "load_percent": util.gpu,
                        "memory_used_gb": round(info.used / (1024**3), 2),
                        "memory_total_gb": round(info.total / (1024**3), 2),
                        "memory_percent": round((info.used / info.total) * 100, 2),
                        "temp_celsius": temp,
                        "power_w": round(power / 1000, 1) if power is not None else None,
                        "power_limit_w": round(limit / 1000) if limit is not None else None,
                        "clock_sm_mhz": sm_clk,
                        "clock_mem_mhz": mem_clk,
                        "fan_percent": fan,
                    })
                except NVMLError as exc:
                    logger.error("Error getting stats for GPU %d: %s", i, exc)
                    gpu_stats.append({"gpu_id": i, "error": str(exc)})
        except Exception as exc:
            logger.error("Error in NVML stats: %s", exc)
            if not gpu_stats:
                gpu_stats.append({"error": str(exc)})

    # 2. Windows native fallback — fills in Intel/AMD GPUs missed by NVML
    if os.name == "nt":
        try:
            adapters = get_win_adapters()
            extra = [
                a for a in adapters
                if not any(a["name"] in nv or nv in a["name"] for nv in nvml_gpu_names)
            ]
            if extra:
                telem = get_win_gpu_telemetry()
                next_id = len(gpu_stats)
                for a in extra:
                    luid = a.get("luid")
                    total_bytes = a.get("vram_bytes") or 0
                    total_gb = round(total_bytes / (1024**3), 2)
                    load = telem["adapter_util"].get(luid) if luid else None
                    used_bytes = telem["adapter_mem"].get(luid) if luid else None
                    used_gb = round(used_bytes / (1024**3), 2) if used_bytes is not None else None
                    mem_pct = (
                        round((used_bytes / total_bytes) * 100, 2)
                        if (used_bytes is not None and total_bytes > 0)
                        else None
                    )
                    gpu_stats.append({
                        "gpu_id": next_id,
                        "name": a["name"],
                        "load_percent": load,
                        "memory_used_gb": used_gb,
                        "memory_total_gb": total_gb,
                        "memory_percent": mem_pct,
                        "temp_celsius": None,
                    })
                    next_id += 1
        except Exception as exc:
            logger.error("Error getting Windows GPU stats: %s", exc)

    return gpu_stats


def get_gpu_process_info() -> dict:
    """
    Return {pid: {gpu_memory_mb, gpu_id}} for every GPU-using process.
    On Windows WDDM, NVML often returns usedGpuMemory=None; PDH Dedicated Usage
    fills in the per-process VRAM when performance counters are available.
    """
    result: dict = {}
    pdh_proc_mem = get_win_gpu_telemetry()["proc_mem"] if os.name == "nt" else {}

    if NVML_AVAILABLE:
        try:
            for i in range(nvmlDeviceGetCount()):
                try:
                    handle = nvmlDeviceGetHandleByIndex(i)
                    for proc_list_fn in (
                        nvmlDeviceGetComputeRunningProcesses,
                        nvmlDeviceGetGraphicsRunningProcesses,
                    ):
                        try:
                            procs = proc_list_fn(handle)
                        except NVMLError:
                            continue
                        for p in procs:
                            if p.usedGpuMemory is not None:
                                mem_mb: float | None = round(p.usedGpuMemory / (1024**2), 1)
                            elif p.pid in pdh_proc_mem:
                                mem_mb = round(pdh_proc_mem[p.pid] / (1024**2), 1)
                            else:
                                mem_mb = None
                            existing = result.get(p.pid)
                            if existing is None or (
                                mem_mb is not None
                                and (existing["gpu_memory_mb"] is None or mem_mb > existing["gpu_memory_mb"])
                            ):
                                result[p.pid] = {"gpu_memory_mb": mem_mb, "gpu_id": i}
                except NVMLError:
                    continue
        except Exception as exc:
            logger.error("Error getting GPU process info: %s", exc)

    # Also surface GPU-using processes from PDH (covers Intel/AMD GPUs and WDDM processes).
    for pid, used_bytes in pdh_proc_mem.items():
        if pid not in result:
            result[pid] = {"gpu_memory_mb": round(used_bytes / (1024**2), 1), "gpu_id": None}

    return result


def get_gpu_process_util(since_us: int) -> dict:
    """
    Return {pid: smUtil %} summed over GPUs (max per pid per GPU) for samples
    newer than since_us. Stateless. A GPU with no samples, or any other error,
    contributes nothing; {} if NVML is unavailable.
    """
    if not NVML_AVAILABLE:
        return {}

    result: dict = {}
    try:
        for i in range(nvmlDeviceGetCount()):
            try:
                samples = nvmlDeviceGetProcessUtilization(nvmlDeviceGetHandleByIndex(i), since_us)
            except NVMLError_NotFound:
                continue  # no samples in the window
            except NVMLError as exc:
                logger.debug("Process utilisation unavailable on GPU %d: %s", i, exc)
                continue
            per_gpu: dict = {}
            for s in samples:
                per_gpu[s.pid] = max(per_gpu.get(s.pid, 0), s.smUtil)
            for pid, util in per_gpu.items():
                result[pid] = result.get(pid, 0) + util
    except Exception as exc:
        logger.error("Error getting GPU process utilisation: %s", exc)

    return result
