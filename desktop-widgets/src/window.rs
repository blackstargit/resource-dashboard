use crate::protocol::WidgetConfig;
use windows::core::{w, PCWSTR, Result};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    FindWindowW, GetCursorPos, GetWindowLongPtrW, LoadCursorW, PostMessageW, RegisterClassW,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, TrackPopupMenu, GWL_EXSTYLE,
    HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR,
    MF_STRING, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE,
    SW_HIDE, SW_SHOWNOACTIVATE, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_CONTEXTMENU,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NULL, WM_RBUTTONUP,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

pub const WIDGET_WINDOW_CLASS: PCWSTR = w!("ResourceDashboardWidgetWindow");
const SNAP_THRESHOLD: i32 = 10;

// Context menu command IDs
pub const CMD_SIZE_SMALL: i32 = 3001;
pub const CMD_SIZE_MEDIUM: i32 = 3002;
pub const CMD_SIZE_LARGE: i32 = 3003;
pub const CMD_LAYOUT_HORIZ: i32 = 3010;
pub const CMD_LAYOUT_STACKED: i32 = 3011;
pub const CMD_LAYOUT_COMPACT: i32 = 3012;
pub const CMD_LAYOUT_CARD: i32 = 3013;
pub const CMD_LAYOUT_EXPANDED: i32 = 3014;
pub const CMD_LAYOUT_VERTICAL: i32 = 3015;
pub const CMD_RANGE_1H: i32 = 3050;
pub const CMD_RANGE_24H: i32 = 3051;
pub const CMD_RANGE_7D: i32 = 3052;
pub const CMD_RANGE_30D: i32 = 3053;
pub const CMD_PRESET_TRANSPARENT: i32 = 3020;
pub const CMD_PRESET_DARK_GLASS: i32 = 3021;
pub const CMD_PRESET_SOLID_DARK: i32 = 3022;
pub const CMD_PRESET_LIGHT_GLASS: i32 = 3023;
pub const CMD_PIN_TASKBAR: i32 = 3030;
pub const CMD_ALWAYS_ON_TOP: i32 = 3031;
pub const CMD_LOCK_POS: i32 = 3032;
pub const CMD_CLICK_THROUGH: i32 = 3033;
pub const CMD_OPEN_SETTINGS: i32 = 3040;
pub const CMD_OPEN_DASHBOARD: i32 = 3041;
pub const CMD_HIDE: i32 = 3042;

#[derive(Debug, Clone)]
pub struct DragState {
    pub active: bool,
    pub start_cursor: POINT,
    pub start_x: i32,
    pub start_y: i32,
}

impl Default for DragState {
    fn default() -> Self {
        Self {
            active: false,
            start_cursor: POINT { x: 0, y: 0 },
            start_x: 0,
            start_y: 0,
        }
    }
}

pub struct WidgetWindow {
    pub hwnd: HWND,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub drag: DragState,
}

impl WidgetWindow {
    pub fn destroy(&self) {
        unsafe {
            if !self.hwnd.is_invalid() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

pub fn register_widget_class(
    wnd_proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
) -> Result<()> {
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: WIDGET_WINDOW_CLASS,
            ..Default::default()
        };
        RegisterClassW(&wc);
    }
    Ok(())
}

pub fn create_widget_hwnd(cfg: &WidgetConfig, x: i32, y: i32, w: i32, h: i32) -> Result<HWND> {
    let mut ex_style = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    if cfg.always_on_top || cfg.pin_above_taskbar {
        ex_style |= WS_EX_TOPMOST;
    }
    if cfg.click_through {
        ex_style |= WS_EX_TRANSPARENT;
    }

    let title_w: Vec<u16> = cfg.label.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        let hwnd = CreateWindowExW(
            ex_style,
            WIDGET_WINDOW_CLASS,
            PCWSTR(title_w.as_ptr()),
            WS_POPUP,
            x,
            y,
            w,
            h,
            HWND::default(),
            None,
            hinst,
            None,
        )?;
        Ok(hwnd)
    }
}

pub fn apply_window_flags(hwnd: HWND, cfg: &WidgetConfig) {
    unsafe {
        let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if cfg.click_through {
            ex |= WS_EX_TRANSPARENT.0;
        } else {
            ex &= !WS_EX_TRANSPARENT.0;
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex as isize);

        let z = if cfg.always_on_top || cfg.pin_above_taskbar {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        let _ = SetWindowPos(
            hwnd,
            z,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
        );
    }
}

pub fn set_visible(hwnd: HWND, visible: bool) {
    unsafe {
        let _ = ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
    }
}

pub fn assert_topmost_above_taskbar(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }
}

/// Return true if any Win32 popup menu (`#32768`) is currently open on screen,
/// so taskbar-pin z-order updates never fight or cover open tray/widget menus.
pub fn is_any_popup_menu_open() -> bool {
    unsafe {
        match FindWindowW(w!("#32768"), PCWSTR::null()) {
            Ok(h) => !h.is_invalid(),
            Err(_) => false,
        }
    }
}

/// Default initial placement: cleanly tucked near bottom-right above the taskbar.
pub fn default_position(w: i32, h: i32) -> (i32, i32) {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let work = mi.rcWork;
            let x = (work.right - w - 16).max(work.left);
            let y = (work.bottom - h - 10).max(work.top);
            return (x, y);
        }
    }
    (40, 40)
}

/// Clamp `(x, y)` to the full monitor rect (allowing placement directly over the taskbar!)
/// and optionally snap smoothly to screen edges and the taskbar boundary.
pub fn clamp_to_monitor(x: i32, y: i32, w: i32, h: i32, snap: bool) -> (i32, i32) {
    unsafe {
        let center = POINT {
            x: x + w / 2,
            y: y + h / 2,
        };
        let hmon = MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return (x, y);
        }

        let mon: RECT = mi.rcMonitor;
        let work: RECT = mi.rcWork;

        let mut nx = x.clamp(mon.left, (mon.right - w).max(mon.left));
        let mut ny = y.clamp(mon.top, (mon.bottom - h).max(mon.top));

        if snap {
            if (nx - mon.left).abs() <= SNAP_THRESHOLD {
                nx = mon.left;
            } else if ((mon.right - w) - nx).abs() <= SNAP_THRESHOLD {
                nx = mon.right - w;
            }
            if (ny - mon.top).abs() <= SNAP_THRESHOLD {
                ny = mon.top;
            } else if ((mon.bottom - h) - ny).abs() <= SNAP_THRESHOLD {
                ny = mon.bottom - h;
            } else if ((work.bottom - h) - ny).abs() <= SNAP_THRESHOLD {
                ny = work.bottom - h;
            }
        }
        (nx, ny)
    }
}

pub fn begin_drag(hwnd: HWND, win_x: i32, win_y: i32) -> DragState {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
        SetCapture(hwnd);
    }
    DragState {
        active: true,
        start_cursor: pt,
        start_x: win_x,
        start_y: win_y,
    }
}

pub fn end_drag(drag: &mut DragState) {
    if drag.active {
        drag.active = false;
        unsafe {
            let _ = ReleaseCapture();
        }
    }
}

pub fn current_drag_pos(drag: &DragState) -> (i32, i32) {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    (
        drag.start_x + (pt.x - drag.start_cursor.x),
        drag.start_y + (pt.y - drag.start_cursor.y),
    )
}

pub fn show_widget_context_menu(hwnd: HWND, cfg: &WidgetConfig) -> i32 {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return 0;
        };

        let title_w: Vec<u16> = cfg.label.encode_utf16().chain(Some(0)).collect();
        let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, PCWSTR(title_w.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        // Size submenu
        if let Ok(size_menu) = CreatePopupMenu() {
            let _ = AppendMenuW(
                size_menu,
                MF_STRING | if cfg.size == "small" { MF_CHECKED } else { Default::default() },
                CMD_SIZE_SMALL as usize,
                w!("Small"),
            );
            let _ = AppendMenuW(
                size_menu,
                MF_STRING | if cfg.size == "medium" { MF_CHECKED } else { Default::default() },
                CMD_SIZE_MEDIUM as usize,
                w!("Medium"),
            );
            let _ = AppendMenuW(
                size_menu,
                MF_STRING | if cfg.size == "large" { MF_CHECKED } else { Default::default() },
                CMD_SIZE_LARGE as usize,
                w!("Large"),
            );
            let _ = AppendMenuW(menu, MF_POPUP, size_menu.0 as usize, w!("Size"));
        }

        // Layout submenu
        if cfg.kind == "custom" {
            if let Ok(layout_menu) = CreatePopupMenu() {
                let _ = AppendMenuW(layout_menu, MF_STRING | if cfg.layout == "horizontal" || cfg.layout == "compact" { MF_CHECKED } else { Default::default() }, CMD_LAYOUT_HORIZ as usize, w!("Horizontal"));
                let _ = AppendMenuW(layout_menu, MF_STRING | if cfg.layout == "vertical" || cfg.layout == "card" || cfg.layout == "stacked" { MF_CHECKED } else { Default::default() }, CMD_LAYOUT_VERTICAL as usize, w!("Vertical"));
                let _ = AppendMenuW(layout_menu, MF_STRING | if cfg.layout == "expanded" { MF_CHECKED } else { Default::default() }, CMD_LAYOUT_EXPANDED as usize, w!("Expanded Panel"));
                let _ = AppendMenuW(menu, MF_POPUP, layout_menu.0 as usize, w!("Orientation"));
            }
        } else if matches!(cfg.kind.as_str(), "net_speed" | "cpu_ram_pill" | "gpu_pill" | "fps_badge") {
            if let Ok(layout_menu) = CreatePopupMenu() {
                let _ = AppendMenuW(
                    layout_menu,
                    MF_STRING | if cfg.layout != "stacked" { MF_CHECKED } else { Default::default() },
                    CMD_LAYOUT_HORIZ as usize,
                    w!("Horizontal Pill"),
                );
                let _ = AppendMenuW(
                    layout_menu,
                    MF_STRING | if cfg.layout == "stacked" { MF_CHECKED } else { Default::default() },
                    CMD_LAYOUT_STACKED as usize,
                    w!("Stacked (2-Line)"),
                );
                let _ = AppendMenuW(menu, MF_POPUP, layout_menu.0 as usize, w!("Layout"));
            }
        } else if cfg.kind == "cpu_cores" {
            if let Ok(layout_menu) = CreatePopupMenu() {
                let _ = AppendMenuW(
                    layout_menu,
                    MF_STRING | if cfg.layout != "stacked" { MF_CHECKED } else { Default::default() },
                    CMD_LAYOUT_HORIZ as usize,
                    w!("Equalizer Bars"),
                );
                let _ = AppendMenuW(
                    layout_menu,
                    MF_STRING | if cfg.layout == "stacked" { MF_CHECKED } else { Default::default() },
                    CMD_LAYOUT_STACKED as usize,
                    w!("Core Grid"),
                );
                let _ = AppendMenuW(menu, MF_POPUP, layout_menu.0 as usize, w!("Layout"));
            }
        } else if cfg.kind == "system_hud" {
            if let Ok(layout_menu) = CreatePopupMenu() {
                let _ = AppendMenuW(
                    layout_menu,
                    MF_STRING | if cfg.layout == "compact" { MF_CHECKED } else { Default::default() },
                    CMD_LAYOUT_COMPACT as usize,
                    w!("Compact Strip"),
                );
                let _ = AppendMenuW(
                    layout_menu,
                    MF_STRING | if cfg.layout == "card" || (cfg.layout != "compact" && cfg.layout != "expanded") { MF_CHECKED } else { Default::default() },
                    CMD_LAYOUT_CARD as usize,
                    w!("Vertical Card"),
                );
                let _ = AppendMenuW(
                    layout_menu,
                    MF_STRING | if cfg.layout == "expanded" { MF_CHECKED } else { Default::default() },
                    CMD_LAYOUT_EXPANDED as usize,
                    w!("Expanded Panel"),
                );
                let _ = AppendMenuW(menu, MF_POPUP, layout_menu.0 as usize, w!("Layout"));
            }
        } else if matches!(cfg.kind.as_str(), "history_summary" | "top_apps_history") {
            let cur_range = cfg.opt_str("range", "24h");
            if let Ok(range_menu) = CreatePopupMenu() {
                let _ = AppendMenuW(range_menu, MF_STRING | if cur_range == "1h" { MF_CHECKED } else { Default::default() }, CMD_RANGE_1H as usize, w!("Last 1 Hour"));
                let _ = AppendMenuW(range_menu, MF_STRING | if cur_range == "24h" { MF_CHECKED } else { Default::default() }, CMD_RANGE_24H as usize, w!("Last 24 Hours"));
                let _ = AppendMenuW(range_menu, MF_STRING | if cur_range == "7d" { MF_CHECKED } else { Default::default() }, CMD_RANGE_7D as usize, w!("Last 7 Days"));
                let _ = AppendMenuW(range_menu, MF_STRING | if cur_range == "30d" { MF_CHECKED } else { Default::default() }, CMD_RANGE_30D as usize, w!("Last 30 Days"));
                let _ = AppendMenuW(menu, MF_POPUP, range_menu.0 as usize, w!("Time Range"));
            }
        }

        // Style submenu
        if let Ok(style_menu) = CreatePopupMenu() {
            let _ = AppendMenuW(
                style_menu,
                MF_STRING | if cfg.bg_opacity == 0 { MF_CHECKED } else { Default::default() },
                CMD_PRESET_TRANSPARENT as usize,
                w!("Transparent (Text Only)"),
            );
            let _ = AppendMenuW(style_menu, MF_STRING, CMD_PRESET_DARK_GLASS as usize, w!("Dark Glass"));
            let _ = AppendMenuW(style_menu, MF_STRING, CMD_PRESET_SOLID_DARK as usize, w!("Solid Dark"));
            let _ = AppendMenuW(style_menu, MF_STRING, CMD_PRESET_LIGHT_GLASS as usize, w!("Light Glass"));
            let _ = AppendMenuW(style_menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(style_menu, MF_STRING, CMD_OPEN_SETTINGS as usize, w!("Custom Colors & Opacity..."));
            let _ = AppendMenuW(menu, MF_POPUP, style_menu.0 as usize, w!("Style"));
        }

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            menu,
            MF_STRING | if cfg.pin_above_taskbar { MF_CHECKED } else { Default::default() },
            CMD_PIN_TASKBAR as usize,
            w!("Pin above Taskbar"),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING | if cfg.always_on_top { MF_CHECKED } else { Default::default() },
            CMD_ALWAYS_ON_TOP as usize,
            w!("Always on Top"),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING | if cfg.locked { MF_CHECKED } else { Default::default() },
            CMD_LOCK_POS as usize,
            w!("Lock Position"),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING | if cfg.click_through { MF_CHECKED } else { Default::default() },
            CMD_CLICK_THROUGH as usize,
            w!("Click-Through"),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_SETTINGS as usize, w!("Widget Settings..."));
        let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_DASHBOARD as usize, w!("Open Dashboard"));
        let _ = AppendMenuW(menu, MF_STRING, CMD_HIDE as usize, w!("Hide Widget"));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        cmd.0
    }
}

pub fn default_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

pub fn is_widget_drag_msg(msg: u32) -> bool {
    matches!(
        msg,
        WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP | WM_RBUTTONUP | WM_CONTEXTMENU | WM_LBUTTONDBLCLK
    )
}
