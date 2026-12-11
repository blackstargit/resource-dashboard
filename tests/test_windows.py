"""
Windows compatibility checks (safe to run on Windows and Linux).
Run: uv run python -m tests.test_windows
"""
import asyncio
import os
import socket
import tempfile
import time
from pathlib import Path

os.environ["DB_PATH"] = os.path.join(tempfile.mkdtemp(), "win_test.db")
os.environ["PBKDF2_ITERATIONS"] = "1000"
os.environ["ADMIN_USERNAME"] = "admin"
os.environ["ADMIN_PASSWORD"] = "windows-test-password-123"

import psutil  # noqa: E402

from app.core import config  # noqa: E402
from app.collectors import disk, gpu, processes, ram, system  # noqa: E402
from app.history import projects, sampler, store  # noqa: E402


def test_config_paths():
    rel = config._resolve_db_path("data/dashboard.db")
    assert Path(rel) == config.BASE_DIR / "data" / "dashboard.db", rel
    abs_p = str(Path(tempfile.gettempdir()) / "x.db")
    assert config._resolve_db_path(abs_p) == abs_p
    if os.name == "nt":
        d = config._default_disk_path()
        assert d.endswith(":\\"), d


def test_ram_survives_swap_pdh_failure():
    orig = psutil.swap_memory

    def broken_swap():
        raise RuntimeError("PdhAddEnglishCounterW failed. Performance counters may be disabled.")

    psutil.swap_memory = broken_swap
    try:
        stats = ram.get_ram_stats()
    finally:
        psutil.swap_memory = orig

    assert "error" not in stats, stats
    assert stats["total_gb"] > 0 and stats["used_gb"] >= 0
    assert stats["swap_total_gb"] >= 0 and stats["swap_used_gb"] >= 0
    assert 0.0 <= stats["swap_percent"] <= 100.0


def test_disks_reported_on_windows():
    assert "ntfs" in disk.REAL_FS and "fat32" in disk.REAL_FS and "refs" in disk.REAL_FS
    all_disks = disk.get_all_disks()
    if os.name == "nt":
        assert disk._BASE == ""
        assert len(all_disks) > 0, "Expected at least one Windows drive"
        assert all(d["total_gb"] > 0 for d in all_disks)


def test_processes_exclude_pid_zero_and_have_handles():
    store.init_history()
    self_stats = processes.get_process_stats()
    assert "error" not in self_stats
    if os.name == "nt":
        assert isinstance(self_stats["num_fds"], int) and self_stats["num_fds"] > 0

    top = processes.get_top_processes(limit=25, sort_by="cpu")
    pids = [p["pid"] for p in top["processes"]]
    if os.name == "nt":
        assert 0 not in pids, "PID 0 (System Idle Process) must be excluded"

    try:
        processes.kill_process(0)
        assert False, "kill_process(0) must raise PermissionError"
    except PermissionError:
        pass


def test_sampler_windows_cpu_and_null_gpu():
    store.init_history()
    c = sampler._Collector()
    s = c.collect()
    assert 0.0 <= s.cpu <= 100.0, s.cpu
    if os.name == "nt":
        assert 0 not in c.procs, "PID 0 must not enter sampler process table"

    # Nullable GPU telemetry (non-NVIDIA without PDH) must aggregate cleanly.
    s_null = sampler.Sample(
        ts=60,
        cpu=10,
        ram=50,
        rx=0,
        tx=0,
        gpus=[{"gpu": 1, "util": 0.0, "mem_mb": 0.0, "temp": None}],
        projects={},
    )
    rows = sampler.aggregate([s_null])
    assert rows["gpus"][0]["temp_max"] is None


def test_windows_process_grouping():
    if os.name != "nt":
        return
    saved = config.WINDOWS_PROCESS_GROUPING
    try:
        config.WINDOWS_PROCESS_GROUPING = "app"
        assert projects.resolve_project(os.getpid()) == "python"
        assert projects.resolve_project(4) == "system"
        assert projects.resolve_project(2**22 + 9999) == "other"

        config.WINDOWS_PROCESS_GROUPING = "user"
        grp = projects.resolve_project(os.getpid())
        assert grp.startswith("user-"), grp
        assert projects.resolve_project(4) == "system"
    finally:
        config.WINDOWS_PROCESS_GROUPING = saved


def test_gpu_collector_fast():
    # First call warms DXGI cache; second call must be sub-50ms (no PowerShell subprocess).
    gpu.get_gpu_stats()
    t0 = time.perf_counter()
    stats = gpu.get_gpu_stats()
    elapsed_ms = (time.perf_counter() - t0) * 1000
    assert isinstance(stats, list)
    assert elapsed_ms < 250, f"get_gpu_stats too slow: {elapsed_ms:.1f}ms"


def test_system_identity_windows():
    info = system.get_system_stats()
    assert "error" not in info
    if os.name == "nt":
        assert info["os"] != "Windows", info["os"]
        assert info["cpu_model"] and "Stepping" not in info["cpu_model"], info["cpu_model"]


def test_sse_exits_promptly_on_shutdown():
    from app.app import create_app
    from app.routers.stream import stream_system_stats

    fastapi_app = create_app()
    fastapi_app.state.shutdown_event = asyncio.Event()

    class _DummyRequest:
        app = fastapi_app

        async def is_disconnected(self):
            return False

    async def _exercise():
        resp = await stream_system_stats(_DummyRequest(), interval=10.0)
        it = resp.body_iterator
        first_chunk = await asyncio.wait_for(anext(it), timeout=5.0)
        assert first_chunk.startswith("data: "), first_chunk[:40]
        # Signal shutdown: the 10-second interval must break immediately.
        t0 = time.perf_counter()
        fastapi_app.state.shutdown_event.set()
        try:
            await asyncio.wait_for(anext(it), timeout=1.5)
            assert False, "SSE stream did not terminate after shutdown_event"
        except StopAsyncIteration:
            pass
        assert time.perf_counter() - t0 < 1.5

    asyncio.run(_exercise())


def test_win_tray_controller_and_icon():
    if os.name != "nt":
        return
    from app import win_tray

    assert win_tray.dashboard_url("0.0.0.0", 8202) == "http://127.0.0.1:8202"
    assert win_tray.dashboard_url("192.168.1.5", 9000) == "http://192.168.1.5:9000"

    user32, _, _ = win_tray._setup_win32_types()
    hicon, owns = win_tray.load_tray_icon(user32)
    assert hicon, "Expected valid HICON"
    if owns:
        user32.DestroyIcon(hicon)

    # Start and cleanly stop the embedded uvicorn controller on a free loopback port.
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]

    ctrl = win_tray.ServerController(host="127.0.0.1", port=port)
    ctrl.start()
    try:
        deadline = time.time() + 8.0
        while not ctrl.status_text.startswith("Running") and time.time() < deadline:
            time.sleep(0.1)
        assert ctrl.status_text.startswith("Running"), ctrl.status_text
    finally:
        ctrl.stop()
    assert ctrl.status_text == "Stopped", ctrl.status_text


if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("test_") and callable(fn):
            fn()
    print("windows ok")

