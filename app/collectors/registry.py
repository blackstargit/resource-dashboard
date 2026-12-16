"""
app/collectors/registry.py
==========================
Thread-safe registry for resource collectors and capability discovery.
"""
from dataclasses import dataclass
import os
import threading
from typing import Any, Callable, Iterable, get_origin

from app.collectors import cpu as cpu_collector
from app.collectors import disk as disk_collector
from app.collectors import gpu as gpu_collector
from app.collectors import network as network_collector
from app.collectors import processes as processes_collector
from app.collectors import ram as ram_collector
from app.collectors import system as system_collector
from app.collectors._win_gpu import get_win_adapters
from app.collectors.network import NetworkSampler
from app.core import config
from app.core.logging import get_logger

logger = get_logger("collectors.registry")

_LIST_COLLECTOR_NAMES: frozenset[str] = frozenset({"disks", "gpus"})


def _is_list_collector(spec: "CollectorSpec") -> bool:
    """Return True when a collector is expected to yield a list."""
    if spec.name in _LIST_COLLECTOR_NAMES:
        return True
    ret = getattr(spec.collect, "__annotations__", {}).get("return")
    if ret is list or get_origin(ret) is list:
        return True
    if isinstance(ret, str):
        cleaned = ret.strip()
        return cleaned == "list" or cleaned.startswith("list[")
    return False


@dataclass(frozen=True)
class CollectorSpec:
    """Declarative description of a single snapshot collector."""

    name: str
    collect: Callable[[], Any]
    available: Callable[[], bool]
    capability_key: str | None = None


class CollectorRegistry:
    """Thread-safe registry of snapshot collectors and host capabilities."""

    def __init__(self) -> None:
        self._lock = threading.RLock()
        self._specs: dict[str, CollectorSpec] = {}

    def register(self, spec: CollectorSpec) -> None:
        """Register or replace a collector spec by name."""
        if not spec.name:
            raise ValueError("CollectorSpec.name must be non-empty")
        with self._lock:
            self._specs[spec.name] = spec

    def unregister(self, name: str) -> None:
        """Remove a collector by name (no-op if absent)."""
        with self._lock:
            self._specs.pop(name, None)

    def get(self, name: str) -> CollectorSpec | None:
        """Return the registered CollectorSpec for `name`, or None."""
        with self._lock:
            return self._specs.get(name)

    def names(self) -> list[str]:
        """Return registered collector names in registration order."""
        with self._lock:
            return list(self._specs.keys())

    def capabilities(self) -> dict[str, bool]:
        """Evaluate capability flags for all registered collectors plus process_kill."""
        with self._lock:
            specs = list(self._specs.values())

        caps: dict[str, bool] = {}
        for spec in specs:
            if not spec.capability_key:
                continue
            try:
                caps[spec.capability_key] = bool(spec.available())
            except Exception as exc:
                logger.error(
                    "Capability check failed for collector %r (%s): %s",
                    spec.name,
                    spec.capability_key,
                    exc,
                )
                caps[spec.capability_key] = False

        caps["process_kill"] = bool(config.ALLOW_PROCESS_KILL)
        return caps

    def collect_all(self) -> dict[str, Any]:
        """Collect one snapshot across every registered collector.

        Per-collector exceptions are caught and logged so one failing collector
        never crashes the rest of the snapshot.
        """
        with self._lock:
            specs = list(self._specs.values())
        return self._collect_specs(specs)

    def collect_subset(self, names: Iterable[str]) -> dict[str, Any]:
        """Collect only the requested registered collectors by name."""
        wanted = set(names)
        with self._lock:
            specs = [spec for name, spec in self._specs.items() if name in wanted]
        return self._collect_specs(specs)

    def _collect_specs(self, specs: list[CollectorSpec]) -> dict[str, Any]:
        result: dict[str, Any] = {}
        for spec in specs:
            try:
                result[spec.name] = spec.collect()
            except Exception as exc:
                logger.error("Collector %r raised unexpectedly: %s", spec.name, exc)
                result[spec.name] = [] if _is_list_collector(spec) else {"error": str(exc)}
        return result


def _gpu_available() -> bool:
    return bool(
        gpu_collector.NVML_AVAILABLE
        or (os.name == "nt" and bool(get_win_adapters()))
    )


def build_default_registry() -> CollectorRegistry:
    """Create a CollectorRegistry preloaded with the standard host collectors."""
    registry = CollectorRegistry()
    network_sampler = NetworkSampler()

    registry.register(
        CollectorSpec(
            name="cpu",
            collect=cpu_collector.get_cpu_stats,
            available=lambda: cpu_collector.PSUTIL_AVAILABLE,
            capability_key="cpu_monitoring",
        )
    )
    registry.register(
        CollectorSpec(
            name="ram",
            collect=ram_collector.get_ram_stats,
            available=lambda: ram_collector.PSUTIL_AVAILABLE,
            capability_key="ram_monitoring",
        )
    )
    registry.register(
        CollectorSpec(
            name="disk",
            collect=disk_collector.get_disk_stats,
            available=lambda: disk_collector.PSUTIL_AVAILABLE,
            capability_key="disk_monitoring",
        )
    )
    registry.register(
        CollectorSpec(
            name="disks",
            collect=disk_collector.get_all_disks,
            available=lambda: disk_collector.PSUTIL_AVAILABLE,
        )
    )
    registry.register(
        CollectorSpec(
            name="gpus",
            collect=gpu_collector.get_gpu_stats,
            available=_gpu_available,
            capability_key="gpu_monitoring",
        )
    )
    registry.register(
        CollectorSpec(
            name="network",
            collect=network_sampler.sample,
            available=lambda: network_collector.PSUTIL_AVAILABLE,
            capability_key="network_monitoring",
        )
    )
    registry.register(
        CollectorSpec(
            name="process",
            collect=processes_collector.get_process_stats,
            available=lambda: processes_collector.PSUTIL_AVAILABLE,
        )
    )
    registry.register(
        CollectorSpec(
            name="system",
            collect=system_collector.get_system_stats,
            available=lambda: system_collector.PSUTIL_AVAILABLE,
        )
    )

    return registry
