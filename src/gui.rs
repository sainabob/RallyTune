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
use std::sync::{Arc, Mutex};
use std::thread;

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
const VK_ESCAPE: usize = 0x1B;

#[link(name = "kernel32")]
#[allow(non_snake_case)]
extern "system" {
    fn GetModuleHandleW(lp_module_name: *const u16) -> HINSTANCE;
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
    fn FillRect(hdc: HDC, lprc: *const RECT, hbr: HBRUSH) -> i32;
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
    fn CreateSolidBrush(color: u32) -> HBRUSH;
    fn CreatePen(i_style: i32, c_width: i32, color: u32) -> HPEN;
    fn SetBkMode(hdc: HDC, mode: i32) -> i32;
    fn SetTextColor(hdc: HDC, color: u32) -> u32;
    fn RoundRect(
        hdc: HDC,
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
        width: i32,
        height: i32,
    ) -> i32;
    fn Ellipse(hdc: HDC, left: i32, top: i32, right: i32, bottom: i32) -> i32;
    fn MoveToEx(hdc: HDC, x: i32, y: i32, lppt: *mut POINT) -> i32;
    fn LineTo(hdc: HDC, x: i32, y: i32) -> i32;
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
}

// ======================== 配色 ========================

const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}

const C_ACCENT: u32 = rgb(37, 99, 235);
const C_ACCENT_DARK: u32 = rgb(29, 78, 216);
const C_ACCENT_DISABLED: u32 = rgb(147, 197, 253);
const C_ACCENT_SOFT_BG: u32 = rgb(239, 246, 255);
const C_ACCENT_SOFT_BORDER: u32 = rgb(191, 219, 254);
const C_HEADER: u32 = rgb(15, 23, 42);
const C_HEADER_SUB: u32 = rgb(148, 163, 184);
const C_BG: u32 = rgb(241, 245, 249);
const C_CARD: u32 = rgb(255, 255, 255);
const C_BORDER: u32 = rgb(226, 232, 240);
const C_BORDER_HOVER: u32 = rgb(148, 163, 184);
const C_BTN_BORDER: u32 = rgb(203, 213, 225);
const C_TEXT: u32 = rgb(15, 23, 42);
const C_TEXT2: u32 = rgb(71, 85, 105);
const C_MUTED: u32 = rgb(148, 163, 184);
const C_GREEN: u32 = rgb(5, 150, 105);
const C_AMBER: u32 = rgb(180, 83, 9);
const C_AMBER_BORDER: u32 = rgb(253, 230, 138);
const C_AMBER_SOFT: u32 = rgb(255, 247, 237);
const C_RED: u32 = rgb(220, 38, 38);
const C_RED_DARK: u32 = rgb(185, 28, 28);
const C_RED_BG: u32 = rgb(254, 242, 242);
const C_RED_BORDER: u32 = rgb(252, 165, 165);
const C_SOFT_BG: u32 = rgb(248, 250, 252);
const C_WHITE: u32 = rgb(255, 255, 255);

// ======================== 布局 ========================

const LOGICAL_W: f32 = 840.0;
const LOGICAL_H: f32 = 800.0;
const MAX_BACKUP_ROWS: usize = 6;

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
    fn offset(&self, dx: i32, dy: i32) -> R {
        R {
            l: self.l + dx,
            t: self.t + dy,
            r: self.r + dx,
            b: self.b + dy,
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
    items: Vec<R>,
    primary: R,
    rollback_btn: R,
    backups_btn: R,
    logs_btn: R,
    status_line: R,
}

fn compute_layout(scale: f32, item_count: usize) -> Layout {
    let i = |v: f32| -> i32 { (v * scale).round() as i32 };
    let mut items = Vec::with_capacity(item_count);
    for idx in 0..item_count {
        items.push(R::new(
            i(24.0),
            i(246.0 + idx as f32 * 52.0),
            i(792.0),
            i(46.0),
        ));
    }
    Layout {
        header: R::new(0, 0, i(LOGICAL_W), i(88.0)),
        logo: R::new(i(24.0), i(22.0), i(44.0), i(44.0)),
        status_card: R::new(i(24.0), i(104.0), i(792.0), i(92.0)),
        disk_pill: R::new(i(816.0 - 286.0), i(116.0), i(276.0), i(24.0)),
        section: R::new(i(24.0), i(204.0), i(792.0), i(32.0)),
        select_all: R::new(i(840.0 - 24.0 - 92.0), i(206.0), i(92.0), i(28.0)),
        items,
        primary: R::new(i(24.0), i(724.0), i(176.0), i(42.0)),
        rollback_btn: R::new(i(212.0), i(724.0), i(112.0), i(42.0)),
        backups_btn: R::new(i(336.0), i(724.0), i(124.0), i(42.0)),
        logs_btn: R::new(i(472.0), i(724.0), i(96.0), i(42.0)),
        status_line: R::new(i(28.0), i(774.0), i(784.0), i(22.0)),
    }
}

struct Fonts {
    brand: HFONT,
    title: HFONT,
    sub: HFONT,
    section: HFONT,
    item: HFONT,
    desc: HFONT,
    key: HFONT,
    val: HFONT,
    val_bold: HFONT,
    btn: HFONT,
    small: HFONT,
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
            brand: make_font(16.0, 700, scale),
            title: make_font(18.0, 700, scale),
            sub: make_font(9.0, 400, scale),
            section: make_font(12.0, 700, scale),
            item: make_font(10.0, 600, scale),
            desc: make_font(8.5, 400, scale),
            key: make_font(8.0, 400, scale),
            val: make_font(9.0, 400, scale),
            val_bold: make_font(9.0, 700, scale),
            btn: make_font(10.0, 600, scale),
            small: make_font(8.5, 400, scale),
            modal_title: make_font(12.5, 700, scale),
            modal_body: make_font(9.5, 400, scale),
        }
    }

    fn destroy(&self) {
        unsafe {
            for f in [
                self.brand,
                self.title,
                self.sub,
                self.section,
                self.item,
                self.desc,
                self.key,
                self.val,
                self.val_bold,
                self.btn,
                self.small,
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
        App {
            hwnd,
            scale,
            fonts,
            cursor_arrow,
            cursor_hand,
            hover: Hit::None,
            logo_icon,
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

    fn on_timer(&mut self) {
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

    fn on_close_requested(&mut self) {
        if self.busy {
            self.set_status("正在处理，请稍候再关闭…", StatusKind::Warn);
        } else {
            unsafe {
                DestroyWindow(self.hwnd);
            }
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

// ======================== GDI 绘制辅助 ========================

unsafe fn fill_rect(hdc: HDC, r: R, color: u32) {
    let brush = CreateSolidBrush(color);
    let rc = r.to_rect();
    FillRect(hdc, &rc, brush);
    DeleteObject(brush);
}

unsafe fn fill_round(hdc: HDC, r: R, radius: i32, fill: u32, border: Option<(u32, i32)>) {
    let brush = CreateSolidBrush(fill);
    let pen = match border {
        Some((c, w)) => CreatePen(PS_SOLID, w.max(1), c),
        None => CreatePen(PS_SOLID, 1, fill),
    };
    let old_brush = SelectObject(hdc, brush);
    let old_pen = SelectObject(hdc, pen);
    let d = (radius * 2).max(1);
    RoundRect(hdc, r.l, r.t, r.r, r.b, d, d);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(brush);
    DeleteObject(pen);
}

unsafe fn fill_ellipse(hdc: HDC, cx: i32, cy: i32, rx: i32, color: u32) {
    let brush = CreateSolidBrush(color);
    let pen = CreatePen(PS_SOLID, 1, color);
    let old_brush = SelectObject(hdc, brush);
    let old_pen = SelectObject(hdc, pen);
    Ellipse(hdc, cx - rx, cy - rx, cx + rx, cy + rx);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(brush);
    DeleteObject(pen);
}

unsafe fn draw_text(hdc: HDC, text: &str, rc: RECT, font: HFONT, color: u32, flags: u32) {
    let old = SelectObject(hdc, font);
    SetTextColor(hdc, color);
    SetBkMode(hdc, TRANSPARENT);
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut r = rc;
    DrawTextW(hdc, wide.as_ptr(), wide.len() as i32, &mut r, flags);
    SelectObject(hdc, old);
}

unsafe fn measure_text(hdc: HDC, text: &str, font: HFONT) -> i32 {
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

// ======================== 绘制：主界面 ========================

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
        paint_all(app, mem, cw, ch);
        BitBlt(hdc, 0, 0, cw, ch, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        EndPaint(app.hwnd, &ps);
    }
}

unsafe fn paint_all(app: &App, hdc: HDC, cw: i32, ch: i32) {
    let layout = compute_layout(app.scale, app.items.len());

    // 页面背景
    fill_rect(hdc, R::new(0, 0, cw, ch), C_BG);

    // ---------- 头部 ----------
    fill_rect(hdc, layout.header, C_HEADER);
    fill_rect(hdc, R::new(0, app.i(85.0), cw, app.i(3.0)), C_ACCENT);
    if !app.logo_icon.is_null() {
        // 46x46 逻辑尺寸，位于标题左侧，与右侧文字基线对齐
        DrawIconEx(
            hdc,
            app.i(23.0),
            app.i(20.0),
            app.logo_icon,
            app.i(46.0),
            app.i(46.0),
            0,
            ptr::null_mut(),
            0x0003, // DI_NORMAL
        );
    } else {
        fill_round(hdc, layout.logo, app.i(10.0), C_ACCENT, None);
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
        R::new(app.i(82.0), app.i(15.0), app.i(320.0), app.i(34.0)).to_rect(),
        app.fonts.title,
        C_WHITE,
        single_line(DT_LEFT),
    );
    draw_text(
        hdc,
        "剪辑配置调优 · 安全备份 · 一键回滚",
        R::new(app.i(84.0), app.i(49.0), app.i(380.0), app.i(20.0)).to_rect(),
        app.fonts.sub,
        C_HEADER_SUB,
        single_line(DT_LEFT),
    );
    draw_text(
        hdc,
        "v0.1  ·  Author: sainabob  ·  © Rallywork",
        R::new(cw - app.i(420.0), 0, app.i(396.0), app.i(85.0)).to_rect(),
        app.fonts.sub,
        C_HEADER_SUB,
        single_line(DT_RIGHT),
    );

    // ---------- 状态卡片 ----------
    let sc = layout.status_card;
    fill_round(
        hdc,
        sc,
        app.i(10.0),
        C_CARD,
        Some((C_BORDER, app.i(1.0).max(1))),
    );

    let (dot_color, dot_title) = if app.exe_info.is_none() {
        (C_RED, "未检测到剪映安装".to_string())
    } else if !app.jianying.is_empty() {
        (
            C_AMBER,
            format!("剪映正在运行 · {} 个进程", app.jianying.len()),
        )
    } else {
        (C_GREEN, "剪映未运行".to_string())
    };
    let dot_cy = sc.t + app.i(24.0);
    fill_ellipse(
        hdc,
        sc.l + app.i(24.0),
        dot_cy,
        app.i(5.0).max(3),
        dot_color,
    );
    draw_text(
        hdc,
        &dot_title,
        RECT {
            left: sc.l + app.i(38.0),
            top: dot_cy - app.i(11.0),
            right: sc.l + app.i(520.0),
            bottom: dot_cy + app.i(11.0),
        },
        app.fonts.item,
        C_TEXT,
        single_line(DT_LEFT),
    );

    // 磁盘信息胶囊
    let pill = layout.disk_pill;
    fill_round(hdc, pill, app.i(12.0), C_BG, None);
    let disk_text = match &app.disk {
        Some(d) => format!(
            "预渲染缓存盘 {} 剩余 {} GB / 共 {} GB",
            d.volume, d.free_gb, d.total_gb
        ),
        None => "无法读取磁盘剩余空间".to_string(),
    };
    draw_text(
        hdc,
        &disk_text,
        pill.to_rect(),
        app.fonts.small,
        C_TEXT2,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // 程序路径行
    let label_font = app.fonts.small;
    let value_font = app.fonts.val;
    let line1 = R::new(
        sc.l + app.i(16.0),
        sc.t + app.i(42.0),
        sc.w() - app.i(30.0),
        app.i(20.0),
    );
    draw_text(
        hdc,
        "程序",
        RECT {
            left: line1.l,
            top: line1.t,
            right: line1.l + app.i(32.0),
            bottom: line1.b,
        },
        label_font,
        C_MUTED,
        single_line(DT_LEFT),
    );
    let (exe_text, exe_color) = match &app.exe_info {
        Some((p, src)) => (format!("{}   ·   {}", p.display(), src), C_TEXT2),
        None => ("未找到剪映程序，请确认已安装".to_string(), C_RED),
    };
    draw_text(
        hdc,
        &exe_text,
        RECT {
            left: line1.l + app.i(36.0),
            top: line1.t,
            right: line1.r,
            bottom: line1.b,
        },
        value_font,
        exe_color,
        single_line(DT_LEFT) | DT_END_ELLIPSIS,
    );

    // 配置文件行
    let line2 = R::new(
        sc.l + app.i(16.0),
        sc.t + app.i(62.0),
        sc.w() - app.i(30.0),
        app.i(20.0),
    );
    draw_text(
        hdc,
        "配置",
        RECT {
            left: line2.l,
            top: line2.t,
            right: line2.l + app.i(32.0),
            bottom: line2.b,
        },
        label_font,
        C_MUTED,
        single_line(DT_LEFT),
    );
    let (cfg_text, cfg_color) = if app.config_exists {
        (app.config_file.display().to_string(), C_TEXT2)
    } else {
        (
            format!("{}（文件不存在）", app.config_file.display()),
            C_RED,
        )
    };
    draw_text(
        hdc,
        &cfg_text,
        RECT {
            left: line2.l + app.i(36.0),
            top: line2.t,
            right: line2.r,
            bottom: line2.b,
        },
        value_font,
        cfg_color,
        single_line(DT_LEFT) | DT_END_ELLIPSIS,
    );

    // ---------- 分区标题 ----------
    let sec = layout.section;
    draw_text(
        hdc,
        "优化项",
        RECT {
            left: sec.l + app.i(4.0),
            top: sec.t,
            right: sec.l + app.i(120.0),
            bottom: sec.b,
        },
        app.fonts.section,
        C_TEXT,
        single_line(DT_LEFT),
    );
    let sec_w = measure_text(hdc, "优化项", app.fonts.section);
    draw_text(
        hdc,
        "勾选要应用的更改",
        RECT {
            left: sec.l + app.i(4.0) + sec_w + app.i(10.0),
            top: sec.t,
            right: sec.r - app.i(110.0),
            bottom: sec.b,
        },
        app.fonts.small,
        C_MUTED,
        single_line(DT_LEFT),
    );

    let sa = layout.select_all;
    let sa_hover = app.hover == Hit::SelectAll;
    if sa_hover {
        fill_round(hdc, sa, app.i(6.0), C_ACCENT_SOFT_BG, None);
    }
    let sa_label = if app.all_checked() {
        "取消全选"
    } else {
        "全选"
    };
    draw_text(
        hdc,
        sa_label,
        sa.to_rect(),
        app.fonts.small,
        if sa_hover { C_ACCENT_DARK } else { C_ACCENT },
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // ---------- 优化项列表 ----------
    for (idx, r) in layout.items.iter().enumerate() {
        if idx < app.items.len() {
            paint_item(app, hdc, *r, idx);
        }
    }

    // ---------- 底部按钮 ----------
    let selected = app.selected_count();
    let primary_disabled = app.busy || !app.config_exists;
    let primary_label = if app.busy {
        "正在处理…".to_string()
    } else if selected > 0 {
        format!("应用所选优化 ({})", selected)
    } else {
        "应用所选优化".to_string()
    };
    paint_button(
        app,
        hdc,
        layout.primary,
        &primary_label,
        BtnStyle::Primary,
        app.hover == Hit::Primary && !primary_disabled,
        primary_disabled,
    );
    paint_button(
        app,
        hdc,
        layout.rollback_btn,
        "回滚配置…",
        BtnStyle::Secondary,
        app.hover == Hit::Rollback && !app.busy,
        app.busy,
    );
    paint_button(
        app,
        hdc,
        layout.backups_btn,
        "打开备份目录",
        BtnStyle::Secondary,
        app.hover == Hit::OpenBackups && !app.busy,
        app.busy,
    );
    paint_button(
        app,
        hdc,
        layout.logs_btn,
        "查看日志",
        BtnStyle::Secondary,
        app.hover == Hit::OpenLogs && !app.busy,
        app.busy,
    );

    // ---------- 底部状态行 ----------
    let status_color = match app.status_kind {
        StatusKind::Info => C_TEXT2,
        StatusKind::Ok => C_GREEN,
        StatusKind::Warn => C_AMBER,
        StatusKind::Err => C_RED,
    };
    let sl = layout.status_line;
    let dot_color = status_color;
    if app.status_kind != StatusKind::Info {
        fill_ellipse(
            hdc,
            sl.l + app.i(4.0),
            sl.t + sl.h() / 2,
            app.i(3.0).max(2),
            dot_color,
        );
    }
    draw_text(
        hdc,
        &app.status_msg,
        RECT {
            left: sl.l + app.i(14.0),
            top: sl.t,
            right: sl.r,
            bottom: sl.b,
        },
        app.fonts.small,
        status_color,
        single_line(DT_LEFT) | DT_END_ELLIPSIS,
    );

    // ---------- 模态框 ----------
    if let Some(modal) = &app.modal {
        paint_modal(app, hdc, modal);
    }
}

unsafe fn paint_button(
    app: &App,
    hdc: HDC,
    r: R,
    label: &str,
    style: BtnStyle,
    hovered: bool,
    disabled: bool,
) {
    let (bg, border, text_color) = match style {
        BtnStyle::Primary => (
            if disabled {
                C_ACCENT_DISABLED
            } else if hovered {
                C_ACCENT_DARK
            } else {
                C_ACCENT
            },
            None,
            C_WHITE,
        ),
        BtnStyle::Secondary => {
            if disabled {
                (C_SOFT_BG, Some(C_BORDER), C_MUTED)
            } else if hovered {
                (C_SOFT_BG, Some(C_BORDER_HOVER), C_TEXT)
            } else {
                (C_CARD, Some(C_BTN_BORDER), C_TEXT2)
            }
        }
        BtnStyle::Danger => (if hovered { C_RED_DARK } else { C_RED }, None, C_WHITE),
        BtnStyle::DangerOutline => (
            if hovered {
                rgb(254, 226, 226)
            } else {
                C_RED_BG
            },
            Some(C_RED_BORDER),
            C_RED_DARK,
        ),
    };
    let bw = app.i(1.0).max(1);
    fill_round(hdc, r, app.i(8.0), bg, border.map(|c| (c, bw)));
    draw_text(
        hdc,
        label,
        r.to_rect(),
        app.fonts.btn,
        text_color,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}

unsafe fn paint_item(app: &App, hdc: HDC, r: R, idx: usize) {
    let item = &app.items[idx];
    let checked = app.checked.get(idx).copied().unwrap_or(false);
    let hovered = app.hover == Hit::Item(idx) && !app.busy;

    let (bg, border) = if checked {
        (
            C_ACCENT_SOFT_BG,
            if hovered {
                C_ACCENT
            } else {
                C_ACCENT_SOFT_BORDER
            },
        )
    } else {
        (C_CARD, if hovered { C_BORDER_HOVER } else { C_BORDER })
    };
    fill_round(hdc, r, app.i(8.0), bg, Some((border, app.i(1.0).max(1))));

    // 复选框
    let size = app.i(20.0);
    let cb = R::new(r.l + app.i(16.0), r.t + (r.h() - size) / 2, size, size);
    if checked {
        fill_round(hdc, cb, app.i(5.0), C_ACCENT, None);
        let pen = CreatePen(PS_SOLID, app.i(2.0).max(1), C_WHITE);
        let old = SelectObject(hdc, pen);
        let cx = cb.l + cb.w() / 2;
        let cy = cb.t + cb.h() / 2;
        MoveToEx(hdc, cx - app.i(4.5), cy, ptr::null_mut());
        LineTo(hdc, cx - app.i(1.0), cy + app.i(3.5));
        LineTo(hdc, cx + app.i(4.5), cy - app.i(3.5));
        SelectObject(hdc, old);
        DeleteObject(pen);
    } else {
        fill_round(
            hdc,
            cb,
            app.i(5.0),
            C_CARD,
            Some((
                if hovered {
                    C_ACCENT
                } else {
                    rgb(148, 163, 184)
                },
                app.i(1.5).max(1),
            )),
        );
    }

    // 标题
    let tx = r.l + app.i(50.0);
    let title_rc = RECT {
        left: tx,
        top: r.t + app.i(5.0),
        right: r.r - app.i(292.0),
        bottom: r.t + app.i(25.0),
    };
    draw_text(
        hdc,
        &item.title,
        title_rc,
        app.fonts.item,
        C_TEXT,
        single_line(DT_LEFT) | DT_END_ELLIPSIS,
    );

    // “可选”标签
    if item.optional {
        let tw = measure_text(hdc, &item.title, app.fonts.item);
        let br = R::new(
            tx + tw + app.i(8.0),
            r.t + app.i(8.0),
            app.i(32.0),
            app.i(16.0),
        );
        fill_round(
            hdc,
            br,
            app.i(4.0),
            C_AMBER_SOFT,
            Some((C_AMBER_BORDER, app.i(1.0).max(1))),
        );
        draw_text(
            hdc,
            "可选",
            br.to_rect(),
            app.fonts.key,
            C_AMBER,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    // 说明
    let desc_rc = RECT {
        left: tx,
        top: r.t + app.i(25.0),
        right: r.r - app.i(300.0),
        bottom: r.t + app.i(41.0),
    };
    draw_text(
        hdc,
        &item.desc,
        desc_rc,
        app.fonts.desc,
        C_TEXT2,
        single_line(DT_LEFT) | DT_END_ELLIPSIS,
    );

    // 右侧：配置键 + 当前值 → 目标值
    draw_text(
        hdc,
        &item.key,
        RECT {
            left: r.l + app.i(360.0),
            top: r.t + app.i(5.0),
            right: r.r - app.i(14.0),
            bottom: r.t + app.i(24.0),
        },
        app.fonts.key,
        C_MUTED,
        single_line(DT_RIGHT) | DT_END_ELLIPSIS,
    );
    paint_transition(
        app,
        hdc,
        RECT {
            left: r.l + app.i(360.0),
            top: r.t + app.i(23.0),
            right: r.r - app.i(14.0),
            bottom: r.t + app.i(42.0),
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
            segs.push((cur.clone(), f.val_bold, C_TEXT2));
            segs.push(("  →  ".to_string(), f.val, C_MUTED));
            segs.push((item.target.clone(), f.val_bold, C_ACCENT));
        }
        Some(cur) => {
            segs.push(("已达标".to_string(), f.val_bold, C_GREEN));
            segs.push((" · 当前 ".to_string(), f.val, C_MUTED));
            segs.push((cur.clone(), f.val_bold, C_TEXT2));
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
            let card = make_card(500.0, 292.0);
            let mut buttons = Vec::new();
            let y0 = card.t + i(132.0);
            for k in 0..3 {
                buttons.push(R::new(
                    card.l + i(24.0),
                    y0 + k * i(46.0),
                    card.w() - i(48.0),
                    i(38.0),
                ));
            }
            (card, buttons, Vec::new())
        }
        Modal::WaitingClose { .. } => {
            let card = make_card(500.0, 212.0);
            let buttons = vec![R::new(
                card.l + i(24.0),
                card.t + i(150.0),
                card.w() - i(48.0),
                i(38.0),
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
            let card_h = i(92.0) + list_h + i(14.0) + i(36.0) + i(22.0);
            let card = R::new((cw - i(580.0)) / 2, (chh - card_h) / 2, i(580.0), card_h);
            let mut items = Vec::new();
            for k in 0..n {
                items.push(R::new(
                    card.l + i(24.0),
                    card.t + i(92.0) + k as i32 * i(50.0),
                    card.w() - i(48.0),
                    i(44.0),
                ));
            }
            let buttons = vec![R::new(
                card.r - i(24.0) - i(100.0),
                card.b - i(22.0) - i(36.0),
                i(100.0),
                i(36.0),
            )];
            (card, buttons, items)
        }
        Modal::ConfirmRollback { .. } => {
            let card = make_card(500.0, 250.0);
            let y = card.b - i(22.0) - i(38.0);
            let buttons = vec![
                R::new(
                    card.r - i(24.0) - i(140.0) - i(10.0) - i(100.0),
                    y,
                    i(100.0),
                    i(38.0),
                ),
                R::new(card.r - i(24.0) - i(140.0), y, i(140.0), i(38.0)),
            ];
            (card, buttons, Vec::new())
        }
        Modal::Info { .. } => {
            let card = make_card(560.0, 208.0);
            let buttons = vec![R::new(
                card.r - i(24.0) - i(100.0),
                card.b - i(22.0) - i(36.0),
                i(100.0),
                i(36.0),
            )];
            (card, buttons, Vec::new())
        }
    }
}

unsafe fn paint_modal(app: &App, hdc: HDC, modal: &Modal) {
    let (card, buttons, row_rects) = modal_geometry(app.scale, modal);

    // 卡片阴影 + 卡片
    fill_round(
        hdc,
        card.offset(0, app.i(6.0)),
        app.i(14.0),
        rgb(203, 213, 225),
        None,
    );
    fill_round(
        hdc,
        card,
        app.i(12.0),
        C_CARD,
        Some((C_BTN_BORDER, app.i(1.0).max(1))),
    );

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
    };

    draw_text(
        hdc,
        &title,
        RECT {
            left: card.l + app.i(24.0),
            top: card.t + app.i(18.0),
            right: card.r - app.i(24.0),
            bottom: card.t + app.i(46.0),
        },
        app.fonts.modal_title,
        C_TEXT,
        single_line(DT_LEFT),
    );

    let body_top = card.t + app.i(50.0);
    let body_bottom = if matches!(
        modal,
        Modal::BackupPicker { .. } | Modal::WaitingClose { .. }
    ) {
        card.t + app.i(130.0)
    } else if matches!(modal, Modal::Info { .. }) {
        card.b - app.i(78.0)
    } else {
        card.b - app.i(86.0)
    };
    if matches!(modal, Modal::Info { .. }) {
        // 信息框里常有很长的路径：逐行绘制并加省略号，避免超出卡片
        let line_h = app.i(22.0);
        for (idx, line) in body.split('\n').enumerate() {
            let y = body_top + idx as i32 * line_h;
            if y + line_h > body_bottom + app.i(4.0) {
                break;
            }
            draw_text(
                hdc,
                line,
                RECT {
                    left: card.l + app.i(24.0),
                    top: y,
                    right: card.r - app.i(24.0),
                    bottom: y + line_h,
                },
                app.fonts.modal_body,
                C_TEXT2,
                single_line(DT_LEFT) | DT_END_ELLIPSIS,
            );
        }
    } else {
        draw_text(
            hdc,
            &body,
            RECT {
                left: card.l + app.i(24.0),
                top: body_top,
                right: card.r - app.i(24.0),
                bottom: body_bottom,
            },
            app.fonts.modal_body,
            C_TEXT2,
            DT_LEFT | DT_TOP | DT_NOPREFIX | DT_WORDBREAK,
        );
    }

    // 备份列表行
    if let Modal::BackupPicker { backups } = modal {
        for (idx, rect) in row_rects.iter().enumerate() {
            let backup = match backups.get(idx) {
                Some(b) => b,
                None => continue,
            };
            let hovered = app.hover == Hit::ModalItem(idx);
            let (bg, border) = if hovered {
                (C_ACCENT_SOFT_BG, C_ACCENT_SOFT_BORDER)
            } else {
                (C_SOFT_BG, C_BORDER)
            };
            fill_round(
                hdc,
                *rect,
                app.i(8.0),
                bg,
                Some((border, app.i(1.0).max(1))),
            );
            draw_text(
                hdc,
                &backup.file_name,
                RECT {
                    left: rect.l + app.i(12.0),
                    top: rect.t + app.i(4.0),
                    right: rect.r - app.i(12.0),
                    bottom: rect.t + app.i(24.0),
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
                    left: rect.l + app.i(12.0),
                    top: rect.t + app.i(22.0),
                    right: rect.r - app.i(12.0),
                    bottom: rect.t + app.i(42.0),
                },
                app.fonts.small,
                C_TEXT2,
                single_line(DT_LEFT) | DT_END_ELLIPSIS,
            );
        }
    }

    // 按钮
    let specs = modal_button_specs(modal);
    for (idx, rect) in buttons.iter().enumerate() {
        if let Some((label, style)) = specs.get(idx) {
            paint_button(
                app,
                hdc,
                *rect,
                label,
                *style,
                app.hover == Hit::ModalBtn(idx),
                false,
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
            app.on_timer();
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

pub fn run() {
    silence_stdio();
    unsafe {
        // Per-monitor v2 DPI 感知，失败时退回系统级
        if SetProcessDpiAwarenessContext(-4isize) == 0 {
            SetProcessDPIAware();
        }
    }

    let scale = compute_scale();
    let fonts = Fonts::new(scale);
    let class_name = to_wide("RallyTuneWindow");
    let title = to_wide("RallyTune 0.1 — 剪辑配置调优");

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

    let mut app = Box::new(App::new(hwnd, scale, fonts, cursor, hand));
    app.refresh();
    let app_ptr: *mut App = &mut *app;
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
        ShowWindow(hwnd, SW_SHOWNORMAL);
        UpdateWindow(hwnd);
        SetFocus(hwnd);
    }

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
}
