"""
app/win_tray.py
===============
Zero-dependency Windows system tray launcher for Resource Dashboard.

Runs uvicorn in a background thread while hosting a native Win32 notification
icon (Shell_NotifyIconW) with:
  - Double-click / menu: Open Dashboard in default browser
  - Live server status indicator
  - Restart Server (graceful stop + start)
  - Open Log File
  - Quit (graceful shutdown of SSE streams, history sampler, and tray icon)
  - Automatic icon recovery if explorer.exe restarts (TaskbarCreated)
  - Single-instance mutex per port (re-launching opens the existing dashboard)
"""
from __future__ import annotations

import ctypes
from ctypes import wintypes
import os
from pathlib import Path
import threading
import time
import webbrowser

import uvicorn

from app.core.config import BASE_DIR, DEFAULT_LOG_FILE, HOST, LOG_FILE, PORT
from app.core.logging import get_log_file, get_logger, setup_logging

logger = get_logger("win_tray")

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
MF_SEPARATOR = 0x00000800
TPM_RIGHTBUTTON = 0x0002
TPM_NONOTIFY = 0x0080
TPM_RETURNCMD = 0x0100

IDI_APPLICATION = 32512
ERROR_ALREADY_EXISTS = 183

ID_OPEN = 1001
ID_STATUS = 1002
ID_RESTART = 1003
ID_LOG = 1004
ID_QUIT = 1005

LRESULT = ctypes.c_ssize_t
WPARAM = ctypes.c_size_t
LPARAM = ctypes.c_ssize_t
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


def dashboard_url(host: str = HOST, port: int = PORT) -> str:
    """Browser-reachable URL for the local dashboard."""
    browser_host = "127.0.0.1" if host in ("0.0.0.0", "::", "") else host
    return f"http://{browser_host}:{port}"


def _setup_win32_types():
    user32 = ctypes.windll.user32
    shell32 = ctypes.windll.shell32
    kernel32 = ctypes.windll.kernel32

    kernel32.GetModuleHandleW.argtypes = [wintypes.LPCWSTR]
    kernel32.GetModuleHandleW.restype = wintypes.HMODULE
    kernel32.CreateMutexW.argtypes = [ctypes.c_void_p, wintypes.BOOL, wintypes.LPCWSTR]
    kernel32.CreateMutexW.restype = wintypes.HANDLE
    kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel32.CloseHandle.restype = wintypes.BOOL

    user32.RegisterClassW.argtypes = [ctypes.POINTER(_WNDCLASSW)]
    user32.RegisterClassW.restype = wintypes.ATOM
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

    shell32.Shell_NotifyIconW.argtypes = [wintypes.DWORD, ctypes.POINTER(_NOTIFYICONDATAW)]
    shell32.Shell_NotifyIconW.restype = wintypes.BOOL

    return user32, shell32, kernel32


def load_tray_icon(user32) -> tuple[int, bool]:
    """Load tray HICON from frontend favicon.png, falling back to default app icon."""
    candidates = [
        BASE_DIR / "frontend" / "dist" / "favicon.png",
        BASE_DIR / "frontend" / "public" / "favicon.png",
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


class _ThreadedUvicorn(uvicorn.Server):
    """uvicorn.Server subclass safe to run on a non-main thread."""

    def install_signal_handlers(self) -> None:
        return


class ServerController:
    """Manages the embedded uvicorn server lifecycle on a background thread."""

    def __init__(self, host: str = HOST, port: int = PORT) -> None:
        self.host = host
        self.port = port
        self._lock = threading.Lock()
        self._server: _ThreadedUvicorn | None = None
        self._thread: threading.Thread | None = None
        self._error: str | None = None

    @property
    def status_text(self) -> str:
        with self._lock:
            if self._error:
                return f"Error: {self._error[:60]}"
            if self._server and self._server.started:
                return f"Running on {dashboard_url(self.host, self.port)}"
            if self._thread and self._thread.is_alive():
                return "Starting…"
            return "Stopped"

    def start(self) -> None:
        with self._lock:
            if self._thread and self._thread.is_alive():
                return
            self._error = None
            from app.app import create_app

            try:
                fastapi_app = create_app()
            except BaseException as exc:
                self._error = str(exc)
                logger.error("Failed to create app: %s", exc)
                return

            cfg = uvicorn.Config(
                fastapi_app,
                host=self.host,
                port=self.port,
                reload=False,
                log_config=None,
            )
            server = _ThreadedUvicorn(cfg)
            self._server = server

            def _run() -> None:
                try:
                    server.run()
                except BaseException as exc:
                    with self._lock:
                        self._error = str(exc)
                    logger.exception("Embedded uvicorn server stopped with error")

            thread = threading.Thread(target=_run, name="uvicorn-tray", daemon=True)
            self._thread = thread
            thread.start()

    def stop(self, timeout: float = 6.0) -> None:
        with self._lock:
            server = self._server
            thread = self._thread
        if server is not None:
            server.should_exit = True
        if thread is not None and thread.is_alive():
            thread.join(timeout=timeout)
        with self._lock:
            self._server = None
            self._thread = None

    def restart(self) -> None:
        logger.info("Restarting Resource Dashboard server from tray")
        self.stop()
        self.start()


def run_tray(open_browser: bool = False) -> int:
    """Start the Windows system tray icon and embedded dashboard server."""
    if os.name != "nt":
        raise SystemExit("tray.py is only supported on Windows. Use `python main.py` on Linux/macOS.")

    setup_logging(log_file=LOG_FILE or DEFAULT_LOG_FILE)
    user32, shell32, kernel32 = _setup_win32_types()

    # Single-instance guard per port.
    mutex_name = f"Local\\ResourceDashboardTray_{PORT}"
    mutex = kernel32.CreateMutexW(None, False, mutex_name)
    if kernel32.GetLastError() == ERROR_ALREADY_EXISTS:
        logger.info("Resource Dashboard tray already running on port %d; opening browser.", PORT)
        webbrowser.open(dashboard_url())
        if mutex:
            kernel32.CloseHandle(mutex)
        return 0

    controller = ServerController()
    hicon, owns_icon = load_tray_icon(user32)
    taskbar_created_msg = user32.RegisterWindowMessageW("TaskbarCreated")
    hwnd_box: list[int] = []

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
        menu = user32.CreatePopupMenu()
        if not menu:
            return
        try:
            user32.AppendMenuW(menu, MF_STRING, ID_OPEN, "Open Dashboard")
            user32.SetMenuDefaultItem(menu, ID_OPEN, False)
            user32.AppendMenuW(menu, MF_STRING | MF_GRAYED, ID_STATUS, controller.status_text)
            user32.AppendMenuW(menu, MF_SEPARATOR, 0, None)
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

        if cmd == ID_OPEN:
            webbrowser.open(dashboard_url())
        elif cmd == ID_RESTART:
            threading.Thread(target=controller.restart, daemon=True).start()
        elif cmd == ID_LOG:
            log_path = get_log_file()
            if log_path and Path(log_path).is_file():
                os.startfile(log_path)
        elif cmd == ID_QUIT:
            user32.DestroyWindow(hwnd)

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
        elif msg in (WM_ENDSESSION, WM_CLOSE):
            user32.DestroyWindow(hwnd)
            return 0
        elif msg == WM_DESTROY:
            _remove_icon(hwnd)
            controller.stop()
            user32.PostQuitMessage(0)
            return 0
        return user32.DefWindowProcW(hwnd, msg, wparam, lparam)

    wnd_proc_cb = WNDPROC(_wnd_proc)
    hinst = kernel32.GetModuleHandleW(None)
    cls_name = f"ResourceDashboardTray_{os.getpid()}"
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

    _add_icon(hwnd)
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
        controller.stop()
        if owns_icon and hicon:
            user32.DestroyIcon(hicon)
        if mutex:
            kernel32.CloseHandle(mutex)
    return 0
