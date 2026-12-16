use crate::format::{colorref_to_hex, hex_to_colorref};
use crate::protocol::{WidgetConfig, WidgetsState};
use windows::core::{w, PCWSTR, Result};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, GetSysColorBrush, CLEARTYPE_QUALITY, COLOR_BTNFACE, DEFAULT_CHARSET,
    DEFAULT_PITCH, FF_DONTCARE, HFONT, OUT_DEFAULT_PRECIS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, ICC_BAR_CLASSES, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX,
    TBM_SETPOS, TBM_SETRANGE, TBS_AUTOTICKS, TRACKBAR_CLASSW,
};
use windows::Win32::UI::Controls::Dialogs::{
    ChooseColorW, CC_ANYCOLOR, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow, GetDlgItem,
    GetSystemMetrics, LoadCursorW, RegisterClassW, SendMessageW, SetForegroundWindow,
    SetWindowPos, SetWindowTextW, ShowWindow, BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX,
    BS_GROUPBOX, BS_PUSHBUTTON, CB_ADDSTRING, CB_GETCURSEL, CB_RESETCONTENT, CB_SETCURSEL,
    CBS_DROPDOWNLIST, HMENU, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, LBS_NOTIFY, LB_ADDSTRING,
    LB_GETCURSEL, LB_RESETCONTENT, LB_SETCURSEL, SM_CXSCREEN, SM_CYSCREEN, SWP_NOMOVE, SWP_NOSIZE,
    SW_HIDE, SW_RESTORE, SW_SHOW, WM_SETFONT, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD,
    WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

pub const SETTINGS_WINDOW_CLASS: PCWSTR = w!("ResourceDashboardWidgetSettings");

// Control IDs
pub const ID_WIDGET_LIST: i32 = 4001;
pub const ID_BTN_RESET_POS: i32 = 4002;
pub const ID_BTN_HIDE_ALL: i32 = 4003;
pub const ID_CHK_VISIBLE: i32 = 4010;
pub const ID_CMB_SIZE: i32 = 4011;
pub const ID_CMB_LAYOUT: i32 = 4012;
pub const ID_CMB_REFRESH: i32 = 4013;
pub const ID_SLD_OPACITY: i32 = 4020;
pub const ID_LBL_OPACITY: i32 = 4021;
pub const ID_BTN_BG_COLOR: i32 = 4022;
pub const ID_BTN_TEXT_COLOR: i32 = 4023;
pub const ID_BTN_DOWN_COLOR: i32 = 4024;
pub const ID_BTN_UP_COLOR: i32 = 4025;
pub const ID_BTN_PRESET_TRANS: i32 = 4026;
pub const ID_BTN_PRESET_DARK: i32 = 4027;
pub const ID_BTN_PRESET_SOLID: i32 = 4028;
pub const ID_BTN_PRESET_LIGHT: i32 = 4029;
pub const ID_SLD_FONT: i32 = 4030;
pub const ID_LBL_FONT: i32 = 4031;
pub const ID_SLD_RADIUS: i32 = 4032;
pub const ID_LBL_RADIUS: i32 = 4033;
pub const ID_CHK_PIN_TASKBAR: i32 = 4040;
pub const ID_CHK_TOPMOST: i32 = 4041;
pub const ID_CHK_LOCKED: i32 = 4042;
pub const ID_CHK_CLICK_THROUGH: i32 = 4043;
pub const ID_CHK_SNAP: i32 = 4044;
pub const ID_CMB_NET_UNIT: i32 = 4050;
pub const ID_CMB_NET_NIC: i32 = 4051;
pub const ID_CHK_NET_ARROWS: i32 = 4052;
pub const ID_GRP_NET_OPTS: i32 = 4053;
pub const ID_LBL_NET_UNIT: i32 = 4054;
pub const ID_LBL_NET_NIC: i32 = 4055;
pub const ID_GRP_HUD_OPTS: i32 = 4060;
pub const ID_CHK_HUD_CPU: i32 = 4061;
pub const ID_CHK_HUD_RAM: i32 = 4062;
pub const ID_CHK_HUD_GPU: i32 = 4063;
pub const ID_CHK_HUD_NET: i32 = 4064;
pub const ID_CHK_HUD_DISK: i32 = 4065;
pub const ID_CHK_HUD_TOP: i32 = 4066;
pub const ID_CHK_HUD_BARS: i32 = 4067;
pub const ID_CHK_HUD_FPS: i32 = 4068;
pub const ID_GRP_PROC_OPTS: i32 = 4070;
pub const ID_LBL_PROC_SORT: i32 = 4071;
pub const ID_CMB_PROC_SORT: i32 = 4072;
pub const ID_GRP_GPU_OPTS: i32 = 4075;
pub const ID_LBL_GPU_IDX: i32 = 4076;
pub const ID_CMB_GPU_IDX: i32 = 4077;
pub const ID_GRP_SPARK_OPTS: i32 = 4080;
pub const ID_LBL_SPARK_METRIC: i32 = 4081;
pub const ID_CMB_SPARK_METRIC: i32 = 4082;
pub const ID_GRP_HIST_OPTS: i32 = 4085;
pub const ID_LBL_HIST_RANGE: i32 = 4086;
pub const ID_CMB_HIST_RANGE: i32 = 4087;
pub const ID_BTN_CLOSE: i32 = 4099;

const BST_UNCHECKED: usize = 0;
const BST_CHECKED: usize = 1;
const TBM_GETPOS: u32 = 0x0400; // WM_USER

pub struct SettingsWindow {
    pub hwnd: HWND,
    pub font: HFONT,
    pub selected_widget_id: String,
    pub widget_ids: Vec<String>,
    pub nic_values: Vec<String>,
    pub populating: bool,
    pub custom_colors: [COLORREF; 16],
}

impl SettingsWindow {
    pub fn destroy(&self) {
        unsafe {
            if !self.hwnd.is_invalid() {
                let _ = DestroyWindow(self.hwnd);
            }
            if !self.font.is_invalid() {
                let _ = windows::Win32::Graphics::Gdi::DeleteObject(self.font);
            }
        }
    }
}

pub fn register_settings_class(
    wnd_proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
) -> Result<()> {
    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_BAR_CLASSES | ICC_STANDARD_CLASSES,
        };
        let _ = InitCommonControlsEx(&icc);

        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
            lpszClassName: SETTINGS_WINDOW_CLASS,
            ..Default::default()
        };
        RegisterClassW(&wc);
    }
    Ok(())
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

unsafe fn set_font(hwnd: HWND, font: HFONT) {
    SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
}

unsafe fn create_ctrl(
    parent: HWND,
    hinst: HINSTANCE,
    font: HFONT,
    class: PCWSTR,
    text: &str,
    style: u32,
    ex_style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: i32,
) -> Result<HWND> {
    let text_w = to_wide(text);
    let ctrl = CreateWindowExW(
        windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(ex_style),
        class,
        PCWSTR(text_w.as_ptr()),
        windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | style),
        x,
        y,
        w,
        h,
        parent,
        HMENU(id as isize as *mut _),
        hinst,
        None,
    )?;
    set_font(ctrl, font);
    Ok(ctrl)
}

pub fn create_settings_window() -> Result<SettingsWindow> {
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        let win_w = 610;
        let win_h = 560;
        let sx = GetSystemMetrics(SM_CXSCREEN);
        let sy = GetSystemMetrics(SM_CYSCREEN);
        let x = ((sx - win_w) / 2).max(20);
        let y = ((sy - win_h) / 2).max(20);

        let hwnd = CreateWindowExW(
            Default::default(),
            SETTINGS_WINDOW_CLASS,
            w!("Resource Dashboard — Desktop Widget Settings"),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
            x,
            y,
            win_w,
            win_h,
            HWND::default(),
            None,
            hinst,
            None,
        )?;

        let font = CreateFontW(
            -14,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            0,
            CLEARTYPE_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            w!("Segoe UI"),
        );

        // ── Left sidebar: widget list & global actions ──
        let _ = create_ctrl(hwnd, hinst, font, w!("STATIC"), "Widgets", 0, 0, 14, 12, 165, 20, 0)?;
        let _ = create_ctrl(
            hwnd,
            hinst,
            font,
            w!("LISTBOX"),
            "",
            (LBS_NOTIFY as u32) | WS_BORDER.0 | WS_VSCROLL.0 | WS_TABSTOP.0,
            0,
            14,
            34,
            170,
            410,
            ID_WIDGET_LIST,
        )?;
        let _ = create_ctrl(
            hwnd,
            hinst,
            font,
            w!("BUTTON"),
            "Reset Positions",
            (BS_PUSHBUTTON as u32) | WS_TABSTOP.0,
            0,
            14,
            452,
            170,
            28,
            ID_BTN_RESET_POS,
        )?;
        let _ = create_ctrl(
            hwnd,
            hinst,
            font,
            w!("BUTTON"),
            "Hide All Widgets",
            (BS_PUSHBUTTON as u32) | WS_TABSTOP.0,
            0,
            14,
            486,
            170,
            28,
            ID_BTN_HIDE_ALL,
        )?;

        // ── Right column: General & Layout ──
        let rx = 200;
        let rw = 384;
        let _ = create_ctrl(
            hwnd,
            hinst,
            font,
            w!("BUTTON"),
            "Show this widget on desktop",
            (BS_AUTOCHECKBOX as u32) | WS_TABSTOP.0,
            0,
            rx,
            14,
            240,
            22,
            ID_CHK_VISIBLE,
        )?;

        let _ = create_ctrl(hwnd, hinst, font, w!("STATIC"), "Size:", 0, 0, rx, 44, 42, 20, 0)?;
        let cmb_size = create_ctrl(
            hwnd,
            hinst,
            font,
            w!("COMBOBOX"),
            "",
            (CBS_DROPDOWNLIST as u32) | WS_TABSTOP.0,
            0,
            rx + 44,
            40,
            90,
            120,
            ID_CMB_SIZE,
        )?;
        for item in ["Small", "Medium", "Large"] {
            let w_item = to_wide(item);
            SendMessageW(cmb_size, CB_ADDSTRING, WPARAM(0), LPARAM(w_item.as_ptr() as isize));
        }

        let _ = create_ctrl(hwnd, hinst, font, w!("STATIC"), "Layout:", 0, 0, rx + 146, 44, 48, 20, 0)?;
        let cmb_layout = create_ctrl(
            hwnd,
            hinst,
            font,
            w!("COMBOBOX"),
            "",
            (CBS_DROPDOWNLIST as u32) | WS_TABSTOP.0,
            0,
            rx + 196,
            40,
            100,
            120,
            ID_CMB_LAYOUT,
        )?;
        for item in ["Horizontal", "Stacked"] {
            let w_item = to_wide(item);
            SendMessageW(cmb_layout, CB_ADDSTRING, WPARAM(0), LPARAM(w_item.as_ptr() as isize));
        }

        let _ = create_ctrl(hwnd, hinst, font, w!("STATIC"), "Refresh:", 0, 0, rx + 302, 44, 52, 20, 0)?;
        let cmb_ref = create_ctrl(
            hwnd,
            hinst,
            font,
            w!("COMBOBOX"),
            "",
            (CBS_DROPDOWNLIST as u32) | WS_TABSTOP.0,
            0,
            rx + 354,
            40,
            50,
            120,
            ID_CMB_REFRESH,
        )?;
        for item in ["0.5s", "1s", "2s"] {
            let w_item = to_wide(item);
            SendMessageW(cmb_ref, CB_ADDSTRING, WPARAM(0), LPARAM(w_item.as_ptr() as isize));
        }

        // ── Appearance group ──
        let _ = create_ctrl(
            hwnd,
            hinst,
            font,
            w!("BUTTON"),
            "Appearance (live preview)",
            BS_GROUPBOX as u32,
            0,
            rx,
            72,
            rw,
            214,
            0,
        )?;

        let _ = create_ctrl(
            hwnd,
            hinst,
            font,
            w!("STATIC"),
            "Background Opacity: 82%  (0% = Transparent Text-Only)",
            0,
            0,
            rx + 12,
            94,
            360,
            20,
            ID_LBL_OPACITY,
        )?;
        let sld_op = create_ctrl(
            hwnd,
            hinst,
            font,
            TRACKBAR_CLASSW,
            "",
            TBS_AUTOTICKS | WS_TABSTOP.0,
            0,
            rx + 10,
            114,
            364,
            26,
            ID_SLD_OPACITY,
        )?;
        SendMessageW(sld_op, TBM_SETRANGE, WPARAM(1), LPARAM((100 << 16) as isize));

        // Quick style presets
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Text Only", (BS_PUSHBUTTON as u32) | WS_TABSTOP.0, 0, rx + 12, 146, 86, 25, ID_BTN_PRESET_TRANS)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Dark Glass", (BS_PUSHBUTTON as u32) | WS_TABSTOP.0, 0, rx + 104, 146, 86, 25, ID_BTN_PRESET_DARK)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Solid Dark", (BS_PUSHBUTTON as u32) | WS_TABSTOP.0, 0, rx + 196, 146, 86, 25, ID_BTN_PRESET_SOLID)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Light", (BS_PUSHBUTTON as u32) | WS_TABSTOP.0, 0, rx + 288, 146, 84, 25, ID_BTN_PRESET_LIGHT)?;

        // Custom color pickers
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Background...", (BS_PUSHBUTTON as u32) | WS_TABSTOP.0, 0, rx + 12, 178, 178, 26, ID_BTN_BG_COLOR)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Text Color...", (BS_PUSHBUTTON as u32) | WS_TABSTOP.0, 0, rx + 196, 178, 176, 26, ID_BTN_TEXT_COLOR)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Download Color...", (BS_PUSHBUTTON as u32) | WS_TABSTOP.0, 0, rx + 12, 208, 178, 26, ID_BTN_DOWN_COLOR)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Upload Color...", (BS_PUSHBUTTON as u32) | WS_TABSTOP.0, 0, rx + 196, 208, 176, 26, ID_BTN_UP_COLOR)?;

        // Font scale + corner radius sliders
        let _ = create_ctrl(hwnd, hinst, font, w!("STATIC"), "Font Scale: 100%", 0, 0, rx + 12, 240, 170, 18, ID_LBL_FONT)?;
        let sld_font = create_ctrl(hwnd, hinst, font, TRACKBAR_CLASSW, "", WS_TABSTOP.0, 0, rx + 10, 258, 178, 22, ID_SLD_FONT)?;
        SendMessageW(sld_font, TBM_SETRANGE, WPARAM(1), LPARAM(((200 << 16) | 70) as isize));

        let _ = create_ctrl(hwnd, hinst, font, w!("STATIC"), "Corners: 8 px", 0, 0, rx + 196, 240, 170, 18, ID_LBL_RADIUS)?;
        let sld_rad = create_ctrl(hwnd, hinst, font, TRACKBAR_CLASSW, "", WS_TABSTOP.0, 0, rx + 194, 258, 178, 22, ID_SLD_RADIUS)?;
        SendMessageW(sld_rad, TBM_SETRANGE, WPARAM(1), LPARAM((24 << 16) as isize));

        // ── Placement & Behavior group ──
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Placement & Behavior", BS_GROUPBOX as u32, 0, rx, 294, rw, 94, 0)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Pin above Taskbar", (BS_AUTOCHECKBOX as u32) | WS_TABSTOP.0, 0, rx + 12, 316, 172, 20, ID_CHK_PIN_TASKBAR)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Always on Top", (BS_AUTOCHECKBOX as u32) | WS_TABSTOP.0, 0, rx + 196, 316, 170, 20, ID_CHK_TOPMOST)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Lock Position", (BS_AUTOCHECKBOX as u32) | WS_TABSTOP.0, 0, rx + 12, 340, 172, 20, ID_CHK_LOCKED)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Click-Through", (BS_AUTOCHECKBOX as u32) | WS_TABSTOP.0, 0, rx + 196, 340, 170, 20, ID_CHK_CLICK_THROUGH)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Snap to Screen Edges", (BS_AUTOCHECKBOX as u32) | WS_TABSTOP.0, 0, rx + 12, 364, 190, 20, ID_CHK_SNAP)?;

        // ── Network Widget Options group ──
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Network Options", BS_GROUPBOX as u32, 0, rx, 396, rw, 84, ID_GRP_NET_OPTS)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("STATIC"), "Unit:", 0, 0, rx + 12, 418, 42, 20, ID_LBL_NET_UNIT)?;
        let cmb_unit = create_ctrl(hwnd, hinst, font, w!("COMBOBOX"), "", (CBS_DROPDOWNLIST as u32) | WS_TABSTOP.0, 0, rx + 56, 414, 150, 100, ID_CMB_NET_UNIT)?;
        for item in ["Bytes (KB/s, MB/s)", "Bits (Kbps, Mbps)"] {
            let w_item = to_wide(item);
            SendMessageW(cmb_unit, CB_ADDSTRING, WPARAM(0), LPARAM(w_item.as_ptr() as isize));
        }
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Show ▲ / ▼ arrows", (BS_AUTOCHECKBOX as u32) | WS_TABSTOP.0, 0, rx + 220, 416, 154, 20, ID_CHK_NET_ARROWS)?;

        let _ = create_ctrl(hwnd, hinst, font, w!("STATIC"), "Adapter:", 0, 0, rx + 12, 448, 56, 20, ID_LBL_NET_NIC)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("COMBOBOX"), "", (CBS_DROPDOWNLIST as u32) | WS_VSCROLL.0 | WS_TABSTOP.0, 0, rx + 72, 444, 300, 160, ID_CMB_NET_NIC)?;

        // ── System HUD Modules group (shown when system_hud is selected) ──
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "HUD Modules & Bars", BS_GROUPBOX as u32, 0, rx, 396, rw, 84, ID_GRP_HUD_OPTS)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "CPU", (BS_AUTOCHECKBOX as u32) | WS_TABSTOP.0, 0, rx + 12, 418, 80, 20, ID_CHK_HUD_CPU)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "RAM", (BS_AUTOCHECKBOX as u32) | WS_TABSTOP.0, 0, rx + 96, 418, 80, 20, ID_CHK_HUD_RAM)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Multi-GPU", (BS_AUTOCHECKBOX as u32) | WS_TABSTOP.0, 0, rx + 180, 418, 96, 20, ID_CHK_HUD_GPU)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Network", (BS_AUTOCHECKBOX as u32) | WS_TABSTOP.0, 0, rx + 282, 418, 90, 20, ID_CHK_HUD_NET)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Disk", (BS_AUTOCHECKBOX as u32) | WS_TABSTOP.0, 0, rx + 12, 446, 80, 20, ID_CHK_HUD_DISK)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Top Process", (BS_AUTOCHECKBOX as u32) | WS_TABSTOP.0, 0, rx + 96, 446, 102, 20, ID_CHK_HUD_TOP)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "FPS", (BS_AUTOCHECKBOX as u32) | WS_TABSTOP.0, 0, rx + 202, 446, 62, 20, ID_CHK_HUD_FPS)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Show Bars", (BS_AUTOCHECKBOX as u32) | WS_TABSTOP.0, 0, rx + 272, 446, 98, 20, ID_CHK_HUD_BARS)?;

        // ── Top Processes Options group ──
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Top Processes Options", BS_GROUPBOX as u32, 0, rx, 396, rw, 84, ID_GRP_PROC_OPTS)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("STATIC"), "Sort by:", 0, 0, rx + 12, 422, 54, 20, ID_LBL_PROC_SORT)?;
        let cmb_psort = create_ctrl(hwnd, hinst, font, w!("COMBOBOX"), "", (CBS_DROPDOWNLIST as u32) | WS_TABSTOP.0, 0, rx + 72, 418, 170, 100, ID_CMB_PROC_SORT)?;
        for item in ["CPU Usage (%)", "Memory (RAM MB)"] {
            let w_item = to_wide(item);
            SendMessageW(cmb_psort, CB_ADDSTRING, WPARAM(0), LPARAM(w_item.as_ptr() as isize));
        }

        // ── GPU Pill Options group ──
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "GPU Pill Options", BS_GROUPBOX as u32, 0, rx, 396, rw, 84, ID_GRP_GPU_OPTS)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("STATIC"), "Target GPU:", 0, 0, rx + 12, 422, 78, 20, ID_LBL_GPU_IDX)?;
        let cmb_gidx = create_ctrl(hwnd, hinst, font, w!("COMBOBOX"), "", (CBS_DROPDOWNLIST as u32) | WS_TABSTOP.0, 0, rx + 94, 418, 150, 120, ID_CMB_GPU_IDX)?;
        for item in ["GPU 0 (Primary)", "GPU 1", "GPU 2", "GPU 3"] {
            let w_item = to_wide(item);
            SendMessageW(cmb_gidx, CB_ADDSTRING, WPARAM(0), LPARAM(w_item.as_ptr() as isize));
        }

        // ── Live Sparkline Options group ──
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Sparkline Metric", BS_GROUPBOX as u32, 0, rx, 396, rw, 84, ID_GRP_SPARK_OPTS)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("STATIC"), "Metric:", 0, 0, rx + 12, 422, 54, 20, ID_LBL_SPARK_METRIC)?;
        let cmb_spark = create_ctrl(hwnd, hinst, font, w!("COMBOBOX"), "", (CBS_DROPDOWNLIST as u32) | WS_TABSTOP.0, 0, rx + 72, 418, 210, 140, ID_CMB_SPARK_METRIC)?;
        for item in ["CPU %", "RAM %", "GPU %", "Network Download", "All (CPU + RAM + GPU)"] {
            let w_item = to_wide(item);
            SendMessageW(cmb_spark, CB_ADDSTRING, WPARAM(0), LPARAM(w_item.as_ptr() as isize));
        }

        // ── History Range Options group ──
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "SQLite History Range", BS_GROUPBOX as u32, 0, rx, 396, rw, 84, ID_GRP_HIST_OPTS)?;
        let _ = create_ctrl(hwnd, hinst, font, w!("STATIC"), "Range:", 0, 0, rx + 12, 422, 54, 20, ID_LBL_HIST_RANGE)?;
        let cmb_hist = create_ctrl(hwnd, hinst, font, w!("COMBOBOX"), "", (CBS_DROPDOWNLIST as u32) | WS_TABSTOP.0, 0, rx + 72, 418, 180, 120, ID_CMB_HIST_RANGE)?;
        for item in ["Last 1 Hour", "Last 24 Hours", "Last 7 Days", "Last 30 Days"] {
            let w_item = to_wide(item);
            SendMessageW(cmb_hist, CB_ADDSTRING, WPARAM(0), LPARAM(w_item.as_ptr() as isize));
        }

        // Close button
        let _ = create_ctrl(hwnd, hinst, font, w!("BUTTON"), "Close", (BS_PUSHBUTTON as u32) | WS_TABSTOP.0, 0, rx + rw - 92, 486, 92, 28, ID_BTN_CLOSE)?;

        Ok(SettingsWindow {
            hwnd,
            font,
            selected_widget_id: String::new(),
            widget_ids: Vec::new(),
            nic_values: Vec::new(),
            populating: false,
            custom_colors: [COLORREF(0x00FFFFFF); 16],
        })
    }
}

pub fn bring_settings_to_front(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_RESTORE);
        // Brief TOPMOST -> NOTOPMOST bounce guarantees the window rises above
        // existing browsers/IDEs even when triggered from the tray process.
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        let _ = SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
    }
}

pub fn hide_settings(sw: &SettingsWindow) {
    unsafe {
        let _ = ShowWindow(sw.hwnd, SW_HIDE);
    }
}

pub fn sync_controls(sw: &mut SettingsWindow, state: &WidgetsState, interfaces: &[String]) {
    sw.populating = true;
    unsafe {
        // Populate widget list
        if let Ok(lb) = GetDlgItem(sw.hwnd, ID_WIDGET_LIST) {
            SendMessageW(lb, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
            sw.widget_ids.clear();
            let mut sel_idx: usize = 0;
            for (idx, (wid, cfg)) in state.widgets.iter().enumerate() {
                sw.widget_ids.push(wid.clone());
                let tag = if cfg.visible { "[ON]  " } else { "[OFF] " };
                let label = format!("{tag}{}", cfg.label);
                let w_lbl = to_wide(&label);
                SendMessageW(lb, LB_ADDSTRING, WPARAM(0), LPARAM(w_lbl.as_ptr() as isize));
                if *wid == sw.selected_widget_id {
                    sel_idx = idx;
                }
            }
            if !sw.widget_ids.is_empty() {
                SendMessageW(lb, LB_SETCURSEL, WPARAM(sel_idx), LPARAM(0));
                sw.selected_widget_id = sw.widget_ids[sel_idx].clone();
            }
        }

        // Populate NIC dropdown
        if let Ok(cmb_nic) = GetDlgItem(sw.hwnd, ID_CMB_NET_NIC) {
            SendMessageW(cmb_nic, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
            sw.nic_values.clear();
            sw.nic_values.push("auto".to_string());
            sw.nic_values.push("all".to_string());
            for label in ["Auto (Physical NICs)", "All Adapters"] {
                let wl = to_wide(label);
                SendMessageW(cmb_nic, CB_ADDSTRING, WPARAM(0), LPARAM(wl.as_ptr() as isize));
            }
            for nic in interfaces {
                sw.nic_values.push(nic.clone());
                let wl = to_wide(nic);
                SendMessageW(cmb_nic, CB_ADDSTRING, WPARAM(0), LPARAM(wl.as_ptr() as isize));
            }
        }

        if let Some(cfg) = state.widgets.get(&sw.selected_widget_id) {
            set_check(sw.hwnd, ID_CHK_VISIBLE, cfg.visible);
            set_combo(
                sw.hwnd,
                ID_CMB_SIZE,
                match cfg.size.as_str() {
                    "medium" => 1,
                    "large" => 2,
                    _ => 0,
                },
            );

            // Populate context-specific Layout options
            if let Ok(cmb_layout) = GetDlgItem(sw.hwnd, ID_CMB_LAYOUT) {
                SendMessageW(cmb_layout, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
                match cfg.kind.as_str() {
                    "system_hud" => {
                        for item in ["Compact Strip", "Vertical Card", "Expanded Panel"] {
                            let w_item = to_wide(item);
                            SendMessageW(cmb_layout, CB_ADDSTRING, WPARAM(0), LPARAM(w_item.as_ptr() as isize));
                        }
                        let l_idx = match cfg.layout.as_str() {
                            "compact" => 0,
                            "expanded" => 2,
                            _ => 1,
                        };
                        SendMessageW(cmb_layout, CB_SETCURSEL, WPARAM(l_idx), LPARAM(0));
                    }
                    "cpu_cores" => {
                        for item in ["Equalizer Bars", "Core Grid"] {
                            let w_item = to_wide(item);
                            SendMessageW(cmb_layout, CB_ADDSTRING, WPARAM(0), LPARAM(w_item.as_ptr() as isize));
                        }
                        let l_idx = if cfg.layout == "stacked" { 1 } else { 0 };
                        SendMessageW(cmb_layout, CB_SETCURSEL, WPARAM(l_idx), LPARAM(0));
                    }
                    "net_speed" | "cpu_ram_pill" | "gpu_pill" | "fps_badge" => {
                        for item in ["Horizontal", "Stacked"] {
                            let w_item = to_wide(item);
                            SendMessageW(cmb_layout, CB_ADDSTRING, WPARAM(0), LPARAM(w_item.as_ptr() as isize));
                        }
                        let l_idx = if cfg.layout == "stacked" { 1 } else { 0 };
                        SendMessageW(cmb_layout, CB_SETCURSEL, WPARAM(l_idx), LPARAM(0));
                    }
                    _ => {
                        let w_item = to_wide("Card");
                        SendMessageW(cmb_layout, CB_ADDSTRING, WPARAM(0), LPARAM(w_item.as_ptr() as isize));
                        SendMessageW(cmb_layout, CB_SETCURSEL, WPARAM(0), LPARAM(0));
                    }
                }
            }
            set_combo(
                sw.hwnd,
                ID_CMB_REFRESH,
                if cfg.refresh_ms <= 600 {
                    0
                } else if cfg.refresh_ms <= 1200 {
                    1
                } else {
                    2
                },
            );

            set_slider(sw.hwnd, ID_SLD_OPACITY, cfg.bg_opacity as i32);
            set_text(
                sw.hwnd,
                ID_LBL_OPACITY,
                &format!(
                    "Background Opacity: {}%{}",
                    cfg.bg_opacity,
                    if cfg.bg_opacity == 0 {
                        "  (Transparent Text-Only)"
                    } else {
                        ""
                    }
                ),
            );
            set_text(sw.hwnd, ID_BTN_BG_COLOR, &format!("Background ({})", cfg.bg_color));
            set_text(sw.hwnd, ID_BTN_TEXT_COLOR, &format!("Text ({})", cfg.text_color));
            if cfg.kind == "net_speed" {
                set_text(sw.hwnd, ID_BTN_DOWN_COLOR, &format!("Download ({})", cfg.download_color));
                set_text(sw.hwnd, ID_BTN_UP_COLOR, &format!("Upload ({})", cfg.upload_color));
            } else {
                set_text(sw.hwnd, ID_BTN_DOWN_COLOR, &format!("Accent ({})", cfg.accent_color));
                set_text(sw.hwnd, ID_BTN_UP_COLOR, &format!("Secondary ({})", cfg.upload_color));
            }

            let font_pct = (cfg.font_scale * 100.0).round() as i32;
            set_slider(sw.hwnd, ID_SLD_FONT, font_pct);
            set_text(sw.hwnd, ID_LBL_FONT, &format!("Font Scale: {}%", font_pct));

            set_slider(sw.hwnd, ID_SLD_RADIUS, cfg.corner_radius);
            set_text(sw.hwnd, ID_LBL_RADIUS, &format!("Corners: {} px", cfg.corner_radius));

            set_check(sw.hwnd, ID_CHK_PIN_TASKBAR, cfg.pin_above_taskbar);
            set_check(sw.hwnd, ID_CHK_TOPMOST, cfg.always_on_top);
            set_check(sw.hwnd, ID_CHK_LOCKED, cfg.locked);
            set_check(sw.hwnd, ID_CHK_CLICK_THROUGH, cfg.click_through);
            set_check(sw.hwnd, ID_CHK_SNAP, cfg.snap_to_edges);

            let is_net = cfg.kind == "net_speed";
            let is_hud = cfg.kind == "system_hud";
            let is_proc = cfg.kind == "top_processes";
            let is_gpu_pill = cfg.kind == "gpu_pill";
            let is_spark = cfg.kind == "live_sparkline";
            let is_hist = matches!(cfg.kind.as_str(), "history_summary" | "top_apps_history");

            for id in [
                ID_GRP_NET_OPTS,
                ID_LBL_NET_UNIT,
                ID_CMB_NET_UNIT,
                ID_CHK_NET_ARROWS,
                ID_LBL_NET_NIC,
                ID_CMB_NET_NIC,
            ] {
                set_ctrl_visible(sw.hwnd, id, is_net);
            }
            for id in [
                ID_GRP_HUD_OPTS,
                ID_CHK_HUD_CPU,
                ID_CHK_HUD_RAM,
                ID_CHK_HUD_GPU,
                ID_CHK_HUD_NET,
                ID_CHK_HUD_DISK,
                ID_CHK_HUD_TOP,
                ID_CHK_HUD_FPS,
                ID_CHK_HUD_BARS,
            ] {
                set_ctrl_visible(sw.hwnd, id, is_hud);
            }
            for id in [ID_GRP_PROC_OPTS, ID_LBL_PROC_SORT, ID_CMB_PROC_SORT] {
                set_ctrl_visible(sw.hwnd, id, is_proc);
            }
            for id in [ID_GRP_GPU_OPTS, ID_LBL_GPU_IDX, ID_CMB_GPU_IDX] {
                set_ctrl_visible(sw.hwnd, id, is_gpu_pill);
            }
            for id in [ID_GRP_SPARK_OPTS, ID_LBL_SPARK_METRIC, ID_CMB_SPARK_METRIC] {
                set_ctrl_visible(sw.hwnd, id, is_spark);
            }
            for id in [ID_GRP_HIST_OPTS, ID_LBL_HIST_RANGE, ID_CMB_HIST_RANGE] {
                set_ctrl_visible(sw.hwnd, id, is_hist);
            }

            if is_hud {
                set_check(sw.hwnd, ID_CHK_HUD_CPU, cfg.opt_bool("show_cpu", true));
                set_check(sw.hwnd, ID_CHK_HUD_RAM, cfg.opt_bool("show_ram", true));
                set_check(sw.hwnd, ID_CHK_HUD_GPU, cfg.opt_bool("show_gpu", true));
                set_check(sw.hwnd, ID_CHK_HUD_NET, cfg.opt_bool("show_network", true));
                set_check(sw.hwnd, ID_CHK_HUD_DISK, cfg.opt_bool("show_disk", true));
                set_check(sw.hwnd, ID_CHK_HUD_TOP, cfg.opt_bool("show_top_process", true));
                set_check(sw.hwnd, ID_CHK_HUD_FPS, cfg.opt_bool("show_fps", false));
                set_check(sw.hwnd, ID_CHK_HUD_BARS, cfg.opt_bool("show_bars", true));
            } else if is_net {
                let unit = cfg.opt_str("unit", "bytes");
                set_combo(sw.hwnd, ID_CMB_NET_UNIT, if unit == "bits" { 1 } else { 0 });
                set_check(sw.hwnd, ID_CHK_NET_ARROWS, cfg.opt_bool("show_arrows", true));

                let cur_nic = cfg.opt_str("interface", "auto");
                let nic_idx = sw
                    .nic_values
                    .iter()
                    .position(|n| n.eq_ignore_ascii_case(&cur_nic))
                    .unwrap_or(0);
                set_combo(sw.hwnd, ID_CMB_NET_NIC, nic_idx);
            } else if is_proc {
                let sort = cfg.opt_str("sort_by", "cpu");
                set_combo(sw.hwnd, ID_CMB_PROC_SORT, if sort == "memory" { 1 } else { 0 });
            } else if is_gpu_pill {
                let gidx = cfg
                    .options
                    .get("gpu_index")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0)
                    .min(3) as usize;
                set_combo(sw.hwnd, ID_CMB_GPU_IDX, gidx);
            } else if is_spark {
                let m = cfg.opt_str("metric", "cpu");
                let idx = match m.as_str() {
                    "ram" => 1,
                    "gpu" => 2,
                    "network" => 3,
                    "all" => 4,
                    _ => 0,
                };
                set_combo(sw.hwnd, ID_CMB_SPARK_METRIC, idx);
            } else if is_hist {
                let r = cfg.opt_str("range", "24h");
                let idx = match r.as_str() {
                    "1h" => 0,
                    "7d" => 2,
                    "30d" => 3,
                    _ => 1,
                };
                set_combo(sw.hwnd, ID_CMB_HIST_RANGE, idx);
            }
        }
    }
    sw.populating = false;
}

pub fn pick_color_dialog(
    owner: HWND,
    initial_hex: &str,
    custom_colors: &mut [COLORREF; 16],
) -> Option<String> {
    let mut cc = CHOOSECOLORW {
        lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: owner,
        rgbResult: COLORREF(hex_to_colorref(initial_hex, 0x002A170F)),
        lpCustColors: custom_colors.as_mut_ptr(),
        Flags: CC_FULLOPEN | CC_RGBINIT | CC_ANYCOLOR,
        ..Default::default()
    };
    unsafe {
        if ChooseColorW(&mut cc).as_bool() {
            return Some(colorref_to_hex(cc.rgbResult.0));
        }
    }
    None
}

pub fn read_selected_list_index(hwnd: HWND) -> Option<usize> {
    unsafe {
        let lb = GetDlgItem(hwnd, ID_WIDGET_LIST).ok()?;
        let res = SendMessageW(lb, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
        if res >= 0 {
            Some(res as usize)
        } else {
            None
        }
    }
}

pub fn read_check(hwnd: HWND, id: i32) -> bool {
    unsafe {
        if let Ok(ctrl) = GetDlgItem(hwnd, id) {
            return SendMessageW(ctrl, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 as usize == BST_CHECKED;
        }
        false
    }
}

pub fn read_combo(hwnd: HWND, id: i32) -> usize {
    unsafe {
        if let Ok(ctrl) = GetDlgItem(hwnd, id) {
            let v = SendMessageW(ctrl, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
            if v >= 0 {
                return v as usize;
            }
        }
        0
    }
}

pub fn read_slider(hwnd: HWND, id: i32) -> i32 {
    unsafe {
        if let Ok(ctrl) = GetDlgItem(hwnd, id) {
            return SendMessageW(ctrl, TBM_GETPOS, WPARAM(0), LPARAM(0)).0 as i32;
        }
        0
    }
}

pub fn apply_style_preset(cfg: &mut WidgetConfig, preset: i32) {
    match preset {
        ID_BTN_PRESET_TRANS => {
            cfg.bg_opacity = 0;
        }
        ID_BTN_PRESET_DARK => {
            cfg.bg_color = "#0F172A".to_string();
            cfg.bg_opacity = 80;
            cfg.text_color = "#F8FAFC".to_string();
        }
        ID_BTN_PRESET_SOLID => {
            cfg.bg_color = "#111827".to_string();
            cfg.bg_opacity = 100;
            cfg.text_color = "#F8FAFC".to_string();
        }
        ID_BTN_PRESET_LIGHT => {
            cfg.bg_color = "#F8FAFC".to_string();
            cfg.bg_opacity = 88;
            cfg.text_color = "#0F172A".to_string();
        }
        _ => {}
    }
}

unsafe fn set_check(parent: HWND, id: i32, checked: bool) {
    if let Ok(ctrl) = GetDlgItem(parent, id) {
        SendMessageW(
            ctrl,
            BM_SETCHECK,
            WPARAM(if checked { BST_CHECKED } else { BST_UNCHECKED }),
            LPARAM(0),
        );
    }
}

unsafe fn set_combo(parent: HWND, id: i32, index: usize) {
    if let Ok(ctrl) = GetDlgItem(parent, id) {
        SendMessageW(ctrl, CB_SETCURSEL, WPARAM(index), LPARAM(0));
    }
}

unsafe fn set_slider(parent: HWND, id: i32, pos: i32) {
    if let Ok(ctrl) = GetDlgItem(parent, id) {
        SendMessageW(ctrl, TBM_SETPOS, WPARAM(1), LPARAM(pos as isize));
    }
}

unsafe fn set_text(parent: HWND, id: i32, text: &str) {
    if let Ok(ctrl) = GetDlgItem(parent, id) {
        let w = to_wide(text);
        let _ = SetWindowTextW(ctrl, PCWSTR(w.as_ptr()));
    }
}

unsafe fn set_ctrl_visible(parent: HWND, id: i32, visible: bool) {
    if let Ok(ctrl) = GetDlgItem(parent, id) {
        let _ = ShowWindow(ctrl, if visible { SW_SHOW } else { SW_HIDE });
    }
}

pub fn default_settings_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
