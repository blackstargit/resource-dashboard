"""
app/desktop/tray.py
===================
Zero-dependency Windows system tray launcher for Resource Dashboard.

Runs uvicorn in a background thread (via `ServerController` with the `"desktop"`
profile) while hosting a native Win32 notification icon (`Shell_NotifyIconW`) with:
  - Double-click / menu: Open Dashboard in default browser
  - Live server status indicator
  - Optional checkable DesktopWidget toggles backed by `WidgetManager`
  - Restart Server (graceful stop + start, detaching/re-attaching widgets)
  - Open Log File
  - Quit (graceful shutdown of widgets, SSE streams, history sampler, and tray icon)
  - Automatic icon recovery if explorer.exe restarts (TaskbarCreated)
  - Single-instance mutex per port (re-launching opens the existing dashboard)
"""
from __future__ import annotations

import ctypes
import os
from pathlib import Path
import threading
import time
import webbrowser

from app.core.config import APP_DIR, APP_VERSION, DEFAULT_LOG_FILE, LOG_FILE, PORT
from app.core.logging import get_log_file, get_logger, setup_logging
from app.desktop.server import ServerController, dashboard_url
from app.desktop.startup import is_startup_enabled, set_startup_enabled
from app.desktop.widgets import DesktopWidget, RustWidgetHost, WidgetManager

logger = get_logger("desktop.tray")

# ── Win32 constants ───────────────────────────────────────────────────────────
WM_DESTROY = 0x0002
WM_CLOSE = 0x0010
WM_QUERYENDSESSION = 0x0011
WM_ENDSESSION = 0x0016
WM_COMMAND = 0x0111
WM_USER = 0x0400
WM_TRAY = WM_USER + 20
WM_LBUTTONDBLCLK = 0x0203
WM_RBUTTONUP = 0x0205
WM_CONTEXTMENU = 0x007B

NIM_ADD = 0x00000000
NIM_MODIFY = 0x00000001
NIM_DELETE = 0x00000002
NIF_MESSAGE = 0x00000001
NIF_ICON = 0x00000002
NIF_TIP = 0x00000004

MF_STRING = 0x00000000
MF_GRAYED = 0x00000001
MF_CHECKED = 0x00000008
MF_POPUP = 0x00000010
MF_SEPARATOR = 0x00000800
TPM_RIGHTBUTTON = 0x0002
TPM_NONOTIFY = 0x0080
TPM_RETURNCMD = 0x0100

IDI_APPLICATION = 32512
ERROR_ALREADY_EXISTS = 183
SYNCHRONIZE = 0x00100000
WAIT_OBJECT_0 = 0x00000000

TRAY_WINDOW_CLASS = "ResourceDashboardTrayWindow"
TRAY_QUIT_MESSAGE = "ResourceDashboardTrayQuit"
MSGFLT_ALLOW = 1

ID_OPEN = 1001
ID_STATUS = 1002
ID_RESTART = 1003
ID_LOG = 1004
ID_QUIT = 1005
ID_STARTUP = 1006
ID_WIDGET_SETTINGS = 1007
ID_WIDGET_HIDE_ALL = 1008
ID_WIDGET_RESET_POS = 1009
ID_WIDGET_BASE = 2000

LRESULT = ctypes.c_ssize_t
WPARAM = ctypes.c_size_t
LPARAM = ctypes.c_ssize_t

if os.name == "nt":
    from ctypes import wintypes

    WNDPROC = ctypes.WINFUNCTYPE(LRESULT, wintypes.HWND, wintypes.UINT, WPARAM, LPARAM)

    class _WNDCLASSW(ctypes.Structure):
        _fields_ = [
            ("style", wintypes.UINT),
            ("lpfnWndProc", WNDPROC),
            ("cbClsExtra", ctypes.c_int),
            ("cbWndExtra", ctypes.c_int),
            ("hInstance", wintypes.HINSTANCE),
            ("hIcon", wintypes.HICON),
            ("hCursor", wintypes.HANDLE),
            ("hbrBackground", wintypes.HANDLE),
            ("lpszMenuName", wintypes.LPCWSTR),
            ("lpszClassName", wintypes.LPCWSTR),
        ]

    class _NOTIFYICONDATAW(ctypes.Structure):
        _fields_ = [
            ("cbSize", wintypes.DWORD),
            ("hWnd", wintypes.HWND),
            ("uID", wintypes.UINT),
            ("uFlags", wintypes.UINT),
            ("uCallbackMessage", wintypes.UINT),
            ("hIcon", wintypes.HICON),
            ("szTip", wintypes.WCHAR * 128),
        ]


def _setup_win32_types():
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    shell32 = ctypes.WinDLL("shell32", use_last_error=True)
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)

    kernel32.GetModuleHandleW.argtypes = [wintypes.LPCWSTR]
    kernel32.GetModuleHandleW.restype = wintypes.HMODULE
    kernel32.CreateMutexW.argtypes = [ctypes.c_void_p, wintypes.BOOL, wintypes.LPCWSTR]
    kernel32.CreateMutexW.restype = wintypes.HANDLE
    kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel32.CloseHandle.restype = wintypes.BOOL
    kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    kernel32.WaitForSingleObject.restype = wintypes.DWORD

    user32.RegisterClassW.argtypes = [ctypes.POINTER(_WNDCLASSW)]
    user32.RegisterClassW.restype = wintypes.ATOM
    user32.UnregisterClassW.argtypes = [wintypes.LPCWSTR, wintypes.HINSTANCE]
    user32.UnregisterClassW.restype = wintypes.BOOL
    user32.FindWindowExW.argtypes = [wintypes.HWND, wintypes.HWND, wintypes.LPCWSTR, wintypes.LPCWSTR]
    user32.FindWindowExW.restype = wintypes.HWND
    user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
    user32.GetWindowThreadProcessId.restype = wintypes.DWORD
    user32.RegisterWindowMessageW.argtypes = [wintypes.LPCWSTR]
    user32.RegisterWindowMessageW.restype = wintypes.UINT
    user32.CreateWindowExW.argtypes = [
        wintypes.DWORD, wintypes.LPCWSTR, wintypes.LPCWSTR, wintypes.DWORD,
        ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int,
        wintypes.HWND, wintypes.HMENU, wintypes.HINSTANCE, ctypes.c_void_p,
    ]
    user32.CreateWindowExW.restype = wintypes.HWND
    user32.DefWindowProcW.argtypes = [wintypes.HWND, wintypes.UINT, WPARAM, LPARAM]
    user32.DefWindowProcW.restype = LRESULT
    user32.DestroyWindow.argtypes = [wintypes.HWND]
    user32.DestroyWindow.restype = wintypes.BOOL
    user32.PostQuitMessage.argtypes = [ctypes.c_int]
    user32.GetMessageW.argtypes = [ctypes.POINTER(wintypes.MSG), wintypes.HWND, wintypes.UINT, wintypes.UINT]
    user32.GetMessageW.restype = wintypes.BOOL
    user32.TranslateMessage.argtypes = [ctypes.POINTER(wintypes.MSG)]
    user32.DispatchMessageW.argtypes = [ctypes.POINTER(wintypes.MSG)]
    user32.DispatchMessageW.restype = LRESULT

    user32.CreateIconFromResourceEx.argtypes = [
        ctypes.c_char_p, wintypes.DWORD, wintypes.BOOL, wintypes.DWORD,
        ctypes.c_int, ctypes.c_int, wintypes.UINT,
    ]
    user32.CreateIconFromResourceEx.restype = wintypes.HICON
    user32.LoadIconW.argtypes = [wintypes.HINSTANCE, ctypes.c_void_p]
    user32.LoadIconW.restype = wintypes.HICON
    user32.DestroyIcon.argtypes = [wintypes.HICON]
    user32.DestroyIcon.restype = wintypes.BOOL

    user32.CreatePopupMenu.restype = wintypes.HMENU
    user32.AppendMenuW.argtypes = [wintypes.HMENU, wintypes.UINT, ctypes.c_size_t, wintypes.LPCWSTR]
    user32.AppendMenuW.restype = wintypes.BOOL
    user32.SetMenuDefaultItem.argtypes = [wintypes.HMENU, wintypes.UINT, wintypes.UINT]
    user32.SetMenuDefaultItem.restype = wintypes.BOOL
    user32.GetCursorPos.argtypes = [ctypes.POINTER(wintypes.POINT)]
    user32.GetCursorPos.restype = wintypes.BOOL
    user32.SetForegroundWindow.argtypes = [wintypes.HWND]
    user32.SetForegroundWindow.restype = wintypes.BOOL
    user32.TrackPopupMenu.argtypes = [
        wintypes.HMENU, wintypes.UINT, ctypes.c_int, ctypes.c_int,
        ctypes.c_int, wintypes.HWND, ctypes.c_void_p,
    ]
    user32.TrackPopupMenu.restype = wintypes.INT
    user32.DestroyMenu.argtypes = [wintypes.HMENU]
    user32.DestroyMenu.restype = wintypes.BOOL
    user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, WPARAM, LPARAM]
    user32.PostMessageW.restype = wintypes.BOOL
    if hasattr(user32, "ChangeWindowMessageFilterEx"):
        user32.ChangeWindowMessageFilterEx.argtypes = [
            wintypes.HWND, wintypes.UINT, wintypes.DWORD, ctypes.c_void_p,
        ]
        user32.ChangeWindowMessageFilterEx.restype = wintypes.BOOL

    shell32.Shell_NotifyIconW.argtypes = [wintypes.DWORD, ctypes.POINTER(_NOTIFYICONDATAW)]
    shell32.Shell_NotifyIconW.restype = wintypes.BOOL

    return user32, shell32, kernel32


def load_tray_icon(user32) -> tuple[int, bool]:
    """Load tray HICON from frontend favicon.png, falling back to default app icon."""
    candidates = [
        APP_DIR / "frontend" / "dist" / "favicon.png",
        APP_DIR / "frontend" / "public" / "favicon.png",
    ]
    for path in candidates:
        if path.is_file():
            try:
                data = path.read_bytes()
                hicon = user32.CreateIconFromResourceEx(
                    data, len(data), True, 0x00030000, 32, 32, 0
                )
                if hicon:
                    return hicon, True
            except OSError:
                pass
    return user32.LoadIconW(None, ctypes.c_void_p(IDI_APPLICATION)), False


def quit_running_tray(
    timeout: float = 8.0,
    window_class: str = TRAY_WINDOW_CLASS,
) -> bool:
    """
    Ask any running Resource Dashboard tray window to exit cleanly via WM_CLOSE
    and wait up to `timeout` seconds for the owning process(es) to terminate.

    Returns True when no running tray instance remains, False if any timed out.
    """
    if os.name != "nt":
        return True

    user32, _shell32, kernel32 = _setup_win32_types()
    hwnds: list[int] = []
    after = None
    while True:
        hwnd = user32.FindWindowExW(None, after, window_class, None)
        if not hwnd:
            break
        hwnds.append(hwnd)
        after = hwnd

    if not hwnds:
        return True

    quit_msg = user32.RegisterWindowMessageW(TRAY_QUIT_MESSAGE)
    handles: list[int] = []
    seen_pids: set[int] = set()
    for hwnd in hwnds:
        pid = wintypes.DWORD(0)
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
        if pid.value and pid.value != os.getpid() and pid.value not in seen_pids:
            seen_pids.add(pid.value)
            handle = kernel32.OpenProcess(SYNCHRONIZE, False, pid.value)
            if handle:
                handles.append(handle)
        if quit_msg:
            user32.PostMessageW(hwnd, quit_msg, 0, 0)
        user32.PostMessageW(hwnd, WM_CLOSE, 0, 0)

    deadline = time.monotonic() + max(0.5, timeout)
    all_exited = True
    try:
        for handle in handles:
            remaining_ms = max(0, int((deadline - time.monotonic()) * 1000))
            res = kernel32.WaitForSingleObject(handle, remaining_ms)
            if res != WAIT_OBJECT_0:
                all_exited = False
    finally:
        for handle in handles:
            kernel32.CloseHandle(handle)

    if not handles:
        while time.monotonic() < deadline:
            if not user32.FindWindowExW(None, None, window_class, None):
                return True
            time.sleep(0.1)
        return not bool(user32.FindWindowExW(None, None, window_class, None))

    return all_exited


def run_tray(
    open_browser: bool = False,
    widgets: list[DesktopWidget] | None = None,
) -> int:
    """Start the Windows system tray icon and embedded dashboard server."""
    if os.name != "nt":
        raise SystemExit("tray.py is only supported on Windows. Use `python main.py` on Linux/macOS.")

    setup_logging(log_file=LOG_FILE or DEFAULT_LOG_FILE)
    user32, shell32, kernel32 = _setup_win32_types()

    # Single-instance guard per port (using WinDLL use_last_error=True).
    mutex_name = f"Local\\ResourceDashboardTray_{PORT}"
    ctypes.set_last_error(0)
    mutex = kernel32.CreateMutexW(None, False, mutex_name)
    if ctypes.get_last_error() == ERROR_ALREADY_EXISTS:
        logger.info("Resource Dashboard tray already running on port %d; opening browser.", PORT)
        webbrowser.open(dashboard_url())
        if mutex:
            kernel32.CloseHandle(mutex)
        return 0

    widget_manager = WidgetManager()
    widget_host: RustWidgetHost | None = None
    if widgets is None:
        widget_host = RustWidgetHost(on_open_dashboard=lambda: webbrowser.open(dashboard_url()))
    else:
        for widget in widgets:
            widget_manager.register(widget)

    def _on_hub_ready(hub) -> None:
        if widget_host is not None:
            widget_host.attach_hub(hub)
        widget_manager.attach_hub(hub)

    def _on_stopping() -> None:
        if widget_host is not None:
            widget_host.detach_hub()
        widget_manager.detach_hub()

    controller = ServerController(
        profile="desktop",
        on_hub_ready=_on_hub_ready,
        on_stopping=_on_stopping,
    )
    hicon, owns_icon = load_tray_icon(user32)
    taskbar_created_msg = user32.RegisterWindowMessageW("TaskbarCreated")
    quit_msg = user32.RegisterWindowMessageW(TRAY_QUIT_MESSAGE)
    hwnd_box: list[int] = []
    startup_checked_box: list[bool] = [False]
    menu_open_box: list[bool] = [False]

    def _refresh_startup_async() -> None:
        def _worker() -> None:
            try:
                startup_checked_box[0] = is_startup_enabled()
            except Exception:
                logger.debug("Background startup status check failed", exc_info=True)
        threading.Thread(target=_worker, name="tray-startup-check", daemon=True).start()

    def _toggle_startup_async(target_enabled: bool) -> None:
        startup_checked_box[0] = target_enabled

        def _worker() -> None:
            try:
                ok = set_startup_enabled(target_enabled, allow_elevate=True)
                if not ok:
                    logger.warning(
                        "Unable to %s Start with Windows (administrator privilege may be required).",
                        "enable" if target_enabled else "disable",
                    )
                startup_checked_box[0] = is_startup_enabled()
            except Exception:
                logger.exception("Failed toggling Start with Windows")
        threading.Thread(target=_worker, name="tray-startup-toggle", daemon=True).start()

    def _add_icon(hwnd: int) -> None:
        nid = _NOTIFYICONDATAW()
        nid.cbSize = ctypes.sizeof(_NOTIFYICONDATAW)
        nid.hWnd = hwnd
        nid.uID = 1
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP
        nid.uCallbackMessage = WM_TRAY
        nid.hIcon = hicon
        nid.szTip = f"Resource Dashboard ({dashboard_url()})"[:127]
        shell32.Shell_NotifyIconW(NIM_ADD, ctypes.byref(nid))

    def _remove_icon(hwnd: int) -> None:
        nid = _NOTIFYICONDATAW()
        nid.cbSize = ctypes.sizeof(_NOTIFYICONDATAW)
        nid.hWnd = hwnd
        nid.uID = 1
        shell32.Shell_NotifyIconW(NIM_DELETE, ctypes.byref(nid))

    def _show_menu(hwnd: int) -> None:
        if menu_open_box[0]:
            return
        menu_open_box[0] = True
        menu = user32.CreatePopupMenu()
        if not menu:
            menu_open_box[0] = False
            return
        registered_widgets = widget_manager.widgets()
        dynamic_widget_ids: list[str] = []
        startup_checked = startup_checked_box[0]
        try:
            user32.AppendMenuW(menu, MF_STRING, ID_OPEN, "Open Dashboard")
            user32.SetMenuDefaultItem(menu, ID_OPEN, False)
            user32.AppendMenuW(
                menu,
                MF_STRING | MF_GRAYED,
                ID_STATUS,
                f"{controller.status_text}  (v{APP_VERSION})",
            )
            user32.AppendMenuW(menu, MF_SEPARATOR, 0, None)
            if widget_host is not None:
                host_ready = widget_host.is_available()
                action_flags = MF_STRING if host_ready else (MF_STRING | MF_GRAYED)
                user32.AppendMenuW(menu, action_flags, ID_WIDGET_SETTINGS, "Widget Studio...")
                submenu = user32.CreatePopupMenu()
                if submenu:
                    for idx, (wid, label, checked) in enumerate(widget_host.list_widgets()):
                        dynamic_widget_ids.append(wid)
                        flags = MF_STRING | (MF_CHECKED if checked else 0)
                        if not host_ready:
                            flags |= MF_GRAYED
                        user32.AppendMenuW(submenu, flags, ID_WIDGET_BASE + idx, label)
                    user32.AppendMenuW(submenu, MF_SEPARATOR, 0, None)
                    user32.AppendMenuW(submenu, action_flags, ID_WIDGET_HIDE_ALL, "Hide All Widgets")
                    user32.AppendMenuW(submenu, action_flags, ID_WIDGET_RESET_POS, "Reset Widget Positions")
                    user32.AppendMenuW(menu, MF_POPUP, submenu, "Widgets")
                user32.AppendMenuW(menu, MF_SEPARATOR, 0, None)
            elif registered_widgets:
                submenu = user32.CreatePopupMenu()
                if submenu:
                    for idx, widget in enumerate(registered_widgets):
                        try:
                            checked = bool(widget.is_visible())
                        except Exception:
                            logger.exception(
                                "Failed to query visibility for widget %r", widget.widget_id
                            )
                            checked = False
                        flags = MF_STRING | (MF_CHECKED if checked else 0)
                        user32.AppendMenuW(submenu, flags, ID_WIDGET_BASE + idx, widget.label)
                    user32.AppendMenuW(menu, MF_POPUP, submenu, "Widgets")
                user32.AppendMenuW(menu, MF_SEPARATOR, 0, None)
            startup_flags = MF_STRING | (MF_CHECKED if startup_checked else 0)
            user32.AppendMenuW(menu, startup_flags, ID_STARTUP, "Start with Windows")
            user32.AppendMenuW(menu, MF_STRING, ID_RESTART, "Restart Server")
            log_path = get_log_file()
            log_flags = MF_STRING if (log_path and Path(log_path).is_file()) else (MF_STRING | MF_GRAYED)
            user32.AppendMenuW(menu, log_flags, ID_LOG, "Open Log File")
            user32.AppendMenuW(menu, MF_SEPARATOR, 0, None)
            user32.AppendMenuW(menu, MF_STRING, ID_QUIT, "Quit")

            pt = wintypes.POINT()
            user32.GetCursorPos(ctypes.byref(pt))
            user32.SetForegroundWindow(hwnd)
            cmd = user32.TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_RETURNCMD,
                pt.x,
                pt.y,
                0,
                hwnd,
                None,
            )
            user32.PostMessageW(hwnd, 0, 0, 0)
        finally:
            user32.DestroyMenu(menu)
            menu_open_box[0] = False

        if cmd == ID_OPEN:
            webbrowser.open(dashboard_url())
        elif cmd == ID_STARTUP:
            _toggle_startup_async(not startup_checked)
        elif cmd == ID_RESTART:
            threading.Thread(target=controller.restart, daemon=True).start()
        elif cmd == ID_LOG:
            log_path = get_log_file()
            if log_path and Path(log_path).is_file():
                os.startfile(log_path)
        elif cmd == ID_QUIT:
            user32.DestroyWindow(hwnd)
        elif cmd == ID_WIDGET_SETTINGS and widget_host is not None:
            threading.Thread(target=widget_host.open_settings, daemon=True).start()
        elif cmd == ID_WIDGET_HIDE_ALL and widget_host is not None:
            threading.Thread(target=widget_host.hide_all, daemon=True).start()
        elif cmd == ID_WIDGET_RESET_POS and widget_host is not None:
            threading.Thread(target=widget_host.reset_positions, daemon=True).start()
        elif widget_host is not None and dynamic_widget_ids and ID_WIDGET_BASE <= cmd < ID_WIDGET_BASE + len(dynamic_widget_ids):
            wid = dynamic_widget_ids[cmd - ID_WIDGET_BASE]
            threading.Thread(target=widget_host.toggle_widget, args=(wid,), daemon=True).start()
        elif registered_widgets and ID_WIDGET_BASE <= cmd < ID_WIDGET_BASE + len(registered_widgets):
            widget = registered_widgets[cmd - ID_WIDGET_BASE]
            threading.Thread(target=widget_manager.toggle, args=(widget.widget_id,), daemon=True).start()

    def _wnd_proc(hwnd, msg, wparam, lparam):
        if msg == WM_TRAY:
            if lparam == WM_LBUTTONDBLCLK:
                webbrowser.open(dashboard_url())
                return 0
            if lparam in (WM_RBUTTONUP, WM_CONTEXTMENU):
                _show_menu(hwnd)
                return 0
        elif msg == taskbar_created_msg and taskbar_created_msg:
            _add_icon(hwnd)
            return 0
        elif msg == WM_QUERYENDSESSION:
            return 1
        elif msg == WM_ENDSESSION:
            # wparam == 0 means the user cancelled shutdown/logoff; stay running.
            if wparam:
                user32.DestroyWindow(hwnd)
            return 0
        elif msg == WM_CLOSE or (quit_msg and msg == quit_msg):
            user32.DestroyWindow(hwnd)
            return 0
        elif msg == WM_DESTROY:
            _remove_icon(hwnd)
            _on_stopping()
            controller.stop()
            user32.PostQuitMessage(0)
            return 0
        return user32.DefWindowProcW(hwnd, msg, wparam, lparam)

    wnd_proc_cb = WNDPROC(_wnd_proc)
    hinst = kernel32.GetModuleHandleW(None)
    cls_name = TRAY_WINDOW_CLASS
    wc = _WNDCLASSW()
    wc.lpfnWndProc = wnd_proc_cb
    wc.hInstance = hinst
    wc.lpszClassName = cls_name
    user32.RegisterClassW(ctypes.byref(wc))

    hwnd = user32.CreateWindowExW(
        0, cls_name, "Resource Dashboard", 0, 0, 0, 0, 0, None, None, hinst, None
    )
    if not hwnd:
        logger.error("Failed to create hidden tray window.")
        if owns_icon and hicon:
            user32.DestroyIcon(hicon)
        if mutex:
            kernel32.CloseHandle(mutex)
        return 1
    hwnd_box.append(hwnd)
    if quit_msg and hasattr(user32, "ChangeWindowMessageFilterEx"):
        try:
            user32.ChangeWindowMessageFilterEx(hwnd, quit_msg, MSGFLT_ALLOW, None)
        except Exception:
            pass

    _add_icon(hwnd)
    _refresh_startup_async()
    controller.start()

    if open_browser:
        def _open_when_ready() -> None:
            for _ in range(40):
                if controller.status_text.startswith("Running"):
                    webbrowser.open(dashboard_url())
                    return
                time.sleep(0.1)
        threading.Thread(target=_open_when_ready, daemon=True).start()

    msg = wintypes.MSG()
    try:
        while user32.GetMessageW(ctypes.byref(msg), None, 0, 0) > 0:
            user32.TranslateMessage(ctypes.byref(msg))
            user32.DispatchMessageW(ctypes.byref(msg))
    except KeyboardInterrupt:
        user32.DestroyWindow(hwnd)
    finally:
        _on_stopping()
        controller.stop()
        user32.UnregisterClassW(cls_name, hinst)
        if owns_icon and hicon:
            user32.DestroyIcon(hicon)
        if mutex:
            kernel32.CloseHandle(mutex)
    return 0
