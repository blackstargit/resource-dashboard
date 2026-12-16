#![windows_subsystem = "windows"]

mod format;
mod fps_etw;
mod protocol;
mod renderer;
mod settings_ui;
mod widgets;
mod window;

use fps_etw::FpsMonitor;

use protocol::{send_outbound, InboundMessage, OutboundMessage, TelemetrySnapshot, WidgetsState};
use renderer::D2DRenderer;
use settings_ui::SettingsWindow;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io::BufRead;
use std::sync::{Arc, Mutex};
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
    PostMessageW, PostQuitMessage, RegisterClassW, SetTimer, TranslateMessage, CBN_SELCHANGE,
    LBN_SELCHANGE, MSG, WM_APP, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_HSCROLL,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONUP, WM_TIMER,
    WNDCLASSW,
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
    interfaces: Vec<String>,
    telemetry: TelemetrySnapshot,
    fps_monitor: FpsMonitor,
    fps_timer_active: bool,
    windows: HashMap<String, WidgetWindow>,
    hwnd_to_id: HashMap<isize, String>,
    settings: Option<SettingsWindow>,
    ipc_queue: Arc<Mutex<VecDeque<InboundMessage>>>,
    dirty: bool,
}

thread_local! {
    static APP: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

fn loword(v: usize) -> u16 {
    (v & 0xFFFF) as u16
}

fn hiword(v: usize) -> u16 {
    ((v >> 16) & 0xFFFF) as u16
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

    fn needs_fps(&self) -> bool {
        self.state.widgets.values().any(|cfg| {
            if !cfg.visible {
                return false;
            }
            if cfg.kind == "fps_badge"
                || (cfg.kind == "system_hud" && cfg.opt_bool("show_fps", false))
            {
                return true;
            }
            if cfg.kind == "custom" {
                return cfg
                    .blocks
                    .iter()
                    .any(|b| b.get("type").and_then(|v| v.as_str()) == Some("fps"));
            }
            false
        })
    }

    fn reconcile_fps_monitor(&mut self) {
        if self.needs_fps() {
            self.fps_monitor.ensure_running();
            if !self.fps_timer_active {
                unsafe {
                    SetTimer(self.msg_hwnd, TIMER_FPS_TICK, 250, None);
                }
                self.fps_timer_active = true;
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
            .filter(|(_, cfg)| {
                cfg.visible
                    && (cfg.kind == "fps_badge"
                        || (cfg.kind == "system_hud" && cfg.opt_bool("show_fps", false))
                        || (cfg.kind == "custom"
                            && cfg
                                .blocks
                                .iter()
                                .any(|b| b.get("type").and_then(|v| v.as_str()) == Some("fps"))))
            })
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
        let (x, y) = if cfg.x < 0 && cfg.y < 0 {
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
                if let Some(win) = self.windows.get_mut(&wid) {
                    if win.width != w || win.height != h {
                        win.width = w;
                        win.height = h;
                        let (nx, ny) = window::clamp_to_monitor(win.x, win.y, w, h, false);
                        win.x = nx;
                        win.y = ny;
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

    fn mark_dirty_debounced(&mut self) {
        self.dirty = true;
        unsafe {
            SetTimer(self.msg_hwnd, TIMER_PERSIST_DEBOUNCE, 250, None);
        }
    }

    fn emit_state_now(&mut self) {
        self.dirty = false;
        unsafe {
            let _ = KillTimer(self.msg_hwnd, TIMER_PERSIST_DEBOUNCE);
        }
        send_outbound(&OutboundMessage::StateChanged { state: &self.state });
    }

    fn refresh_settings_if_open(&mut self) {
        if let Some(sw) = self.settings.as_mut() {
            settings_ui::sync_controls(sw, &self.state, &self.interfaces);
        }
    }

    fn handle_inbound(&mut self, msg: InboundMessage) -> (bool, Option<String>) {
        match msg {
            InboundMessage::Config { state, interfaces } => {
                self.state = state;
                if !interfaces.is_empty() {
                    self.interfaces = interfaces;
                }
                self.sync_all_widgets();
                self.refresh_settings_if_open();
            }
            InboundMessage::Telemetry {
                ts,
                network,
                cpu,
                ram,
                gpus,
                disk,
                disks,
                top_processes,
                system,
            } => {
                self.telemetry.ts = ts;
                if network.is_some() {
                    self.telemetry.network = network;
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
                "open_settings" => return (false, Some(widget_id)),
                "reset_positions" => {
                    for cfg in self.state.widgets.values_mut() {
                        cfg.x = -1;
                        cfg.y = -1;
                    }
                    self.sync_all_widgets();
                    self.emit_state_now();
                }
                "quit" => return (true, None),
                _ => {}
            },
        }
        (false, None)
    }
}

/// Create (if needed), populate, and bring the native Widget Settings window to the front
/// without holding `APP.borrow_mut()` across synchronous Win32 window creation / activation calls.
fn open_settings_detached(focus_id: &str) {
    let needs_create = APP.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|app| app.settings.is_none())
            .unwrap_or(false)
    });

    if needs_create {
        match settings_ui::create_settings_window() {
            Ok(sw) => {
                APP.with(|cell| {
                    if let Some(app) = cell.borrow_mut().as_mut() {
                        if app.settings.is_none() {
                            app.settings = Some(sw);
                        } else {
                            sw.destroy();
                        }
                    } else {
                        sw.destroy();
                    }
                });
            }
            Err(err) => {
                eprintln!("Failed creating Widget Settings window: {err}");
                return;
            }
        }
    }

    let hwnd_opt = APP.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let app = borrow.as_mut()?;
        let sw = app.settings.as_mut()?;
        if !focus_id.is_empty() && app.state.widgets.contains_key(focus_id) {
            sw.selected_widget_id = focus_id.to_string();
        } else if sw.selected_widget_id.is_empty()
            || !app.state.widgets.contains_key(&sw.selected_widget_id)
        {
            if let Some(first) = app.state.widgets.keys().next() {
                sw.selected_widget_id = first.clone();
            }
        }
        settings_ui::sync_controls(sw, &app.state, &app.interfaces);
        Some(sw.hwnd)
    });

    if let Some(hwnd) = hwnd_opt {
        settings_ui::bring_settings_to_front(hwnd);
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
            let mut open_settings_id: Option<String> = None;
            APP.with(|cell| {
                if let Some(app) = cell.borrow_mut().as_mut() {
                    let pending: Vec<InboundMessage> = {
                        let mut q = app.ipc_queue.lock().unwrap();
                        q.drain(..).collect()
                    };
                    for item in pending {
                        let (quit, focus) = app.handle_inbound(item);
                        if focus.is_some() {
                            open_settings_id = focus;
                        }
                        if quit {
                            should_quit = true;
                            break;
                        }
                    }
                }
            });
            if let Some(focus_id) = open_settings_id {
                open_settings_detached(&focus_id);
            }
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
                    } else if timer_id == TIMER_PERSIST_DEBOUNCE && app.dirty {
                        app.emit_state_now();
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
        WM_LBUTTONUP => {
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
                        app.mark_dirty_debounced();
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            send_outbound(&OutboundMessage::Action {
                action: "open_dashboard",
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
        });
        return;
    }
    if cmd == window::CMD_OPEN_SETTINGS {
        open_settings_detached(wid);
        return;
    }

    APP.with(|cell| {
        if let Some(app) = cell.borrow_mut().as_mut() {
            if let Some(cfg) = app.state.widgets.get_mut(wid) {
                match cmd {
                    window::CMD_SIZE_SMALL => cfg.size = "small".to_string(),
                    window::CMD_SIZE_MEDIUM => cfg.size = "medium".to_string(),
                    window::CMD_SIZE_LARGE => cfg.size = "large".to_string(),
                    window::CMD_LAYOUT_HORIZ => cfg.layout = "horizontal".to_string(),
                    window::CMD_LAYOUT_VERTICAL => cfg.layout = "vertical".to_string(),
                    window::CMD_LAYOUT_STACKED => cfg.layout = "stacked".to_string(),
                    window::CMD_LAYOUT_COMPACT => cfg.layout = "compact".to_string(),
                    window::CMD_LAYOUT_CARD => cfg.layout = "card".to_string(),
                    window::CMD_LAYOUT_EXPANDED => cfg.layout = "expanded".to_string(),
                    window::CMD_RANGE_1H => cfg.set_opt("range", serde_json::json!("1h")),
                    window::CMD_RANGE_24H => cfg.set_opt("range", serde_json::json!("24h")),
                    window::CMD_RANGE_7D => cfg.set_opt("range", serde_json::json!("7d")),
                    window::CMD_RANGE_30D => cfg.set_opt("range", serde_json::json!("30d")),
                    window::CMD_PRESET_TRANSPARENT => {
                        settings_ui::apply_style_preset(cfg, settings_ui::ID_BTN_PRESET_TRANS);
                    }
                    window::CMD_PRESET_DARK_GLASS => {
                        settings_ui::apply_style_preset(cfg, settings_ui::ID_BTN_PRESET_DARK);
                    }
                    window::CMD_PRESET_SOLID_DARK => {
                        settings_ui::apply_style_preset(cfg, settings_ui::ID_BTN_PRESET_SOLID);
                    }
                    window::CMD_PRESET_LIGHT_GLASS => {
                        settings_ui::apply_style_preset(cfg, settings_ui::ID_BTN_PRESET_LIGHT);
                    }
                    window::CMD_PIN_TASKBAR => cfg.pin_above_taskbar = !cfg.pin_above_taskbar,
                    window::CMD_ALWAYS_ON_TOP => cfg.always_on_top = !cfg.always_on_top,
                    window::CMD_LOCK_POS => cfg.locked = !cfg.locked,
                    window::CMD_CLICK_THROUGH => cfg.click_through = !cfg.click_through,
                    window::CMD_HIDE => cfg.visible = false,
                    _ => return,
                }
            }
            app.sync_widget(wid);
            app.reconcile_fps_monitor();
            app.refresh_settings_if_open();
            app.emit_state_now();
        }
    });
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLOSE => {
            APP.with(|cell| {
                if let Some(app) = cell.borrow_mut().as_mut() {
                    if app.dirty {
                        app.emit_state_now();
                    }
                    if let Some(sw) = app.settings.as_ref() {
                        settings_ui::hide_settings(sw);
                    }
                }
            });
            send_outbound(&OutboundMessage::SettingsClosed);
            LRESULT(0)
        }
        WM_HSCROLL => {
            APP.with(|cell| {
                if let Some(app) = cell.borrow_mut().as_mut() {
                    let (populating, wid) = match app.settings.as_ref() {
                        Some(sw) => (sw.populating, sw.selected_widget_id.clone()),
                        None => return,
                    };
                    if populating || wid.is_empty() {
                        return;
                    }
                    let opacity = settings_ui::read_slider(hwnd, settings_ui::ID_SLD_OPACITY)
                        .clamp(0, 100) as u8;
                    let font_pct = settings_ui::read_slider(hwnd, settings_ui::ID_SLD_FONT)
                        .clamp(70, 200);
                    let radius = settings_ui::read_slider(hwnd, settings_ui::ID_SLD_RADIUS)
                        .clamp(0, 24);
                    if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                        cfg.bg_opacity = opacity;
                        cfg.font_scale = (font_pct as f32) / 100.0;
                        cfg.corner_radius = radius;
                    }
                    app.sync_widget(&wid);
                    app.refresh_settings_if_open();
                    app.mark_dirty_debounced();
                }
            });
            LRESULT(0)
        }
        WM_COMMAND => {
            let ctrl_id = loword(wparam.0) as i32;
            let notify = hiword(wparam.0) as u32;

            // Color picker buttons need to release APP borrow before opening modal ChooseColorW.
            if matches!(
                ctrl_id,
                settings_ui::ID_BTN_BG_COLOR
                    | settings_ui::ID_BTN_TEXT_COLOR
                    | settings_ui::ID_BTN_DOWN_COLOR
                    | settings_ui::ID_BTN_UP_COLOR
            ) {
                let info = APP.with(|cell| {
                    let borrow = cell.borrow();
                    let app = borrow.as_ref()?;
                    let sw = app.settings.as_ref()?;
                    let wid = sw.selected_widget_id.clone();
                    let cfg = app.state.widgets.get(&wid)?;
                    let cur = match ctrl_id {
                        settings_ui::ID_BTN_BG_COLOR => cfg.bg_color.clone(),
                        settings_ui::ID_BTN_TEXT_COLOR => cfg.text_color.clone(),
                        settings_ui::ID_BTN_DOWN_COLOR => {
                            if cfg.kind == "net_speed" {
                                cfg.download_color.clone()
                            } else {
                                cfg.accent_color.clone()
                            }
                        }
                        _ => cfg.upload_color.clone(),
                    };
                    Some((wid, cur, sw.custom_colors))
                });
                if let Some((wid, cur_hex, mut custom)) = info {
                    if let Some(picked) = settings_ui::pick_color_dialog(hwnd, &cur_hex, &mut custom)
                    {
                        APP.with(|cell| {
                            if let Some(app) = cell.borrow_mut().as_mut() {
                                if let Some(sw) = app.settings.as_mut() {
                                    sw.custom_colors = custom;
                                }
                                if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                    match ctrl_id {
                                        settings_ui::ID_BTN_BG_COLOR => cfg.bg_color = picked,
                                        settings_ui::ID_BTN_TEXT_COLOR => cfg.text_color = picked,
                                        settings_ui::ID_BTN_DOWN_COLOR => {
                                            if cfg.kind == "net_speed" {
                                                cfg.download_color = picked;
                                            } else {
                                                cfg.accent_color = picked;
                                            }
                                        }
                                        _ => cfg.upload_color = picked,
                                    }
                                }
                                app.sync_widget(&wid);
                                app.refresh_settings_if_open();
                                app.emit_state_now();
                            }
                        });
                    }
                }
                return LRESULT(0);
            }

            if ctrl_id == settings_ui::ID_BTN_CLOSE {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                return LRESULT(0);
            }

            APP.with(|cell| {
                if let Some(app) = cell.borrow_mut().as_mut() {
                    let populating = app.settings.as_ref().map(|s| s.populating).unwrap_or(true);
                    if populating {
                        return;
                    }

                    if ctrl_id == settings_ui::ID_WIDGET_LIST && notify == LBN_SELCHANGE {
                        if let Some(idx) = settings_ui::read_selected_list_index(hwnd) {
                            if let Some(sw) = app.settings.as_mut() {
                                if let Some(next_id) = sw.widget_ids.get(idx).cloned() {
                                    sw.selected_widget_id = next_id;
                                    settings_ui::sync_controls(sw, &app.state, &app.interfaces);
                                }
                            }
                        }
                        return;
                    }

                    if ctrl_id == settings_ui::ID_BTN_RESET_POS {
                        for cfg in app.state.widgets.values_mut() {
                            cfg.x = -1;
                            cfg.y = -1;
                        }
                        app.sync_all_widgets();
                        app.emit_state_now();
                        return;
                    }

                    if ctrl_id == settings_ui::ID_BTN_HIDE_ALL {
                        for cfg in app.state.widgets.values_mut() {
                            cfg.visible = false;
                        }
                        app.sync_all_widgets();
                        app.refresh_settings_if_open();
                        app.emit_state_now();
                        return;
                    }

                    let wid = match app.settings.as_ref() {
                        Some(sw) if !sw.selected_widget_id.is_empty() => {
                            sw.selected_widget_id.clone()
                        }
                        _ => return,
                    };

                    let mut changed = false;
                    match ctrl_id {
                        settings_ui::ID_CHK_VISIBLE => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                cfg.visible =
                                    settings_ui::read_check(hwnd, settings_ui::ID_CHK_VISIBLE);
                                changed = true;
                            }
                        }
                        settings_ui::ID_CMB_SIZE if notify == CBN_SELCHANGE => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                cfg.size = match settings_ui::read_combo(hwnd, ctrl_id) {
                                    1 => "medium",
                                    2 => "large",
                                    _ => "small",
                                }
                                .to_string();
                                changed = true;
                            }
                        }
                        settings_ui::ID_CMB_LAYOUT if notify == CBN_SELCHANGE => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                let idx = settings_ui::read_combo(hwnd, ctrl_id);
                                match cfg.kind.as_str() {
                                    "system_hud" => {
                                        cfg.layout = match idx {
                                            0 => "compact",
                                            2 => "expanded",
                                            _ => "card",
                                        }
                                        .to_string();
                                        changed = true;
                                    }
                                    "net_speed" | "cpu_ram_pill" | "gpu_pill" | "cpu_cores" | "fps_badge" => {
                                        cfg.layout = if idx == 1 {
                                            "stacked"
                                        } else {
                                            "horizontal"
                                        }
                                        .to_string();
                                        changed = true;
                                    }
                                    _ => {}
                                }
                            }
                        }
                        settings_ui::ID_CMB_REFRESH if notify == CBN_SELCHANGE => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                cfg.refresh_ms = match settings_ui::read_combo(hwnd, ctrl_id) {
                                    0 => 500,
                                    1 => 1000,
                                    _ => 2000,
                                };
                                changed = true;
                            }
                        }
                        settings_ui::ID_BTN_PRESET_TRANS
                        | settings_ui::ID_BTN_PRESET_DARK
                        | settings_ui::ID_BTN_PRESET_SOLID
                        | settings_ui::ID_BTN_PRESET_LIGHT => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                settings_ui::apply_style_preset(cfg, ctrl_id);
                                changed = true;
                            }
                        }
                        settings_ui::ID_CHK_PIN_TASKBAR => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                cfg.pin_above_taskbar = settings_ui::read_check(hwnd, ctrl_id);
                                changed = true;
                            }
                        }
                        settings_ui::ID_CHK_TOPMOST => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                cfg.always_on_top = settings_ui::read_check(hwnd, ctrl_id);
                                changed = true;
                            }
                        }
                        settings_ui::ID_CHK_LOCKED => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                cfg.locked = settings_ui::read_check(hwnd, ctrl_id);
                                changed = true;
                            }
                        }
                        settings_ui::ID_CHK_CLICK_THROUGH => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                cfg.click_through = settings_ui::read_check(hwnd, ctrl_id);
                                changed = true;
                            }
                        }
                        settings_ui::ID_CHK_SNAP => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                cfg.snap_to_edges = settings_ui::read_check(hwnd, ctrl_id);
                                changed = true;
                            }
                        }
                        settings_ui::ID_CMB_NET_UNIT if notify == CBN_SELCHANGE => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                let unit = if settings_ui::read_combo(hwnd, ctrl_id) == 1 {
                                    "bits"
                                } else {
                                    "bytes"
                                };
                                cfg.set_opt("unit", serde_json::json!(unit));
                                changed = true;
                            }
                        }
                        settings_ui::ID_CHK_NET_ARROWS => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                cfg.set_opt(
                                    "show_arrows",
                                    serde_json::json!(settings_ui::read_check(hwnd, ctrl_id)),
                                );
                                changed = true;
                            }
                        }
                        settings_ui::ID_CMB_NET_NIC if notify == CBN_SELCHANGE => {
                            let idx = settings_ui::read_combo(hwnd, ctrl_id);
                            let nic = app
                                .settings
                                .as_ref()
                                .and_then(|s| s.nic_values.get(idx))
                                .cloned()
                                .unwrap_or_else(|| "auto".to_string());
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                cfg.set_opt("interface", serde_json::json!(nic));
                                changed = true;
                            }
                        }
                        settings_ui::ID_CHK_HUD_CPU => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                cfg.set_opt("show_cpu", serde_json::json!(settings_ui::read_check(hwnd, ctrl_id)));
                                changed = true;
                            }
                        }
                        settings_ui::ID_CHK_HUD_RAM => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                cfg.set_opt("show_ram", serde_json::json!(settings_ui::read_check(hwnd, ctrl_id)));
                                changed = true;
                            }
                        }
                        settings_ui::ID_CHK_HUD_GPU => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                cfg.set_opt("show_gpu", serde_json::json!(settings_ui::read_check(hwnd, ctrl_id)));
                                changed = true;
                            }
                        }
                        settings_ui::ID_CHK_HUD_NET => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                cfg.set_opt("show_network", serde_json::json!(settings_ui::read_check(hwnd, ctrl_id)));
                                changed = true;
                            }
                        }
                        settings_ui::ID_CHK_HUD_DISK => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                cfg.set_opt("show_disk", serde_json::json!(settings_ui::read_check(hwnd, ctrl_id)));
                                changed = true;
                            }
                        }
                        settings_ui::ID_CHK_HUD_TOP => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                cfg.set_opt("show_top_process", serde_json::json!(settings_ui::read_check(hwnd, ctrl_id)));
                                changed = true;
                            }
                        }
                        settings_ui::ID_CHK_HUD_FPS => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                cfg.set_opt("show_fps", serde_json::json!(settings_ui::read_check(hwnd, ctrl_id)));
                                changed = true;
                            }
                        }
                        settings_ui::ID_CHK_HUD_BARS => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                cfg.set_opt("show_bars", serde_json::json!(settings_ui::read_check(hwnd, ctrl_id)));
                                changed = true;
                            }
                        }
                        settings_ui::ID_CMB_PROC_SORT if notify == CBN_SELCHANGE => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                let sort = if settings_ui::read_combo(hwnd, ctrl_id) == 1 {
                                    "memory"
                                } else {
                                    "cpu"
                                };
                                cfg.set_opt("sort_by", serde_json::json!(sort));
                                changed = true;
                            }
                        }
                        settings_ui::ID_CMB_GPU_IDX if notify == CBN_SELCHANGE => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                let idx = settings_ui::read_combo(hwnd, ctrl_id);
                                cfg.set_opt("gpu_index", serde_json::json!(idx));
                                changed = true;
                            }
                        }
                        settings_ui::ID_CMB_SPARK_METRIC if notify == CBN_SELCHANGE => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                let metric = match settings_ui::read_combo(hwnd, ctrl_id) {
                                    1 => "ram",
                                    2 => "gpu",
                                    3 => "network",
                                    4 => "all",
                                    _ => "cpu",
                                };
                                cfg.set_opt("metric", serde_json::json!(metric));
                                changed = true;
                            }
                        }
                        settings_ui::ID_CMB_HIST_RANGE if notify == CBN_SELCHANGE => {
                            if let Some(cfg) = app.state.widgets.get_mut(&wid) {
                                let range = match settings_ui::read_combo(hwnd, ctrl_id) {
                                    0 => "1h",
                                    2 => "7d",
                                    3 => "30d",
                                    _ => "24h",
                                };
                                cfg.set_opt("range", serde_json::json!(range));
                                changed = true;
                            }
                        }
                        _ => {}
                    }

                    if changed {
                        app.sync_widget(&wid);
                        app.reconcile_fps_monitor();
                        app.refresh_settings_if_open();
                        app.emit_state_now();
                    }
                }
            });
            LRESULT(0)
        }
        _ => settings_ui::default_settings_wnd_proc(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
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
    if let Err(err) = settings_ui::register_settings_class(settings_wnd_proc) {
        eprintln!("Failed to register settings window class: {err}");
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
                version: 1,
                widgets: Default::default(),
            },
            interfaces: Vec::new(),
            telemetry: TelemetrySnapshot::default(),
            fps_monitor: FpsMonitor::new(),
            fps_timer_active: false,
            windows: HashMap::new(),
            hwnd_to_id: HashMap::new(),
            settings: None,
            ipc_queue,
            dirty: false,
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
            app.fps_monitor.stop();
            for win in app.windows.values() {
                win.destroy();
            }
            if let Some(sw) = app.settings {
                sw.destroy();
            }
        }
    });

    unsafe {
        let _ = DestroyWindow(msg_hwnd);
        CoUninitialize();
    }
}
