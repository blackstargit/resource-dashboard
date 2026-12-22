#![windows_subsystem = "windows"]

mod format;
mod fps_etw;
mod protocol;
mod renderer;
mod studio;
mod widgets;
mod window;

use fps_etw::FpsMonitor;
use protocol::{
    apply_style_preset, flush_outbound, send_outbound, InboundMessage, OutboundMessage,
    StylePreset, TelemetrySnapshot, WidgetsState,
};
use renderer::D2DRenderer;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::BufRead;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use window::WidgetWindow;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, KillTimer,
    PostMessageW, PostQuitMessage, RegisterClassW, SetTimer, TranslateMessage, MSG, WM_APP,
    WM_CAPTURECHANGED, WM_CONTEXTMENU, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
};

const MSG_WINDOW_CLASS: PCWSTR = w!("ResourceDashboardWidgetIpc");
const WM_APP_IPC: u32 = WM_APP + 1;
const TIMER_TASKBAR_PIN: usize = 1;
const TIMER_PERSIST_DEBOUNCE: usize = 2;
const TIMER_FPS_TICK: usize = 3;

struct AppState {
    msg_hwnd: HWND,
    renderer: D2DRenderer,
    state: WidgetsState,
    telemetry: TelemetrySnapshot,
    fps_monitor: FpsMonitor,
    fps_timer_active: bool,
    windows: HashMap<String, WidgetWindow>,
    hwnd_to_id: HashMap<isize, String>,
    ipc_queue: Arc<Mutex<VecDeque<InboundMessage>>>,
    dirty_moved: HashSet<String>,
}

thread_local! {
    static APP: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

impl AppState {
    fn sync_all_widgets(&mut self) {
        // Destroy windows for any deleted custom widgets cleanly.
        let removed: Vec<String> = self
            .windows
            .keys()
            .filter(|id| !self.state.widgets.contains_key(*id))
            .cloned()
            .collect();
        for wid in removed {
            if let Some(win) = self.windows.remove(&wid) {
                self.hwnd_to_id.remove(&(win.hwnd.0 as isize));
                win.destroy();
            }
        }
        let ids: Vec<String> = self.state.widgets.keys().cloned().collect();
        for wid in ids {
            self.sync_widget(&wid);
        }
        self.reconcile_fps_monitor();
    }

    fn widget_has_fps(cfg: &protocol::WidgetConfig) -> bool {
        if cfg.kind == "fps_badge"
            || (cfg.kind == "system_hud" && cfg.opt_bool("show_fps", false))
        {
            return true;
        }
        cfg.blocks
            .iter()
            .any(|b| b.get("type").and_then(|v| v.as_str()) == Some("fps"))
    }

    fn needs_fps(&self) -> bool {
        self.state
            .widgets
            .values()
            .any(|cfg| cfg.visible && Self::widget_has_fps(cfg))
    }

    fn reconcile_fps_monitor(&mut self) {
        if self.needs_fps() {
            self.fps_monitor.ensure_running();
            let active_or_admin = self.fps_monitor.is_running() || self.fps_monitor.needs_admin();
            if active_or_admin && !self.fps_timer_active {
                unsafe {
                    SetTimer(self.msg_hwnd, TIMER_FPS_TICK, 250, None);
                }
                self.fps_timer_active = true;
            } else if !active_or_admin && self.fps_timer_active {
                unsafe {
                    let _ = KillTimer(self.msg_hwnd, TIMER_FPS_TICK);
                }
                self.fps_timer_active = false;
            }
            self.telemetry.fps = Some(self.fps_monitor.sample());
        } else {
            if self.fps_timer_active {
                unsafe {
                    let _ = KillTimer(self.msg_hwnd, TIMER_FPS_TICK);
                }
                self.fps_timer_active = false;
            }
            self.fps_monitor.stop();
            self.telemetry.fps = None;
        }
    }

    fn tick_fps(&mut self) {
        if !self.needs_fps() {
            self.reconcile_fps_monitor();
            return;
        }
        self.telemetry.fps = Some(self.fps_monitor.sample());
        let ids: Vec<String> = self
            .state
            .widgets
            .iter()
            .filter(|(_, cfg)| cfg.visible && Self::widget_has_fps(cfg))
            .map(|(id, _)| id.clone())
            .collect();
        for wid in ids {
            self.paint_widget(&wid);
        }
    }

    fn sync_widget(&mut self, wid: &str) {
        let Some(cfg) = self.state.widgets.get(wid).cloned() else {
            return;
        };

        if !cfg.visible {
            if let Some(win) = self.windows.get(wid) {
                window::set_visible(win.hwnd, false);
            }
            return;
        }

        let (w, h) = widgets::widget_dimensions(&cfg, &self.telemetry);
        let (x, y) = if let Some(win) = self.windows.get(wid) {
            if win.drag.active {
                (win.x, win.y)
            } else if cfg.x == -1 && cfg.y == -1 {
                window::default_position(w, h)
            } else {
                window::clamp_to_monitor(cfg.x, cfg.y, w, h, false)
            }
        } else if cfg.x == -1 && cfg.y == -1 {
            window::default_position(w, h)
        } else {
            window::clamp_to_monitor(cfg.x, cfg.y, w, h, false)
        };

        if !self.windows.contains_key(wid) {
            if let Ok(hwnd) = window::create_widget_hwnd(&cfg, x, y, w, h) {
                self.hwnd_to_id.insert(hwnd.0 as isize, wid.to_string());
                self.windows.insert(
                    wid.to_string(),
                    WidgetWindow {
                        hwnd,
                        x,
                        y,
                        width: w,
                        height: h,
                        drag: Default::default(),
                    },
                );
            }
        }

        if let Some(win) = self.windows.get_mut(wid) {
            win.x = x;
            win.y = y;
            win.width = w;
            win.height = h;
            window::apply_window_flags(win.hwnd, &cfg);
            window::set_visible(win.hwnd, true);
        }

        if let Some(entry) = self.state.widgets.get_mut(wid) {
            if entry.x != x || entry.y != y {
                entry.x = x;
                entry.y = y;
            }
        }

        self.paint_widget(wid);
    }

    fn paint_all_visible(&mut self) {
        let visible_ids: Vec<String> = self
            .state
            .widgets
            .iter()
            .filter(|(_, c)| c.visible)
            .map(|(id, _)| id.clone())
            .collect();
        for wid in visible_ids {
            if let Some(cfg) = self.state.widgets.get(&wid) {
                let (w, h) = widgets::widget_dimensions(cfg, &self.telemetry);
                let mut clamped_pos: Option<(i32, i32)> = None;
                if let Some(win) = self.windows.get_mut(&wid) {
                    if win.width != w || win.height != h {
                        win.width = w;
                        win.height = h;
                        let (nx, ny) = window::clamp_to_monitor(win.x, win.y, w, h, false);
                        if nx != win.x || ny != win.y {
                            win.x = nx;
                            win.y = ny;
                            clamped_pos = Some((nx, ny));
                        }
                    }
                }
                if let Some((nx, ny)) = clamped_pos {
                    if let Some(entry) = self.state.widgets.get_mut(&wid) {
                        entry.x = nx;
                        entry.y = ny;
                    }
                }
            }
            self.paint_widget(&wid);
        }
    }

    fn paint_widget(&self, wid: &str) {
        let (Some(cfg), Some(win)) = (self.state.widgets.get(wid), self.windows.get(wid)) else {
            return;
        };
        if !cfg.visible {
            return;
        }
        let _ = self.renderer.paint_layered(
            win.hwnd,
            win.x,
            win.y,
            win.width,
            win.height,
            |r, w, h| widgets::render_widget(r, cfg, &self.telemetry, w, h),
        );
    }

    fn pin_taskbar_widgets(&self) {
        if window::is_any_popup_menu_open() {
            return;
        }
        for (wid, cfg) in &self.state.widgets {
            if cfg.visible && cfg.pin_above_taskbar {
                if let Some(win) = self.windows.get(wid) {
                    if !win.drag.active {
                        window::assert_topmost_above_taskbar(win.hwnd);
                    }
                }
            }
        }
    }

    fn mark_moved_debounced(&mut self, wid: &str) {
        self.dirty_moved.insert(wid.to_string());
        unsafe {
            SetTimer(self.msg_hwnd, TIMER_PERSIST_DEBOUNCE, 250, None);
        }
    }

    fn flush_moved_now(&mut self) {
        unsafe {
            let _ = KillTimer(self.msg_hwnd, TIMER_PERSIST_DEBOUNCE);
        }
        let ids: Vec<String> = self.dirty_moved.drain().collect();
        for wid in ids {
            if let Some(cfg) = self.state.widgets.get(&wid) {
                send_outbound(&OutboundMessage::WidgetMoved {
                    widget_id: &wid,
                    x: cfg.x,
                    y: cfg.y,
                });
            }
        }
    }

    fn handle_inbound(&mut self, msg: InboundMessage) -> bool {
        match msg {
            InboundMessage::Config { state, .. } => {
                // Cancel any pending debounce timer so stale overlay state never echoes back.
                self.dirty_moved.clear();
                unsafe {
                    let _ = KillTimer(self.msg_hwnd, TIMER_PERSIST_DEBOUNCE);
                }
                self.state = state;
                self.sync_all_widgets();
            }
            InboundMessage::Telemetry {
                ts,
                network,
                network_by_iface,
                cpu,
                ram,
                gpus,
                disk,
                disks,
                top_processes,
                top_processes_by_sort,
                system,
            } => {
                self.telemetry.ts = ts;
                if network.is_some() {
                    self.telemetry.network = network;
                }
                if let Some(map) = network_by_iface {
                    self.telemetry.network_by_iface = map;
                }
                if cpu.is_some() {
                    self.telemetry.cpu = cpu;
                }
                if ram.is_some() {
                    self.telemetry.ram = ram;
                }
                if gpus.is_some() {
                    self.telemetry.gpus = gpus;
                }
                if disk.is_some() {
                    self.telemetry.disk = disk;
                }
                if disks.is_some() {
                    self.telemetry.disks = disks;
                }
                if top_processes.is_some() {
                    self.telemetry.top_processes = top_processes;
                }
                if let Some(map) = top_processes_by_sort {
                    self.telemetry.top_processes_by_sort = map;
                }
                if system.is_some() {
                    self.telemetry.system = system;
                }
                let snap_copy = self.telemetry.clone();
                self.telemetry.live_rings.push_snapshot(&snap_copy);
                self.paint_all_visible();
            }
            InboundMessage::History(hist) => {
                if !hist.range.is_empty() {
                    self.telemetry
                        .history_by_range
                        .insert(hist.range.clone(), hist);
                    self.paint_all_visible();
                }
            }
            InboundMessage::Cmd { action, widget_id } => match action.as_str() {
                "open_settings" => {
                    send_outbound(&OutboundMessage::Action {
                        action: "open_studio",
                        widget_id: if widget_id.is_empty() {
                            None
                        } else {
                            Some(widget_id.as_str())
                        },
                    });
                }
                "reset_positions" => {
                    self.dirty_moved.clear();
                    for cfg in self.state.widgets.values_mut() {
                        cfg.x = -1;
                        cfg.y = -1;
                    }
                    self.sync_all_widgets();
                }
                "quit" => return true,
                _ => {}
            },
        }
        false
    }
}

unsafe extern "system" fn ipc_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_APP_IPC => {
            let mut should_quit = false;
            APP.with(|cell| {
                if let Some(app) = cell.borrow_mut().as_mut() {
                    let pending: Vec<InboundMessage> = {
                        let mut q = app.ipc_queue.lock().unwrap();
                        q.drain(..).collect()
                    };
                    for item in pending {
                        if app.handle_inbound(item) {
                            should_quit = true;
                            break;
                        }
                    }
                }
            });
            if should_quit {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            let timer_id = wparam.0;
            APP.with(|cell| {
                if let Some(app) = cell.borrow_mut().as_mut() {
                    if timer_id == TIMER_TASKBAR_PIN {
                        app.pin_taskbar_widgets();
                    } else if timer_id == TIMER_PERSIST_DEBOUNCE && !app.dirty_moved.is_empty() {
                        app.flush_moved_now();
                    } else if timer_id == TIMER_FPS_TICK {
                        app.tick_fps();
                    }
                }
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn widget_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if !window::is_widget_drag_msg(msg) {
        return window::default_wnd_proc(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_LBUTTONDOWN => {
            APP.with(|cell| {
                if let Some(app) = cell.borrow_mut().as_mut() {
                    let Some(wid) = app.hwnd_to_id.get(&(hwnd.0 as isize)).cloned() else {
                        return;
                    };
                    let locked = app
                        .state
                        .widgets
                        .get(&wid)
                        .map(|c| c.locked)
                        .unwrap_or(false);
                    if !locked {
                        if let Some(win) = app.windows.get_mut(&wid) {
                            win.drag = window::begin_drag(hwnd, win.x, win.y);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            APP.with(|cell| {
                if let Some(app) = cell.borrow_mut().as_mut() {
                    let Some(wid) = app.hwnd_to_id.get(&(hwnd.0 as isize)).cloned() else {
                        return;
                    };
                    let snap = app
                        .state
                        .widgets
                        .get(&wid)
                        .map(|c| c.snap_to_edges)
                        .unwrap_or(true);
                    let moved = if let Some(win) = app.windows.get_mut(&wid) {
                        if win.drag.active {
                            let (raw_x, raw_y) = window::current_drag_pos(&win.drag);
                            let (nx, ny) =
                                window::clamp_to_monitor(raw_x, raw_y, win.width, win.height, snap);
                            if nx != win.x || ny != win.y {
                                win.x = nx;
                                win.y = ny;
                                Some((nx, ny))
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if let Some((nx, ny)) = moved {
                        if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                            cfg.x = nx;
                            cfg.y = ny;
                        }
                        app.paint_widget(&wid);
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            APP.with(|cell| {
                if let Some(app) = cell.borrow_mut().as_mut() {
                    let Some(wid) = app.hwnd_to_id.get(&(hwnd.0 as isize)).cloned() else {
                        return;
                    };
                    let was_dragging = if let Some(win) = app.windows.get_mut(&wid) {
                        let d = win.drag.active;
                        window::end_drag(&mut win.drag);
                        d
                    } else {
                        false
                    };
                    if was_dragging {
                        app.mark_moved_debounced(&wid);
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            send_outbound(&OutboundMessage::Action {
                action: "open_dashboard",
                widget_id: None,
            });
            LRESULT(0)
        }
        WM_RBUTTONUP | WM_CONTEXTMENU => {
            // Snapshot config before releasing RefCell borrow across TrackPopupMenu!
            let menu_info = APP.with(|cell| {
                let borrow = cell.borrow();
                let app = borrow.as_ref()?;
                let wid = app.hwnd_to_id.get(&(hwnd.0 as isize))?.clone();
                let cfg = app.state.widgets.get(&wid)?.clone();
                Some((wid, cfg))
            });

            if let Some((wid, cfg)) = menu_info {
                let cmd = window::show_widget_context_menu(hwnd, &cfg);
                if cmd != 0 {
                    apply_context_menu_cmd(&wid, cmd);
                }
            }
            LRESULT(0)
        }
        _ => window::default_wnd_proc(hwnd, msg, wparam, lparam),
    }
}

fn apply_context_menu_cmd(wid: &str, cmd: i32) {
    if cmd == window::CMD_OPEN_DASHBOARD {
        send_outbound(&OutboundMessage::Action {
            action: "open_dashboard",
            widget_id: None,
        });
        return;
    }
    if cmd == window::CMD_OPEN_SETTINGS {
        send_outbound(&OutboundMessage::Action {
            action: "open_studio",
            widget_id: Some(wid),
        });
        return;
    }

    APP.with(|cell| {
        if let Some(app) = cell.borrow_mut().as_mut() {
            let patch: serde_json::Value = if let Some(cfg) = app.state.widgets.get_mut(wid) {
                match cmd {
                    window::CMD_SIZE_SMALL => {
                        cfg.size = "small".to_string();
                        serde_json::json!({"size": "small"})
                    }
                    window::CMD_SIZE_MEDIUM => {
                        cfg.size = "medium".to_string();
                        serde_json::json!({"size": "medium"})
                    }
                    window::CMD_SIZE_LARGE => {
                        cfg.size = "large".to_string();
                        serde_json::json!({"size": "large"})
                    }
                    window::CMD_LAYOUT_HORIZ | window::CMD_LAYOUT_COMPACT => {
                        cfg.layout = "horizontal".to_string();
                        serde_json::json!({"layout": "horizontal"})
                    }
                    window::CMD_LAYOUT_VERTICAL
                    | window::CMD_LAYOUT_STACKED
                    | window::CMD_LAYOUT_CARD => {
                        cfg.layout = "vertical".to_string();
                        serde_json::json!({"layout": "vertical"})
                    }
                    window::CMD_LAYOUT_EXPANDED => {
                        cfg.layout = "expanded".to_string();
                        serde_json::json!({"layout": "expanded"})
                    }
                    window::CMD_RANGE_1H
                    | window::CMD_RANGE_24H
                    | window::CMD_RANGE_7D
                    | window::CMD_RANGE_30D => {
                        let rk = match cmd {
                            window::CMD_RANGE_1H => "1h",
                            window::CMD_RANGE_7D => "7d",
                            window::CMD_RANGE_30D => "30d",
                            _ => "24h",
                        };
                        cfg.set_opt("range", serde_json::json!(rk));
                        for blk in &mut cfg.blocks {
                            if let Some(map) = blk.as_object_mut() {
                                if matches!(
                                    map.get("type").and_then(|v| v.as_str()),
                                    Some("history_summary" | "top_apps_history")
                                ) {
                                    map.insert("range".to_string(), serde_json::json!(rk));
                                }
                            }
                        }
                        serde_json::json!({"options": cfg.options, "blocks": cfg.blocks})
                    }
                    window::CMD_PRESET_TRANSPARENT
                    | window::CMD_PRESET_DARK_GLASS
                    | window::CMD_PRESET_SOLID_DARK
                    | window::CMD_PRESET_LIGHT_GLASS => {
                        let preset = match cmd {
                            window::CMD_PRESET_TRANSPARENT => StylePreset::Transparent,
                            window::CMD_PRESET_SOLID_DARK => StylePreset::SolidDark,
                            window::CMD_PRESET_LIGHT_GLASS => StylePreset::LightGlass,
                            _ => StylePreset::DarkGlass,
                        };
                        apply_style_preset(cfg, preset);
                        serde_json::json!({
                            "bg_color": cfg.bg_color,
                            "bg_opacity": cfg.bg_opacity,
                            "text_color": cfg.text_color,
                            "accent_color": cfg.accent_color,
                            "upload_color": cfg.upload_color,
                            "download_color": cfg.download_color,
                        })
                    }
                    window::CMD_PIN_TASKBAR => {
                        cfg.pin_above_taskbar = !cfg.pin_above_taskbar;
                        serde_json::json!({"pin_above_taskbar": cfg.pin_above_taskbar})
                    }
                    window::CMD_ALWAYS_ON_TOP => {
                        cfg.always_on_top = !cfg.always_on_top;
                        serde_json::json!({"always_on_top": cfg.always_on_top})
                    }
                    window::CMD_LOCK_POS => {
                        cfg.locked = !cfg.locked;
                        serde_json::json!({"locked": cfg.locked})
                    }
                    window::CMD_CLICK_THROUGH => {
                        cfg.click_through = !cfg.click_through;
                        serde_json::json!({"click_through": cfg.click_through})
                    }
                    window::CMD_HIDE => {
                        cfg.visible = false;
                        serde_json::json!({"visible": false})
                    }
                    _ => return,
                }
            } else {
                return;
            };
            app.sync_widget(wid);
            app.reconcile_fps_monitor();
            send_outbound(&OutboundMessage::WidgetPatch {
                widget_id: wid,
                patch,
            });
        }
    });
}

fn parse_studio_mode() -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    if !args.iter().any(|a| a == "--studio") {
        return None;
    }
    let mut focus = String::new();
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--widget" && i + 1 < args.len() {
            focus = args[i + 1].clone();
            break;
        }
        i += 1;
    }
    Some(focus)
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    if let Some(focus_widget_id) = parse_studio_mode() {
        studio::run_studio(focus_widget_id);
        return;
    }

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let renderer = match D2DRenderer::new() {
        Ok(r) => r,
        Err(err) => {
            eprintln!("Failed to initialize Direct2D/DirectWrite: {err}");
            return;
        }
    };

    if let Err(err) = window::register_widget_class(widget_wnd_proc) {
        eprintln!("Failed to register widget window class: {err}");
        return;
    }

    let msg_hwnd = unsafe {
        let hinst: HINSTANCE = match GetModuleHandleW(None) {
            Ok(m) => m.into(),
            Err(_) => return,
        };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(ipc_wnd_proc),
            hInstance: hinst,
            lpszClassName: MSG_WINDOW_CLASS,
            ..Default::default()
        };
        RegisterClassW(&wc);
        match CreateWindowExW(
            Default::default(),
            MSG_WINDOW_CLASS,
            w!("ResourceDashboardWidgetIpc"),
            Default::default(),
            0,
            0,
            0,
            0,
            HWND::default(),
            None,
            hinst,
            None,
        ) {
            Ok(h) => h,
            Err(err) => {
                eprintln!("Failed creating IPC message window: {err}");
                return;
            }
        }
    };

    let ipc_queue: Arc<Mutex<VecDeque<InboundMessage>>> = Arc::new(Mutex::new(VecDeque::new()));
    let queue_bg = Arc::clone(&ipc_queue);
    let msg_hwnd_raw = msg_hwnd.0 as isize;

    APP.with(|cell| {
        *cell.borrow_mut() = Some(AppState {
            msg_hwnd,
            renderer,
            state: WidgetsState {
                version: 2,
                revision: 0,
                widgets: Default::default(),
            },
            telemetry: TelemetrySnapshot::default(),
            fps_monitor: FpsMonitor::new(),
            fps_timer_active: false,
            windows: HashMap::new(),
            hwnd_to_id: HashMap::new(),
            ipc_queue,
            dirty_moved: HashSet::new(),
        });
    });

    // Periodically keep taskbar-pinned widgets cleanly above Shell_TrayWnd.
    unsafe {
        SetTimer(msg_hwnd, TIMER_TASKBAR_PIN, 750, None);
    }

    // Background stdin IPC reader thread -> posts WM_APP_IPC onto UI thread.
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line_res in stdin.lock().lines() {
            let Ok(line) = line_res else {
                break;
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            match serde_json::from_str::<InboundMessage>(trimmed) {
                Ok(msg) => {
                    queue_bg.lock().unwrap().push_back(msg);
                    unsafe {
                        let _ = PostMessageW(
                            HWND(msg_hwnd_raw as *mut _),
                            WM_APP_IPC,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
                Err(err) => {
                    eprintln!("Invalid IPC JSON: {err}");
                }
            }
        }
        // Parent closed stdin -> exit cleanly.
        queue_bg.lock().unwrap().push_back(InboundMessage::Cmd {
            action: "quit".to_string(),
            widget_id: String::new(),
        });
        unsafe {
            let _ = PostMessageW(
                HWND(msg_hwnd_raw as *mut _),
                WM_APP_IPC,
                WPARAM(0),
                LPARAM(0),
            );
        }
    });

    send_outbound(&OutboundMessage::Ready {
        version: env!("CARGO_PKG_VERSION"),
    });

    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = KillTimer(msg_hwnd, TIMER_TASKBAR_PIN);
        let _ = KillTimer(msg_hwnd, TIMER_PERSIST_DEBOUNCE);
        let _ = KillTimer(msg_hwnd, TIMER_FPS_TICK);
    }

    APP.with(|cell| {
        if let Some(mut app) = cell.borrow_mut().take() {
            if !app.dirty_moved.is_empty() {
                app.flush_moved_now();
            }
            app.fps_monitor.stop();
            for win in app.windows.values() {
                win.destroy();
            }
        }
    });
    flush_outbound(Duration::from_millis(300));

    unsafe {
        let _ = DestroyWindow(msg_hwnd);
        CoUninitialize();
    }
}
