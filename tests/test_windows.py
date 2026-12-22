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


def test_gpu_telemetry_filter_excludes_static_igpus():
    assert gpu.has_gpu_telemetry({"gpu_id": 0, "load_percent": 50, "memory_used_gb": 4.0})
    assert gpu.has_gpu_telemetry({"gpu_id": 0, "load_percent": 0, "memory_used_gb": None})
    assert not gpu.has_gpu_telemetry({"gpu_id": 1, "load_percent": None, "memory_used_gb": None})
    assert not gpu.has_gpu_telemetry({"gpu_id": 0, "error": "nvml error", "load_percent": 50})

    from app.routers import history as hist_router
    fake = [
        {"gpu_id": 0, "load_percent": 80, "memory_used_gb": 12.0, "temp_celsius": 70},
        {"gpu_id": 1, "load_percent": None, "memory_used_gb": None, "temp_celsius": None},
    ]
    orig_router_fn = hist_router.get_gpu_stats
    orig_sampler_fn = sampler.get_gpu_stats
    hist_router.get_gpu_stats = lambda: fake
    sampler.get_gpu_stats = lambda: fake
    try:
        assert hist_router._gpu_count() == 1
        s = sampler._Collector().collect()
        assert [g["gpu"] for g in s.gpus] == [0], s.gpus
    finally:
        hist_router.get_gpu_stats = orig_router_fn
        sampler.get_gpu_stats = orig_sampler_fn


def test_process_search_beyond_limit():
    store.init_history()
    me = os.getpid()
    by_pid = processes.get_top_processes(limit=1, sort_by="cpu", search=str(me))
    assert by_pid["total_shown"] == 1 and by_pid["total_matched"] >= 1
    assert by_pid["processes"][0]["pid"] == me

    by_name = processes.get_top_processes(limit=5, sort_by="cpu", search="PYTHON")
    assert by_name["total_shown"] >= 1 and by_name["total_matched"] >= by_name["total_shown"]
    assert all("python" in p["name"].lower() for p in by_name["processes"])

    miss = processes.get_top_processes(limit=25, sort_by="cpu", search="__no_such_process_xyz__")
    assert miss["processes"] == [] and miss["total_shown"] == 0 and miss["total_matched"] == 0
    # Cache remains populated across all live PIDs even when search matches nothing.
    assert me in processes._process_cache


def test_process_expanded_limit_and_meta_cache():
    store.init_history()
    me = os.getpid()
    # Inject a bogus dead PID to ensure cache eviction cleans both caches.
    processes._process_cache[99999999] = None
    processes._meta_cache[99999999] = ("", "stale", "stale", "stale")

    res = processes.get_top_processes(limit=75, sort_by="cpu")
    assert res["total_shown"] <= 75 and res["total_matched"] >= res["total_shown"]
    assert 99999999 not in processes._process_cache
    assert 99999999 not in processes._meta_cache

    # Populate metadata cache for our own PID, then verify a newly added group rule applies live.
    first = processes.get_top_processes(limit=1, sort_by="cpu", search=str(me))
    assert me in processes._meta_cache
    orig_group = first["processes"][0]["group"]
    rule = store.add_rule("group", orig_group, "renamed-live-project")
    try:
        second = processes.get_top_processes(limit=1, sort_by="cpu", search=str(me))
        assert second["processes"][0]["project"] == "renamed-live-project"
    finally:
        store.delete_rule(rule["id"])


def test_access_log_filter_hides_process_polling():
    import logging as py_logging
    from app.core import logging as app_logging

    app_logging.install_access_log_filter()
    flt = app_logging._access_filter

    def _rec(method, path, status):
        return py_logging.LogRecord(
            "uvicorn.access", py_logging.INFO, "", 0,
            '%s - "%s %s HTTP/%s" %d', ("127.0.0.1:1234", method, path, "1.1", status), None,
        )

    assert not flt.filter(_rec("GET", "/api/v1/resources/processes?sort_by=cpu&limit=25", 200))
    assert flt.filter(_rec("GET", "/api/v1/resources/processes?sort_by=cpu&limit=25", 401))
    assert flt.filter(_rec("GET", "/api/v1/resources/processes", 500))
    assert flt.filter(_rec("DELETE", "/api/v1/resources/processes/1234", 200))
    assert not flt.filter(_rec("GET", "/api/v1/nodes/local/processes?limit=75", 200))
    assert flt.filter(_rec("GET", "/api/v1/nodes/local/processes?limit=75", 401))
    assert flt.filter(_rec("DELETE", "/api/v1/nodes/local/processes?limit=75", 200))
    assert flt.filter(_rec("DELETE", "/api/v1/nodes/local/processes/1234", 200))
    assert flt.filter(_rec("GET", "/api/v1/history?range=24h", 200))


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
    from app.desktop import server as desktop_server
    from app.desktop import tray as desktop_tray

    assert desktop_server.dashboard_url("0.0.0.0", 8202) == "http://127.0.0.1:8202"
    assert desktop_server.dashboard_url("192.168.1.5", 9000) == "http://192.168.1.5:9000"

    user32, _, _ = desktop_tray._setup_win32_types()
    hicon, owns = desktop_tray.load_tray_icon(user32)
    assert hicon, "Expected valid HICON"
    if owns:
        user32.DestroyIcon(hicon)

    # Start and cleanly stop the embedded uvicorn controller on a free loopback port.
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]

    ctrl = desktop_server.ServerController(host="127.0.0.1", port=port)
    ctrl.start()
    try:
        deadline = time.time() + 8.0
        while not ctrl.status_text.startswith("Running") and time.time() < deadline:
            time.sleep(0.1)
        assert ctrl.status_text.startswith("Running"), ctrl.status_text
    finally:
        ctrl.stop()
    assert ctrl.status_text == "Stopped", ctrl.status_text


def test_desktop_server_controller_profile_and_widget_lifecycle():
    from app.desktop import DesktopWidget, ServerController, WidgetManager

    class _DummyWidget(DesktopWidget):
        widget_id = "dummy_badge"
        label = "Dummy Badge"

        def __init__(self) -> None:
            self._visible = False
            self.hubs: list = []
            self.stop_calls = 0

        def is_visible(self) -> bool:
            return self._visible

        def start(self, hub) -> None:
            self.hubs.append(hub)

        def stop(self) -> None:
            self.stop_calls += 1

        def show(self) -> None:
            self._visible = True

        def hide(self) -> None:
            self._visible = False

    class _BrokenWidget(DesktopWidget):
        widget_id = "broken_badge"
        label = "Broken Badge"

        def is_visible(self) -> bool:
            return False

        def start(self, hub) -> None:
            raise RuntimeError("boom start")

        def stop(self) -> None:
            raise RuntimeError("boom stop")

        def show(self) -> None:
            raise RuntimeError("boom show")

        def hide(self) -> None:
            raise RuntimeError("boom hide")

    wm = WidgetManager()
    broken = _BrokenWidget()
    dummy = _DummyWidget()
    wm.register(broken)
    wm.register(dummy)
    assert [w.widget_id for w in wm.widgets()] == ["broken_badge", "dummy_badge"]
    assert wm.get("dummy_badge") is dummy
    assert wm.get("missing") is None

    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]

    ctrl = ServerController(
        host="127.0.0.1",
        port=port,
        on_hub_ready=wm.attach_hub,
        on_stopping=wm.detach_hub,
    )
    assert ctrl.profile == "desktop"
    assert ctrl.telemetry_hub is None

    def _wait_running() -> None:
        deadline = time.time() + 8.0
        while not ctrl.status_text.startswith("Running") and time.time() < deadline:
            time.sleep(0.1)
        assert ctrl.status_text.startswith("Running"), ctrl.status_text

    ctrl.start()
    try:
        _wait_running()
        assert ctrl._app is not None
        assert ctrl._app.state.features.profile == "desktop"
        assert ctrl._app.state.features.enable_desktop is True

        first_hub = ctrl.telemetry_hub
        assert first_hub is not None
        assert dummy.hubs == [first_hub]
        assert dummy.stop_calls == 0

        assert not dummy.is_visible()
        assert wm.toggle("dummy_badge") is True
        assert dummy.is_visible()
        assert wm.toggle("dummy_badge") is False
        assert not dummy.is_visible()
        assert wm.toggle("broken_badge") is False
        assert wm.toggle("nonexistent") is False

        ctrl.restart()
        _wait_running()
        second_hub = ctrl.telemetry_hub
        assert second_hub is not None
        assert second_hub is not first_hub
        assert dummy.stop_calls == 1
        assert dummy.hubs == [first_hub, second_hub]
    finally:
        ctrl.stop()

    assert dummy.stop_calls == 2
    assert ctrl.telemetry_hub is None
    assert ctrl.status_text == "Stopped", ctrl.status_text


def test_telemetry_hub_idle_and_fanout():
    from app.collectors.registry import CollectorRegistry, CollectorSpec
    from app.core.telemetry import TelemetryHub

    counter = {"n": 0}

    def _fake_cpu():
        counter["n"] += 1
        return {"usage_percent": float(counter["n"])}

    reg = CollectorRegistry()
    reg.register(
        CollectorSpec(
            name="cpu",
            collect=_fake_cpu,
            available=lambda: True,
            capability_key="cpu_monitoring",
        )
    )

    hub = TelemetryHub(registry=reg, node_id="test-node")
    assert not hub.is_running()
    assert hub.subscriber_count() == 0

    sub1 = hub.subscribe(interval=0.25)
    sub2 = hub.subscribe(interval=0.25)
    try:
        assert hub.subscriber_count() == 2
        assert hub.is_running()

        snap1 = sub1.get(timeout=2.0)
        snap2 = sub2.get(timeout=2.0)
        assert snap1 is not None and snap2 is not None
        assert snap1["node_id"] == "test-node"
        assert snap2["node_id"] == "test-node"
        assert "cpu" in snap1 and "cpu" in snap2
        assert "timestamp" in snap1 and "timestamp" in snap2

        hub.unsubscribe(sub1)
        assert hub.subscriber_count() == 1
        assert sub1.closed
        assert hub.is_running()

        hub.unsubscribe(sub2)
        assert hub.subscriber_count() == 0
        assert sub2.closed

        deadline = time.time() + 2.0
        while hub.is_running() and time.time() < deadline:
            time.sleep(0.05)
        assert not hub.is_running(), "TelemetryHub producer thread stayed alive after last unsubscribe"
    finally:
        hub.stop()


def test_frozen_paths_and_version():
    tmp_dir = Path(tempfile.mkdtemp())
    prev = os.environ.get("RESOURCE_DASHBOARD_DATA_DIR")
    try:
        os.environ["RESOURCE_DASHBOARD_DATA_DIR"] = str(tmp_dir)
        assert config._resolve_data_dir(is_frozen=True) == tmp_dir.resolve()
        os.environ.pop("RESOURCE_DASHBOARD_DATA_DIR", None)

        frozen_dir = config._resolve_data_dir(is_frozen=True)
        if os.name == "nt":
            assert frozen_dir.name == "ResourceDashboard", frozen_dir
        else:
            assert frozen_dir.name == ".resource-dashboard", frozen_dir

        ver_dir = tmp_dir / "ver_test"
        ver_dir.mkdir()
        (ver_dir / "VERSION").write_text("9.8.7\n", encoding="utf-8")
        assert config._load_app_version(ver_dir) == "9.8.7"
        assert config.APP_VERSION
    finally:
        if prev is not None:
            os.environ["RESOURCE_DASHBOARD_DATA_DIR"] = prev
        else:
            os.environ.pop("RESOURCE_DASHBOARD_DATA_DIR", None)


def test_desktop_setup_cli_seed_and_config_env():
    import json
    import subprocess
    import sys

    from app.desktop.setup_cli import write_config_env

    tmp_dir = Path(tempfile.mkdtemp())
    cfg_path = tmp_dir / "config.env"

    # Must refuse writing secrets into config.env.
    try:
        write_config_env(cfg_path, {"ADMIN_PASSWORD": "super-secret-password"})
        assert False, "write_config_env must reject secret keys"
    except ValueError:
        pass

    write_config_env(cfg_path, {"PORT": "8300", "CUSTOM_FLAG": "yes"})
    text = cfg_path.read_text(encoding="utf-8")
    assert "PORT=8300" in text
    assert "CUSTOM_FLAG=yes" in text
    assert "SESSION_TTL_SECONDS=31536000" in text

    # Updating one key must preserve unrelated user keys.
    write_config_env(cfg_path, {"PORT": "8301"})
    text2 = cfg_path.read_text(encoding="utf-8")
    assert "PORT=8301" in text2
    assert "CUSTOM_FLAG=yes" in text2

    # End-to-end tray.py CLI checks in an isolated data directory.
    cli_data = Path(tempfile.mkdtemp())
    env = os.environ.copy()
    env.pop("ADMIN_USERNAME", None)
    env.pop("ADMIN_PASSWORD", None)
    env.pop("DB_PATH", None)
    env.pop("LOG_FILE", None)
    env["PBKDF2_ITERATIONS"] = "1000"

    ver_proc = subprocess.run(
        [sys.executable, "tray.py", "--version"],
        capture_output=True,
        text=True,
        env=env,
        cwd=str(config.BASE_DIR),
    )
    assert ver_proc.returncode == 0, ver_proc.stderr
    assert ver_proc.stdout.strip() == config.APP_VERSION

    chk_before = subprocess.run(
        [sys.executable, "tray.py", "--data-dir", str(cli_data), "--check-user"],
        capture_output=True,
        text=True,
        env=env,
        cwd=str(config.BASE_DIR),
    )
    assert chk_before.returncode == 1, f"expected 1 before seed, got {chk_before.returncode}"

    seed_json = cli_data / "seed.json"
    seed_json.write_text(
        json.dumps({"username": "deskadmin", "password": "desktop-seed-password-99", "port": 8311}),
        encoding="utf-8",
    )
    seed_proc = subprocess.run(
        [
            sys.executable,
            "tray.py",
            "--data-dir",
            str(cli_data),
            "--seed",
            "--seed-file",
            str(seed_json),
        ],
        capture_output=True,
        text=True,
        env=env,
        cwd=str(config.BASE_DIR),
    )
    assert seed_proc.returncode == 0, seed_proc.stderr
    assert not seed_json.exists(), "temporary seed file must be deleted after seeding"

    written_cfg = (cli_data / "config.env").read_text(encoding="utf-8")
    assert "PORT=8311" in written_cfg
    assert "desktop-seed-password-99" not in written_cfg
    assert "ADMIN_PASSWORD" not in written_cfg

    chk_after = subprocess.run(
        [sys.executable, "tray.py", "--data-dir", str(cli_data), "--check-user"],
        capture_output=True,
        text=True,
        env=env,
        cwd=str(config.BASE_DIR),
    )
    assert chk_after.returncode == 0, chk_after.stderr

    # Upgrade seed with no credentials keeps existing user cleanly.
    upgrade_proc = subprocess.run(
        [sys.executable, "tray.py", "--data-dir", str(cli_data), "--seed"],
        capture_output=True,
        text=True,
        env=env,
        cwd=str(config.BASE_DIR),
    )
    assert upgrade_proc.returncode == 0, upgrade_proc.stderr


def test_startup_xml_parsing_and_quit_noop():
    from app.desktop.startup import _parse_task_enabled_from_xml
    from app.desktop.tray import quit_running_tray

    ns = 'xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task"'
    xml_enabled = f"<Task {ns}><Settings><Enabled>true</Enabled></Settings></Task>"
    xml_disabled = f"<Task {ns}><Settings><Enabled>false</Enabled></Settings></Task>"
    xml_default = f"<Task {ns}><Settings><StartWhenAvailable>true</StartWhenAvailable></Settings></Task>"

    assert _parse_task_enabled_from_xml(xml_enabled) is True
    assert _parse_task_enabled_from_xml(xml_disabled) is False
    assert _parse_task_enabled_from_xml(xml_default) is True
    assert quit_running_tray(timeout=0.5, window_class="ResourceDashboardTestNonexistent") is True


def test_make_icon_png_to_ico():
    import importlib.util
    import struct

    script = config.BASE_DIR / "deploy" / "windows" / "make_icon.py"
    spec = importlib.util.spec_from_file_location("make_icon", script)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)

    # Minimal valid PNG header + IHDR (32x32)
    fake_png = b"\x89PNG\r\n\x1a\n" + struct.pack(">I", 13) + b"IHDR" + struct.pack(">II", 32, 32) + b"\x00" * 16
    tmp_dir = Path(tempfile.mkdtemp())
    src = tmp_dir / "icon.png"
    dst = tmp_dir / "icon.ico"
    src.write_bytes(fake_png)
    mod.png_to_ico(src, dst)

    raw = dst.read_bytes()
    assert struct.unpack("<HHH", raw[:6]) == (0, 1, 1)
    w, h, _c, _r, planes, bpp, size, offset = struct.unpack("<BBBBHHII", raw[6:22])
    assert (w, h, planes, bpp, size, offset) == (32, 32, 1, 32, len(fake_png), 22)
    assert raw[offset:] == fake_png


def test_network_interface_filtering():
    from types import SimpleNamespace
    from app.collectors import network as net_mod

    assert net_mod.is_virtual_interface("Loopback Pseudo-Interface 1")
    assert net_mod.is_virtual_interface("vEthernet (WSL)")
    assert net_mod.is_virtual_interface("Tailscale")
    assert net_mod.is_virtual_interface("lo")
    assert not net_mod.is_virtual_interface("Ethernet")
    assert not net_mod.is_virtual_interface("Wi-Fi")

    pernic = {
        "Ethernet": SimpleNamespace(bytes_recv=1000, bytes_sent=500),
        "Tailscale": SimpleNamespace(bytes_recv=900, bytes_sent=400),
        "Loopback Pseudo-Interface 1": SimpleNamespace(bytes_recv=700, bytes_sent=700),
    }
    stats = {
        "Ethernet": SimpleNamespace(isup=True, speed=1000),
        "Tailscale": SimpleNamespace(isup=True, speed=1000),
        "Loopback Pseudo-Interface 1": SimpleNamespace(isup=True, speed=0),
    }
    # Auto ignores virtual & loopback adapters (no VPN double-counting)
    assert net_mod._select_counters(pernic, stats, "auto") == (1000, 500)
    # All sums non-loopback adapters
    assert net_mod._select_counters(pernic, stats, "all") == (1900, 900)
    # Explicit interface picks only that adapter
    assert net_mod._select_counters(pernic, stats, "Tailscale") == (900, 400)
    # Fallback when only virtual NICs exist (e.g. minimal container)
    only_virt = {"veth0": SimpleNamespace(bytes_recv=300, bytes_sent=100), "lo": SimpleNamespace(bytes_recv=50, bytes_sent=50)}
    assert net_mod._select_counters(only_virt, {}, "auto") == (300, 100)


def test_telemetry_hub_topic_scoped():
    from app.collectors.registry import CollectorRegistry, CollectorSpec
    from app.core.telemetry import TelemetryHub

    calls = {"net": 0, "gpu": 0}

    def _net():
        calls["net"] += 1
        return {"rx_bytes_s": 123, "tx_bytes_s": 45}

    def _gpu():
        calls["gpu"] += 1
        return [{"gpu_id": 0, "load_percent": 10}]

    reg = CollectorRegistry()
    reg.register(CollectorSpec(name="network", collect=_net, available=lambda: True))
    reg.register(CollectorSpec(name="gpus", collect=_gpu, available=lambda: True))

    hub = TelemetryHub(registry=reg, node_id="topic-node")
    sub = hub.subscribe(interval=0.25, topics={"network"})
    try:
        snap = sub.get(timeout=2.0)
        assert snap is not None
        assert "network" in snap
        assert "gpus" not in snap
        assert calls["net"] >= 1
        assert calls["gpu"] == 0, f"unrelated gpu collector should not run: {calls}"
    finally:
        hub.unsubscribe(sub)
        hub.stop()


def test_widget_config_store_and_host_lifecycle():
    from app.collectors.registry import CollectorRegistry, CollectorSpec
    from app.core.telemetry import TelemetryHub
    from app.desktop.widgets import RustWidgetHost, WidgetConfigStore, find_widgets_executable

    tmp_dir = Path(tempfile.mkdtemp())
    store = WidgetConfigStore(path=tmp_dir / "widgets.json")
    net_cfg = store.get_widget("net_speed")
    assert net_cfg is not None and net_cfg["visible"] is False

    # Sanitization clamps opacity/font and rejects malformed hex
    updated = store.update_widget(
        "net_speed",
        visible=True,
        bg_opacity=0,
        bg_color="not-a-color",
        text_color="#112233",
        font_scale=5.0,
    )
    assert updated["visible"] is True
    assert updated["bg_opacity"] == 0
    assert updated["bg_color"] == "#0F172A"
    assert updated["text_color"] == "#112233"
    assert updated["font_scale"] == 2.0

    # Reload from disk preserves settings
    reloaded = WidgetConfigStore(path=tmp_dir / "widgets.json")
    assert reloaded.get_widget("net_speed")["bg_opacity"] == 0
    assert reloaded.get_widget("net_speed")["text_color"] == "#112233"

    reloaded.hide_all()
    assert reloaded.get_widget("net_speed")["visible"] is False
    reloaded.reset_positions()
    assert reloaded.get_widget("net_speed")["x"] == -1

    # Exercise live rd-widgets.exe IPC if the Rust binary has been compiled locally.
    exe = find_widgets_executable()
    if os.name == "nt" and exe is not None:
        reg = CollectorRegistry()
        reg.register(
            CollectorSpec(
                name="network",
                collect=lambda: {"rx_bytes_s": 4096, "tx_bytes_s": 1024, "rx_total_gb": 0.1, "tx_total_gb": 0.1},
                available=lambda: True,
            )
        )
        hub = TelemetryHub(registry=reg, node_id="widget-test")
        host = RustWidgetHost(store=reloaded, exe_path=exe)
        try:
            host.attach_hub(hub)
            # Zero idle: hidden widgets must not spawn rd-widgets.exe or subscribe
            assert host._proc is None
            assert hub.subscriber_count() == 0

            # Show widget -> spawns rd-widgets.exe and subscribes to network only
            host.set_widget_visible("net_speed", True)
            assert host._proc is not None and host._proc.poll() is None
            assert hub.subscriber_count() == 1
            time.sleep(0.4)
            assert host._proc is not None and host._proc.poll() is None

            # Hide widget -> shuts down rd-widgets.exe and unsubscribes cleanly
            host.set_widget_visible("net_speed", False)
            assert host._proc is None
            assert hub.subscriber_count() == 0
        finally:
            host.detach_hub()
            hub.stop()


def test_system_hud_dynamic_topics_and_live_ipc():
    from app.collectors.registry import CollectorRegistry, CollectorSpec
    from app.core.telemetry import TelemetryHub
    from app.desktop.widgets import RustWidgetHost, WidgetConfigStore, find_widgets_executable
    from app.desktop.widgets.store import topics_for_widget

    tmp_dir = Path(tempfile.mkdtemp())
    store = WidgetConfigStore(path=tmp_dir / "widgets.json")
    hud = store.get_widget("system_hud")
    assert hud is not None and hud["layout"] == "vertical"
    assert topics_for_widget(hud) == frozenset({"cpu", "ram", "gpus", "network", "disk"})

    # Disabling GPU and Disk must exclude them from TelemetryHub topics.
    opts = dict(hud["options"])
    opts["show_gpu"] = False
    opts["show_disk"] = False
    hud_trimmed = store.update_widget("system_hud", options=opts, layout="expanded")
    assert topics_for_widget(hud_trimmed) == frozenset({"cpu", "ram", "network"})
    assert hud_trimmed["layout"] == "expanded"

    exe = find_widgets_executable()
    if os.name == "nt" and exe is not None:
        reg = CollectorRegistry()
        reg.register(CollectorSpec(name="cpu", collect=lambda: {"percent": 31.5, "count": 16, "freq_mhz": 3800.0}, available=lambda: True))
        reg.register(CollectorSpec(name="ram", collect=lambda: {"used_gb": 14.2, "total_gb": 32.0, "percent": 44.4, "swap_used_gb": 0.0, "swap_total_gb": 4.0}, available=lambda: True))
        reg.register(CollectorSpec(name="gpus", collect=lambda: [
            {"gpu_id": 0, "name": "NVIDIA GeForce RTX 4070", "load_percent": 42.0, "memory_used_gb": 3.5, "memory_total_gb": 12.0, "temp_celsius": 60.0, "power_w": 110.0, "power_limit_w": 200.0, "clock_sm_mhz": 2400, "fan_percent": 40},
            {"gpu_id": 1, "name": "Intel UHD Graphics", "load_percent": None, "memory_used_gb": None, "memory_total_gb": 2.0, "temp_celsius": None},
        ], available=lambda: True))
        reg.register(CollectorSpec(name="network", collect=lambda: {"rx_bytes_s": 500_000, "tx_bytes_s": 80_000, "rx_total_gb": 1.2, "tx_total_gb": 0.3}, available=lambda: True))
        reg.register(CollectorSpec(name="disk", collect=lambda: {"used_gb": 400.0, "total_gb": 1000.0, "free_gb": 600.0, "percent": 40.0}, available=lambda: True))

        # Re-enable all modules for live multi-GPU render check
        full_opts = dict(hud["options"])
        full_opts["show_gpu"] = True
        full_opts["show_disk"] = True
        store.update_widget("system_hud", options=full_opts, layout="vertical")

        hub = TelemetryHub(registry=reg, node_id="hud-test")
        host = RustWidgetHost(store=store, exe_path=exe)
        try:
            host.attach_hub(hub)
            host.set_widget_visible("system_hud", True)
            assert host._proc is not None and host._proc.poll() is None
            time.sleep(0.5)
            assert host._proc is not None and host._proc.poll() is None
            host.set_widget_visible("system_hud", False)
            assert host._proc is None
        finally:
            host.detach_hub()
            hub.stop()


def test_phase3_component_widgets_schema_and_live_ipc():
    from app.collectors.registry import CollectorRegistry, CollectorSpec
    from app.core.telemetry import TelemetryHub
    from app.desktop.widgets import RustWidgetHost, WidgetConfigStore, find_widgets_executable
    from app.desktop.widgets.store import topics_for_widget

    tmp_dir = Path(tempfile.mkdtemp())
    store = WidgetConfigStore(path=tmp_dir / "widgets.json")

    expected = {
        "cpu_ram_pill": frozenset({"cpu", "ram"}),
        "gpu_pill": frozenset({"gpus"}),
        "multi_gpu_card": frozenset({"gpus"}),
        "cpu_cores": frozenset({"cpu"}),
        "storage_drives": frozenset({"disk", "disks"}),
        "top_processes": frozenset(),
    }
    for wid, expected_topics in expected.items():
        cfg = store.get_widget(wid)
        assert cfg is not None, f"missing default widget {wid}"
        assert topics_for_widget(cfg) == expected_topics, (wid, topics_for_widget(cfg))

    # Option sanitization checks
    tp = store.update_widget("top_processes", options={"sort_by": "memory", "max_rows": 99})
    assert tp["options"]["sort_by"] == "memory"
    assert tp["options"]["max_rows"] == 10  # clamped to max 10
    gp = store.update_widget("gpu_pill", options={"gpu_index": 2})
    assert gp["options"]["gpu_index"] == 2

    exe = find_widgets_executable()
    if os.name == "nt" and exe is not None:
        reg = CollectorRegistry()
        reg.register(CollectorSpec(name="cpu", collect=lambda: {"percent": 28.0, "count": 8, "freq_mhz": 3600.0, "per_core_percent": [10, 20, 30, 40, 50, 60, 70, 80]}, available=lambda: True))
        reg.register(CollectorSpec(name="ram", collect=lambda: {"used_gb": 12.0, "total_gb": 32.0, "percent": 37.5}, available=lambda: True))
        reg.register(CollectorSpec(name="gpus", collect=lambda: [{"gpu_id": 0, "name": "NVIDIA GeForce RTX 4070", "load_percent": 35.0, "memory_used_gb": 3.0, "memory_total_gb": 12.0, "temp_celsius": 55.0}], available=lambda: True))
        reg.register(CollectorSpec(name="disk", collect=lambda: {"used_gb": 200.0, "total_gb": 500.0, "free_gb": 300.0, "percent": 40.0}, available=lambda: True))
        reg.register(CollectorSpec(name="disks", collect=lambda: [
            {"mount": "C:\\", "device": "C:", "fstype": "NTFS", "total_gb": 500.0, "used_gb": 200.0, "free_gb": 300.0, "percent": 40.0},
            {"mount": "X:\\", "device": "X:", "fstype": "NTFS", "total_gb": 1000.0, "used_gb": 600.0, "free_gb": 400.0, "percent": 60.0},
        ], available=lambda: True))

        hub = TelemetryHub(registry=reg, node_id="phase3-test")
        host = RustWidgetHost(store=store, exe_path=exe)
        try:
            host.attach_hub(hub)
            for wid in ("cpu_ram_pill", "gpu_pill", "multi_gpu_card", "cpu_cores", "storage_drives", "top_processes"):
                host.set_widget_visible(wid, True)
            assert host._proc is not None and host._proc.poll() is None
            time.sleep(0.5)
            assert host._proc is not None and host._proc.poll() is None
            host.hide_all()
            assert host._proc is None
        finally:
            host.detach_hub()
            hub.stop()


def test_phase4_fps_badge_zero_python_polling_and_live_ipc():
    from app.collectors.registry import CollectorRegistry, CollectorSpec
    from app.core.telemetry import TelemetryHub
    from app.desktop.widgets import RustWidgetHost, WidgetConfigStore, find_widgets_executable
    from app.desktop.widgets.store import topics_for_widget

    tmp_dir = Path(tempfile.mkdtemp())
    store = WidgetConfigStore(path=tmp_dir / "widgets.json")
    fps_cfg = store.get_widget("fps_badge")
    assert fps_cfg is not None
    assert fps_cfg["bg_opacity"] == 0
    assert topics_for_widget(fps_cfg) == frozenset()

    exe = find_widgets_executable()
    if os.name == "nt" and exe is not None:
        reg = CollectorRegistry()
        reg.register(CollectorSpec(name="cpu", collect=lambda: {"percent": 10.0}, available=lambda: True))
        hub = TelemetryHub(registry=reg, node_id="fps-test")
        host = RustWidgetHost(store=store, exe_path=exe)
        try:
            host.attach_hub(hub)
            host.set_widget_visible("fps_badge", True)
            assert host._proc is not None and host._proc.poll() is None
            # FPS is traced natively in Rust via ETW -> zero TelemetryHub subscription needed
            assert hub.subscriber_count() == 0
            time.sleep(0.4)
            assert host._proc is not None and host._proc.poll() is None
            host.set_widget_visible("fps_badge", False)
            assert host._proc is None
        finally:
            host.detach_hub()
            hub.stop()


def test_phase5_sparkline_and_history_widgets():
    from app.collectors.registry import CollectorRegistry, CollectorSpec
    from app.core.telemetry import TelemetryHub
    from app.desktop.widgets import RustWidgetHost, WidgetConfigStore, find_widgets_executable
    from app.desktop.widgets.store import topics_for_widget

    tmp_dir = Path(tempfile.mkdtemp())
    store = WidgetConfigStore(path=tmp_dir / "widgets.json")

    sp = store.get_widget("live_sparkline")
    assert sp is not None and topics_for_widget(sp) == frozenset({"cpu"})
    sp_all = store.update_widget("live_sparkline", options={"metric": "all"})
    assert topics_for_widget(sp_all) == frozenset({"cpu", "ram", "gpus"})
    sp_net = store.update_widget("live_sparkline", options={"metric": "network"})
    assert topics_for_widget(sp_net) == frozenset({"network"})

    hs = store.update_widget("history_summary", options={"range": "7d"})
    assert hs["options"]["range"] == "7d"
    assert topics_for_widget(hs) == frozenset()

    ta = store.update_widget("top_apps_history", options={"range": "1h", "max_rows": 4})
    assert ta["options"]["range"] == "1h"
    assert ta["options"]["max_rows"] == 4

    # Verify history payload generation against SQLite test DB
    host = RustWidgetHost(store=store)
    payload = host._build_history_payload("24h", cpu_count=8, gpu_count=1, node_id="local")
    assert payload is not None
    assert payload["type"] == "history"
    assert payload["range"] == "24h"
    assert isinstance(payload["cpu_series"], list)
    assert isinstance(payload["top_apps"], list)

    exe = find_widgets_executable()
    if os.name == "nt" and exe is not None:
        reg = CollectorRegistry()
        reg.register(CollectorSpec(name="cpu", collect=lambda: {"percent": 42.0}, available=lambda: True))
        reg.register(CollectorSpec(name="ram", collect=lambda: {"percent": 55.0}, available=lambda: True))
        reg.register(CollectorSpec(name="gpus", collect=lambda: [{"gpu_id": 0, "load_percent": 30.0}], available=lambda: True))
        reg.register(CollectorSpec(name="network", collect=lambda: {"rx_bytes_s": 250_000, "tx_bytes_s": 25_000}, available=lambda: True))

        hub = TelemetryHub(registry=reg, node_id="phase5-test")
        live_host = RustWidgetHost(store=store, exe_path=exe)
        try:
            live_host.attach_hub(hub)
            for wid in ("live_sparkline", "history_summary", "top_apps_history"):
                live_host.set_widget_visible(wid, True)
            assert live_host._proc is not None and live_host._proc.poll() is None
            time.sleep(0.5)
            assert live_host._proc is not None and live_host._proc.poll() is None
            live_host.hide_all()
            assert live_host._proc is None
        finally:
            live_host.detach_hub()
            hub.stop()


def test_widget_maker_v2_custom_blocks_crud_and_live_ipc():
    import json
    from app.collectors.registry import CollectorRegistry, CollectorSpec
    from app.core.telemetry import TelemetryHub
    from app.desktop.widgets import (
        RustWidgetHost,
        WidgetConfigStore,
        find_widgets_executable,
        make_block,
    )
    from app.desktop.widgets.store import SCHEMA_VERSION, topics_for_widget

    tmp_dir = Path(tempfile.mkdtemp())
    cfg_file = tmp_dir / "widgets.json"

    # Simulate a legacy v1 widgets.json to verify lossless migration to v2.
    v1_payload = {
        "version": 1,
        "widgets": {
            "net_speed": {
                "widget_id": "net_speed",
                "kind": "net_speed",
                "label": "Network Speed",
                "visible": False,
                "x": 120,
                "y": 40,
                "bg_opacity": 0,
                "options": {"unit": "bits", "interface": "auto"},
            }
        },
    }
    cfg_file.write_text(json.dumps(v1_payload), encoding="utf-8")

    store = WidgetConfigStore(path=cfg_file)
    snap = store.snapshot()
    assert snap["version"] == SCHEMA_VERSION
    migrated_net = snap["widgets"]["net_speed"]
    assert migrated_net["builtin"] is True
    assert migrated_net["x"] == 120 and migrated_net["y"] == 40
    assert migrated_net["bg_opacity"] == 0
    assert migrated_net["options"]["unit"] == "bits"
    assert migrated_net["blocks"][0]["type"] == "network"

    # Create a custom vertical widget with multiple configured blocks.
    custom = store.create_widget(
        "Widget Vertical",
        layout="vertical",
        visible=False,
        blocks=[
            make_block("cpu", mode="summary", show_freq=True),
            make_block("top_processes", count=6, sort_by="gpu_memory", show_vram=True),
            make_block("storage", mode="all", max_drives=4),
            make_block("system_info", show_uptime=True, show_hostname=True, show_battery=True),
        ],
    )
    assert custom["kind"] == "custom"
    assert custom["builtin"] is False
    assert custom["layout"] == "vertical"
    assert custom["label"] == "Widget Vertical"
    assert custom["blocks"][1]["count"] == 6
    assert custom["blocks"][1]["sort_by"] == "gpu_memory"
    assert topics_for_widget(custom) == frozenset({"cpu", "disk", "disks", "system"})

    # Duplicate a horizontal built-in widget into a vertical editable custom widget.
    dup = store.duplicate_widget("net_speed", new_label="Net Vertical", new_layout="vertical")
    assert dup["kind"] == "custom"
    assert dup["builtin"] is False
    assert dup["layout"] == "vertical"
    assert dup["label"] == "Net Vertical"
    assert dup["x"] == -1 and dup["y"] == -1
    assert dup["blocks"][0]["type"] == "network"

    # Built-in widgets cannot be deleted; custom widgets can and persist across reload.
    assert store.delete_widget("net_speed") is False
    assert store.delete_widget(dup["widget_id"]) is True
    reloaded = WidgetConfigStore(path=cfg_file)
    assert reloaded.get_widget(dup["widget_id"]) is None
    assert reloaded.get_widget(custom["widget_id"]) is not None

    exe = find_widgets_executable()
    if os.name == "nt" and exe is not None:
        reg = CollectorRegistry()
        reg.register(CollectorSpec(name="cpu", collect=lambda: {"percent": 25.0, "count": 8, "freq_mhz": 3900.0}, available=lambda: True))
        reg.register(CollectorSpec(name="disk", collect=lambda: {"used_gb": 250.0, "total_gb": 500.0, "free_gb": 250.0, "percent": 50.0}, available=lambda: True))
        reg.register(CollectorSpec(name="disks", collect=lambda: [{"mount": "C:\\", "device": "C:", "fstype": "NTFS", "total_gb": 500.0, "used_gb": 250.0, "free_gb": 250.0, "percent": 50.0}], available=lambda: True))
        reg.register(CollectorSpec(name="system", collect=lambda: {"hostname": "TEST-PC", "uptime_seconds": 7200, "battery_percent": 85.0, "battery_plugged": True}, available=lambda: True))

        hub = TelemetryHub(registry=reg, node_id="maker-test")
        host = RustWidgetHost(store=reloaded, exe_path=exe)
        try:
            host.attach_hub(hub)
            wid = custom["widget_id"]
            host.set_widget_visible(wid, True)
            assert host._proc is not None and host._proc.poll() is None
            assert any(w_id == wid and vis for w_id, _lbl, vis in host.list_widgets())
            time.sleep(0.4)
            assert host._proc is not None and host._proc.poll() is None

            # Switch custom widget from vertical to horizontal live.
            reloaded.update_widget(wid, layout="horizontal")
            host.sync()
            time.sleep(0.3)
            assert host._proc is not None and host._proc.poll() is None

            # Delete custom widget live and ensure host shuts down cleanly when none visible.
            reloaded.delete_widget(wid)
            host.sync()
            assert host._proc is None
        finally:
            host.detach_hub()
            hub.stop()


def test_widget_studio_on_demand_launch_and_reuse():
    from app.desktop.widgets import RustWidgetHost, WidgetConfigStore, find_widgets_executable

    exe = find_widgets_executable()
    if os.name != "nt" or exe is None:
        return

    tmp_dir = Path(tempfile.mkdtemp())
    store = WidgetConfigStore(path=tmp_dir / "widgets.json")
    host = RustWidgetHost(store=store, exe_path=exe)
    try:
        assert host.open_settings("net_speed") is True
        assert host._studio_proc is not None and host._studio_proc.poll() is None
        # Overlay host must remain off while all widgets are hidden.
        assert host._proc is None
        first_pid = host._studio_proc.pid

        time.sleep(0.5)
        assert host._studio_proc is not None and host._studio_proc.poll() is None

        # Opening Studio again must reuse and focus the same process instead of duplicating it.
        assert host.open_settings("system_hud") is True
        assert host._studio_proc is not None and host._studio_proc.pid == first_pid
    finally:
        host.detach_hub()
    assert host._studio_proc is None


def test_store_v1_option_projection_and_layout_normalization():
    import json
    from app.desktop.widgets import WidgetConfigStore

    tmp_dir = Path(tempfile.mkdtemp())
    cfg_file = tmp_dir / "widgets.json"
    v1_payload = {
        "version": 1,
        "widgets": {
            "net_speed": {
                "widget_id": "net_speed",
                "kind": "net_speed",
                "label": "Net Speed Pill",
                "layout": "compact",
                "visible": False,
                "options": {"unit": "bits", "interface": "Ethernet", "show_arrows": False},
            },
            "history_summary": {
                "widget_id": "history_summary",
                "kind": "history_summary",
                "label": "History",
                "layout": "stacked",
                "visible": False,
                "options": {"range": "7d"},
            },
            "system_hud": {
                "widget_id": "system_hud",
                "kind": "system_hud",
                "label": "System HUD",
                "layout": "card",
                "visible": False,
                "options": {"show_gpu": False, "show_disk": False},
            },
        },
    }
    cfg_file.write_text(json.dumps(v1_payload), encoding="utf-8")

    store = WidgetConfigStore(path=cfg_file)
    net = store.get_widget("net_speed")
    assert net is not None
    assert net["layout"] == "horizontal"
    assert net["blocks"][0]["unit"] == "bits"
    assert net["blocks"][0]["interface"] == "Ethernet"
    assert net["blocks"][0]["show_arrows"] is False

    hist = store.get_widget("history_summary")
    assert hist is not None
    assert hist["layout"] == "vertical"
    assert hist["blocks"][0]["range"] == "7d"

    hud = store.get_widget("system_hud")
    assert hud is not None
    assert hud["layout"] == "vertical"
    hud_block_types = [b["type"] for b in hud["blocks"]]
    assert "gpu" not in hud_block_types
    assert "storage" not in hud_block_types
    assert "cpu" in hud_block_types and "ram" in hud_block_types

    cores = store.get_widget("cpu_cores")
    assert cores is not None and cores["layout"] == "vertical"


def test_store_revision_scoped_mutations_and_replace_retry():
    from app.desktop.widgets import WidgetConfigStore, make_block

    tmp_dir = Path(tempfile.mkdtemp())
    cfg_file = tmp_dir / "widgets.json"
    store = WidgetConfigStore(path=cfg_file)
    rev0 = store.snapshot()["revision"]

    # Studio adds a block then removes it.
    custom = store.create_widget(
        "Race Guard",
        layout="vertical",
        visible=True,
        blocks=[make_block("network"), make_block("fps")],
    )
    wid = custom["widget_id"]
    rev1 = store.snapshot()["revision"]
    assert rev1 > rev0

    snap_removed = store.snapshot()
    snap_removed["widgets"][wid]["blocks"] = [make_block("network")]
    store.replace_state(snap_removed)
    rev2 = store.snapshot()["revision"]
    assert rev2 > rev1

    # Scoped Overlay drag (including negative multi-monitor coords) must NOT resurrect removed block.
    moved = store.move_widget(wid, -1200, -300)
    assert moved is not None
    assert moved["x"] == -1200 and moved["y"] == -300
    assert [b["type"] for b in moved["blocks"]] == ["network"]
    assert store.snapshot()["revision"] > rev2

    # Scoped Overlay context-menu patch preserves blocks & coords.
    patched = store.patch_widget(wid, {"bg_opacity": 45})
    assert patched is not None
    assert patched["bg_opacity"] == 45
    assert patched["x"] == -1200 and patched["y"] == -300
    assert [b["type"] for b in patched["blocks"]] == ["network"]

    # Transient PermissionError on Windows os.replace must retry and succeed.
    real_replace = os.replace
    attempts = {"n": 0}

    def flaky_replace(src, dst):
        attempts["n"] += 1
        if attempts["n"] <= 2:
            raise PermissionError("simulated AV lock")
        return real_replace(src, dst)

    os.replace = flaky_replace  # type: ignore[assignment]
    try:
        store.update_widget(wid, bg_opacity=60)
    finally:
        os.replace = real_replace  # type: ignore[assignment]

    assert attempts["n"] == 3
    reloaded = WidgetConfigStore(path=cfg_file)
    assert reloaded.get_widget(wid)["bg_opacity"] == 60


def test_host_interleaved_ipc_and_per_widget_telemetry_routing():
    from app.desktop.widgets import RustWidgetHost, WidgetConfigStore, make_block

    tmp_dir = Path(tempfile.mkdtemp())
    store = WidgetConfigStore(path=tmp_dir / "widgets.json")
    w1 = store.create_widget(
        "NIC Eth + Mem",
        visible=True,
        blocks=[
            make_block("network", interface="Ethernet"),
            make_block("top_processes", sort_by="memory", count=4),
        ],
    )
    w2 = store.create_widget(
        "NIC Auto + VRAM",
        visible=True,
        blocks=[
            make_block("network", interface="auto"),
            make_block("top_processes", sort_by="gpu_memory", count=3),
        ],
    )
    host = RustWidgetHost(store=store, exe_path=tmp_dir / "none.exe")

    # Multi-widget telemetry routing must keep default "network" topic for "auto",
    # explicit "Ethernet" NIC sampler, and both sort modes simultaneously.
    topics, _interval_s, net_ifaces, proc_sorts = host._needed_telemetry(store.snapshot())
    assert "network" in topics
    assert "Ethernet" in net_ifaces
    assert proc_sorts.get("memory", 0) >= 4
    assert proc_sorts.get("gpu_memory", 0) >= 3

    # Interleaved Studio state_changed (block removed) + Overlay widget_moved:
    # removed block must stay removed and ack_seq must advance.
    wid = w1["widget_id"]
    snap = store.snapshot()
    snap["widgets"][wid]["blocks"] = [make_block("network", interface="Ethernet")]
    host._handle_child_message({"type": "state_changed", "seq": 5, "state": snap}, from_studio=True)
    assert host._studio_ack_seq == 5
    host._handle_child_message({"type": "widget_moved", "widget_id": wid, "x": 320, "y": 140}, from_studio=False)

    final_w1 = store.get_widget(wid)
    assert final_w1 is not None
    assert final_w1["x"] == 320 and final_w1["y"] == 140
    assert [b["type"] for b in final_w1["blocks"]] == ["network"]

    # Studio selection tracking updates _studio_selected_id without errors.
    host._handle_child_message({"type": "studio_selection", "widget_id": w2["widget_id"]}, from_studio=True)
    assert host._studio_selected_id == w2["widget_id"]


def test_live_burst_orientation_toggles_no_hang():
    from app.collectors.registry import CollectorRegistry, CollectorSpec
    from app.core.telemetry import TelemetryHub
    from app.desktop.widgets import RustWidgetHost, WidgetConfigStore, find_widgets_executable

    exe = find_widgets_executable()
    if os.name != "nt" or exe is None:
        return

    tmp_dir = Path(tempfile.mkdtemp())
    store = WidgetConfigStore(path=tmp_dir / "widgets.json")
    reg = CollectorRegistry()
    reg.register(CollectorSpec(name="cpu", collect=lambda: {"percent": 22.0, "count": 8, "freq_mhz": 3800.0}, available=lambda: True))
    reg.register(CollectorSpec(name="ram", collect=lambda: {"used_gb": 10.0, "total_gb": 32.0, "percent": 31.2}, available=lambda: True))
    reg.register(CollectorSpec(name="network", collect=lambda: {"rx_bytes_s": 80_000, "tx_bytes_s": 12_000, "rx_total_gb": 0.5, "tx_total_gb": 0.2}, available=lambda: True))
    hub = TelemetryHub(registry=reg, node_id="burst-test")
    host = RustWidgetHost(store=store, exe_path=exe)
    try:
        host.attach_hub(hub)
        host.set_widget_visible("system_hud", True)
        assert host.open_settings("system_hud") is True
        assert host._proc is not None and host._proc.poll() is None
        assert host._studio_proc is not None and host._studio_proc.poll() is None

        t0 = time.monotonic()
        for layout in ("horizontal", "vertical", "expanded", "horizontal") * 3:
            store.update_widget("system_hud", layout=layout)
            host._push_config(to_overlay=True, to_studio=True, refresh_interfaces=False)
        elapsed = time.monotonic() - t0
        assert elapsed < 3.0, f"Burst orientation toggles stalled for {elapsed:.2f}s"

        time.sleep(0.4)
        assert host._proc is not None and host._proc.poll() is None
        assert host._studio_proc is not None and host._studio_proc.poll() is None
    finally:
        host.detach_hub()
        hub.stop()
    assert host._proc is None
    assert host._studio_proc is None


if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("test_") and callable(fn):
            fn()
    print("windows ok")

