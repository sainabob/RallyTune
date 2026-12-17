//! 原生 Win32 图形界面（纯 FFI + GDI 自绘，无第三方依赖）
//!
//! 设计要点：
//! - 单窗口自绘：头部品牌区、状态卡片、逐项可勾选的优化列表、底部操作栏
//! - 每个优化项独立复选框，目标值动态显示（prerenderCacheThreshold 按磁盘剩余空间计算）
//! - 剪映运行中时弹出窗口内模态框：可手动关闭后自动继续，或由工具强制关闭
//! - 回滚：列出 backups/ 下的备份记录，二次确认后恢复并重启剪映
//! - 耗时操作放在工作线程，完成后通过自定义窗口消息回到界面线程刷新

use crate::*;
use std::ffi::c_void;
use std::fs;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

// ======================== Win32 类型 / 常量 ========================

type HWND = *mut c_void;
type HINSTANCE = *mut c_void;
type HDC = *mut c_void;
type HBRUSH = *mut c_void;
type HPEN = *mut c_void;
type HFONT = *mut c_void;
type HICON = *mut c_void;
type HCURSOR = *mut c_void;
type HGDIOBJ = *mut c_void;
type HMENU = *mut c_void;
type HBITMAP = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RECT {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct POINT {
    x: i32,
    y: i32,
}

#[repr(C)]
struct SIZE {
    cx: i32,
    cy: i32,
}

#[repr(C)]
struct MSG {
    hwnd: HWND,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    pt: POINT,
}

#[repr(C)]
struct PAINTSTRUCT {
    hdc: HDC,
    f_erase: i32,
    rc_paint: RECT,
    f_restore: i32,
    f_inc_update: i32,
    rgb_reserved: [u8; 32],
}

#[repr(C)]
struct WNDCLASSEXW {
    cb_size: u32,
    style: u32,
    lpfn_wnd_proc: Option<unsafe extern "system" fn(HWND, u32, usize, isize) -> isize>,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: HINSTANCE,
    h_icon: HICON,
    h_cursor: HCURSOR,
    hbr_background: HBRUSH,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
    h_icon_sm: HICON,
}

#[repr(C)]
struct TRACKMOUSEEVENT {
    cb_size: u32,
    dw_flags: u32,
    hwnd_track: HWND,
    dw_hover_time: u32,
}

#[repr(C)]
struct NOTIFYICONDATAW {
    cb_size: u32,
    h_wnd: HWND,
    u_id: u32,
    u_flags: u32,
    u_callback_message: u32,
    h_icon: HICON,
    sz_tip: [u16; 128],
    sz_info: [u16; 256],
    u_version: u32,
    sz_info_title: [u16; 64],
    dw_info_flags: u32,
    guid_item: [u8; 16],
    h_balloon_icon: HICON,
}

const WM_DESTROY: u32 = 0x0002;
const WM_PAINT: u32 = 0x000F;
const WM_CLOSE: u32 = 0x0010;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_SETCURSOR: u32 = 0x0020;
const WM_KEYDOWN: u32 = 0x0100;
const WM_TIMER: u32 = 0x0113;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_APP_DONE: u32 = 0x8001;
const WM_APP_TRAY: u32 = 0x8002;
const WM_APP_UPDATE: u32 = 0x8003;
const WM_APP_SHOW: u32 = 0x8004;
const WM_APP_REPORT: u32 = 0x8005;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_RBUTTONUP: u32 = 0x0205;

// 托盘图标
const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIF_MESSAGE: u32 = 0x01;
const NIF_ICON: u32 = 0x02;
const NIF_TIP: u32 = 0x04;
const NIF_INFO: u32 = 0x10;
const NIIF_INFO: u32 = 0x01;
const NIIF_WARNING: u32 = 0x02;
// 托盘菜单
const MF_STRING: u32 = 0x0000;
const MF_CHECKED: u32 = 0x0008;
const MF_SEPARATOR: u32 = 0x0800;
const TPM_RIGHTBUTTON: u32 = 0x0002;
const TPM_NONOTIFY: u32 = 0x0080;
const TPM_RETURNCMD: u32 = 0x0100;
const CMD_OPEN: u32 = 1;
const CMD_APPLY: u32 = 2;
const CMD_UPDATE: u32 = 3;
const CMD_AUTOSTART: u32 = 4;
const CMD_QUIT: u32 = 5;
// 窗口显示
const SW_HIDE: i32 = 0;
const SW_RESTORE: i32 = 9;
// 开机自启注册表
const HKCU_RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const AUTOSTART_VALUE: &str = "RallyTune";
const HKCU_KEY: usize = 0x8000_0001;
const KEY_SET_VALUE: u32 = 0x0002;
const KEY_QUERY_VALUE: u32 = 0x0001;
const REG_SZ_TYPE: u32 = 1;
const ERROR_ALREADY_EXISTS: u32 = 183;

const WS_OVERLAPPED: u32 = 0;
const WS_CAPTION: u32 = 0x00C0_0000;
const WS_SYSMENU: u32 = 0x0008_0000;
const WS_MINIMIZEBOX: u32 = 0x0002_0000;

const CS_HREDRAW: u32 = 0x0002;
const CS_VREDRAW: u32 = 0x0001;

const SW_SHOWNORMAL: i32 = 1;
const GWLP_USERDATA: i32 = -21;
const TME_LEAVE: u32 = 0x0000_0002;
const SPI_GETWORKAREA: u32 = 0x0030;
const HTCLIENT: u32 = 1;

const SRCCOPY: u32 = 0x00CC_0020;
const PS_SOLID: i32 = 0;
const TRANSPARENT: i32 = 1;

const DT_TOP: u32 = 0x0000;
const DT_LEFT: u32 = 0x0000;
const DT_CENTER: u32 = 0x0001;
const DT_RIGHT: u32 = 0x0002;
const DT_VCENTER: u32 = 0x0004;
const DT_WORDBREAK: u32 = 0x0010;
const DT_SINGLELINE: u32 = 0x0020;
const DT_NOPREFIX: u32 = 0x0800;
const DT_END_ELLIPSIS: u32 = 0x8000;

const TIMER_MANUAL: usize = 1;
const TIMER_MONITOR: usize = 2;
const TIMER_BOOT: usize = 3;
const TIMER_AUTO_UPDATE: usize = 4;
const TIMER_HEALTH: usize = 5;
const VK_ESCAPE: usize = 0x1B;

#[link(name = "kernel32")]
#[allow(non_snake_case)]
extern "system" {
    fn GetModuleHandleW(lp_module_name: *const u16) -> HINSTANCE;
    fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
    fn CreateMutexW(lp_mutex_attributes: *mut c_void, b_initial_owner: i32, lp_name: *const u16) -> *mut c_void;
    fn CloseHandle(h_object: isize) -> i32;
    fn GetLastError() -> u32;
    fn CreateFileW(
        lp_file_name: *const u16,
        dw_desired_access: u32,
        dw_share_mode: u32,
        lp_security_attributes: *mut c_void,
        dw_creation_disposition: u32,
        dw_flags_and_attributes: u32,
        h_template_file: *mut c_void,
    ) -> *mut c_void;
    fn SetStdHandle(n_std_handle: u32, h_handle: *mut c_void) -> i32;
}

#[link(name = "user32")]
#[allow(non_snake_case)]
extern "system" {
    fn RegisterClassExW(lp_wnd_class: *const WNDCLASSEXW) -> u16;
    fn CreateWindowExW(
        dw_ex_style: u32,
        lp_class_name: *const u16,
        lp_window_name: *const u16,
        dw_style: u32,
        x: i32,
        y: i32,
        n_width: i32,
        n_height: i32,
        h_wnd_parent: HWND,
        h_menu: HMENU,
        h_instance: HINSTANCE,
        lp_param: *mut c_void,
    ) -> HWND;
    fn DefWindowProcW(h_wnd: HWND, msg: u32, w_param: usize, l_param: isize) -> isize;
    fn ShowWindow(h_wnd: HWND, n_cmd_show: i32) -> i32;
    fn UpdateWindow(h_wnd: HWND) -> i32;
    fn GetMessageW(
        lp_msg: *mut MSG,
        h_wnd: HWND,
        w_msg_filter_min: u32,
        w_msg_filter_max: u32,
    ) -> i32;
    fn TranslateMessage(lp_msg: *const MSG) -> i32;
    fn DispatchMessageW(lp_msg: *const MSG) -> isize;
    fn PostQuitMessage(n_exit_code: i32);
    fn DestroyWindow(h_wnd: HWND) -> i32;
    fn PostMessageW(h_wnd: HWND, msg: u32, w_param: usize, l_param: isize) -> i32;
    fn LoadCursorW(h_instance: HINSTANCE, lp_cursor_name: *const u16) -> HCURSOR;
    fn LoadIconW(h_instance: HINSTANCE, lp_icon_name: *const u16) -> HICON;
    fn LoadImageW(
        h_inst: HINSTANCE,
        name: *const u16,
        type_: u32,
        cx: i32,
        cy: i32,
        fu_load: u32,
    ) -> HICON;
    fn DrawIconEx(
        hdc: HDC,
        x_left: i32,
        y_top: i32,
        h_icon: HICON,
        cx_width: i32,
        cy_width: i32,
        istep_if_ani_cur: u32,
        hbr_flicker_free_draw: HBRUSH,
        di_flags: u32,
    ) -> i32;
    fn SetCursor(h_cursor: HCURSOR) -> HCURSOR;
    fn BeginPaint(h_wnd: HWND, lp_paint: *mut PAINTSTRUCT) -> HDC;
    fn EndPaint(h_wnd: HWND, lp_paint: *const PAINTSTRUCT) -> i32;
    fn InvalidateRect(h_wnd: HWND, lp_rect: *const RECT, b_erase: i32) -> i32;
    fn GetClientRect(h_wnd: HWND, lp_rect: *mut RECT) -> i32;
    fn DrawTextW(
        hdc: HDC,
        lpch_text: *const u16,
        cch_text: i32,
        lprc: *mut RECT,
        format: u32,
    ) -> i32;
    fn SystemParametersInfoW(
        ui_action: u32,
        ui_param: u32,
        pv_param: *mut c_void,
        f_win_ini: u32,
    ) -> i32;
    fn AdjustWindowRectEx(lp_rect: *mut RECT, dw_style: u32, b_menu: i32, dw_ex_style: u32) -> i32;
    fn GetDpiForSystem() -> u32;
    fn SetProcessDpiAwarenessContext(value: isize) -> i32;
    fn SetProcessDPIAware() -> i32;
    fn SetTimer(
        h_wnd: HWND,
        n_id_event: usize,
        u_elapse: u32,
        lp_timer_func: Option<unsafe extern "system" fn(HWND, u32, usize, u32)>,
    ) -> usize;
    fn KillTimer(h_wnd: HWND, u_id_event: usize) -> i32;
    fn SetWindowLongPtrW(h_wnd: HWND, n_index: i32, dw_new_long: isize) -> isize;
    fn GetWindowLongPtrW(h_wnd: HWND, n_index: i32) -> isize;
    fn SetFocus(h_wnd: HWND) -> HWND;
    fn TrackMouseEvent(lp_event_track: *mut TRACKMOUSEEVENT) -> i32;
    fn FindWindowW(lp_class_name: *const u16, lp_window_name: *const u16) -> HWND;
    fn SetForegroundWindow(h_wnd: HWND) -> i32;
    fn CreatePopupMenu() -> HMENU;
    fn AppendMenuW(h_menu: HMENU, u_flags: u32, u_id_new_item: usize, lp_new_item: *const u16) -> i32;
    fn TrackPopupMenu(
        h_menu: HMENU,
        u_flags: u32,
        x: i32,
        y: i32,
        n_reserved: i32,
        h_wnd: HWND,
        prc_rect: *const RECT,
    ) -> i32;
    fn DestroyMenu(h_menu: HMENU) -> i32;
    fn GetCursorPos(lp_point: *mut POINT) -> i32;
}

#[link(name = "gdi32")]
#[allow(non_snake_case)]
extern "system" {
    fn CreateFontW(
        c_height: i32,
        c_width: i32,
        c_escapement: i32,
        c_orientation: i32,
        c_weight: i32,
        b_italic: u32,
        b_underline: u32,
        b_strike_out: u32,
        i_char_set: u32,
        i_out_precision: u32,
        i_clip_precision: u32,
        i_quality: u32,
        i_pitch_and_family: u32,
        psz_face_name: *const u16,
    ) -> HFONT;
    fn SelectObject(hdc: HDC, h: HGDIOBJ) -> HGDIOBJ;
    fn DeleteObject(ho: HGDIOBJ) -> i32;
    fn CreatePen(i_style: i32, c_width: i32, color: u32) -> HPEN;
    fn SetBkMode(hdc: HDC, mode: i32) -> i32;
    fn SetTextColor(hdc: HDC, color: u32) -> u32;
    fn MoveToEx(hdc: HDC, x: i32, y: i32, lppt: *mut POINT) -> i32;
    fn LineTo(hdc: HDC, x: i32, y: i32) -> i32;
    fn Polyline(hdc: HDC, apt: *const POINT, cpt: i32) -> i32;
    fn CreateCompatibleDC(hdc: HDC) -> HDC;
    fn CreateCompatibleBitmap(hdc: HDC, cx: i32, cy: i32) -> HBITMAP;
    fn BitBlt(
        hdc_dest: HDC,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        hdc_src: HDC,
        x1: i32,
        y1: i32,
        rop: u32,
    ) -> i32;
    fn DeleteDC(hdc: HDC) -> i32;
    fn GetTextExtentPoint32W(hdc: HDC, lp_string: *const u16, c: i32, lp_size: *mut SIZE) -> i32;
    fn GetDIBits(
        hdc: HDC,
        hbm: HBITMAP,
        start: u32,
        c_lines: u32,
        bits: *mut c_void,
        bmi: *const c_void,
        usage: u32,
    ) -> i32;
    fn SetDIBitsToDevice(
        hdc: HDC,
        x_dest: i32,
        y_dest: i32,
        w: i32,
        h: i32,
        x_src: i32,
        y_src: i32,
        y_start: i32,
        c_lines: u32,
        bits: *const c_void,
        bmi: *const c_void,
        color_use: u32,
    ) -> i32;
}

type DwmSetWindowAttributeFn =
    unsafe extern "system" fn(hwnd: HWND, attr: u32, pv: *const c_void, size: u32) -> i32;

/// 动态加载 dwmapi.dll（mingw 工具链未自带 dwmapi 导入库），失败时静默忽略
fn dwm_set_attr(hwnd: HWND, attr: u32, pv: *const c_void, size: u32) -> i32 {
    unsafe {
        let lib_name = to_wide("dwmapi.dll");
        let lib = LoadLibraryW(lib_name.as_ptr());
        if lib.is_null() {
            return -1;
        }
        // GetProcAddress 接收窄字符名称
        let sym = GetProcAddress(lib, b"DwmSetWindowAttribute\0".as_ptr());
        if sym.is_null() {
            return -1;
        }
        let f: DwmSetWindowAttributeFn = std::mem::transmute(sym);
        f(hwnd, attr, pv, size)
    }
}

#[link(name = "shell32")]
#[allow(non_snake_case)]
extern "system" {
    fn ShellExecuteW(
        h_wnd: HWND,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> isize;
    fn Shell_NotifyIconW(dw_message: u32, lp_data: *const NOTIFYICONDATAW) -> i32;
}

#[link(name = "advapi32")]
#[allow(non_snake_case)]
extern "system" {
    fn RegOpenKeyExW(
        h_key: usize,
        lp_sub_key: *const u16,
        ul_options: u32,
        sam_desired: u32,
        phk_result: *mut usize,
    ) -> i32;
    fn RegQueryValueExW(
        h_key: usize,
        lp_value_name: *const u16,
        lp_reserved: *mut u32,
        lp_type: *mut u32,
        lp_data: *mut u8,
        lpcb_data: *mut u32,
    ) -> i32;
    fn RegSetValueExW(
        h_key: usize,
        lp_value_name: *const u16,
        reserved: u32,
        dw_type: u32,
        lp_data: *const u8,
        cb_data: u32,
    ) -> i32;
    fn RegDeleteValueW(h_key: usize, lp_value_name: *const u16) -> i32;
    fn RegCloseKey(h_key: usize) -> i32;
}

// ======================== 运行参数 ========================

/// 图形界面启动参数
#[derive(Clone, Copy, Debug, Default)]
pub struct RunOptions {
    /// 启动后直接隐藏到系统托盘（`--tray`）
    pub start_hidden: bool,
    /// 由自动更新拉起的重启（`--updated`）
    pub updated: bool,
    /// 自动回退后的恢复进程（`--rolledback`）
    pub rolled_back: bool,
}

// ======================== 配色 ========================

const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}

// 深色玻璃 + 青蓝渐变（参考剪映专业版：深色底、背景光晕、圆角玻璃卡片）
const C_WHITE: u32 = rgb(255, 255, 255);
const C_TEXT: u32 = rgb(243, 245, 249);
const C_TEXT2: u32 = rgb(168, 176, 194);
const C_MUTED: u32 = rgb(112, 120, 140);
const C_ACCENT: u32 = rgb(88, 172, 255);
const C_ACCENT_SOFT: u32 = rgb(103, 232, 249);
const C_GRAD_TOP: u32 = rgb(84, 140, 255);
const C_GRAD_BOT: u32 = rgb(34, 200, 238);
const C_GREEN: u32 = rgb(52, 211, 153);
const C_AMBER: u32 = rgb(251, 191, 36);
const C_RED: u32 = rgb(248, 113, 113);

// ======================== 布局 ========================

const LOGICAL_W: f32 = 920.0;
const LOGICAL_H: f32 = 896.0;
const MAX_BACKUP_ROWS: usize = 6;
const PAD_X: f32 = 32.0;
const CARD_RAD: f32 = 16.0;
const ROW_H: f32 = 46.0;
const ROW_STEP: f32 = 50.0;
const LIST_TOP: f32 = 258.0;
const MONITOR_H: f32 = 46.0;
/// 自动更新检查间隔（毫秒）
const AUTO_UPDATE_TIMER_MS: u32 = 6 * 3600 * 1000;
/// 监视采样间隔（毫秒）
const MONITOR_INTERVAL_MS: u32 = 2000;
/// 内存中保留的历史采样点数（2 秒一个点，约 30 分钟）
const HISTORY_CAP: usize = 900;
/// 卡顿现场报告采样秒数
const REPORT_SECONDS: u32 = 30;

#[derive(Clone, Copy, Default, Debug)]
struct R {
    l: i32,
    t: i32,
    r: i32,
    b: i32,
}

impl R {
    fn new(l: i32, t: i32, w: i32, h: i32) -> R {
        R {
            l,
            t,
            r: l + w,
            b: t + h,
        }
    }
    fn w(&self) -> i32 {
        self.r - self.l
    }
    fn h(&self) -> i32 {
        self.b - self.t
    }
    fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.l && x < self.r && y >= self.t && y < self.b
    }
    fn to_rect(&self) -> RECT {
        RECT {
            left: self.l,
            top: self.t,
            right: self.r,
            bottom: self.b,
        }
    }
}

struct Layout {
    header: R,
    logo: R,
    status_card: R,
    disk_pill: R,
    section: R,
    select_all: R,
    list_card: R,
    items: Vec<R>,
    primary: R,
    rollback_btn: R,
    backups_btn: R,
    logs_btn: R,
    update_btn: R,
    monitor: R,
    advice_btn: R,
    support_btn: R,
    status_line: R,
}

fn compute_layout(scale: f32, item_count: usize) -> Layout {
    let i = |v: f32| -> i32 { (v * scale).round() as i32 };
    let content_w = LOGICAL_W - PAD_X * 2.0; // 856
    let list_pad = 6.0;
    let list_h = list_pad * 2.0 + item_count as f32 * ROW_STEP;
    let mut items = Vec::with_capacity(item_count);
    for idx in 0..item_count {
        items.push(R::new(
            i(PAD_X + list_pad),
            i(LIST_TOP + list_pad + idx as f32 * ROW_STEP),
            i(content_w - list_pad * 2.0),
            i(ROW_H),
        ));
    }
    let monitor_y = LIST_TOP + list_h + 12.0;
    let foot_y = monitor_y + MONITOR_H + 16.0;
    let sx = PAD_X + 232.0 + 10.0;
    let right = PAD_X + content_w;
    Layout {
        header: R::new(0, 0, i(LOGICAL_W), i(92.0)),
        logo: R::new(i(PAD_X), i(28.0), i(46.0), i(46.0)),
        status_card: R::new(i(PAD_X), i(100.0), i(content_w), i(104.0)),
        disk_pill: R::new(i(PAD_X + content_w - 300.0), i(116.0), i(272.0), i(72.0)),
        section: R::new(i(PAD_X), i(218.0), i(content_w), i(32.0)),
        select_all: R::new(i(PAD_X + content_w - 96.0), i(217.0), i(96.0), i(30.0)),
        list_card: R::new(i(PAD_X), i(LIST_TOP), i(content_w), i(list_h)),
        items,
        primary: R::new(i(PAD_X), i(foot_y), i(232.0), i(46.0)),
        rollback_btn: R::new(i(sx), i(foot_y + 1.0), i(118.0), i(44.0)),
        backups_btn: R::new(i(sx + 128.0), i(foot_y + 1.0), i(140.0), i(44.0)),
        logs_btn: R::new(i(sx + 128.0 + 150.0), i(foot_y + 1.0), i(112.0), i(44.0)),
        update_btn: R::new(i(right - 118.0), i(foot_y + 1.0), i(118.0), i(44.0)),
        monitor: R::new(i(PAD_X), i(monitor_y), i(content_w), i(MONITOR_H)),
        advice_btn: R::new(i(right - 16.0 - 112.0), i(monitor_y + 7.0), i(112.0), i(32.0)),
        support_btn: R::new(i(right - 16.0 - 112.0 - 6.0 - 88.0), i(monitor_y + 7.0), i(88.0), i(32.0)),
        status_line: R::new(i(PAD_X), i(foot_y + 60.0), i(content_w), i(24.0)),
    }
}

struct Fonts {
    brand: HFONT,
    brand_sub: HFONT,
    chip: HFONT,
    section: HFONT,
    item: HFONT,
    desc: HFONT,
    key: HFONT,
    val: HFONT,
    val_bold: HFONT,
    btn: HFONT,
    small: HFONT,
    tiny: HFONT,
    disk_num: HFONT,
    modal_title: HFONT,
    modal_body: HFONT,
}

fn make_font(pt: f32, weight: i32, scale: f32) -> HFONT {
    let height = -((pt * 96.0 / 72.0 * scale).round() as i32).max(1);
    let face = to_wide("Microsoft YaHei UI");
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            face.as_ptr(),
        )
    }
}

impl Fonts {
    fn new(scale: f32) -> Fonts {
        Fonts {
            brand: make_font(18.5, 700, scale),
            brand_sub: make_font(8.5, 400, scale),
            chip: make_font(9.0, 600, scale),
            section: make_font(12.5, 700, scale),
            item: make_font(10.0, 600, scale),
            desc: make_font(8.5, 400, scale),
            key: make_font(7.5, 400, scale),
            val: make_font(8.5, 400, scale),
            val_bold: make_font(8.5, 700, scale),
            btn: make_font(10.0, 600, scale),
            small: make_font(8.5, 400, scale),
            tiny: make_font(7.5, 400, scale),
            disk_num: make_font(13.0, 700, scale),
            modal_title: make_font(13.0, 700, scale),
            modal_body: make_font(9.5, 400, scale),
        }
    }

    fn destroy(&self) {
        unsafe {
            for f in [
                self.brand,
                self.brand_sub,
                self.chip,
                self.section,
                self.item,
                self.desc,
                self.key,
                self.val,
                self.val_bold,
                self.btn,
                self.small,
                self.tiny,
                self.disk_num,
                self.modal_title,
                self.modal_body,
            ] {
                DeleteObject(f);
            }
        }
    }
}

// ======================== 交互状态 ========================

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum StatusKind {
    Info,
    Ok,
    Warn,
    Err,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    None,
    Item(usize),
    SelectAll,
    Primary,
    Rollback,
    OpenBackups,
    OpenLogs,
    Advice,
    Support,
    CheckUpdate,
    History,
    ModalBtn(usize),
    ModalItem(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BtnStyle {
    Primary,
    Secondary,
    Danger,
    DangerOutline,
}

#[derive(Clone)]
enum Modal {
    ConfirmClose { keys: Vec<String> },
    WaitingClose { keys: Vec<String> },
    BackupPicker { backups: Vec<BackupEntry> },
    ConfirmRollback { backup: BackupEntry },
    Info { title: String, body: String },
    /// 运行监视与优化建议
    Advice { hints: Vec<monitor::Advice>, can_apply: bool },
    /// 发现新版本，询问是否下载安装
    ConfirmUpdate { info: updater::ReleaseInfo },
    /// 下载 / 安装进度（不可取消）
    Updating { title: String, message: String, progress: Option<f32> },
    /// 性能曲线与历史（数据直接读取 app.history）
    History,
    /// 正在采集 30 秒卡顿现场报告
    Reporting { pct: u8 },
    /// 卡顿现场报告已生成
    ReportDone { summary: String, path: PathBuf },
}

#[derive(Clone)]
enum UpdateUi {
    Idle,
    Checking,
    UpToDate,
    Available(updater::ReleaseInfo),
    Downloading {
        info: updater::ReleaseInfo,
        pct: Option<u8>,
    },
    Failed,
}

enum UpdateEvent {
    Checked {
        outcome: Result<updater::CheckOutcome, String>,
        manual: bool,
    },
    Progress {
        downloaded: u64,
        total: Option<u64>,
    },
    DownloadFailed(String),
    InstallFailed(String),
    /// 新版本已替换并启动（旧进程隐藏窗口，进入监管阶段）
    InstallReady,
    /// 新版本已通过监管确认（旧进程可以退出）
    HandoffDone,
}

enum WorkerJob {
    Optimize {
        keys: Vec<String>,
        close_method: &'static str,
        kill_first: bool,
    },
    Rollback {
        path: PathBuf,
    },
}

struct WorkerResult {
    kind: StatusKind,
    msg: String,
    last_log: Option<PathBuf>,
}

struct App {
    hwnd: HWND,
    scale: f32,
    fonts: Fonts,
    cursor_arrow: HCURSOR,
    cursor_hand: HCURSOR,
    hover: Hit,
    logo_icon: HICON,
    bg: Vec<u32>,
    bg_w: i32,
    bg_h: i32,
    tracking: bool,
    busy: bool,
    modal: Option<Modal>,
    items: Vec<ResolvedItem>,
    checked: Vec<bool>,
    jianying: Vec<ProcInfo>,
    exe_info: Option<(PathBuf, &'static str)>,
    config_file: PathBuf,
    config_exists: bool,
    disk: Option<DiskInfo>,
    status_msg: String,
    status_kind: StatusKind,
    last_log: Option<PathBuf>,
    result: Arc<Mutex<Option<WorkerResult>>>,
    // ---- 后台监视 / 托盘 / 自动更新 ----
    sampler: monitor::Sampler,
    metrics: monitor::Metrics,
    advice: Vec<monitor::Advice>,
    hidden: bool,
    exiting: bool,
    tray_added: bool,
    tray_icon: HICON,
    last_tray_tip: String,
    last_alert_sig: String,
    last_alert_at: Option<Instant>,
    update: UpdateUi,
    update_events: Arc<Mutex<Vec<UpdateEvent>>>,
    autostart: bool,
    /// 已把控制权交接给新版本、正在监管（隐藏旧窗口，不再刷新托盘与气泡）
    handoff: bool,
    // ---- 历史曲线 / 卡顿报告 ----
    history: monitor::History,
    history_path: PathBuf,
    report_progress: Arc<AtomicU32>,
    report_result: Arc<Mutex<Option<Result<(PathBuf, String), String>>>>,
}


// ======================== 托盘 / 开机自启 / 更新 辅助函数 ========================

fn copy_wide(dst: &mut [u16], s: &str) {
    let mut n = 0usize;
    for (i, u) in s.encode_utf16().enumerate() {
        if i + 1 >= dst.len() {
            break;
        }
        dst[i] = u;
        n = i + 1;
    }
    dst[n] = 0;
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

fn tray_data(hwnd: HWND, hicon: HICON) -> NOTIFYICONDATAW {
    let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    d.cb_size = size_of::<NOTIFYICONDATAW>() as u32;
    d.h_wnd = hwnd;
    d.u_id = 1;
    d.h_icon = hicon;
    d
}

fn tray_add_icon(hwnd: HWND, hicon: HICON, tip: &str) -> bool {
    let mut d = tray_data(hwnd, hicon);
    d.u_flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    d.u_callback_message = WM_APP_TRAY;
    copy_wide(&mut d.sz_tip, &truncate_chars(tip, 120));
    unsafe { Shell_NotifyIconW(NIM_ADD, &d) != 0 }
}

fn tray_modify_tip(hwnd: HWND, hicon: HICON, tip: &str) {
    let mut d = tray_data(hwnd, hicon);
    d.u_flags = NIF_TIP;
    copy_wide(&mut d.sz_tip, &truncate_chars(tip, 120));
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &d);
    }
}

fn tray_remove_icon(hwnd: HWND) {
    let d = tray_data(hwnd, ptr::null_mut());
    unsafe {
        Shell_NotifyIconW(NIM_DELETE, &d);
    }
}

fn tray_show_balloon(hwnd: HWND, title: &str, body: &str, warning: bool) {
    let mut d = tray_data(hwnd, ptr::null_mut());
    d.u_flags = NIF_INFO;
    copy_wide(&mut d.sz_info_title, &truncate_chars(title, 60));
    copy_wide(&mut d.sz_info, &truncate_chars(body, 240));
    d.dw_info_flags = if warning { NIIF_WARNING } else { NIIF_INFO };
    d.u_version = 10000; // 传统托盘模式下该字段表示气泡停留毫秒数
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &d);
    }
}

fn autostart_query() -> bool {
    unsafe {
        let sub = to_wide(HKCU_RUN_KEY);
        let mut key: usize = 0;
        if RegOpenKeyExW(HKCU_KEY, sub.as_ptr(), 0, KEY_QUERY_VALUE, &mut key) != 0 {
            return false;
        }
        let val = to_wide(AUTOSTART_VALUE);
        let mut size: u32 = 0;
        let ok = RegQueryValueExW(
            key,
            val.as_ptr(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut size,
        );
        RegCloseKey(key);
        ok == 0 && size > 0
    }
}

fn autostart_set(enable: bool) -> Result<(), String> {
    unsafe {
        let sub = to_wide(HKCU_RUN_KEY);
        let mut key: usize = 0;
        let rc = RegOpenKeyExW(HKCU_KEY, sub.as_ptr(), 0, KEY_SET_VALUE, &mut key);
        if rc != 0 {
            return Err(format!("无法打开开机启动注册表项（错误 {}）", rc));
        }
        let val = to_wide(AUTOSTART_VALUE);
        let res = if enable {
            let exe = std::env::current_exe().map_err(|e| format!("无法定位当前程序：{}", e))?;
            let cmd = format!("\"{}\" --tray", exe.display());
            let data = to_wide(&cmd);
            RegSetValueExW(
                key,
                val.as_ptr(),
                0,
                REG_SZ_TYPE,
                data.as_ptr() as *const u8,
                (data.len() * 2) as u32,
            )
        } else {
            let rc = RegDeleteValueW(key, val.as_ptr());
            // ERROR_FILE_NOT_FOUND = 2：本来就没有，视为成功
            if rc == 2 {
                0
            } else {
                rc
            }
        };
        RegCloseKey(key);
        if res != 0 {
            Err(format!("写入开机启动项失败（错误 {}）", res))
        } else {
            Ok(())
        }
    }
}

/// 按显示宽度折行（ASCII 记 1，其余字符记 2）
fn wrap_units(text: &str, max_units: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;
    for ch in text.chars() {
        if ch == '\n' {
            lines.push(std::mem::take(&mut cur));
            cur_w = 0;
            continue;
        }
        let w = if ch.is_ascii() { 1 } else { 2 };
        if cur_w + w > max_units && !cur.is_empty() {
            lines.push(std::mem::take(&mut cur));
            cur_w = 0;
            if ch == ' ' {
                continue;
            }
        }
        cur.push(ch);
        cur_w += w;
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    lines
}

/// 把建议列表折成带圆点的弹窗行：(文本, 级别)
fn advice_lines(hints: &[monitor::Advice]) -> Vec<(String, monitor::Level)> {
    let mut out = Vec::new();
    for h in hints {
        for (i, line) in wrap_units(&h.text, 86).into_iter().enumerate() {
            let prefix = if i == 0 { "● " } else { "   " };
            out.push((format!("{}{}", prefix, line), h.level));
        }
    }
    out
}

/// 更新确认弹窗正文
fn confirm_update_lines(info: &updater::ReleaseInfo) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(format!(
        "当前版本 v{}  →  新版本 v{}",
        updater::CURRENT_VERSION,
        info.version
    ));
    lines.push(String::new());
    let notes = updater::summarize_notes(&info.notes, 4, 60);
    if notes.is_empty() {
        lines.push("本次更新包含功能改进与问题修复。".to_string());
    } else {
        lines.push("更新说明：".to_string());
        for n in notes {
            for l in wrap_units(&format!("· {}", n), 88) {
                lines.push(l);
            }
        }
    }
    lines.push(String::new());
    lines.push("下载完成后会自动校验 SHA-256，并重启到新版本。".to_string());
    lines
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn update_state_file() -> PathBuf {
    crate::state_dir().join("update_last_check.txt")
}

/// 单实例互斥体句柄（进程级；自动更新交接新版本前会主动释放）
static INSTANCE_MUTEX: AtomicIsize = AtomicIsize::new(0);

/// 释放单实例互斥体（返回原句柄值，0 表示未持有）
fn take_instance_mutex() -> isize {
    let h = INSTANCE_MUTEX.swap(0, Ordering::SeqCst);
    if h != 0 {
        unsafe {
            CloseHandle(h as isize);
        }
    }
    h
}

/// 更新失败时重新占住单实例互斥体
fn restore_instance_mutex() {
    if INSTANCE_MUTEX.load(Ordering::SeqCst) != 0 {
        return;
    }
    unsafe {
        let name = to_wide("Local\\RallyTune_SingleInstance");
        let h = CreateMutexW(ptr::null_mut(), 0, name.as_ptr());
        if !h.is_null() {
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(h as isize);
            } else {
                INSTANCE_MUTEX.store(h as isize, Ordering::SeqCst);
            }
        }
    }
}

fn push_update_event(events: &Arc<Mutex<Vec<UpdateEvent>>>, ev: UpdateEvent, hwnd_val: isize) {
    let is_progress = matches!(ev, UpdateEvent::Progress { .. });
    if let Ok(mut q) = events.lock() {
        // 连续进度事件只保留最新一条，避免界面线程积压
        if is_progress && matches!(q.last(), Some(UpdateEvent::Progress { .. })) {
            q.pop();
        }
        q.push(ev);
    }
    unsafe {
        PostMessageW(hwnd_val as HWND, WM_APP_UPDATE, 0, 0);
    }
}

impl App {
    fn new(
        hwnd: HWND,
        scale: f32,
        fonts: Fonts,
        cursor_arrow: HCURSOR,
        cursor_hand: HCURSOR,
    ) -> App {
        // 头部品牌区使用 exe 内嵌的应用图标（资源 ID 101），按 DPI 取合适尺寸
        let logo_px = (46.0 * scale).round() as i32;
        let logo_icon = unsafe {
            let hinst = GetModuleHandleW(ptr::null());
            let h = LoadImageW(hinst, 101 as *const u16, 1 /* IMAGE_ICON */, logo_px, logo_px, 0x8000 /* LR_SHARED */);
            if h.is_null() {
                LoadIconW(hinst, 101 as *const u16)
            } else {
                h
            }
        };
        // 托盘使用 32px 小图标（同样来自资源 ID 101）
        let tray_icon = unsafe {
            let hinst = GetModuleHandleW(ptr::null());
            let h = LoadImageW(hinst, 101 as *const u16, 1, 32, 32, 0x8000);
            if h.is_null() {
                logo_icon
            } else {
                h
            }
        };
        let (bg_w, bg_h, bg) = unsafe {
            let mut cr = RECT::default();
            GetClientRect(hwnd, &mut cr);
            let w = cr.right - cr.left;
            let h = cr.bottom - cr.top;
            let bg = if w > 0 && h > 0 {
                build_background(w, h)
            } else {
                Vec::new()
            };
            (w, h, bg)
        };
        let history_path = crate::state_dir().join("monitor_history.csv");
        monitor::compact_history(&history_path, HISTORY_CAP);
        let history = monitor::History::from_samples(
            monitor::load_history(&history_path, HISTORY_CAP),
            HISTORY_CAP,
        );
        App {
            hwnd,
            scale,
            fonts,
            cursor_arrow,
            cursor_hand,
            hover: Hit::None,
            logo_icon,
            bg,
            bg_w,
            bg_h,
            tracking: false,
            busy: false,
            modal: None,
            items: Vec::new(),
            checked: Vec::new(),
            jianying: Vec::new(),
            exe_info: None,
            config_file: config_path(),
            config_exists: false,
            disk: None,
            status_msg: "优化前会自动备份配置，可随时回滚。".to_string(),
            status_kind: StatusKind::Info,
            last_log: None,
            result: Arc::new(Mutex::new(None)),
            sampler: monitor::Sampler::new(),
            metrics: monitor::Metrics::default(),
            advice: Vec::new(),
            hidden: false,
            exiting: false,
            tray_added: false,
            tray_icon,
            last_tray_tip: String::new(),
            last_alert_sig: String::new(),
            last_alert_at: None,
            update: UpdateUi::Idle,
            update_events: Arc::new(Mutex::new(Vec::new())),
            autostart: autostart_query(),
            handoff: false,
            history,
            history_path,
            report_progress: Arc::new(AtomicU32::new(0)),
            report_result: Arc::new(Mutex::new(None)),
        }
    }

    fn i(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    fn invalidate(&self) {
        unsafe {
            InvalidateRect(self.hwnd, ptr::null(), 0);
        }
    }

    fn set_status(&mut self, msg: impl Into<String>, kind: StatusKind) {
        self.status_msg = msg.into();
        self.status_kind = kind;
        self.invalidate();
    }

    /// 重新读取进程状态、配置与磁盘空间；勾选状态重置为“需要修改的项”
    fn refresh(&mut self) {
        self.config_file = config_path();
        self.config_exists = self.config_file.is_file();
        self.exe_info = find_jianying_exe_detailed();
        self.jianying = is_jianying_running();
        let content = fs::read_to_string(&self.config_file).ok();
        self.disk = content.as_deref().and_then(prerender_disk_info);
        self.items = match &content {
            Some(c) => resolve_items_from(c),
            None => resolve_items_from(""),
        };
        self.checked = self.items.iter().map(|it| it.needs_change()).collect();
        self.refresh_advice();
    }

    fn selected_count(&self) -> usize {
        self.items
            .iter()
            .enumerate()
            .filter(|(i, it)| self.checked.get(*i).copied().unwrap_or(false) && it.needs_change())
            .count()
    }

    fn all_checked(&self) -> bool {
        !self.checked.is_empty() && self.checked.iter().all(|b| *b)
    }

    fn hit_test(&self, x: i32, y: i32) -> Hit {
        if self.busy {
            return Hit::None;
        }
        if let Some(modal) = &self.modal {
            let (_, buttons, items) = modal_geometry(self.scale, modal);
            for (idx, b) in buttons.iter().enumerate() {
                if b.contains(x, y) {
                    return Hit::ModalBtn(idx);
                }
            }
            for (idx, it) in items.iter().enumerate() {
                if it.contains(x, y) {
                    return Hit::ModalItem(idx);
                }
            }
            return Hit::None;
        }
        let layout = compute_layout(self.scale, self.items.len());
        for (idx, r) in layout.items.iter().enumerate() {
            if r.contains(x, y) {
                return Hit::Item(idx);
            }
        }
        if layout.select_all.contains(x, y) {
            return Hit::SelectAll;
        }
        if layout.primary.contains(x, y) {
            return Hit::Primary;
        }
        if layout.rollback_btn.contains(x, y) {
            return Hit::Rollback;
        }
        if layout.backups_btn.contains(x, y) {
            return Hit::OpenBackups;
        }
        if layout.logs_btn.contains(x, y) {
            return Hit::OpenLogs;
        }
        if layout.advice_btn.contains(x, y) {
            return Hit::Advice;
        }
        if layout.support_btn.contains(x, y) {
            return Hit::Support;
        }
        if layout.update_btn.contains(x, y) {
            return Hit::CheckUpdate;
        }
        if layout.monitor.contains(x, y) {
            return Hit::History;
        }
        Hit::None
    }

    fn on_mouse_move(&mut self, x: i32, y: i32) {
        if !self.tracking {
            let mut tme = TRACKMOUSEEVENT {
                cb_size: size_of::<TRACKMOUSEEVENT>() as u32,
                dw_flags: TME_LEAVE,
                hwnd_track: self.hwnd,
                dw_hover_time: 0,
            };
            unsafe {
                TrackMouseEvent(&mut tme);
            }
            self.tracking = true;
        }
        let hit = self.hit_test(x, y);
        if hit != self.hover {
            self.hover = hit;
            self.invalidate();
        }
    }

    fn on_click(&mut self, x: i32, y: i32) {
        if self.busy {
            return;
        }
        let hit = self.hit_test(x, y);
        match hit {
            Hit::Item(idx) => {
                if let Some(b) = self.checked.get_mut(idx) {
                    *b = !*b;
                }
                self.invalidate();
            }
            Hit::SelectAll => {
                let target = !self.all_checked();
                for b in self.checked.iter_mut() {
                    *b = target;
                }
                self.invalidate();
            }
            Hit::Primary => self.on_primary(),
            Hit::Rollback => self.open_rollback_modal(),
            Hit::OpenBackups => {
                let dir = backup_dir();
                let _ = fs::create_dir_all(&dir);
                self.open_path(&dir);
            }
            Hit::OpenLogs => match latest_log() {
                Some(p) => self.open_path(&p),
                None => {
                    self.set_status("暂无运行日志，完成一次优化或回滚后会生成", StatusKind::Info)
                }
            },
            Hit::Advice => self.open_advice_modal(),
            Hit::Support => self.open_support_modal(),
            Hit::CheckUpdate => self.on_update_click(),
            Hit::History => self.open_history_modal(),
            Hit::ModalBtn(idx) => self.on_modal_button(idx),
            Hit::ModalItem(idx) => self.on_modal_item(idx),
            Hit::None => {}
        }
    }

    fn on_primary(&mut self) {
        if !self.config_exists {
            self.set_status(
                format!(
                    "未找到配置文件：{}，请先启动一次剪映",
                    self.config_file.display()
                ),
                StatusKind::Err,
            );
            return;
        }
        let selected: Vec<String> = self
            .items
            .iter()
            .enumerate()
            .filter(|(i, it)| self.checked.get(*i).copied().unwrap_or(false) && it.needs_change())
            .map(|(_, it)| it.key.clone())
            .collect();
        if selected.is_empty() {
            if self.checked.iter().any(|b| *b) {
                self.set_status("所选项目均已是目标值，无需修改", StatusKind::Warn);
            } else {
                self.set_status("请先勾选要优化的项目", StatusKind::Warn);
            }
            return;
        }

        // 点击时重新检测，避免界面状态过期
        let running = is_jianying_running();
        self.jianying = running.clone();
        if running.is_empty() {
            self.start_worker(WorkerJob::Optimize {
                keys: selected,
                close_method: "剪映未运行",
                kill_first: false,
            });
        } else {
            self.modal = Some(Modal::ConfirmClose { keys: selected });
            self.status_msg = format!("剪映正在运行（{} 个进程），请选择关闭方式", running.len());
            self.status_kind = StatusKind::Warn;
            self.invalidate();
        }
    }

    fn open_rollback_modal(&mut self) {
        let backups: Vec<BackupEntry> = list_backups().into_iter().take(MAX_BACKUP_ROWS).collect();
        if backups.is_empty() {
            self.modal = Some(Modal::Info {
                title: "回滚配置".to_string(),
                body: format!("暂无备份记录。\n备份保存在：{}", backup_dir().display()),
            });
        } else {
            self.modal = Some(Modal::BackupPicker { backups });
        }
        self.invalidate();
    }

    fn on_modal_button(&mut self, idx: usize) {
        let modal = match self.modal.clone() {
            Some(m) => m,
            None => return,
        };
        match modal {
            Modal::ConfirmClose { keys } => match idx {
                0 => {
                    // 手动关闭：进入等待态并轮询
                    self.modal = Some(Modal::WaitingClose { keys });
                    unsafe {
                        SetTimer(self.hwnd, TIMER_MANUAL, 500, None);
                    }
                    self.set_status(
                        "请手动退出剪映（系统托盘图标右键 → 退出），退出后自动继续…",
                        StatusKind::Info,
                    );
                }
                1 => {
                    self.modal = None;
                    self.start_worker(WorkerJob::Optimize {
                        keys,
                        close_method: "工具强制关闭",
                        kill_first: true,
                    });
                }
                _ => {
                    self.modal = None;
                    self.set_status("已取消操作", StatusKind::Info);
                }
            },
            Modal::WaitingClose { .. } => {
                self.stop_manual_timer();
                self.modal = None;
                self.set_status("已取消操作", StatusKind::Info);
            }
            Modal::BackupPicker { .. } => {
                self.modal = None;
                self.set_status("已取消回滚", StatusKind::Info);
            }
            Modal::ConfirmRollback { backup } => {
                if idx == 0 {
                    self.modal = None;
                    self.set_status("已取消回滚", StatusKind::Info);
                } else {
                    self.modal = None;
                    self.start_worker(WorkerJob::Rollback { path: backup.path });
                }
            }
            Modal::Info { .. } => {
                self.modal = None;
                self.invalidate();
            }
            Modal::Advice { can_apply, .. } => match idx {
                0 => {
                    self.modal = None;
                    self.invalidate();
                }
                1 => self.start_lag_report(),
                _ => {
                    self.modal = None;
                    if can_apply {
                        self.on_primary();
                    } else {
                        self.invalidate();
                    }
                }
            },
            Modal::ConfirmUpdate { info } => {
                if idx == 1 {
                    self.modal = None;
                    self.start_download(info);
                } else {
                    self.modal = None;
                    self.set_status(
                        "已暂缓更新，可随时点击“升级”按钮再次安装",
                        StatusKind::Info,
                    );
                }
            }
            Modal::Updating { .. } => {}
            Modal::History => {
                if idx == 1 {
                    self.start_lag_report();
                } else {
                    self.modal = None;
                    self.invalidate();
                }
            }
            Modal::Reporting { .. } => {}
            Modal::ReportDone { path, .. } => {
                self.modal = None;
                if idx == 1 {
                    self.open_path(&path);
                } else {
                    self.invalidate();
                }
            }
        }
    }

    fn on_modal_item(&mut self, idx: usize) {
        let backup = match &self.modal {
            Some(Modal::BackupPicker { backups }) => backups.get(idx).cloned(),
            _ => None,
        };
        if let Some(b) = backup {
            self.modal = Some(Modal::ConfirmRollback { backup: b });
            self.invalidate();
        }
    }

    fn on_escape(&mut self) {
        if self.busy {
            return;
        }
        if self.modal.is_some() {
            // 下载/安装更新、采集卡顿报告过程中不允许按 Esc 中断
            if matches!(
                self.modal,
                Some(Modal::Updating { .. }) | Some(Modal::Reporting { .. })
            ) {
                return;
            }
            self.stop_manual_timer();
            self.modal = None;
            self.set_status("已取消操作", StatusKind::Info);
        }
    }

    fn stop_manual_timer(&self) {
        unsafe {
            KillTimer(self.hwnd, TIMER_MANUAL);
        }
    }

    fn on_timer(&mut self, id: usize) {
        match id {
            TIMER_MANUAL => self.on_wait_close_timer(),
            TIMER_MONITOR => self.on_monitor_tick(),
            TIMER_BOOT => {
                unsafe {
                    KillTimer(self.hwnd, TIMER_BOOT);
                }
                self.maybe_auto_check();
            }
            TIMER_AUTO_UPDATE => self.maybe_auto_check(),
            TIMER_HEALTH => {
                unsafe {
                    KillTimer(self.hwnd, TIMER_HEALTH);
                }
                // 启动自检通过：清理待确认标记与旧版本文件
                if let Ok(cur) = std::env::current_exe() {
                    let state = crate::state_dir();
                    updater::confirm_healthy(&updater::pending_file(&state), &cur);
                }
            }
            _ => {}
        }
    }

    fn on_wait_close_timer(&mut self) {
        let keys = match &self.modal {
            Some(Modal::WaitingClose { keys }) => keys.clone(),
            _ => {
                self.stop_manual_timer();
                return;
            }
        };
        let running = is_jianying_running();
        if running.is_empty() {
            self.stop_manual_timer();
            self.jianying = running;
            self.start_worker(WorkerJob::Optimize {
                keys,
                close_method: "用户手动关闭",
                kill_first: false,
            });
        } else if running.len() != self.jianying.len() {
            self.jianying = running;
            self.invalidate();
        }
    }

    fn start_worker(&mut self, job: WorkerJob) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.modal = None;
        self.hover = Hit::None;
        self.stop_manual_timer();
        self.status_msg = "正在处理，请稍候…".to_string();
        self.status_kind = StatusKind::Info;
        self.invalidate();

        let hwnd_val = self.hwnd as isize;
        let slot = self.result.clone();
        thread::spawn(move || {
            let res = match job {
                WorkerJob::Optimize {
                    keys,
                    close_method,
                    kill_first,
                } => run_optimize_job(keys, close_method, kill_first),
                WorkerJob::Rollback { path } => run_rollback_job(path),
            };
            if let Ok(mut guard) = slot.lock() {
                *guard = Some(res);
            }
            unsafe {
                PostMessageW(hwnd_val as HWND, WM_APP_DONE, 0, 0);
            }
        });
    }

    fn on_worker_done(&mut self) {
        let res = self.result.lock().ok().and_then(|mut g| g.take());
        self.busy = false;
        if let Some(r) = res {
            if r.kind == StatusKind::Ok {
                let label = if r.msg.starts_with("优化完成") {
                    Some("应用优化")
                } else if r.msg.starts_with("回滚完成") {
                    Some("回滚配置")
                } else {
                    None
                };
                if let Some(l) = label {
                    self.history.mark(unix_now(), l);
                }
            }
            self.status_kind = r.kind;
            self.status_msg = r.msg;
            if r.last_log.is_some() {
                self.last_log = r.last_log;
            }
        }
        self.refresh();
        self.invalidate();
    }

    fn open_path(&mut self, path: &Path) {
        let wide_path = to_wide(&path.to_string_lossy());
        let op = to_wide("open");
        let r = unsafe {
            ShellExecuteW(
                self.hwnd,
                op.as_ptr(),
                wide_path.as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if r <= 32 {
            self.set_status(format!("无法打开：{}", path.display()), StatusKind::Err);
        } else {
            self.set_status(format!("已打开：{}", path.display()), StatusKind::Info);
        }
    }

    // ==================== 系统托盘 / 后台运行 ====================

    fn init_runtime(&mut self, opts: RunOptions) {
        self.metrics = self.sampler.sample();
        self.refresh_advice();
        self.tray_added = tray_add_icon(self.hwnd, self.tray_icon, &self.tray_tip_text());
        self.last_tray_tip = self.tray_tip_text();
        self.autostart = autostart_query();
        unsafe {
            SetTimer(self.hwnd, TIMER_MONITOR, MONITOR_INTERVAL_MS, None);
            SetTimer(self.hwnd, TIMER_BOOT, 6000, None);
            SetTimer(self.hwnd, TIMER_AUTO_UPDATE, AUTO_UPDATE_TIMER_MS, None);
        }
        let _ = opts;
    }

    fn tray_tip_text(&self) -> String {
        if self.metrics.running {
            format!(
                "RallyTune · 剪映运行中 · CPU {:.0}% · 内存 {:.1}GB",
                self.metrics.cpu_pct,
                self.metrics.mem_bytes as f64 / BYTES_PER_GB as f64
            )
        } else {
            "RallyTune · 后台监视剪映运行状态".to_string()
        }
    }

    fn balloon(&self, title: &str, body: &str, warning: bool) {
        if self.tray_added {
            tray_show_balloon(self.hwnd, title, body, warning);
        }
    }

    fn remove_tray(&mut self) {
        if self.tray_added {
            tray_remove_icon(self.hwnd);
            self.tray_added = false;
        }
    }

    fn show_window(&mut self) {
        self.hidden = false;
        unsafe {
            ShowWindow(self.hwnd, SW_RESTORE);
            ShowWindow(self.hwnd, SW_SHOWNORMAL);
            SetForegroundWindow(self.hwnd);
        }
        self.invalidate();
    }

    fn hide_to_tray(&mut self) {
        self.hidden = true;
        self.last_alert_sig.clear();
        self.last_alert_at = None;
        unsafe {
            ShowWindow(self.hwnd, SW_HIDE);
        }
        self.balloon(
            "RallyTune 仍在后台运行",
            "正在监视剪映运行状态，发现卡顿风险时会给出优化建议。双击托盘图标可重新打开窗口。",
            false,
        );
    }

    fn exit_app(&mut self) {
        self.exiting = true;
        self.remove_tray();
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }

    fn on_destroy(&mut self) {
        self.remove_tray();
        unsafe {
            for id in [TIMER_MANUAL, TIMER_MONITOR, TIMER_BOOT, TIMER_AUTO_UPDATE, TIMER_HEALTH] {
                KillTimer(self.hwnd, id);
            }
        }
    }

    fn toggle_autostart(&mut self) {
        let target = !self.autostart;
        match autostart_set(target) {
            Ok(()) => {
                self.autostart = target;
                self.set_status(
                    if target {
                        "已开启开机自动启动：登录 Windows 后将在托盘后台监视剪映"
                    } else {
                        "已关闭开机自动启动"
                    },
                    StatusKind::Ok,
                );
            }
            Err(e) => self.set_status(format!("设置开机自启动失败：{}", e), StatusKind::Err),
        }
    }

    fn show_tray_menu(&mut self) {
        let label_open = to_wide("打开 RallyTune");
        let label_apply = to_wide("应用推荐优化…");
        let update_label = match &self.update {
            UpdateUi::Checking => "正在检查更新…".to_string(),
            UpdateUi::Downloading { pct, .. } => match pct {
                Some(p) => format!("正在下载更新 {}%", p),
                None => "正在下载更新…".to_string(),
            },
            UpdateUi::Available(info) => format!("安装新版本 v{}…", info.version),
            _ => "检查更新".to_string(),
        };
        let label_update = to_wide(&update_label);
        let label_auto = to_wide("开机自动启动（后台监视）");
        let label_quit = to_wide("退出 RallyTune");
        let cmd = unsafe {
            let menu = CreatePopupMenu();
            AppendMenuW(menu, MF_STRING, CMD_OPEN as usize, label_open.as_ptr());
            AppendMenuW(menu, MF_STRING, CMD_APPLY as usize, label_apply.as_ptr());
            AppendMenuW(menu, MF_STRING, CMD_UPDATE as usize, label_update.as_ptr());
            let auto_flags = MF_STRING | if self.autostart { MF_CHECKED } else { 0 };
            AppendMenuW(menu, auto_flags, CMD_AUTOSTART as usize, label_auto.as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
            AppendMenuW(menu, MF_STRING, CMD_QUIT as usize, label_quit.as_ptr());
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            SetForegroundWindow(self.hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                ptr::null(),
            );
            PostMessageW(self.hwnd, 0, 0, 0);
            DestroyMenu(menu);
            cmd as u32
        };
        match cmd {
            CMD_OPEN => self.show_window(),
            CMD_APPLY => {
                self.show_window();
                self.on_primary();
            }
            CMD_UPDATE => {
                self.show_window();
                self.on_update_click();
            }
            CMD_AUTOSTART => self.toggle_autostart(),
            CMD_QUIT => self.exit_app(),
            _ => {}
        }
    }

    // ==================== 运行监视与建议 ====================

    fn refresh_advice(&mut self) {
        let pending = self.items.iter().filter(|it| it.needs_change()).count();
        self.advice = monitor::build_advice(&self.metrics, pending, self.disk.as_ref());
    }

    fn on_monitor_tick(&mut self) {
        if self.handoff {
            return;
        }
        let m = self.sampler.sample();
        let changed = m.running != self.metrics.running || m.proc_count != self.metrics.proc_count;
        self.metrics = m;
        if changed {
            self.jianying = is_jianying_running();
        }
        self.refresh_advice();
        if self.metrics.running {
            let sample = monitor::Sample::from_metrics(&self.metrics, unix_now());
            self.history.push(sample);
            monitor::append_history(&self.history_path, &sample);
        }
        if matches!(self.modal, Some(Modal::Reporting { .. })) {
            let pct = self.report_progress.load(Ordering::Relaxed).min(100) as u8;
            if let Some(Modal::Reporting { pct: cur }) = &mut self.modal {
                *cur = pct;
            }
        }
        let tip = self.tray_tip_text();
        if tip != self.last_tray_tip {
            if self.tray_added {
                tray_modify_tip(self.hwnd, self.tray_icon, &tip);
            }
            self.last_tray_tip = tip;
        }
        self.maybe_alert();
        self.invalidate();
    }

    /// 窗口隐藏在托盘时，用气泡提醒新的优化建议（10 分钟内最多一次）
    fn maybe_alert(&mut self) {
        if self.handoff || !self.hidden || self.modal.is_some() {
            return;
        }
        let first = match self.advice.iter().find(|a| a.actionable()) {
            Some(a) => a,
            None => {
                self.last_alert_sig.clear();
                return;
            }
        };
        let sig: String = self
            .advice
            .iter()
            .filter(|a| a.actionable())
            .map(|a| a.text.chars().take(16).collect::<String>())
            .collect::<Vec<_>>()
            .join("|");
        let now = Instant::now();
        let due = self
            .last_alert_at
            .map(|t| now.duration_since(t) >= Duration::from_secs(600))
            .unwrap_or(true);
        if sig != self.last_alert_sig && due {
            self.balloon(
                "RallyTune · 优化建议",
                &first.text,
                first.level == monitor::Level::Warn,
            );
            self.last_alert_sig = sig;
            self.last_alert_at = Some(now);
        }
    }

    fn open_advice_modal(&mut self) {
        let pending = self.items.iter().filter(|it| it.needs_change()).count();
        self.modal = Some(Modal::Advice {
            hints: self.advice.clone(),
            can_apply: pending > 0 && self.config_exists,
        });
        self.invalidate();
    }

    fn open_support_modal(&mut self) {
        let mut body = format!(
            "已完整支持 {} 款软件，{} 款在后续规划中。\n\n",
            targets::ready_count(),
            targets::planned_count()
        );
        for (ready, line) in targets::support_lines() {
            let bullet = if ready { "● " } else { "○ " };
            for (i, part) in wrap_units(&format!("{}{}", bullet, line), 74).into_iter().enumerate() {
                if i == 0 {
                    body.push_str(&part);
                } else {
                    body.push_str("   ");
                    body.push_str(part.trim_start());
                }
                body.push('\n');
            }
        }
        body.push('\n');
        body.push_str("后续会按“配置方案 + 进程监视”逐个接入更多剪辑软件，\n只开放经过验证的优化项。");
        self.modal = Some(Modal::Info {
            title: "软件支持范围".to_string(),
            body,
        });
        self.invalidate();
    }

    fn open_history_modal(&mut self) {
        self.modal = Some(Modal::History);
        self.invalidate();
    }

    /// 采集 30 秒内的 CPU / 内存 / GPU / 窗口响应，生成卡顿现场报告并写入 logs/
    fn start_lag_report(&mut self) {
        if !self.metrics.running {
            self.modal = Some(Modal::Info {
                title: "无法采集卡顿报告".to_string(),
                body: wrap_units(
                    "剪映当前未运行。请先启动剪映并复现卡顿，再点击“采集 30 秒卡顿报告”。",
                    74,
                )
                .join("\n"),
            });
            self.invalidate();
            return;
        }
        self.report_progress.store(0, Ordering::Relaxed);
        self.modal = Some(Modal::Reporting { pct: 0 });
        self.invalidate();
        let progress = self.report_progress.clone();
        let result_slot = self.report_result.clone();
        let hwnd_val = self.hwnd as isize;
        let pending_items = self.items.iter().filter(|it| it.needs_change()).count();
        let disk = self.disk.clone();
        thread::spawn(move || {
            let mut sampler = monitor::Sampler::new();
            let mut samples: Vec<monitor::Sample> = Vec::with_capacity(REPORT_SECONDS as usize);
            let mut last_metrics = monitor::Metrics::default();
            let start = Instant::now();
            for k in 0..REPORT_SECONDS {
                let target = Duration::from_secs((k + 1) as u64);
                let elapsed = start.elapsed();
                if target > elapsed {
                    thread::sleep(target - elapsed);
                }
                let m = sampler.sample();
                samples.push(monitor::Sample::from_metrics(&m, unix_now()));
                progress.store((k + 1) * 100 / REPORT_SECONDS, Ordering::Relaxed);
                last_metrics = m;
            }
            let report = monitor::build_report(&samples, &last_metrics, pending_items, disk.as_ref());
            let dir = log_dir();
            let _ = fs::create_dir_all(&dir);
            let path = dir.join(format!("lag-report-{}.txt", timestamp_compact()));
            let res = match fs::write(&path, report.as_bytes()) {
                Ok(()) => Ok((path, monitor::report_summary(&samples, &last_metrics))),
                Err(e) => Err(format!("写入报告失败：{}", e)),
            };
            if let Ok(mut guard) = result_slot.lock() {
                *guard = Some(res);
            }
            unsafe {
                PostMessageW(hwnd_val as HWND, WM_APP_REPORT, 0, 0);
            }
        });
    }

    fn on_report_ready(&mut self) {
        let res = self.report_result.lock().ok().and_then(|mut g| g.take());
        match res {
            Some(Ok((path, summary))) => {
                self.status_msg = format!("已生成卡顿现场报告：{}", path.display());
                self.status_kind = StatusKind::Ok;
                let wrapped = summary
                    .lines()
                    .flat_map(|l| wrap_units(l, 74))
                    .collect::<Vec<_>>()
                    .join("\n");
                self.modal = Some(Modal::ReportDone {
                    summary: wrapped,
                    path,
                });
            }
            Some(Err(e)) => {
                self.status_msg = "生成卡顿报告失败".to_string();
                self.status_kind = StatusKind::Err;
                self.modal = Some(Modal::Info {
                    title: "生成卡顿报告失败".to_string(),
                    body: wrap_units(&e, 74).join("\n"),
                });
            }
            None => {
                self.modal = None;
            }
        }
        self.invalidate();
    }

    // ==================== 自动更新 ====================

    fn update_button_label(&self) -> String {
        match &self.update {
            UpdateUi::Idle | UpdateUi::UpToDate | UpdateUi::Failed => "检查更新".to_string(),
            UpdateUi::Checking => "检查中…".to_string(),
            UpdateUi::Available(info) => format!("升级 v{}", info.version),
            UpdateUi::Downloading { pct, .. } => match pct {
                Some(p) => format!("下载中 {}%", p),
                None => "下载中…".to_string(),
            },
        }
    }

    fn on_update_click(&mut self) {
        if self.busy {
            return;
        }
        match self.update.clone() {
            UpdateUi::Available(info) => {
                self.modal = Some(Modal::ConfirmUpdate { info });
                self.invalidate();
            }
            UpdateUi::Checking | UpdateUi::Downloading { .. } => {}
            _ => self.start_update_check(true),
        }
    }

    fn start_update_check(&mut self, manual: bool) {
        if matches!(self.update, UpdateUi::Checking | UpdateUi::Downloading { .. }) {
            return;
        }
        self.update = UpdateUi::Checking;
        if manual {
            self.status_msg = "正在检查更新…".to_string();
            self.status_kind = StatusKind::Info;
        }
        self.invalidate();
        let events = self.update_events.clone();
        let hwnd_val = self.hwnd as isize;
        thread::spawn(move || {
            let outcome = updater::check_latest();
            push_update_event(&events, UpdateEvent::Checked { outcome, manual }, hwnd_val);
        });
    }

    /// 自动检查：12 小时内不重复请求；启动后 6 秒首次触发，之后每 6 小时一次
    fn maybe_auto_check(&mut self) {
        if !matches!(self.update, UpdateUi::Idle | UpdateUi::UpToDate | UpdateUi::Failed) {
            return;
        }
        let state = update_state_file();
        let last = updater::last_auto_check(&state);
        let now = unix_now();
        if last > 0 && now.saturating_sub(last) < updater::AUTO_CHECK_INTERVAL_SECS {
            return;
        }
        self.start_update_check(false);
    }

    fn start_download(&mut self, info: updater::ReleaseInfo) {
        if self.busy {
            return;
        }
        self.modal = Some(Modal::Updating {
            title: "正在下载更新".to_string(),
            message: format!("正在下载 v{} …", info.version),
            progress: Some(0.0),
        });
        self.update = UpdateUi::Downloading {
            info: info.clone(),
            pct: Some(0),
        };
        self.invalidate();
        let events = self.update_events.clone();
        let hwnd_val = self.hwnd as isize;
        thread::spawn(move || {
            let dir = updater::default_download_dir();
            let mut last_pct: Option<u8> = None;
            let mut last_emit = Instant::now() - Duration::from_secs(5);
            let res = updater::download_update(&info, &dir, &mut |done, total| {
                let pct = total
                    .map(|t| ((done.min(t) as f64 / t.max(1) as f64) * 100.0).min(100.0) as u8);
                let now = Instant::now();
                if pct != last_pct || now.duration_since(last_emit) >= Duration::from_millis(250) {
                    last_pct = pct;
                    last_emit = now;
                    push_update_event(
                        &events,
                        UpdateEvent::Progress { downloaded: done, total },
                        hwnd_val,
                    );
                }
            });
            match res {
                Err(e) => push_update_event(&events, UpdateEvent::DownloadFailed(e), hwnd_val),
                Ok(path) => {
                    let state_dir = crate::state_dir();
                    let mut released = 0isize;
                    let res = updater::apply_update(&path, &info.version, &state_dir, &mut || {
                        // 替换完成、启动新版本前：释放单实例互斥体，让新版本立即接管
                        released = take_instance_mutex();
                    });
                    match res {
                        Ok(mut handoff) => {
                            // 文件已替换、新版本已启动：通知界面隐藏旧窗口，然后监管新版本启动自检
                            push_update_event(&events, UpdateEvent::InstallReady, hwnd_val);
                            match updater::supervise_update(&mut handoff, &state_dir) {
                                updater::SuperviseOutcome::Healthy
                                | updater::SuperviseOutcome::RolledBack(_) => {
                                    push_update_event(&events, UpdateEvent::HandoffDone, hwnd_val);
                                }
                                updater::SuperviseOutcome::Failed(e) => {
                                    push_update_event(&events, UpdateEvent::InstallFailed(e), hwnd_val);
                                }
                            }
                        }
                        Err(e) => {
                            if released != 0 {
                                // 互斥体已释放但替换失败：重新占住单实例保护
                                restore_instance_mutex();
                            }
                            push_update_event(&events, UpdateEvent::InstallFailed(e), hwnd_val);
                        }
                    }
                }
            }
        });
    }

    fn on_update_events(&mut self) {
        let events: Vec<UpdateEvent> = match self.update_events.lock() {
            Ok(mut q) => std::mem::take(&mut *q),
            Err(_) => Vec::new(),
        };
        for ev in events {
            self.handle_update_event(ev);
        }
    }

    fn handle_update_event(&mut self, ev: UpdateEvent) {
        match ev {
            UpdateEvent::Checked { outcome, manual } => {
                updater::record_auto_check(&update_state_file());
                match outcome {
                    Ok(updater::CheckOutcome::Newer(info)) => {
                        self.update = UpdateUi::Available(info.clone());
                        self.status_msg =
                            format!("发现新版本 v{}，点击“升级”按钮即可下载安装", info.version);
                        self.status_kind = StatusKind::Info;
                        if manual {
                            self.modal = Some(Modal::ConfirmUpdate { info });
                        } else if self.hidden {
                            self.balloon(
                                "RallyTune 发现新版本",
                                &format!(
                                    "v{} 已发布，点击托盘图标或右键菜单即可升级。",
                                    info.version
                                ),
                                false,
                            );
                        }
                    }
                    Ok(updater::CheckOutcome::UpToDate(v)) => {
                        self.update = UpdateUi::UpToDate;
                        if manual {
                            self.status_msg = format!("当前已是最新版本 v{}", v);
                            self.status_kind = StatusKind::Ok;
                            self.modal = Some(Modal::Info {
                                title: "检查更新".to_string(),
                                body: format!(
                                    "当前已是最新版本 v{}。\n\n新版本发布后会在后台自动检测，也可以在托盘右键菜单中随时检查。",
                                    v
                                ),
                            });
                        }
                    }
                    Err(e) => {
                        self.update = UpdateUi::Idle;
                        if manual {
                            self.status_msg = format!("检查更新失败：{}", e);
                            self.status_kind = StatusKind::Err;
                            self.modal = Some(Modal::Info {
                                title: "检查更新失败".to_string(),
                                body: format!(
                                    "{}\n\n请检查网络后重试，或前往 GitHub Releases 手动下载：\nhttps://github.com/sainabob/RallyTune/releases",
                                    e
                                ),
                            });
                        }
                    }
                }
            }
            UpdateEvent::Progress { downloaded, total } => {
                let pct = total.map(|t| {
                    ((downloaded.min(t) as f64 / t.max(1) as f64) * 100.0).min(100.0) as f32 / 100.0
                });
                let pct_u8 = pct.map(|p| (p * 100.0).round() as u8);
                if let UpdateUi::Downloading { info, .. } = self.update.clone() {
                    self.update = UpdateUi::Downloading { info, pct: pct_u8 };
                }
                if let Some(Modal::Updating {
                    message, progress, ..
                }) = &mut self.modal
                {
                    *progress = pct;
                    const MB: f64 = 1024.0 * 1024.0;
                    *message = match total {
                        Some(t) if t > 0 => format!(
                            "已下载 {:.1} MB / {:.1} MB",
                            downloaded.min(t) as f64 / MB,
                            t as f64 / MB
                        ),
                        _ => format!("已下载 {:.1} MB", downloaded as f64 / MB),
                    };
                }
            }
            UpdateEvent::DownloadFailed(e) => {
                self.update = UpdateUi::Failed;
                self.modal = Some(Modal::Info {
                    title: "下载更新失败".to_string(),
                    body: format!(
                        "{}\n\n请检查网络后重试，或前往 GitHub Releases 手动下载压缩包。",
                        e
                    ),
                });
            }
            UpdateEvent::InstallFailed(e) => {
                self.handoff = false;
                self.busy = false;
                self.update = UpdateUi::Failed;
                // 若曾因交接而隐藏窗口/移除托盘（回退或重启失败），恢复界面
                if self.hidden {
                    self.hidden = false;
                    unsafe {
                        ShowWindow(self.hwnd, SW_SHOWNORMAL);
                        UpdateWindow(self.hwnd);
                        SetForegroundWindow(self.hwnd);
                    }
                }
                if !self.tray_added {
                    self.tray_added = tray_add_icon(self.hwnd, self.tray_icon, &self.tray_tip_text());
                    self.last_tray_tip = self.tray_tip_text();
                }
                self.status_msg = "安装更新失败".to_string();
                self.status_kind = StatusKind::Err;
                self.modal = Some(Modal::Info {
                    title: "安装更新失败".to_string(),
                    body: format!(
                        "{}\n\n可前往 GitHub Releases 手动下载压缩包，退出 RallyTune 后替换程序文件。",
                        e
                    ),
                });
            }
            UpdateEvent::InstallReady => {
                // 新版本已替换并启动：隐藏旧窗口并移除旧托盘图标，进入监管阶段（不立即退出）
                self.handoff = true;
                self.busy = true;
                self.hidden = true;
                self.status_msg = "正在切换到新版本并等待启动自检…".to_string();
                self.status_kind = StatusKind::Info;
                self.remove_tray();
                unsafe {
                    ShowWindow(self.hwnd, SW_HIDE);
                }
            }
            UpdateEvent::HandoffDone => {
                // 新版本已通过监管确认（或已自动回退并拉起恢复版本）：旧进程退出
                self.exiting = true;
                self.remove_tray();
                std::process::exit(0);
            }
        }
        self.invalidate();
    }

    fn on_close_requested(&mut self) {
        if self.busy {
            if self.hidden {
                self.show_window();
            }
            self.set_status("正在处理，请稍候再关闭…", StatusKind::Warn);
            return;
        }
        if self.exiting || !self.tray_added {
            self.exiting = true;
            unsafe {
                DestroyWindow(self.hwnd);
            }
        } else {
            // 关闭窗口不退出程序：隐藏到系统托盘继续后台监视
            self.hide_to_tray();
        }
    }
}

// ======================== 后台任务 ========================

fn run_optimize_job(
    keys: Vec<String>,
    close_method: &'static str,
    kill_first: bool,
) -> WorkerResult {
    if kill_first {
        if !kill_jianying() {
            return WorkerResult {
                kind: StatusKind::Err,
                msg: "无法关闭剪映，已取消（未修改任何配置）".to_string(),
                last_log: None,
            };
        }
    } else {
        let running = is_jianying_running();
        if !running.is_empty() {
            return WorkerResult {
                kind: StatusKind::Err,
                msg: format!(
                    "剪映仍在运行（{} 个进程），无法安全写入配置，请关闭后重试",
                    running.len()
                ),
                last_log: None,
            };
        }
    }

    let exe_info = find_jianying_exe_detailed();

    let backup = match backup_config() {
        Some(b) => b,
        None => {
            return WorkerResult {
                kind: StatusKind::Err,
                msg: "备份失败，已中止，未修改任何配置".to_string(),
                last_log: None,
            };
        }
    };

    let key_refs: Vec<&str> = keys.iter().map(|s| s.as_str()).collect();
    let outcome = match optimize_selected(&key_refs, false) {
        Ok(o) => o,
        Err(e) => {
            return WorkerResult {
                kind: StatusKind::Err,
                msg: format!("{}（备份保留在 {}）", e, backup.display()),
                last_log: None,
            };
        }
    };
    let changes = outcome.changes;

    // 重启剪映
    let mut restarted = false;
    if let Some((exe, _)) = &exe_info {
        restarted = restart_jianying(exe);
    }

    // 运行日志
    let mut log_lines = vec![
        "操作：优化配置（图形界面）".to_string(),
        match &exe_info {
            Some((exe, src)) => format!("剪映路径：{}（来源：{}）", exe.display(), src),
            None => "剪映路径：未找到".to_string(),
        },
        format!("关闭剪映方式：{}", close_method),
        format!("备份文件：{}", backup.display()),
        format!(
            "回读校验：{}",
            if outcome.verify_ok {
                "全部通过"
            } else {
                "存在失败项"
            }
        ),
        format!("修改项数：{}", changes.len()),
    ];
    for ch in &changes {
        log_lines.push(format!(
            "  {}: {} → {}  {}",
            ch.key, ch.old_val, ch.new_val, ch.desc
        ));
    }
    if restarted {
        log_lines.push("重启剪映：成功".to_string());
    } else {
        log_lines.push("重启剪映：失败或未找到程序".to_string());
    }
    let log_path = write_run_log("optimize", &log_lines);

    let backup_name = backup
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| backup.display().to_string());

    let (kind, msg) = if changes.is_empty() {
        (
            StatusKind::Ok,
            format!("所选项目均已是目标值，未修改配置（备份：{}）", backup_name),
        )
    } else if !outcome.verify_ok {
        (
            StatusKind::Warn,
            format!(
                "已修改 {} 项，但回读校验存在失败项，建议回滚（备份：{}）",
                changes.len(),
                backup_name
            ),
        )
    } else {
        (
            StatusKind::Ok,
            format!(
                "优化完成：修改 {} 项 · 备份 {} · 剪映{}",
                changes.len(),
                backup_name,
                if restarted {
                    "已重新启动"
                } else {
                    "启动失败，请手动打开"
                }
            ),
        )
    };

    WorkerResult {
        kind,
        msg,
        last_log: log_path,
    }
}

fn run_rollback_job(path: PathBuf) -> WorkerResult {
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string());
    let ok = rollback_config(&path);
    let log = latest_log();
    if ok {
        WorkerResult {
            kind: StatusKind::Ok,
            msg: format!("回滚完成：已恢复 {} · 剪映已重新启动", name),
            last_log: log,
        }
    } else {
        WorkerResult {
            kind: StatusKind::Err,
            msg: "回滚失败，请查看日志与 backups 目录".to_string(),
            last_log: log,
        }
    }
}

// ======================== 软件画布：渐变 / 圆角 / 阴影 ========================

#[inline]
fn chan(c: u32, shift: u32) -> f32 {
    ((c >> shift) & 0xFF) as f32
}

#[inline]
fn pack3(r: f32, g: f32, b: f32) -> u32 {
    let r = r.round().clamp(0.0, 255.0) as u32;
    let g = g.round().clamp(0.0, 255.0) as u32;
    let b = b.round().clamp(0.0, 255.0) as u32;
    r | (g << 8) | (b << 16)
}

#[inline]
fn blend_over(dst: u32, sr: f32, sg: f32, sb: f32, a: f32) -> u32 {
    if a <= 0.0 {
        return dst;
    }
    let a = a.min(1.0);
    let ia = 1.0 - a;
    pack3(
        chan(dst, 0) * ia + sr * a,
        chan(dst, 8) * ia + sg * a,
        chan(dst, 16) * ia + sb * a,
    )
}

#[inline]
fn lerp_color(a: u32, b: u32, t: f32) -> u32 {
    pack3(
        chan(a, 0) + (chan(b, 0) - chan(a, 0)) * t,
        chan(a, 8) + (chan(b, 8) - chan(a, 8)) * t,
        chan(a, 16) + (chan(b, 16) - chan(a, 16)) * t,
    )
}

/// 圆角矩形有向距离场（像素中心坐标），负值在内部
#[inline]
fn round_sdf(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, rad: f32) -> f32 {
    let dx = (px - cx).abs() - (hw - rad);
    let dy = (py - cy).abs() - (hh - rad);
    let ox = dx.max(0.0);
    let oy = dy.max(0.0);
    (ox * ox + oy * oy).sqrt() + dx.max(dy).min(0.0) - rad
}

/// 剪映式深色背景：纵向深蓝黑渐变 + 多层彩色光晕 + 轻微暗角 + 抖动去色带
fn build_background(w: i32, ch: i32) -> Vec<u32> {
    let mut buf = vec![0u32; (w as usize) * (ch as usize)];
    let fw = w.max(1) as f32;
    let fh = ch.max(1) as f32;
    let glow = |u: f32, v: f32, cx: f32, cy: f32, sx: f32, sy: f32, s: f32| -> f32 {
        let dx = (u - cx) / sx;
        let dy = (v - cy) / sy;
        s * (-(dx * dx + dy * dy)).exp()
    };
    for y in 0..ch {
        let v = y as f32 / fh;
        for x in 0..w {
            let u = x as f32 / fw;
            // 基础纵向渐变：顶部 #0E1018 → 底部 #090B11
            let mut r = 14.0 - 5.0 * v;
            let mut g = 16.0 - 5.0 * v;
            let mut b = 24.0 - 7.0 * v;

            // 左上紫光
            let g1 = glow(u, v, 0.05, -0.04, 0.46, 0.50, 0.60);
            r += 104.0 * g1;
            g += 86.0 * g1;
            b += 236.0 * g1;
            // 右下青光
            let g2 = glow(u, v, 0.97, 0.94, 0.42, 0.44, 0.55);
            r += 20.0 * g2;
            g += 176.0 * g2;
            b += 222.0 * g2;
            // 右上品红光
            let g3 = glow(u, v, 0.76, 0.06, 0.28, 0.30, 0.16);
            r += 170.0 * g3;
            g += 70.0 * g3;
            b += 230.0 * g3;
            // 底部深蓝环境光
            let g4 = glow(u, v, 0.42, 1.08, 0.55, 0.30, 0.22);
            r += 48.0 * g4;
            g += 92.0 * g4;
            b += 225.0 * g4;

            // 暗角
            let d2 = ((u - 0.5) / 0.62).powi(2) + ((v - 0.5) / 0.62).powi(2);
            let vig = 1.0 - 0.16 * d2.min(1.2);

            // 抖动噪声，避免渐变色带
            let mut hsh = (x as u32).wrapping_mul(374_761_393) ^ (y as u32).wrapping_mul(668_265_263);
            hsh ^= hsh >> 13;
            hsh = hsh.wrapping_mul(1_274_126_177);
            hsh ^= hsh >> 16;
            let n = ((hsh & 0xFF) as f32 / 255.0 - 0.5) * 1.5;

            buf[(y * w + x) as usize] = pack3(r * vig + n, g * vig + n, b * vig + n);
        }
    }
    buf
}

fn cv_rect(buf: &mut [u32], w: i32, h: i32, r: R, color: u32, alpha: f32) {
    let x0 = r.l.max(0);
    let y0 = r.t.max(0);
    let x1 = r.r.min(w);
    let y1 = r.b.min(h);
    if x1 <= x0 || y1 <= y0 || alpha <= 0.0 {
        return;
    }
    let (sr, sg, sb) = (chan(color, 0), chan(color, 8), chan(color, 16));
    for y in y0..y1 {
        let base = (y * w) as usize;
        for x in x0..x1 {
            let idx = base + x as usize;
            buf[idx] = blend_over(buf[idx], sr, sg, sb, alpha);
        }
    }
}

fn cv_round(buf: &mut [u32], w: i32, h: i32, r: R, radius: f32, color: u32, alpha: f32) {
    if alpha <= 0.0 {
        return;
    }
    let x0 = (r.l - 1).max(0);
    let y0 = (r.t - 1).max(0);
    let x1 = (r.r + 1).min(w);
    let y1 = (r.b + 1).min(h);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let hw = r.w() as f32 * 0.5;
    let hh = r.h() as f32 * 0.5;
    let cx = r.l as f32 + hw;
    let cy = r.t as f32 + hh;
    let rad = radius.clamp(0.0, hw.min(hh));
    let (sr, sg, sb) = (chan(color, 0), chan(color, 8), chan(color, 16));
    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let base = (y * w) as usize;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let d = round_sdf(px, py, cx, cy, hw, hh, rad);
            let cov = (0.5 - d).clamp(0.0, 1.0) * alpha;
            if cov > 0.0 {
                let idx = base + x as usize;
                buf[idx] = blend_over(buf[idx], sr, sg, sb, cov);
            }
        }
    }
}

/// 竖向渐变圆角矩形（按钮、复选框）
fn cv_grad(buf: &mut [u32], w: i32, h: i32, r: R, radius: f32, top: u32, bottom: u32, alpha: f32) {
    if alpha <= 0.0 {
        return;
    }
    let x0 = (r.l - 1).max(0);
    let y0 = (r.t - 1).max(0);
    let x1 = (r.r + 1).min(w);
    let y1 = (r.b + 1).min(h);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let hw = r.w() as f32 * 0.5;
    let hh = r.h() as f32 * 0.5;
    let cx = r.l as f32 + hw;
    let cy = r.t as f32 + hh;
    let rad = radius.clamp(0.0, hw.min(hh));
    let rh = r.h().max(1) as f32;
    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let t = ((py - r.t as f32) / rh).clamp(0.0, 1.0);
        let c = lerp_color(top, bottom, t);
        let (sr, sg, sb) = (chan(c, 0), chan(c, 8), chan(c, 16));
        let base = (y * w) as usize;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let d = round_sdf(px, py, cx, cy, hw, hh, rad);
            let cov = (0.5 - d).clamp(0.0, 1.0) * alpha;
            if cov > 0.0 {
                let idx = base + x as usize;
                buf[idx] = blend_over(buf[idx], sr, sg, sb, cov);
            }
        }
    }
}

/// 圆角描边（向矩形内侧生长 width）
fn cv_stroke(buf: &mut [u32], w: i32, h: i32, r: R, radius: f32, color: u32, alpha: f32, width: f32) {
    if alpha <= 0.0 || width <= 0.0 {
        return;
    }
    let x0 = (r.l - 1).max(0);
    let y0 = (r.t - 1).max(0);
    let x1 = (r.r + 1).min(w);
    let y1 = (r.b + 1).min(h);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let hw = r.w() as f32 * 0.5;
    let hh = r.h() as f32 * 0.5;
    let cx = r.l as f32 + hw;
    let cy = r.t as f32 + hh;
    let rad = radius.clamp(0.0, hw.min(hh));
    let (sr, sg, sb) = (chan(color, 0), chan(color, 8), chan(color, 16));
    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let base = (y * w) as usize;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let d = round_sdf(px, py, cx, cy, hw, hh, rad);
            let sd = (d + width * 0.5).abs() - width * 0.5;
            let cov = (0.5 - sd).clamp(0.0, 1.0) * alpha;
            if cov > 0.0 {
                let idx = base + x as usize;
                buf[idx] = blend_over(buf[idx], sr, sg, sb, cov);
            }
        }
    }
}

/// 彩色柔光（主按钮 / 复选框的外发光）
fn cv_glow(buf: &mut [u32], w: i32, h: i32, r: R, radius: f32, blur: f32, color: u32, alpha: f32) {
    if alpha <= 0.0 {
        return;
    }
    let pad = blur * 2.0 + 1.0;
    let x0 = ((r.l as f32 - pad).floor() as i32).max(0);
    let y0 = ((r.t as f32 - pad).floor() as i32).max(0);
    let x1 = ((r.r as f32 + pad).ceil() as i32).min(w);
    let y1 = ((r.b as f32 + pad).ceil() as i32).min(h);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let hw = r.w() as f32 * 0.5;
    let hh = r.h() as f32 * 0.5;
    let cx = r.l as f32 + hw;
    let cy = r.t as f32 + hh;
    let rad = radius.clamp(0.0, hw.min(hh));
    let (sr, sg, sb) = (chan(color, 0), chan(color, 8), chan(color, 16));
    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let base = (y * w) as usize;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let d = round_sdf(px, py, cx, cy, hw, hh, rad);
            if d >= blur {
                continue;
            }
            let t = ((blur - d) / blur).clamp(0.0, 1.0);
            let cov = t * t * alpha;
            if cov > 0.0 {
                let idx = base + x as usize;
                buf[idx] = blend_over(buf[idx], sr, sg, sb, cov);
            }
        }
    }
}

/// 黑色柔和投影
fn cv_shadow(buf: &mut [u32], w: i32, h: i32, r: R, radius: f32, blur: f32, alpha: f32) {
    if alpha <= 0.0 {
        return;
    }
    let pad = blur * 2.0 + 1.0;
    let x0 = ((r.l as f32 - pad).floor() as i32).max(0);
    let y0 = ((r.t as f32 - pad).floor() as i32).max(0);
    let x1 = ((r.r as f32 + pad).ceil() as i32).min(w);
    let y1 = ((r.b as f32 + pad).ceil() as i32).min(h);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let hw = r.w() as f32 * 0.5;
    let hh = r.h() as f32 * 0.5;
    let cx = r.l as f32 + hw;
    let cy = r.t as f32 + hh;
    let rad = radius.clamp(0.0, hw.min(hh));
    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let base = (y * w) as usize;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let d = round_sdf(px, py, cx, cy, hw, hh, rad);
            if d >= blur {
                continue;
            }
            let t = (blur - d) / blur;
            let cov = t * t * (3.0 - 2.0 * t) * alpha;
            if cov > 0.0 {
                let idx = base + x as usize;
                let dst = buf[idx];
                let ia = 1.0 - cov.min(1.0);
                buf[idx] = pack3(chan(dst, 0) * ia, chan(dst, 8) * ia, chan(dst, 16) * ia);
            }
        }
    }
}

// ======================== GDI 文本 / 输出 ========================

unsafe fn draw_text(hdc: HDC, text: &str, rc: RECT, font: HFONT, color: u32, flags: u32) {
    // 空字符串必须直接返回：DrawTextW 在 cch=0 时会按 NUL 结尾字符串读取空 Vec 的悬垂指针
    if text.is_empty() {
        return;
    }
    let old = SelectObject(hdc, font);
    SetTextColor(hdc, color);
    SetBkMode(hdc, TRANSPARENT);
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut r = rc;
    DrawTextW(hdc, wide.as_ptr(), wide.len() as i32, &mut r, flags);
    SelectObject(hdc, old);
}

unsafe fn measure_text(hdc: HDC, text: &str, font: HFONT) -> i32 {
    if text.is_empty() {
        return 0;
    }
    let old = SelectObject(hdc, font);
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut sz = SIZE { cx: 0, cy: 0 };
    GetTextExtentPoint32W(hdc, wide.as_ptr(), wide.len() as i32, &mut sz);
    SelectObject(hdc, old);
    sz.cx
}

fn single_line(align: u32) -> u32 {
    align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX
}

fn header_status(app: &App) -> (u32, String) {
    if app.exe_info.is_none() {
        (C_RED, "未检测到剪映".to_string())
    } else if !app.jianying.is_empty() {
        (
            C_AMBER,
            format!("剪映运行中 · {} 个进程", app.jianying.len()),
        )
    } else {
        (C_GREEN, "剪映未运行".to_string())
    }
}

fn status_color(kind: StatusKind) -> u32 {
    match kind {
        StatusKind::Info => rgb(122, 172, 255),
        StatusKind::Ok => C_GREEN,
        StatusKind::Warn => C_AMBER,
        StatusKind::Err => C_RED,
    }
}

fn advice_color(level: monitor::Level) -> u32 {
    match level {
        monitor::Level::Good => C_GREEN,
        monitor::Level::Info => rgb(122, 172, 255),
        monitor::Level::Recommend => C_AMBER,
        monitor::Level::Warn => C_RED,
    }
}

fn level_rank(level: monitor::Level) -> u8 {
    match level {
        monitor::Level::Good => 0,
        monitor::Level::Info => 1,
        monitor::Level::Recommend => 2,
        monitor::Level::Warn => 3,
    }
}

#[repr(C)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_ppm: i32,
    y_ppm: i32,
    clr_used: u32,
    clr_important: u32,
}

fn dib_header(w: i32, h: i32) -> BitmapInfoHeader {
    BitmapInfoHeader {
        size: 40,
        width: w,
        height: -h, // 自上而下
        planes: 1,
        bit_count: 32,
        compression: 0,
        size_image: 0,
        x_ppm: 0,
        y_ppm: 0,
        clr_used: 0,
        clr_important: 0,
    }
}

unsafe fn blit_canvas(mem: HDC, buf: &[u32], w: i32, h: i32) {
    let bmi = dib_header(w, h);
    SetDIBitsToDevice(
        mem,
        0,
        0,
        w,
        h,
        0,
        0,
        0,
        h as u32,
        buf.as_ptr() as *const c_void,
        &bmi as *const BitmapInfoHeader as *const c_void,
        0,
    );
}

/// 把内存 DC 的当前像素回读为 DIB 顺序（0x00RRGGBB，低字节为 B）
unsafe fn read_canvas_from_dc(dc: HDC, bmp: HBITMAP, buf: &mut [u32], w: i32, h: i32) {
    let bmi = dib_header(w, h);
    GetDIBits(
        dc,
        bmp,
        0,
        h as u32,
        buf.as_mut_ptr() as *mut c_void,
        &bmi as *const BitmapInfoHeader as *const c_void,
        0,
    );
}

// ======================== 绘制：窗口 ========================

fn paint_window(app: &App) {
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(app.hwnd, &mut ps);
        let mut cr = RECT::default();
        GetClientRect(app.hwnd, &mut cr);
        let cw = cr.right - cr.left;
        let ch = cr.bottom - cr.top;
        if cw <= 0 || ch <= 0 {
            EndPaint(app.hwnd, &ps);
            return;
        }
        let mem = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, cw, ch);
        let old = SelectObject(mem, bmp);
        paint_all(app, mem, bmp, cw, ch);
        BitBlt(hdc, 0, 0, cw, ch, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        EndPaint(app.hwnd, &ps);
    }
}

/// 交换 R/B 通道：画布内部 0x00BBGGRR（与 GDI COLORREF 一致） <-> DIB 的 0x00RRGGBB
fn swap_rb(buf: &mut [u32]) {
    for px in buf.iter_mut() {
        *px = ((*px & 0xFF) << 16) | (*px & 0xFF00) | (*px >> 16);
    }
}

unsafe fn paint_all(app: &App, hdc: HDC, bmp: HBITMAP, cw: i32, ch: i32) {
    let mut buf: Vec<u32> = if app.bg_w == cw && app.bg_h == ch {
        app.bg.clone()
    } else {
        build_background(cw, ch)
    };
    // 第 1 层：背景、玻璃卡片、按钮等
    paint_canvas(app, hdc, &mut buf, cw, ch);
    swap_rb(&mut buf);
    blit_canvas(hdc, &buf, cw, ch);
    // 第 2 层：主界面文字（把文字叠进画面）
    paint_text(app, hdc, cw, ch);

    // 第 3 层：若有模态框，回读“文字 + 界面”的画面，再叠加遮罩与弹窗
    if let Some(modal) = &app.modal {
        read_canvas_from_dc(hdc, bmp, &mut buf, cw, ch);
        swap_rb(&mut buf);
        paint_modal_canvas(app, hdc, &mut buf, cw, ch, modal);
        swap_rb(&mut buf);
        blit_canvas(hdc, &buf, cw, ch);
        paint_modal_text(app, hdc, modal);
    }
}

// ---------- 画布层：背景、卡片、按钮、模态框底座 ----------

fn paint_canvas(app: &App, hdc: HDC, buf: &mut [u32], cw: i32, ch: i32) {
    let s = app.scale;
    let layout = compute_layout(s, app.items.len());
    let i = |v: f32| -> i32 { app.i(v) };

    // ---------- 头部：状态胶囊 ----------
    let (dot_color, chip_label) = header_status(app);
    let chip_tw = unsafe { measure_text(hdc, &chip_label, app.fonts.chip) };
    let chip_w = i(14.0) + i(8.0) + i(8.0) + chip_tw + i(16.0);
    let chip = R::new(layout.header.r - i(PAD_X) - chip_w, i(34.0), chip_w, i(34.0));
    cv_round(buf, cw, ch, chip, s * 17.0, C_WHITE, 0.06);
    cv_stroke(buf, cw, ch, chip, s * 17.0, C_WHITE, 0.11, s.max(1.0));
    let dot = R::new(chip.l + i(14.0), chip.t + chip.h() / 2 - i(4.0), i(8.0), i(8.0));
    cv_glow(buf, cw, ch, dot, s * 4.0, s * 9.0, dot_color, 0.55);
    cv_round(buf, cw, ch, dot, s * 4.0, dot_color, 1.0);
    let _ = dot_color;

    // ---------- 状态卡片（玻璃） ----------
    let sc = layout.status_card;
    cv_shadow(buf, cw, ch, sc, s * CARD_RAD, s * 26.0, 0.34);
    cv_round(buf, cw, ch, sc, s * CARD_RAD, C_WHITE, 0.05);
    cv_stroke(buf, cw, ch, sc, s * CARD_RAD, C_WHITE, 0.10, s.max(1.0));

    // 卡片内右侧：磁盘区块
    let disk = layout.disk_pill;
    let sep_x = disk.l - i(24.0);
    cv_rect(
        buf,
        cw,
        ch,
        R::new(sep_x, sc.t + i(20.0), i(1.0), sc.h() - i(40.0)),
        C_WHITE,
        0.08,
    );
    let bar = R::new(disk.l, disk.t + i(46.0), disk.w(), i(6.0));
    if let Some(d) = &app.disk {
        cv_round(buf, cw, ch, bar, s * 3.0, C_WHITE, 0.10);
        let ratio = if d.total_bytes > 0 {
            (d.free_bytes as f64 / d.total_bytes as f64).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        if ratio > 0.0 {
            let fw = (((bar.w() as f32) * ratio).round() as i32).clamp(i(8.0), bar.w());
            let fill = R {
                l: bar.l,
                t: bar.t,
                r: bar.l + fw,
                b: bar.b,
            };
            cv_grad(buf, cw, ch, fill, s * 3.0, C_GRAD_TOP, C_GRAD_BOT, 1.0);
        }
    } else {
        cv_round(buf, cw, ch, bar, s * 3.0, C_WHITE, 0.08);
    }

    // ---------- 分区右侧：全选 ----------
    let sa = layout.select_all;
    if app.hover == Hit::SelectAll && !app.busy {
        cv_round(buf, cw, ch, sa, s * 9.0, C_WHITE, 0.08);
        cv_stroke(buf, cw, ch, sa, s * 9.0, C_WHITE, 0.15, s.max(1.0));
    }

    // ---------- 优化项列表容器 ----------
    let lc = layout.list_card;
    cv_shadow(buf, cw, ch, lc, s * CARD_RAD, s * 24.0, 0.30);
    cv_round(buf, cw, ch, lc, s * CARD_RAD, C_WHITE, 0.05);
    cv_stroke(buf, cw, ch, lc, s * CARD_RAD, C_WHITE, 0.09, s.max(1.0));

    for (idx, r) in layout.items.iter().enumerate() {
        if idx < app.items.len() {
            if idx > 0 {
                let line = R {
                    l: r.l + i(50.0),
                    t: r.t - i(2.0),
                    r: r.r - i(14.0),
                    b: r.t - i(1.0),
                };
                cv_rect(buf, cw, ch, line, C_WHITE, 0.06);
            }
            paint_item_bg(app, hdc, buf, cw, ch, *r, idx);
        }
    }

    // ---------- 底部按钮 ----------
    let primary_disabled = app.busy || !app.config_exists;
    let primary_hover = app.hover == Hit::Primary && !primary_disabled;
    paint_primary_bg(app, buf, cw, ch, layout.primary, primary_hover, primary_disabled);
    for (rect, hit, enabled) in [
        (layout.rollback_btn, Hit::Rollback, !app.busy),
        (layout.backups_btn, Hit::OpenBackups, !app.busy),
        (layout.logs_btn, Hit::OpenLogs, !app.busy),
    ] {
        let hovered = app.hover == hit && enabled;
        paint_ghost_bg(app, buf, cw, ch, rect, hovered, !enabled);
    }

    // ---------- 更新按钮 ----------
    let upd_available = matches!(app.update, UpdateUi::Available(_));
    let upd_busy = matches!(
        app.update,
        UpdateUi::Checking | UpdateUi::Downloading { .. }
    );
    let upd_disabled = app.busy || upd_busy;
    let upd_hover = app.hover == Hit::CheckUpdate && !upd_disabled;
    if upd_available && !upd_disabled {
        paint_primary_bg(app, buf, cw, ch, layout.update_btn, upd_hover, false);
    } else {
        paint_ghost_bg(app, buf, cw, ch, layout.update_btn, upd_hover, upd_disabled);
    }

    // ---------- 实时监视条 ----------
    let mb = layout.monitor;
    cv_round(buf, cw, ch, mb, s * 12.0, C_WHITE, 0.05);
    cv_stroke(buf, cw, ch, mb, s * 12.0, C_WHITE, 0.09, s.max(1.0));
    if app.hover == Hit::History && !app.busy {
        cv_stroke(buf, cw, ch, mb, s * 12.0, C_ACCENT, 0.40, s.max(1.0));
    }
    let spark = R::new(
        layout.support_btn.l - i(8.0) - i(76.0),
        mb.t + i(10.0),
        i(70.0),
        i(26.0),
    );
    cv_round(buf, cw, ch, spark, s * 6.0, C_WHITE, 0.05);
    cv_stroke(buf, cw, ch, spark, s * 6.0, C_WHITE, 0.08, s.max(1.0));
    let worst = app
        .advice
        .iter()
        .map(|a| a.level)
        .max_by_key(|l| level_rank(*l))
        .unwrap_or(monitor::Level::Info);
    let lc = advice_color(worst);
    let mdot = R::new(mb.l + i(18.0), mb.t + mb.h() / 2 - i(4.0), i(8.0), i(8.0));
    cv_glow(buf, cw, ch, mdot, s * 4.0, s * 9.0, lc, 0.55);
    cv_round(buf, cw, ch, mdot, s * 4.0, lc, 1.0);
    for (rect, hit, enabled) in [
        (layout.advice_btn, Hit::Advice, !app.busy),
        (layout.support_btn, Hit::Support, !app.busy),
    ] {
        let hovered = app.hover == hit && enabled;
        if hovered {
            cv_round(buf, cw, ch, rect, s * 9.0, C_WHITE, 0.09);
            cv_stroke(buf, cw, ch, rect, s * 9.0, C_WHITE, 0.16, s.max(1.0));
        }
    }

    // ---------- 底部状态点 ----------
    let sl = layout.status_line;
    let st_color = status_color(app.status_kind);
    let st_dot = R::new(
        sl.l + i(3.0),
        sl.t + sl.h() / 2 - i(3.0),
        i(6.0),
        i(6.0),
    );
    cv_glow(buf, cw, ch, st_dot, s * 3.0, s * 7.0, st_color, 0.45);
    cv_round(buf, cw, ch, st_dot, s * 3.0, st_color, 1.0);

}

fn paint_item_bg(app: &App, hdc: HDC, buf: &mut [u32], cw: i32, ch: i32, r: R, idx: usize) {
    let s = app.scale;
    let item = &app.items[idx];
    let checked = app.checked.get(idx).copied().unwrap_or(false);
    let hovered = app.hover == Hit::Item(idx) && !app.busy;
    let i = |v: f32| -> i32 { app.i(v) };

    // 行高亮
    if checked {
        cv_round(
            buf,
            cw,
            ch,
            r,
            s * 11.0,
            C_GRAD_TOP,
            if hovered { 0.20 } else { 0.14 },
        );
        cv_stroke(
            buf,
            cw,
            ch,
            r,
            s * 11.0,
            C_ACCENT,
            if hovered { 0.55 } else { 0.30 },
            s.max(1.0),
        );
    } else if hovered {
        cv_round(buf, cw, ch, r, s * 11.0, C_WHITE, 0.055);
        cv_stroke(buf, cw, ch, r, s * 11.0, C_WHITE, 0.10, s.max(1.0));
    }

    // 复选框
    let size = i(20.0);
    let cb = R::new(r.l + i(14.0), r.t + (r.h() - size) / 2, size, size);
    if checked {
        cv_glow(buf, cw, ch, cb, s * 6.0, s * 13.0, C_GRAD_BOT, 0.50);
        cv_grad(buf, cw, ch, cb, s * 6.0, C_GRAD_TOP, C_GRAD_BOT, 1.0);
        cv_stroke(buf, cw, ch, cb, s * 6.0, C_WHITE, 0.28, s.max(1.0));
    } else {
        cv_round(buf, cw, ch, cb, s * 6.0, C_WHITE, 0.06);
        let (c, a) = if hovered {
            (C_ACCENT, 0.85)
        } else {
            (C_WHITE, 0.26)
        };
        cv_stroke(buf, cw, ch, cb, s * 6.0, c, a, s * 1.3);
    }

    // “可选”胶囊底座
    if item.optional {
        let tx = r.l + i(48.0);
        let tw = unsafe { measure_text(hdc, &item.title, app.fonts.item) };
        let br = R::new(tx + tw + i(8.0), r.t + i(8.0), i(34.0), i(18.0));
        cv_round(buf, cw, ch, br, s * 9.0, C_AMBER, 0.14);
        cv_stroke(buf, cw, ch, br, s * 9.0, C_AMBER, 0.38, s.max(1.0));
    }
}

fn paint_primary_bg(app: &App, buf: &mut [u32], cw: i32, ch: i32, r: R, hovered: bool, disabled: bool) {
    let s = app.scale;
    if disabled {
        cv_round(buf, cw, ch, r, s * 12.0, rgb(52, 60, 82), 0.92);
        cv_stroke(buf, cw, ch, r, s * 12.0, C_WHITE, 0.08, s.max(1.0));
        return;
    }
    let top = if hovered {
        lerp_color(C_GRAD_TOP, C_WHITE, 0.10)
    } else {
        C_GRAD_TOP
    };
    let bot = if hovered {
        lerp_color(C_GRAD_BOT, C_WHITE, 0.10)
    } else {
        C_GRAD_BOT
    };
    cv_glow(
        buf,
        cw,
        ch,
        r,
        s * 12.0,
        s * 20.0,
        if hovered {
            rgb(64, 196, 255)
        } else {
            rgb(44, 150, 240)
        },
        if hovered { 0.55 } else { 0.34 },
    );
    cv_grad(buf, cw, ch, r, s * 12.0, top, bot, 1.0);
    cv_stroke(buf, cw, ch, r, s * 12.0, C_WHITE, 0.30, s.max(1.0));
}

fn paint_ghost_bg(app: &App, buf: &mut [u32], cw: i32, ch: i32, r: R, hovered: bool, disabled: bool) {
    let s = app.scale;
    let (fill_a, border_a) = if disabled {
        (0.03, 0.06)
    } else if hovered {
        (0.10, 0.26)
    } else {
        (0.055, 0.13)
    };
    cv_round(buf, cw, ch, r, s * 12.0, C_WHITE, fill_a);
    cv_stroke(buf, cw, ch, r, s * 12.0, C_WHITE, border_a, s.max(1.0));
}

fn paint_modal_button_bg(
    app: &App,
    buf: &mut [u32],
    cw: i32,
    ch: i32,
    r: R,
    style: BtnStyle,
    hovered: bool,
) {
    let s = app.scale;
    match style {
        BtnStyle::Primary => paint_primary_bg(app, buf, cw, ch, r, hovered, false),
        BtnStyle::Secondary => {
            let (fa, ba) = if hovered { (0.11, 0.28) } else { (0.06, 0.14) };
            cv_round(buf, cw, ch, r, s * 10.0, C_WHITE, fa);
            cv_stroke(buf, cw, ch, r, s * 10.0, C_WHITE, ba, s.max(1.0));
        }
        BtnStyle::Danger => {
            let top = if hovered {
                rgb(250, 104, 104)
            } else {
                rgb(240, 84, 94)
            };
            let bot = if hovered {
                rgb(228, 58, 90)
            } else {
                rgb(208, 48, 82)
            };
            cv_glow(
                buf,
                cw,
                ch,
                r,
                s * 10.0,
                s * 18.0,
                rgb(232, 62, 86),
                if hovered { 0.50 } else { 0.30 },
            );
            cv_grad(buf, cw, ch, r, s * 10.0, top, bot, 1.0);
            cv_stroke(buf, cw, ch, r, s * 10.0, C_WHITE, 0.25, s.max(1.0));
        }
        BtnStyle::DangerOutline => {
            cv_round(
                buf,
                cw,
                ch,
                r,
                s * 10.0,
                C_RED,
                if hovered { 0.22 } else { 0.11 },
            );
            cv_stroke(
                buf,
                cw,
                ch,
                r,
                s * 10.0,
                C_RED,
                if hovered { 0.82 } else { 0.50 },
                s.max(1.0),
            );
        }
    }
}

// ---------- 文本层：所有 GDI 文本 / 图标 ----------

unsafe fn paint_text(app: &App, hdc: HDC, _cw: i32, _ch: i32) {
    let s = app.scale;
    let layout = compute_layout(s, app.items.len());
    let i = |v: f32| -> i32 { app.i(v) };

    // ---------- 头部 ----------
    if !app.logo_icon.is_null() {
        DrawIconEx(
            hdc,
            layout.logo.l,
            layout.logo.t,
            app.logo_icon,
            layout.logo.w(),
            layout.logo.h(),
            0,
            ptr::null_mut(),
            0x0003, // DI_NORMAL
        );
    } else {
        draw_text(
            hdc,
            "R",
            layout.logo.to_rect(),
            app.fonts.brand,
            C_WHITE,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
    draw_text(
        hdc,
        "RallyTune",
        R::new(i(92.0), i(24.0), i(360.0), i(34.0)).to_rect(),
        app.fonts.brand,
        C_WHITE,
        single_line(DT_LEFT),
    );
    draw_text(
        hdc,
        "剪辑配置调优 · 后台监视 · 自动升级",
        R::new(i(93.0), i(57.0), i(460.0), i(20.0)).to_rect(),
        app.fonts.brand_sub,
        C_TEXT2,
        single_line(DT_LEFT),
    );

    let (_dot_color, chip_label) = header_status(app);
    let chip_tw = measure_text(hdc, &chip_label, app.fonts.chip);
    let chip_w = i(14.0) + i(8.0) + i(8.0) + chip_tw + i(16.0);
    let chip = R::new(layout.header.r - i(PAD_X) - chip_w, i(34.0), chip_w, i(34.0));
    draw_text(
        hdc,
        &chip_label,
        RECT {
            left: chip.l + i(30.0),
            top: chip.t,
            right: chip.r - i(8.0),
            bottom: chip.b,
        },
        app.fonts.chip,
        rgb(236, 240, 248),
        single_line(DT_LEFT),
    );

    // ---------- 状态卡片 ----------
    let sc = layout.status_card;
    let disk = layout.disk_pill;
    let lx = sc.l + i(24.0);
    let vx = lx + i(44.0);
    let vr = disk.l - i(24.0);
    let row_y = |k: i32| sc.t + i(15.0) + k * i(26.0);
    let row_h = i(22.0);

    let (exe_text, exe_color) = match &app.exe_info {
        Some((p, src)) => (format!("{}   ·   {}", p.display(), src), rgb(226, 232, 244)),
        None => ("未找到剪映程序，请确认已安装".to_string(), C_RED),
    };
    kv_row(hdc, app.fonts.val, "程序", &exe_text, exe_color, lx, vx, vr, row_y(0), row_h);

    let (cfg_text, cfg_color) = if app.config_exists {
        (app.config_file.display().to_string(), rgb(226, 232, 244))
    } else {
        (
            format!("{}（文件不存在）", app.config_file.display()),
            C_RED,
        )
    };
    kv_row(hdc, app.fonts.val, "配置", &cfg_text, cfg_color, lx, vx, vr, row_y(1), row_h);

    let (state_text, state_color) = if app.exe_info.is_none() {
        ("未检测到剪映安装，请先安装剪映专业版".to_string(), C_RED)
    } else if !app.jianying.is_empty() {
        (
            format!(
                "剪映正在运行（{} 个进程），优化前需要先退出剪映",
                app.jianying.len()
            ),
            C_AMBER,
        )
    } else {
        ("剪映未运行，可以直接优化".to_string(), C_GREEN)
    };
    kv_row(hdc, app.fonts.val, "状态", &state_text, state_color, lx, vx, vr, row_y(2), row_h);

    // 磁盘区块文本
    match &app.disk {
        Some(d) => {
            draw_text(
                hdc,
                &format!("预渲染缓存盘 {} · 剩余空间", d.volume),
                RECT {
                    left: disk.l,
                    top: disk.t,
                    right: disk.r,
                    bottom: disk.t + i(16.0),
                },
                app.fonts.tiny,
                C_MUTED,
                single_line(DT_LEFT),
            );
            let big = format!("{} GB", d.free_gb);
            draw_text(
                hdc,
                &big,
                RECT {
                    left: disk.l,
                    top: disk.t + i(14.0),
                    right: disk.r,
                    bottom: disk.t + i(43.0),
                },
                app.fonts.disk_num,
                C_TEXT,
                single_line(DT_LEFT),
            );
            let bw = measure_text(hdc, &big, app.fonts.disk_num);
            draw_text(
                hdc,
                &format!(" / 共 {} GB", d.total_gb),
                RECT {
                    left: disk.l + bw + i(4.0),
                    top: disk.t + i(20.0),
                    right: disk.r,
                    bottom: disk.t + i(43.0),
                },
                app.fonts.small,
                C_TEXT2,
                single_line(DT_LEFT),
            );
            let target = app
                .items
                .iter()
                .find(|it| it.dynamic)
                .map(|it| it.target.clone());
            let cap = match target {
                Some(t) => format!("目标阈值 {} GB · 按剩余空间动态计算", t),
                None => "目标阈值按剩余空间动态计算".to_string(),
            };
            draw_text(
                hdc,
                &cap,
                RECT {
                    left: disk.l,
                    top: disk.t + i(54.0),
                    right: disk.r,
                    bottom: disk.t + i(72.0),
                },
                app.fonts.tiny,
                C_ACCENT_SOFT,
                single_line(DT_LEFT) | DT_END_ELLIPSIS,
            );
        }
        None => {
            draw_text(
                hdc,
                "无法读取预渲染缓存盘剩余空间",
                RECT {
                    left: disk.l,
                    top: disk.t + i(22.0),
                    right: disk.r,
                    bottom: disk.t + i(50.0),
                },
                app.fonts.small,
                C_RED,
                single_line(DT_LEFT),
            );
        }
    }

    // ---------- 分区标题 ----------
    let sec = layout.section;
    draw_text(
        hdc,
        "优化项",
        RECT {
            left: sec.l + i(4.0),
            top: sec.t,
            right: sec.l + i(140.0),
            bottom: sec.b,
        },
        app.fonts.section,
        C_TEXT,
        single_line(DT_LEFT),
    );
    let sec_w = measure_text(hdc, "优化项", app.fonts.section);
    let cnt = format!("已选 {} / {} 项", app.selected_count(), app.items.len());
    draw_text(
        hdc,
        &cnt,
        RECT {
            left: sec.l + i(4.0) + sec_w + i(12.0),
            top: sec.t + i(2.0),
            right: sec.r - i(110.0),
            bottom: sec.b,
        },
        app.fonts.small,
        C_MUTED,
        single_line(DT_LEFT),
    );

    let sa = layout.select_all;
    let sa_label = if app.all_checked() { "取消全选" } else { "全选" };
    let sa_color = if app.hover == Hit::SelectAll && !app.busy {
        C_ACCENT_SOFT
    } else {
        C_ACCENT
    };
    draw_text(
        hdc,
        sa_label,
        sa.to_rect(),
        app.fonts.small,
        sa_color,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // ---------- 优化项文本 ----------
    for (idx, r) in layout.items.iter().enumerate() {
        if idx < app.items.len() {
            paint_item_text(app, hdc, *r, idx);
        }
    }

    // ---------- 底部按钮文本 ----------
    let selected = app.selected_count();
    let primary_disabled = app.busy || !app.config_exists;
    let primary_label = if app.busy {
        "正在处理…".to_string()
    } else if selected > 0 {
        format!("应用所选优化 ({})", selected)
    } else {
        "应用所选优化".to_string()
    };
    let p_color = if primary_disabled {
        rgb(150, 160, 182)
    } else {
        C_WHITE
    };
    draw_text(
        hdc,
        &primary_label,
        layout.primary.to_rect(),
        app.fonts.btn,
        p_color,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    for (rect, hit, label, enabled) in [
        (layout.rollback_btn, Hit::Rollback, "回滚配置…", !app.busy),
        (
            layout.backups_btn,
            Hit::OpenBackups,
            "打开备份目录",
            !app.busy,
        ),
        (layout.logs_btn, Hit::OpenLogs, "查看日志", !app.busy),
    ] {
        let hovered = app.hover == hit && enabled;
        let col = if !enabled {
            rgb(112, 120, 140)
        } else if hovered {
            C_WHITE
        } else {
            rgb(214, 221, 236)
        };
        draw_text(
            hdc,
            label,
            rect.to_rect(),
            app.fonts.btn,
            col,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    // ---------- 更新按钮文本 ----------
    let upd_available = matches!(app.update, UpdateUi::Available(_));
    let upd_busy = matches!(
        app.update,
        UpdateUi::Checking | UpdateUi::Downloading { .. }
    );
    let upd_disabled = app.busy || upd_busy;
    let upd_hover = app.hover == Hit::CheckUpdate && !upd_disabled;
    let upd_col = if upd_disabled && !upd_available {
        rgb(112, 120, 140)
    } else if upd_hover || upd_available {
        C_WHITE
    } else {
        rgb(214, 221, 236)
    };
    draw_text(
        hdc,
        &app.update_button_label(),
        layout.update_btn.to_rect(),
        app.fonts.btn,
        upd_col,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // ---------- 实时监视条文本 ----------
    let mb = layout.monitor;
    let m = &app.metrics;
    let total_items = app.items.len();
    let pending_items = app.items.iter().filter(|it| it.needs_change()).count();
    let spark = R::new(
        layout.support_btn.l - i(8.0) - i(76.0),
        mb.t + i(10.0),
        i(70.0),
        i(26.0),
    );
    draw_sparkline(app, hdc, spark);
    let gpu_part = match &m.gpu {
        Some(g) => format!(" · GPU {:.0}% {}°C", g.util_pct, g.temp_c),
        None => String::new(),
    };
    let monitor_text = if !m.running {
        "剪映未运行 · 启动后自动分析 CPU、内存、GPU 与窗口响应".to_string()
    } else {
        format!(
            "CPU {:.0}% · 内存 {:.1} GB{} · {} · 已优化 {}/{} 项",
            m.cpu_pct,
            m.mem_bytes as f64 / BYTES_PER_GB as f64,
            gpu_part,
            if m.hung {
                "窗口无响应"
            } else {
                "响应正常"
            },
            total_items.saturating_sub(pending_items),
            total_items
        )
    };
    draw_text(
        hdc,
        &monitor_text,
        RECT {
            left: mb.l + i(34.0),
            top: mb.t,
            right: spark.l - i(8.0),
            bottom: mb.b,
        },
        app.fonts.small,
        if m.running && m.hung {
            rgb(255, 170, 170)
        } else {
            rgb(206, 213, 228)
        },
        single_line(DT_LEFT) | DT_END_ELLIPSIS,
    );
    let actionable = app.advice.iter().filter(|a| a.actionable()).count();
    let advice_label = if actionable > 0 {
        format!("优化建议 ({})", actionable)
    } else if m.running {
        "运行良好".to_string()
    } else {
        "查看建议".to_string()
    };
    let advice_col = if actionable > 0 {
        C_AMBER
    } else if m.running {
        C_GREEN
    } else {
        rgb(150, 172, 208)
    };
    let advice_hover = app.hover == Hit::Advice && !app.busy;
    draw_text(
        hdc,
        &advice_label,
        layout.advice_btn.to_rect(),
        app.fonts.small,
        if advice_hover { C_WHITE } else { advice_col },
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let sup_hover = app.hover == Hit::Support && !app.busy;
    draw_text(
        hdc,
        "支持范围",
        layout.support_btn.to_rect(),
        app.fonts.small,
        if sup_hover {
            C_WHITE
        } else {
            rgb(150, 172, 208)
        },
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // ---------- 底部状态行 ----------
    let sl = layout.status_line;
    let st_color = if app.status_kind == StatusKind::Info {
        rgb(172, 180, 198)
    } else {
        status_color(app.status_kind)
    };
    draw_text(
        hdc,
        &app.status_msg,
        RECT {
            left: sl.l + i(16.0),
            top: sl.t,
            right: sl.r,
            bottom: sl.b,
        },
        app.fonts.small,
        st_color,
        single_line(DT_LEFT) | DT_END_ELLIPSIS,
    );

}

unsafe fn kv_row(
    hdc: HDC,
    font: HFONT,
    label: &str,
    value: &str,
    color: u32,
    lx: i32,
    vx: i32,
    vr: i32,
    y: i32,
    h: i32,
) {
    draw_text(
        hdc,
        label,
        RECT {
            left: lx,
            top: y,
            right: vx - 4,
            bottom: y + h,
        },
        font,
        C_MUTED,
        single_line(DT_LEFT),
    );
    draw_text(
        hdc,
        value,
        RECT {
            left: vx,
            top: y,
            right: vr,
            bottom: y + h,
        },
        font,
        color,
        single_line(DT_LEFT) | DT_END_ELLIPSIS,
    );
}

unsafe fn paint_item_text(app: &App, hdc: HDC, r: R, idx: usize) {
    let item = &app.items[idx];
    let checked = app.checked.get(idx).copied().unwrap_or(false);
    let hovered = app.hover == Hit::Item(idx) && !app.busy;
    let i = |v: f32| -> i32 { app.i(v) };

    // 勾选对勾
    if checked {
        let size = i(20.0);
        let cb = R::new(r.l + i(14.0), r.t + (r.h() - size) / 2, size, size);
        let pen = CreatePen(PS_SOLID, i(2.0).max(1), C_WHITE);
        let old = SelectObject(hdc, pen);
        let cx = cb.l + cb.w() / 2;
        let cy = cb.t + cb.h() / 2;
        MoveToEx(hdc, cx - i(4.5), cy + i(0.2), ptr::null_mut());
        LineTo(hdc, cx - i(1.2), cy + i(3.4));
        LineTo(hdc, cx + i(4.6), cy - i(3.6));
        SelectObject(hdc, old);
        DeleteObject(pen);
    }

    let tx = r.l + i(48.0);
    draw_text(
        hdc,
        &item.title,
        RECT {
            left: tx,
            top: r.t + i(5.0),
            right: r.r - i(296.0),
            bottom: r.t + i(24.0),
        },
        app.fonts.item,
        if checked { C_WHITE } else { rgb(232, 236, 246) },
        single_line(DT_LEFT) | DT_END_ELLIPSIS,
    );

    if item.optional {
        let tw = measure_text(hdc, &item.title, app.fonts.item);
        let br = R::new(tx + tw + i(8.0), r.t + i(8.0), i(34.0), i(18.0));
        draw_text(
            hdc,
            "可选",
            br.to_rect(),
            app.fonts.tiny,
            C_AMBER,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    draw_text(
        hdc,
        &item.desc,
        RECT {
            left: tx,
            top: r.t + i(24.0),
            right: r.r - i(300.0),
            bottom: r.t + i(42.0),
        },
        app.fonts.desc,
        if hovered || checked {
            rgb(186, 194, 212)
        } else {
            C_TEXT2
        },
        single_line(DT_LEFT) | DT_END_ELLIPSIS,
    );

    // 右侧：配置键 + 当前值 → 目标值
    draw_text(
        hdc,
        &item.key,
        RECT {
            left: r.l + i(330.0),
            top: r.t + i(5.0),
            right: r.r - i(16.0),
            bottom: r.t + i(23.0),
        },
        app.fonts.key,
        rgb(122, 132, 154),
        single_line(DT_RIGHT) | DT_END_ELLIPSIS,
    );
    paint_transition(
        app,
        hdc,
        RECT {
            left: r.l + i(330.0),
            top: r.t + i(23.0),
            right: r.r - i(16.0),
            bottom: r.t + i(42.0),
        },
        item,
    );
}

unsafe fn paint_transition(app: &App, hdc: HDC, rc: RECT, item: &ResolvedItem) {
    let f = &app.fonts;
    let mut segs: Vec<(String, HFONT, u32)> = Vec::new();
    match &item.current {
        Some(cur) if item.needs_change() => {
            segs.push(("当前 ".to_string(), f.val, C_MUTED));
            segs.push((cur.clone(), f.val_bold, rgb(226, 232, 244)));
            segs.push(("  →  ".to_string(), f.val_bold, C_ACCENT));
            segs.push(("目标 ".to_string(), f.val, C_MUTED));
            segs.push((item.target.clone(), f.val_bold, C_ACCENT_SOFT));
        }
        Some(cur) => {
            segs.push(("已达标".to_string(), f.val_bold, C_GREEN));
            segs.push(("  ·  当前 ".to_string(), f.val, C_MUTED));
            segs.push((cur.clone(), f.val_bold, rgb(226, 232, 244)));
        }
        None => {
            segs.push(("配置中不存在".to_string(), f.val, C_MUTED));
        }
    }
    let widths: Vec<i32> = segs
        .iter()
        .map(|(t, font, _)| measure_text(hdc, t, *font))
        .collect();
    let total: i32 = widths.iter().sum();
    let mut x = rc.right - total;
    for ((text, font, color), w) in segs.iter().zip(widths.iter()) {
        draw_text(
            hdc,
            text,
            RECT {
                left: x,
                top: rc.top,
                right: x + w + 4,
                bottom: rc.bottom,
            },
            *font,
            *color,
            single_line(DT_LEFT),
        );
        x += w;
    }
}

// ======================== 绘制 / 命中：模态框 ========================

/// 历史曲线弹窗中三个面板与统计区的位置
fn history_chart_rects(scale: f32, card: R) -> (R, [R; 3]) {
    let i = |v: f32| -> i32 { (v * scale).round() as i32 };
    let x = card.l + i(28.0);
    let w = card.w() - i(56.0);
    let top = card.t + i(112.0);
    let h = i(142.0);
    let gap = i(12.0);
    let p0 = R::new(x, top, w, h);
    let p1 = R::new(x, top + h + gap, w, h);
    let p2 = R::new(x, top + 2 * (h + gap), w, h);
    (R::new(x, card.t + i(56.0), w, i(52.0)), [p0, p1, p2])
}

unsafe fn draw_polyline(hdc: HDC, pts: &[POINT], color: u32, width: i32) {
    if pts.len() < 2 {
        return;
    }
    let pen = CreatePen(0, width.max(1), color);
    let old = SelectObject(hdc, pen);
    Polyline(hdc, pts.as_ptr(), pts.len() as i32);
    SelectObject(hdc, old);
    DeleteObject(pen);
}

/// 主界面监视条右侧的小型走势曲线（最近约 2 分钟：蓝=CPU，绿=内存，橙=GPU）
unsafe fn draw_sparkline(app: &App, hdc: HDC, r: R) {
    let mut samples: Vec<monitor::Sample> = app
        .history
        .samples()
        .iter()
        .rev()
        .take(60)
        .copied()
        .collect();
    samples.reverse();
    if samples.len() < 2 {
        draw_text(
            hdc,
            "曲线",
            r.to_rect(),
            app.fonts.tiny,
            rgb(120, 132, 156),
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        return;
    }
    let n = samples.len();
    let x_of = |idx: usize| r.l + (r.w() as f32 * idx as f32 / (n - 1) as f32).round() as i32;
    let mem_max = samples.iter().map(|s| s.mem_bytes).max().unwrap_or(1).max(1) as f32;
    let y_cpu = |v: f32| r.b - ((v / 100.0).clamp(0.0, 1.0) * r.h() as f32).round() as i32;
    let y_mem = |v: u64| r.b - ((v as f32 / mem_max).clamp(0.0, 1.0) * r.h() as f32).round() as i32;
    let mem_pts: Vec<POINT> = samples
        .iter()
        .enumerate()
        .map(|(idx, s)| POINT {
            x: x_of(idx),
            y: y_mem(s.mem_bytes),
        })
        .collect();
    draw_polyline(hdc, &mem_pts, rgb(84, 190, 150), 1);
    if samples.iter().any(|s| s.gpu_util.is_some()) {
        let gpu_pts: Vec<POINT> = samples
            .iter()
            .enumerate()
            .map(|(idx, s)| POINT {
                x: x_of(idx),
                y: y_cpu(s.gpu_util.unwrap_or(0.0)),
            })
            .collect();
        draw_polyline(hdc, &gpu_pts, rgb(230, 172, 82), 1);
    }
    let cpu_pts: Vec<POINT> = samples
        .iter()
        .enumerate()
        .map(|(idx, s)| POINT {
            x: x_of(idx),
            y: y_cpu(s.cpu_pct),
        })
        .collect();
    draw_polyline(hdc, &cpu_pts, rgb(122, 172, 255), 1);
}

/// 绘制性能历史弹窗：统计摘要 + CPU / 内存 / GPU 三张曲线图
unsafe fn draw_history_modal(app: &App, hdc: HDC, card: R) {
    let i = |v: f32| -> i32 { app.i(v) };
    let stats = app.history.stats();
    let samples: Vec<monitor::Sample> = app.history.samples().iter().copied().collect();
    let events = app.history.event_positions();
    let (_, panels) = history_chart_rects(app.scale, card);

    let span_text = if stats.span_secs < 60 {
        format!("最近 {} 秒", stats.span_secs.max(1))
    } else {
        format!("最近 {:.0} 分钟", stats.span_secs as f32 / 60.0)
    };
    let line1 = if stats.running_samples == 0 {
        "暂无运行数据：启动剪映后每 2 秒记录一次，约保留最近 30 分钟。".to_string()
    } else {
        format!(
            "{} · {} 个样本 · CPU 平均 {:.0}% / 峰值 {:.0}% · 内存平均 {:.1} GB / 峰值 {:.1} GB",
            span_text,
            stats.running_samples,
            stats.cpu_avg,
            stats.cpu_max,
            stats.mem_avg_gb,
            stats.mem_max_gb
        )
    };
    draw_text(
        hdc,
        &line1,
        RECT {
            left: card.l + i(28.0),
            top: card.t + i(56.0),
            right: card.r - i(28.0),
            bottom: card.t + i(78.0),
        },
        app.fonts.small,
        rgb(200, 208, 224),
        single_line(DT_LEFT) | DT_END_ELLIPSIS,
    );
    let line2 = match (&app.metrics.gpu, stats.gpu_max) {
        (Some(g), Some(gmax)) => format!(
            "GPU {} · 当前 {:.0}% / {}°C · 峰值 {:.0}% / {}°C · 点击“采集 30 秒卡顿报告”可记录卡顿现场",
            g.name,
            g.util_pct,
            g.temp_c,
            gmax,
            stats
                .gpu_temp_max
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".to_string())
        ),
        _ => "未检测到 NVIDIA GPU（NVML 不可用），仅显示 CPU 与内存曲线 · 可点击“采集 30 秒卡顿报告”".to_string(),
    };
    draw_text(
        hdc,
        &line2,
        RECT {
            left: card.l + i(28.0),
            top: card.t + i(78.0),
            right: card.r - i(28.0),
            bottom: card.t + i(100.0),
        },
        app.fonts.tiny,
        C_TEXT2,
        single_line(DT_LEFT) | DT_END_ELLIPSIS,
    );

    let n = samples.len();
    let max_idx = n.saturating_sub(1);
    let x_of = |idx: usize, plot: R| -> i32 {
        if max_idx == 0 {
            plot.l + plot.w() / 2
        } else {
            plot.l + (plot.w() as f32 * idx as f32 / max_idx as f32).round() as i32
        }
    };
    let mem_ceil = (stats.mem_max_gb * 1.15).max(1.0);
    let panel_labels = [
        format!(
            "CPU 占用率（进程组合计）  当前 {:.0}% · 峰值 {:.0}%",
            app.metrics.cpu_pct, stats.cpu_max
        ),
        format!(
            "内存占用（进程组合计）  当前 {:.1} GB · 峰值 {:.1} GB",
            app.metrics.mem_bytes as f64 / BYTES_PER_GB as f64,
            stats.mem_max_gb
        ),
        match (&app.metrics.gpu, stats.gpu_max) {
            (Some(g), Some(gmax)) => format!(
                "GPU 占用率（橙）/ 温度（红）  当前 {:.0}% / {}°C · 峰值 {:.0}%",
                g.util_pct, g.temp_c, gmax
            ),
            _ => "GPU 占用率 / 温度  未检测到 NVIDIA 显卡".to_string(),
        },
    ];

    for (pi, pr) in panels.iter().enumerate() {
        draw_text(
            hdc,
            &panel_labels[pi],
            RECT {
                left: pr.l + i(12.0),
                top: pr.t + i(5.0),
                right: pr.r - i(12.0),
                bottom: pr.t + i(25.0),
            },
            app.fonts.tiny,
            rgb(176, 186, 206),
            single_line(DT_LEFT) | DT_END_ELLIPSIS,
        );
        let plot = R::new(pr.l + i(38.0), pr.t + i(28.0), pr.w() - i(50.0), pr.h() - i(42.0));
        // 网格线
        let grid_pen = CreatePen(0, 1, rgb(64, 70, 90));
        let old_pen = SelectObject(hdc, grid_pen);
        for k in 0..=2 {
            let gy = plot.t + (plot.h() as f32 * k as f32 / 2.0).round() as i32;
            MoveToEx(hdc, plot.l, gy, ptr::null_mut());
            LineTo(hdc, plot.r, gy);
        }
        SelectObject(hdc, old_pen);
        DeleteObject(grid_pen);
        let max_val = match pi {
            0 => 100.0,
            1 => mem_ceil,
            _ => 100.0,
        };
        for (k, val) in [(0usize, max_val), (1, max_val / 2.0), (2, 0.0)] {
            let gy = plot.t + (plot.h() as f32 * k as f32 / 2.0).round() as i32;
            let lab = if pi == 1 {
                format!("{:.1}", val)
            } else {
                format!("{:.0}", val)
            };
            draw_text(
                hdc,
                &lab,
                RECT {
                    left: pr.l + i(2.0),
                    top: gy - i(8.0),
                    right: plot.l - i(4.0),
                    bottom: gy + i(8.0),
                },
                app.fonts.tiny,
                rgb(130, 140, 160),
                single_line(DT_RIGHT),
            );
        }
        if stats.running_samples > 0 {
            let left_label = if stats.span_secs < 60 {
                format!("-{} 秒", stats.span_secs.max(1))
            } else {
                format!("-{:.0} 分钟", stats.span_secs as f32 / 60.0)
            };
            draw_text(
                hdc,
                &left_label,
                RECT {
                    left: plot.l,
                    top: plot.b + i(2.0),
                    right: plot.l + i(90.0),
                    bottom: plot.b + i(16.0),
                },
                app.fonts.tiny,
                rgb(120, 130, 150),
                single_line(DT_LEFT),
            );
            draw_text(
                hdc,
                "现在",
                RECT {
                    left: plot.r - i(60.0),
                    top: plot.b + i(2.0),
                    right: plot.r,
                    bottom: plot.b + i(16.0),
                },
                app.fonts.tiny,
                rgb(120, 130, 150),
                single_line(DT_RIGHT),
            );
        }
        if n < 2 {
            draw_text(
                hdc,
                "等待更多采样…",
                plot.to_rect(),
                app.fonts.tiny,
                rgb(130, 140, 160),
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            continue;
        }
        // 优化 / 回滚事件竖线
        let ev_pen = CreatePen(0, 1, rgb(110, 150, 210));
        let ev_old = SelectObject(hdc, ev_pen);
        for (pos, _label) in &events {
            let ex = x_of(*pos, plot);
            MoveToEx(hdc, ex, plot.t, ptr::null_mut());
            LineTo(hdc, ex, plot.b);
        }
        SelectObject(hdc, ev_old);
        DeleteObject(ev_pen);

        let y_of = |v: f32, maxv: f32, plot: R| -> i32 {
            let ratio = if maxv > 0.0 {
                (v / maxv).clamp(0.0, 1.0)
            } else {
                0.0
            };
            plot.b - (plot.h() as f32 * ratio).round() as i32
        };
        match pi {
            0 => {
                let pts: Vec<POINT> = samples
                    .iter()
                    .enumerate()
                    .map(|(idx, s)| POINT {
                        x: x_of(idx, plot),
                        y: y_of(s.cpu_pct, 100.0, plot),
                    })
                    .collect();
                draw_polyline(hdc, &pts, rgb(122, 172, 255), 2);
            }
            1 => {
                let pts: Vec<POINT> = samples
                    .iter()
                    .enumerate()
                    .map(|(idx, s)| POINT {
                        x: x_of(idx, plot),
                        y: y_of(s.mem_bytes as f32 / BYTES_PER_GB as f32, mem_ceil, plot),
                    })
                    .collect();
                draw_polyline(hdc, &pts, rgb(92, 214, 160), 2);
            }
            _ => {
                if samples.iter().any(|s| s.gpu_util.is_some()) {
                    let mut util_pts = Vec::new();
                    let mut temp_pts = Vec::new();
                    for (idx, s) in samples.iter().enumerate() {
                        if let Some(u) = s.gpu_util {
                            util_pts.push(POINT {
                                x: x_of(idx, plot),
                                y: y_of(u, 100.0, plot),
                            });
                        }
                        if let Some(t) = s.gpu_temp {
                            temp_pts.push(POINT {
                                x: x_of(idx, plot),
                                y: y_of(t as f32, 100.0, plot),
                            });
                        }
                    }
                    draw_polyline(hdc, &util_pts, rgb(250, 190, 90), 2);
                    draw_polyline(hdc, &temp_pts, rgb(255, 130, 130), 1);
                } else {
                    draw_text(
                        hdc,
                        "未检测到 NVIDIA GPU（NVML 不可用）",
                        plot.to_rect(),
                        app.fonts.tiny,
                        rgb(130, 140, 160),
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }
            }
        }
    }
}

fn modal_button_specs(modal: &Modal) -> Vec<(&'static str, BtnStyle)> {
    match modal {
        Modal::ConfirmClose { .. } => vec![
            ("我已手动关闭，继续", BtnStyle::Primary),
            (
                "由工具关闭剪映（可能丢失未保存的编辑）",
                BtnStyle::DangerOutline,
            ),
            ("取消", BtnStyle::Secondary),
        ],
        Modal::WaitingClose { .. } => vec![("取消", BtnStyle::Secondary)],
        Modal::BackupPicker { .. } => vec![("取消", BtnStyle::Secondary)],
        Modal::ConfirmRollback { .. } => vec![
            ("取消", BtnStyle::Secondary),
            ("确认回滚", BtnStyle::Danger),
        ],
        Modal::Info { .. } => vec![("关闭", BtnStyle::Secondary)],
        Modal::Advice { can_apply, .. } => {
            if *can_apply {
                vec![
                    ("关闭", BtnStyle::Secondary),
                    ("采集 30 秒卡顿报告", BtnStyle::Secondary),
                    ("一键优化", BtnStyle::Primary),
                ]
            } else {
                vec![
                    ("关闭", BtnStyle::Secondary),
                    ("采集 30 秒卡顿报告", BtnStyle::Secondary),
                ]
            }
        }
        Modal::ConfirmUpdate { .. } => vec![
            ("稍后", BtnStyle::Secondary),
            ("下载并安装", BtnStyle::Primary),
        ],
        Modal::Updating { .. } | Modal::Reporting { .. } => Vec::new(),
        Modal::History => vec![
            ("关闭", BtnStyle::Secondary),
            ("采集 30 秒卡顿报告", BtnStyle::Secondary),
        ],
        Modal::ReportDone { .. } => vec![
            ("关闭", BtnStyle::Secondary),
            ("打开报告", BtnStyle::Primary),
        ],
    }
}

/// 返回 (卡片, 按钮矩形列表, 备份行矩形列表)
fn modal_geometry(scale: f32, modal: &Modal) -> (R, Vec<R>, Vec<R>) {
    let i = |v: f32| -> i32 { (v * scale).round() as i32 };
    let cw = i(LOGICAL_W);
    let chh = i(LOGICAL_H);

    let make_card = |w: f32, h: f32| R::new((cw - i(w)) / 2, (chh - i(h)) / 2, i(w), i(h));

    match modal {
        Modal::ConfirmClose { .. } => {
            let card = make_card(520.0, 300.0);
            let mut buttons = Vec::new();
            let y0 = card.t + i(140.0);
            for k in 0..3 {
                buttons.push(R::new(
                    card.l + i(28.0),
                    y0 + k * i(48.0),
                    card.w() - i(56.0),
                    i(40.0),
                ));
            }
            (card, buttons, Vec::new())
        }
        Modal::WaitingClose { .. } => {
            let card = make_card(520.0, 226.0);
            let buttons = vec![R::new(
                card.l + i(28.0),
                card.t + i(162.0),
                card.w() - i(56.0),
                i(40.0),
            )];
            (card, buttons, Vec::new())
        }
        Modal::BackupPicker { backups } => {
            let n = backups.len().min(MAX_BACKUP_ROWS);
            let list_h = if n == 0 {
                i(28.0)
            } else {
                i(n as f32 * 50.0 - 6.0)
            };
            let card_h = i(108.0) + list_h + i(16.0) + i(40.0) + i(24.0);
            let card = R::new((cw - i(620.0)) / 2, (chh - card_h) / 2, i(620.0), card_h);
            let mut items = Vec::new();
            for k in 0..n {
                items.push(R::new(
                    card.l + i(28.0),
                    card.t + i(108.0) + k as i32 * i(50.0),
                    card.w() - i(56.0),
                    i(44.0),
                ));
            }
            let buttons = vec![R::new(
                card.r - i(28.0) - i(104.0),
                card.b - i(24.0) - i(40.0),
                i(104.0),
                i(40.0),
            )];
            (card, buttons, items)
        }
        Modal::ConfirmRollback { .. } => {
            let card = make_card(520.0, 264.0);
            let y = card.b - i(24.0) - i(40.0);
            let buttons = vec![
                R::new(
                    card.r - i(28.0) - i(144.0) - i(10.0) - i(104.0),
                    y,
                    i(104.0),
                    i(40.0),
                ),
                R::new(card.r - i(28.0) - i(144.0), y, i(144.0), i(40.0)),
            ];
            (card, buttons, Vec::new())
        }
        Modal::Info { body, .. } => {
            let lines = body.split('\n').count() as f32;
            let card_h = (150.0 + lines * 23.0).clamp(210.0, 600.0);
            let card = make_card(600.0, card_h);
            let buttons = vec![R::new(
                card.r - i(28.0) - i(104.0),
                card.b - i(24.0) - i(40.0),
                i(104.0),
                i(40.0),
            )];
            (card, buttons, Vec::new())
        }
        Modal::Advice { hints, can_apply } => {
            let lines = advice_lines(hints).len() as f32;
            let body_h = (lines * 24.0).min(360.0);
            let card_h = 88.0 + body_h + 16.0 + 40.0 + 24.0;
            let card = make_card(660.0, card_h);
            let y = card.b - i(24.0) - i(40.0);
            // 右对齐排列：关闭、采集报告、[一键优化]
            let mut rev: Vec<R> = Vec::new();
            let mut xr = card.r - i(28.0);
            if *can_apply {
                xr -= i(128.0);
                rev.push(R::new(xr, y, i(128.0), i(40.0)));
                xr -= i(10.0);
            }
            xr -= i(172.0);
            rev.push(R::new(xr, y, i(172.0), i(40.0)));
            xr -= i(10.0);
            xr -= i(104.0);
            rev.push(R::new(xr, y, i(104.0), i(40.0)));
            rev.reverse();
            (card, rev, Vec::new())
        }
        Modal::ConfirmUpdate { info } => {
            let lines = confirm_update_lines(info).len() as f32;
            let card_h = (112.0 + lines * 23.0 + 64.0).clamp(250.0, 470.0);
            let card = make_card(600.0, card_h);
            let y = card.b - i(24.0) - i(40.0);
            let buttons = vec![
                R::new(
                    card.r - i(28.0) - i(140.0) - i(10.0) - i(104.0),
                    y,
                    i(104.0),
                    i(40.0),
                ),
                R::new(card.r - i(28.0) - i(140.0), y, i(140.0), i(40.0)),
            ];
            (card, buttons, Vec::new())
        }
        Modal::Updating { .. } | Modal::Reporting { .. } => {
            let card = make_card(540.0, 186.0);
            (card, Vec::new(), Vec::new())
        }
        Modal::History => {
            let card = make_card(720.0, 676.0);
            let y = card.b - i(24.0) - i(40.0);
            let buttons = vec![
                R::new(
                    card.r - i(28.0) - i(172.0) - i(10.0) - i(104.0),
                    y,
                    i(104.0),
                    i(40.0),
                ),
                R::new(card.r - i(28.0) - i(172.0), y, i(172.0), i(40.0)),
            ];
            (card, buttons, Vec::new())
        }
        Modal::ReportDone { summary, .. } => {
            let lines = summary.split('\n').count() as f32;
            let card_h = (160.0 + lines * 23.0).clamp(250.0, 560.0);
            let card = make_card(600.0, card_h);
            let y = card.b - i(24.0) - i(40.0);
            let buttons = vec![
                R::new(
                    card.r - i(28.0) - i(116.0) - i(10.0) - i(104.0),
                    y,
                    i(104.0),
                    i(40.0),
                ),
                R::new(card.r - i(28.0) - i(116.0), y, i(116.0), i(40.0)),
            ];
            (card, buttons, Vec::new())
        }
    }
}

fn paint_modal_canvas(app: &App, _hdc: HDC, buf: &mut [u32], cw: i32, ch: i32, modal: &Modal) {
    let s = app.scale;
    let i = |v: f32| -> i32 { app.i(v) };
    let (card, buttons, row_rects) = modal_geometry(s, modal);

    // 遮罩
    cv_rect(buf, cw, ch, R::new(0, 0, cw, ch), rgb(5, 7, 13), 0.64);

    // 卡片 + 投影
    cv_shadow(buf, cw, ch, card, s * 18.0, s * 44.0, 0.62);
    cv_round(buf, cw, ch, card, s * 18.0, rgb(30, 33, 46), 0.97);
    cv_stroke(buf, cw, ch, card, s * 18.0, C_WHITE, 0.13, s.max(1.0));

    // 备份列表行
    if let Modal::BackupPicker { backups } = modal {
        for (idx, rect) in row_rects.iter().enumerate() {
            if backups.get(idx).is_none() {
                continue;
            }
            let hovered = app.hover == Hit::ModalItem(idx);
            if hovered {
                cv_round(buf, cw, ch, *rect, s * 10.0, C_GRAD_TOP, 0.18);
                cv_stroke(buf, cw, ch, *rect, s * 10.0, C_ACCENT, 0.55, s.max(1.0));
            } else {
                cv_round(buf, cw, ch, *rect, s * 10.0, C_WHITE, 0.05);
                cv_stroke(buf, cw, ch, *rect, s * 10.0, C_WHITE, 0.09, s.max(1.0));
            }
        }
    }

    // 按钮
    let specs = modal_button_specs(modal);
    for (idx, rect) in buttons.iter().enumerate() {
        if let Some((_, style)) = specs.get(idx) {
            let hovered = app.hover == Hit::ModalBtn(idx);
            paint_modal_button_bg(app, buf, cw, ch, *rect, *style, hovered);
        }
    }

    // 性能曲线面板背景
    if let Modal::History = modal {
        let (_, panels) = history_chart_rects(s, card);
        for pr in &panels {
            cv_round(buf, cw, ch, *pr, s * 10.0, C_WHITE, 0.04);
            cv_stroke(buf, cw, ch, *pr, s * 10.0, C_WHITE, 0.08, s.max(1.0));
        }
    }

    // 更新下载 / 卡顿报告采集进度条
    let progress_val: Option<Option<f32>> = match modal {
        Modal::Updating { progress, .. } => Some(*progress),
        Modal::Reporting { pct } => Some(Some(*pct as f32 / 100.0)),
        _ => None,
    };
    if let Some(progress) = progress_val {
        let bar = R::new(
            card.l + i(28.0),
            card.t + i(132.0),
            card.w() - i(56.0),
            i(8.0),
        );
        cv_round(buf, cw, ch, bar, s * 4.0, C_WHITE, 0.10);
        if let Some(p) = progress {
            let p = p.clamp(0.0, 1.0);
            if p > 0.0 {
                let fw = ((bar.w() as f32 * p).round() as i32).max(i(8.0)).min(bar.w());
                let fill = R {
                    l: bar.l,
                    t: bar.t,
                    r: bar.l + fw,
                    b: bar.b,
                };
                cv_glow(buf, cw, ch, fill, s * 4.0, s * 12.0, C_GRAD_BOT, 0.45);
                cv_grad(buf, cw, ch, fill, s * 4.0, C_GRAD_TOP, C_GRAD_BOT, 1.0);
            }
        }
    }
}

unsafe fn paint_modal_text(app: &App, hdc: HDC, modal: &Modal) {
    let (card, buttons, row_rects) = modal_geometry(app.scale, modal);
    let i = |v: f32| -> i32 { app.i(v) };

    let (title, body): (String, String) = match modal {
        Modal::ConfirmClose { .. } => (
            "剪映正在运行".to_string(),
            "优化配置前需要先退出剪映，请选择关闭方式：".to_string(),
        ),
        Modal::WaitingClose { .. } => (
            "等待剪映退出".to_string(),
            format!(
                "请手动退出剪映（系统托盘图标右键 → 退出）。\n检测到剪映退出后将自动继续。\n\n当前检测到 {} 个剪映进程",
                app.jianying.len()
            ),
        ),
        Modal::BackupPicker { backups } => (
            "回滚配置".to_string(),
            if backups.is_empty() {
                "暂无备份记录。".to_string()
            } else {
                "选择要恢复的备份（当前配置会先另存为 before-rollback-*.bak）：".to_string()
            },
        ),
        Modal::ConfirmRollback { backup } => (
            "确认回滚".to_string(),
            format!(
                "将恢复配置到：\n{}\n\n剪映会被关闭，回滚完成后自动重启。",
                backup.file_name
            ),
        ),
        Modal::Info { title, body } => (title.clone(), body.clone()),
        Modal::Advice { .. } => ("运行监视与优化建议".to_string(), String::new()),
        Modal::ConfirmUpdate { info } => (
            format!("发现新版本 v{}", info.version),
            String::new(),
        ),
        Modal::Updating {
            title, message: body, ..
        } => (title.clone(), body.clone()),
        Modal::History => ("性能曲线与历史".to_string(), String::new()),
        Modal::Reporting { .. } => (
            "正在采集卡顿现场报告".to_string(),
            "正在记录 30 秒内的 CPU、内存、GPU 与窗口响应…".to_string(),
        ),
        Modal::ReportDone { summary, .. } => {
            ("卡顿现场报告已生成".to_string(), summary.clone())
        }
    };

    draw_text(
        hdc,
        &title,
        RECT {
            left: card.l + i(28.0),
            top: card.t + i(20.0),
            right: card.r - i(28.0),
            bottom: card.t + i(52.0),
        },
        app.fonts.modal_title,
        C_TEXT,
        single_line(DT_LEFT),
    );

    let body_top = card.t + i(58.0);
    let body_bottom = match modal {
        Modal::BackupPicker { .. } => card.t + i(102.0),
        Modal::WaitingClose { .. } => card.b - i(82.0),
        Modal::Info { .. } | Modal::ReportDone { .. } => card.b - i(76.0),
        Modal::Advice { .. } => card.b - i(84.0),
        Modal::ConfirmUpdate { .. } => card.b - i(84.0),
        Modal::Updating { .. } | Modal::Reporting { .. } => card.b - i(30.0),
        Modal::History => card.t + i(104.0),
        _ => card.b - i(80.0),
    };
    match modal {
        Modal::Info { .. } | Modal::ReportDone { .. } => {
            // 信息框里常有很长的路径：逐行绘制并加省略号，避免超出卡片
            let line_h = i(23.0);
            for (idx, line) in body.split('\n').enumerate() {
                let y = body_top + idx as i32 * line_h;
                if y + line_h > body_bottom + i(6.0) {
                    break;
                }
                draw_text(
                    hdc,
                    line,
                    RECT {
                        left: card.l + i(28.0),
                        top: y,
                        right: card.r - i(28.0),
                        bottom: y + line_h,
                    },
                    app.fonts.modal_body,
                    rgb(196, 203, 220),
                    single_line(DT_LEFT) | DT_END_ELLIPSIS,
                );
            }
        }
        Modal::Advice { hints, .. } => {
            let lines = advice_lines(hints);
            let line_h = i(24.0);
            for (idx, (text, level)) in lines.iter().enumerate() {
                let y = body_top + idx as i32 * line_h;
                if y + line_h > body_bottom + i(10.0) {
                    break;
                }
                let col = match level {
                    monitor::Level::Good => C_GREEN,
                    monitor::Level::Info => rgb(160, 178, 206),
                    monitor::Level::Recommend => rgb(250, 200, 110),
                    monitor::Level::Warn => rgb(255, 150, 150),
                };
                draw_text(
                    hdc,
                    text,
                    RECT {
                        left: card.l + i(28.0),
                        top: y,
                        right: card.r - i(28.0),
                        bottom: y + line_h,
                    },
                    app.fonts.modal_body,
                    col,
                    single_line(DT_LEFT) | DT_END_ELLIPSIS,
                );
            }
        }
        Modal::ConfirmUpdate { info } => {
            let lines = confirm_update_lines(info);
            let line_h = i(23.0);
            for (idx, line) in lines.iter().enumerate() {
                let y = body_top + idx as i32 * line_h;
                if y + line_h > body_bottom + i(10.0) {
                    break;
                }
                let col = if idx == 0 {
                    C_ACCENT_SOFT
                } else {
                    rgb(196, 203, 220)
                };
                draw_text(
                    hdc,
                    line,
                    RECT {
                        left: card.l + i(28.0),
                        top: y,
                        right: card.r - i(28.0),
                        bottom: y + line_h,
                    },
                    app.fonts.modal_body,
                    col,
                    single_line(DT_LEFT) | DT_END_ELLIPSIS,
                );
            }
        }
        Modal::History => {
            draw_history_modal(app, hdc, card);
        }
        Modal::Reporting { pct } => {
            draw_text(
                hdc,
                &body,
                RECT {
                    left: card.l + i(28.0),
                    top: body_top,
                    right: card.r - i(28.0),
                    bottom: body_top + i(26.0),
                },
                app.fonts.modal_body,
                rgb(196, 203, 220),
                single_line(DT_LEFT) | DT_END_ELLIPSIS,
            );
            draw_text(
                hdc,
                &format!("{}%", (*pct).min(100)),
                RECT {
                    left: card.l,
                    top: card.t + i(98.0),
                    right: card.r - i(28.0),
                    bottom: card.t + i(118.0),
                },
                app.fonts.tiny,
                C_ACCENT_SOFT,
                single_line(DT_RIGHT),
            );
        }
        Modal::Updating { progress, .. } => {
            draw_text(
                hdc,
                &body,
                RECT {
                    left: card.l + i(28.0),
                    top: body_top,
                    right: card.r - i(28.0),
                    bottom: body_top + i(26.0),
                },
                app.fonts.modal_body,
                rgb(196, 203, 220),
                single_line(DT_LEFT) | DT_END_ELLIPSIS,
            );
            if let Some(p) = progress {
                draw_text(
                    hdc,
                    &format!("{:.0}%", p.clamp(0.0, 1.0) * 100.0),
                    RECT {
                        left: card.l,
                        top: card.t + i(98.0),
                        right: card.r - i(28.0),
                        bottom: card.t + i(118.0),
                    },
                    app.fonts.tiny,
                    C_ACCENT_SOFT,
                    single_line(DT_RIGHT),
                );
            }
        }
        _ => {
            draw_text(
                hdc,
                &body,
                RECT {
                    left: card.l + i(28.0),
                    top: body_top,
                    right: card.r - i(28.0),
                    bottom: body_bottom,
                },
                app.fonts.modal_body,
                rgb(190, 198, 216),
                DT_LEFT | DT_TOP | DT_NOPREFIX | DT_WORDBREAK,
            );
        }
    }

    // 备份列表行文本
    if let Modal::BackupPicker { backups } = modal {
        for (idx, rect) in row_rects.iter().enumerate() {
            let backup = match backups.get(idx) {
                Some(b) => b,
                None => continue,
            };
            draw_text(
                hdc,
                &backup.file_name,
                RECT {
                    left: rect.l + i(14.0),
                    top: rect.t + i(4.0),
                    right: rect.r - i(14.0),
                    bottom: rect.t + i(23.0),
                },
                app.fonts.item,
                C_TEXT,
                single_line(DT_LEFT) | DT_END_ELLIPSIS,
            );
            let meta = if backup.time.is_empty() {
                format!("{}  ·  {}", backup.kind, format_size(backup.size))
            } else {
                format!(
                    "{}  ·  {}  ·  {}",
                    backup.time,
                    backup.kind,
                    format_size(backup.size)
                )
            };
            draw_text(
                hdc,
                &meta,
                RECT {
                    left: rect.l + i(14.0),
                    top: rect.t + i(22.0),
                    right: rect.r - i(14.0),
                    bottom: rect.t + i(42.0),
                },
                app.fonts.small,
                C_TEXT2,
                single_line(DT_LEFT) | DT_END_ELLIPSIS,
            );
        }
    }

    // 按钮文本
    let specs = modal_button_specs(modal);
    for (idx, rect) in buttons.iter().enumerate() {
        if let Some((label, style)) = specs.get(idx) {
            let hovered = app.hover == Hit::ModalBtn(idx);
            let col = match style {
                BtnStyle::Primary | BtnStyle::Danger => C_WHITE,
                BtnStyle::DangerOutline => {
                    if hovered {
                        rgb(255, 178, 178)
                    } else {
                        rgb(255, 146, 146)
                    }
                }
                BtnStyle::Secondary => {
                    if hovered {
                        C_WHITE
                    } else {
                        rgb(214, 221, 236)
                    }
                }
            };
            draw_text(
                hdc,
                label,
                rect.to_rect(),
                app.fonts.btn,
                col,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
    }
}

// ======================== 窗口过程 / 入口 ========================

fn lparam_xy(lparam: isize) -> (i32, i32) {
    let x = (lparam & 0xFFFF) as i16 as i32;
    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

unsafe extern "system" fn wndproc(h_wnd: HWND, msg: u32, w_param: usize, l_param: isize) -> isize {
    if msg == WM_ERASEBKGND {
        return 1;
    }
    let ptr = GetWindowLongPtrW(h_wnd, GWLP_USERDATA) as *mut App;
    if ptr.is_null() {
        return DefWindowProcW(h_wnd, msg, w_param, l_param);
    }
    let app = &mut *ptr;

    match msg {
        WM_PAINT => {
            paint_window(app);
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(l_param);
            app.on_mouse_move(x, y);
            0
        }
        WM_MOUSELEAVE => {
            app.tracking = false;
            if app.hover != Hit::None {
                app.hover = Hit::None;
                app.invalidate();
            }
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(l_param);
            app.on_click(x, y);
            0
        }
        WM_SETCURSOR => {
            if (l_param as u32 & 0xFFFF) == HTCLIENT {
                if app.hover != Hit::None {
                    SetCursor(app.cursor_hand);
                    return 1;
                }
                SetCursor(app.cursor_arrow);
                return 1;
            }
            DefWindowProcW(h_wnd, msg, w_param, l_param)
        }
        WM_TIMER => {
            app.on_timer(w_param);
            0
        }
        WM_APP_TRAY => {
            match l_param as u32 {
                WM_LBUTTONUP => app.show_window(),
                WM_RBUTTONUP => app.show_tray_menu(),
                _ => {}
            }
            0
        }
        WM_APP_SHOW => {
            app.show_window();
            0
        }
        WM_APP_UPDATE => {
            app.on_update_events();
            0
        }
        WM_APP_REPORT => {
            app.on_report_ready();
            0
        }
        WM_KEYDOWN => {
            if w_param == VK_ESCAPE {
                app.on_escape();
            }
            0
        }
        WM_APP_DONE => {
            app.on_worker_done();
            0
        }
        WM_CLOSE => {
            app.on_close_requested();
            0
        }
        WM_DESTROY => {
            app.on_destroy();
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(h_wnd, msg, w_param, l_param),
    }
}

fn work_area() -> RECT {
    let mut work = RECT::default();
    unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as *mut c_void, 0);
    }
    work
}

/// 界面缩放：跟随系统 DPI，同时保证窗口能放进当前工作区
fn compute_scale() -> f32 {
    let dpi = unsafe { GetDpiForSystem() };
    let dpi_scale = if dpi >= 96 { dpi as f32 / 96.0 } else { 1.0 };
    let work = work_area();
    let ww = (work.right - work.left) as f32;
    let wh = (work.bottom - work.top) as f32;
    let fit_w = ((ww - 40.0) / LOGICAL_W).max(0.5);
    let fit_h = ((wh - 72.0) / LOGICAL_H).max(0.5);
    dpi_scale.min(fit_w).min(fit_h).max(0.55)
}

/// 图形界面模式下把 stdout/stderr 指向 NUL。
/// 双击启动时没有控制台句柄，核心逻辑里的 println! 会因写入失败而 panic，这里先接管句柄。
fn silence_stdio() {
    unsafe {
        let nul = to_wide("NUL");
        let h = CreateFileW(
            nul.as_ptr(),
            0x4000_0000, // GENERIC_WRITE
            0x0000_0003, // FILE_SHARE_READ | FILE_SHARE_WRITE
            ptr::null_mut(),
            3, // OPEN_EXISTING
            0,
            ptr::null_mut(),
        );
        if !h.is_null() && h as isize != -1 {
            SetStdHandle(0xFFFF_FFF5, h); // STD_OUTPUT_HANDLE
            SetStdHandle(0xFFFF_FFF4, h); // STD_ERROR_HANDLE
        }
    }
}

pub fn run(opts: RunOptions) {
    silence_stdio();
    let state_dir = crate::state_dir();
    let cur_exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("RallyTune.exe"));
    // 状态文件迁移：旧版放在 exe 目录的 update_last_check.txt 移到用户状态目录
    updater::migrate_legacy_state(&state_dir, &runtime_base_dir().join("update_last_check.txt"));
    let pending_path = updater::pending_file(&state_dir);
    // 清理更新遗留文件：存在待确认标记时保留 .old 供回退，否则一并清理
    updater::cleanup_update_leftovers(&cur_exe, &pending_path);
    unsafe {
        // Per-monitor v2 DPI 感知，失败时退回系统级
        if SetProcessDpiAwarenessContext(-4isize) == 0 {
            SetProcessDPIAware();
        }
    }

    let class_name = to_wide("RallyTuneWindow");
    // 单实例保护：已有实例在运行时唤起它的主窗口；自动更新重启时等待旧实例释放互斥体
    let mutex_name = to_wide("Local\\RallyTune_SingleInstance");
    let mut attempts = 0;
    loop {
        let h = unsafe { CreateMutexW(ptr::null_mut(), 0, mutex_name.as_ptr()) };
        let err = unsafe { GetLastError() };
        if h.is_null() {
            break;
        }
        if err != ERROR_ALREADY_EXISTS {
            INSTANCE_MUTEX.store(h as isize, Ordering::SeqCst);
            break;
        }
        unsafe {
            CloseHandle(h as isize);
        }
        if !opts.updated {
            let existing = unsafe { FindWindowW(class_name.as_ptr(), ptr::null()) };
            if !existing.is_null() {
                unsafe {
                    PostMessageW(existing, WM_APP_SHOW, 0, 0);
                }
            }
            return;
        }
        attempts += 1;
        if attempts >= 80 {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }

    // 启动健康检查：若上次更新拉起的版本未能通过自检，先把程序文件回退到上一版本并重启恢复版本
    let startup_action =
        updater::begin_startup_health(&cur_exe, &pending_path, updater::CURRENT_VERSION);
    let mut startup_spawn_error: Option<String> = None;
    if let updater::StartupAction::RolledBack { .. } = &startup_action {
        match updater::spawn_updated(&cur_exe, true) {
            Ok(()) => {
                // 释放互斥体并退出当前（失败的新版本）进程，由恢复版本接管
                take_instance_mutex();
                std::process::exit(0);
            }
            Err(e) => startup_spawn_error = Some(e),
        }
    }

    let scale = compute_scale();
    let fonts = Fonts::new(scale);
    let title = to_wide(&format!(
        "RallyTune {} — 剪辑配置调优",
        updater::CURRENT_VERSION
    ));

    let hinstance = unsafe { GetModuleHandleW(ptr::null()) };
    let cursor = unsafe { LoadCursorW(ptr::null_mut(), 32512 as *const u16) };
    let hand = unsafe { LoadCursorW(ptr::null_mut(), 32649 as *const u16) };
    // 优先使用 exe 内嵌的应用图标（资源 ID 101），失败时退回系统默认图标
    let app_icon = unsafe { LoadIconW(hinstance, 101 as *const u16) };
    let icon = if app_icon.is_null() {
        unsafe { LoadIconW(ptr::null_mut(), 32512 as *const u16) }
    } else {
        app_icon
    };

    let wc = WNDCLASSEXW {
        cb_size: size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfn_wnd_proc: Some(wndproc),
        cb_cls_extra: 0,
        cb_wnd_extra: 0,
        h_instance: hinstance,
        h_icon: icon,
        h_cursor: cursor,
        hbr_background: ptr::null_mut(),
        lpsz_menu_name: ptr::null(),
        lpsz_class_name: class_name.as_ptr(),
        h_icon_sm: icon,
    };
    unsafe {
        RegisterClassExW(&wc);
    }

    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: (LOGICAL_W * scale).round() as i32,
        bottom: (LOGICAL_H * scale).round() as i32,
    };
    unsafe {
        AdjustWindowRectEx(&mut rc, style, 0, 0);
    }
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    let work = work_area();
    let x = work.left + ((work.right - work.left - w).max(0)) / 2;
    let y = work.top + ((work.bottom - work.top - h).max(0)) / 2;

    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            style,
            x,
            y,
            w,
            h,
            ptr::null_mut(),
            ptr::null_mut(),
            hinstance,
            ptr::null_mut(),
        )
    };
    if hwnd.is_null() {
        fonts.destroy();
        return;
    }

    // 标题栏跟随深色主题：DWMWA_USE_IMMERSIVE_DARK_MODE = 20（旧版 Win10 为 19）
    let dark: i32 = 1;
    if dwm_set_attr(hwnd, 20, &dark as *const i32 as *const c_void, 4) != 0 {
        dwm_set_attr(hwnd, 19, &dark as *const i32 as *const c_void, 4);
    }
    // Win11：标题栏底色与标题文字颜色，与界面背景融为一体
    let caption: u32 = rgb(11, 12, 18);
    let caption_text: u32 = rgb(232, 236, 246);
    dwm_set_attr(hwnd, 35, &caption as *const u32 as *const c_void, 4);
    dwm_set_attr(hwnd, 36, &caption_text as *const u32 as *const c_void, 4);

    let mut app = Box::new(App::new(hwnd, scale, fonts, cursor, hand));
    let app_ptr: *mut App = &mut *app;
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
    }
    app.refresh();
    app.init_runtime(opts);
    // ---- 更新启动自检 / 自动回退提示 ----
    if matches!(startup_action, updater::StartupAction::Confirming) {
        // 新版本首次启动：运行满 12 秒才确认健康
        unsafe {
            SetTimer(hwnd, TIMER_HEALTH, updater::HEALTH_CONFIRM_MS, None);
        }
    }
    // Info 弹窗逐行绘制（不自动换行），这里按卡片宽度预先折行
    let wrap_info = |text: &str| -> String { wrap_units(text, 76).join("\n") };
    if opts.rolled_back {
        let note = updater::take_rollback_note(&state_dir);
        let body = match note {
            Some(n) => format!(
                "{}\n\n{}\n{}\nhttps://github.com/sainabob/RallyTune/releases",
                wrap_info(&format!(
                    "新版本 v{} 未能通过启动自检：{}。",
                    n.failed_version, n.reason
                )),
                wrap_info(&format!(
                    "已自动回退到 v{}，可以继续正常使用。",
                    n.restored_version
                )),
                wrap_info("建议等待后续修复版本发布后再升级，也可以前往 GitHub Releases 手动下载：")
            ),
            None => wrap_info(
                "新版本未能通过启动自检，已自动回退到上一版本，可以继续正常使用。",
            ),
        };
        app.modal = Some(Modal::Info {
            title: "已自动回退到上一版本".to_string(),
            body,
        });
        app.status_msg = "已自动回退到上一版本：新版本未能通过启动自检".to_string();
        app.status_kind = StatusKind::Warn;
    }
    if let updater::StartupAction::RollbackFailed(e) = &startup_action {
        app.modal = Some(Modal::Info {
            title: "自动回退失败".to_string(),
            body: format!(
                "{}\n\n{}\nhttps://github.com/sainabob/RallyTune/releases",
                wrap_info(&format!("自动回退未完成：{}", e)),
                wrap_info("请前往 GitHub Releases 手动下载并替换程序文件：")
            ),
        });
        app.status_msg = "新版本启动异常，自动回退失败".to_string();
        app.status_kind = StatusKind::Err;
    }
    if let Some(e) = &startup_spawn_error {
        app.modal = Some(Modal::Info {
            title: "重启恢复版本失败".to_string(),
            body: format!(
                "{}\n\n{}",
                wrap_info(&format!("程序文件已回退到上一版本，但自动启动失败：{}", e)),
                wrap_info("请手动运行 RallyTune.exe。")
            ),
        });
        app.status_msg = "恢复版本启动失败，请手动重新打开 RallyTune".to_string();
        app.status_kind = StatusKind::Err;
    }
    if opts.start_hidden && app.tray_added {
        // 以 --tray 启动：不显示窗口，只在托盘后台运行
        app.hidden = true;
    } else {
        unsafe {
            ShowWindow(hwnd, SW_SHOWNORMAL);
            UpdateWindow(hwnd);
            SetFocus(hwnd);
        }
    }
    app.invalidate();

    let mut msg: MSG = unsafe { std::mem::zeroed() };
    while unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    if !app.logo_icon.is_null() {
        // LR_SHARED 由系统托管，这里仅清空句柄；非共享场景无需手动 DestroyIcon
        app.logo_icon = ptr::null_mut();
    }
    app.fonts.destroy();
    drop(app);
    take_instance_mutex();
}
