"""
app/history/sampler.py
======================
Background thread: every SAMPLE_SECONDS it measures the host (CPU, RAM,
network, GPUs) and attributes process usage to projects; once a minute it
aggregates the buffered samples (average + peak) and writes them to the store.

A process's stored project is its longest matching command rule, else its
cgroup group (group rules are applied at query time, not here). Command rules
are re-read once a minute and only affect data sampled after the change.

It keeps its own psutil baselines and never calls the live-stream collectors,
whose delta state belongs to the stream. The thread is the only writer of
that state.
"""
import os
import threading
import time
from dataclasses import dataclass, field
from typing import Callable

import psutil

from app.collectors.gpu import get_gpu_process_info, get_gpu_process_util, get_gpu_stats, has_gpu_telemetry
from app.core import config
from app.core.logging import get_logger
from app.history.projects import command_project, read_cmdline, resolve_project
from app.history.store import TOP_PROCESSES_PER_PROJECT, MinuteRows, list_rules, rollup, touch_node, write_minute

logger = get_logger("history.sampler")

SAMPLE_SECONDS = 10
ROLLUP_SECONDS = 3600


@dataclass
class Sample:
    ts: float
    cpu: float
    ram: float
    rx: float
    tx: float
    gpus: list[dict] = field(default_factory=list)       # gpu, util, mem_mb, temp
    # name -> cpu, ram_mb, gpu_util, gpu_mem_mb, procs: {name -> cpu, ram_mb, gpu_mem_mb}
    projects: dict[str, dict] = field(default_factory=dict)


def _avg_max(values: list[float], n: int) -> tuple[float, float]:
    """Average over n samples (missing ones count as 0) and the peak."""
    return sum(values) / n, max(values)


def _keep(p: dict) -> bool:
    """Shared keep threshold for project and process rows (drops idle noise)."""
    return p["cpu_avg"] >= 0.1 or p["ram_avg_mb"] >= 50 or p["gpu_mem_avg_mb"] > 0


def aggregate(samples: list[Sample]) -> MinuteRows:
    n = len(samples)
    host = {}
    for key, attr in (("cpu", "cpu"), ("ram", "ram"), ("rx", "rx"), ("tx", "tx")):
        host[f"{key}_avg"], host[f"{key}_max"] = _avg_max([getattr(s, attr) for s in samples], n)

    gpus = []
    for gid in sorted({g["gpu"] for s in samples for g in s.gpus}):
        rows = [g for s in samples for g in s.gpus if g["gpu"] == gid]
        util_avg, util_max = _avg_max([g["util"] for g in rows], n)
        mem_avg, mem_max = _avg_max([g["mem_mb"] for g in rows], n)
        temps = [g["temp"] for g in rows if g["temp"] is not None]
        gpus.append({"gpu": gid, "util_avg": util_avg, "util_max": util_max,
                     "mem_avg_mb": mem_avg, "mem_max_mb": mem_max,
                     "temp_max": max(temps) if temps else None})

    projects, processes = [], []
    for name in sorted({k for s in samples for k in s.projects}):
        series = [s.projects.get(name) or {} for s in samples]   # absent -> zeros
        row = {"project": name}
        for out, src in (("cpu", "cpu"), ("ram", "ram_mb"), ("gpu_util", "gpu_util"), ("gpu_mem", "gpu_mem_mb")):
            suffix = "_mb" if out in ("ram", "gpu_mem") else ""
            row[f"{out}_avg{suffix}"], row[f"{out}_max{suffix}"] = _avg_max([p.get(src, 0) for p in series], n)
        if not _keep(row):
            continue
        projects.append(row)

        procs = []
        for pname in {k for p in series for k in p.get("procs", {})}:
            vals = [p.get("procs", {}).get(pname) or {} for p in series]
            procs.append({"project": name, "name": pname,
                          "cpu_avg": sum(v.get("cpu", 0) for v in vals) / n,
                          "ram_avg_mb": sum(v.get("ram_mb", 0) for v in vals) / n,
                          "gpu_mem_avg_mb": sum(v.get("gpu_mem_mb", 0) for v in vals) / n})
        procs = [r for r in procs if _keep(r)]
        procs.sort(key=lambda r: r["cpu_avg"], reverse=True)
        processes += procs[:TOP_PROCESSES_PER_PROJECT]

    return {"host": host, "gpus": gpus, "projects": projects, "processes": processes}


class _Collector:
    """Holds the sampler's own baselines; used only from the sampler thread."""

    def __init__(self) -> None:
        self.cpu_times = psutil.cpu_times()
        self.net = psutil.net_io_counters()
        self.t = time.time()
        # pid -> (handle, cmdline, group, project); cmdline and group are read once per pid
        self.procs: dict[int, tuple[psutil.Process, str, str, str]] = {}
        self.cpus = psutil.cpu_count() or 1
        self.command_rules: list[dict] = []
        self.rules_t = 0.0

    def reload_rules(self) -> None:
        """Re-read command rules; on change, re-attribute cached pids (handles and baselines kept)."""
        rules = [r for r in list_rules(node_id=config.NODE_ID) if r["kind"] == "command"]
        if rules != self.command_rules:
            self.command_rules = rules
            self.procs = {pid: (proc, cmd, group, command_project(cmd, rules) or group)
                          for pid, (proc, cmd, group, _) in self.procs.items()}

    def collect(self) -> Sample:
        now = time.time()
        dt = max(now - self.t, 1e-6)
        if now - self.rules_t >= 60:
            self.reload_rules()
            self.rules_t = now

        ct = psutil.cpu_times()
        def idle_total(c):
            # Linux: guest time is already inside user.
            # Windows: interrupt and dpc are already inside system.
            if os.name == "nt":
                total = sum(c) - getattr(c, "interrupt", 0) - getattr(c, "dpc", 0)
            else:
                total = sum(c) - getattr(c, "guest", 0) - getattr(c, "guest_nice", 0)
            return (c.idle + getattr(c, "iowait", 0), total)
        i0, t0 = idle_total(self.cpu_times)
        i1, t1 = idle_total(ct)
        cpu = max(0.0, min(100.0, 100 * (1 - (i1 - i0) / (t1 - t0)))) if t1 > t0 else 0.0
        self.cpu_times = ct

        net = psutil.net_io_counters()
        if net and self.net:
            rx = max(net.bytes_recv - self.net.bytes_recv, 0) / dt
            tx = max(net.bytes_sent - self.net.bytes_sent, 0) / dt
        else:
            rx = tx = 0.0
        self.net = net

        gpu_stats = [g for g in get_gpu_stats() if has_gpu_telemetry(g)]
        gpus = [{"gpu": g["gpu_id"], "util": g.get("load_percent") or 0.0,
                 "mem_mb": (g.get("memory_used_gb") or 0.0) * 1024,
                 "temp": g.get("temp_celsius")} for g in gpu_stats]
        gpu_mem = get_gpu_process_info()
        gpu_util = get_gpu_process_util(int(self.t * 1e6))
        n_gpu = len(gpu_stats) or 1

        projects: dict[str, dict] = {}
        is_windows = os.name == "nt"
        live = {pid for pid in psutil.pids() if not (is_windows and pid == 0)}
        for pid in list(self.procs.keys() - live):
            del self.procs[pid]
        for pid in live:
            try:
                cached = self.procs.get(pid)
                if cached is None or not cached[0].is_running():
                    proc = psutil.Process(pid)
                    cmd, group = read_cmdline(proc), resolve_project(pid)
                    self.procs[pid] = (proc, cmd, group, command_project(cmd, self.command_rules) or group)
                proc, _, _, project = self.procs[pid]
                with proc.oneshot():
                    pcpu = proc.cpu_percent(None) / self.cpus
                    rss = proc.memory_info().rss / 1024**2
                    name = proc.name()
            except (psutil.NoSuchProcess, psutil.AccessDenied, psutil.ZombieProcess):
                self.procs.pop(pid, None)
                continue
            gm = gpu_mem.get(pid, {}).get("gpu_memory_mb") or 0.0
            gu = gpu_util.get(pid, 0) / n_gpu
            prj = projects.setdefault(project, {"cpu": 0, "ram_mb": 0, "gpu_util": 0, "gpu_mem_mb": 0, "procs": {}})
            pr = prj["procs"].setdefault(name, {"cpu": 0, "ram_mb": 0, "gpu_mem_mb": 0})
            for d in (prj, pr):
                d["cpu"] += pcpu
                d["ram_mb"] += rss
                d["gpu_mem_mb"] += gm
            prj["gpu_util"] += gu

        self.t = now
        return Sample(ts=now, cpu=cpu, ram=psutil.virtual_memory().percent, rx=rx, tx=tx,
                      gpus=gpus, projects=projects)


def _run(stop: threading.Event) -> None:
    collector = _Collector()
    buffer: list[Sample] = []
    minute = None
    last_rollup = 0.0
    first = True
    while True:
        try:
            s = collector.collect()
            if first:
                first = False      # discarded: per-process cpu_percent baselines are zero
            else:
                m = int(s.ts // 60)
                if minute is not None and m != minute and buffer:
                    write_minute(minute * 60, aggregate(buffer))
                    buffer = []
                    try:
                        touch_node(config.NODE_ID)
                    except Exception:
                        logger.debug("touch_node skipped", exc_info=True)
                minute = m
                buffer.append(s)
            if time.time() - last_rollup >= ROLLUP_SECONDS:
                rollup(time.time())
                last_rollup = time.time()
        except Exception:
            logger.exception("sampler tick failed")
        if stop.wait(SAMPLE_SECONDS):
            return  # ponytail: ≤1 min lost per restart (partial minute is dropped)


def start_sampler() -> Callable[[], None]:
    stop = threading.Event()
    thread = threading.Thread(target=_run, args=(stop,), name="history-sampler", daemon=True)
    thread.start()

    def stop_sampler() -> None:
        stop.set()
        thread.join(5)

    return stop_sampler
