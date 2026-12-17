#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

//! RallyTune — 剪辑软件配置调优工具
//!
//! Author: sainabob    Copyright © 2026 Rallywork
//!
//! 功能：
//! 1. 检测剪映是否运行
//! 2. 提示用户关闭或强制关闭
//! 3. 备份 globalSetting 配置
//! 4. 按白名单优化配置项（保留原文件格式/注释/节头）
//! 5. 回读校验
//! 6. 重新打开剪映
//! 7. 支持 --rollback 回滚配置
//! 8. 无参数启动图形界面；--tray 直接驻留系统托盘后台监视
//! 9. 后台监视剪映 CPU / 内存 / 窗口响应，卡顿风险时给出优化建议
//! 10. 自动升级（GitHub Releases + WinHTTP + SHA-256 校验）
//! 11. 更新启动自检与健康回退（新版本未通过自检时自动恢复上一版本）
//! 12. 按进程组汇总监视 CPU / 内存，采集 GPU（NVML）、远程控制软件与虚拟显示器，生成历史曲线与 30 秒卡顿现场报告

mod gui;
mod json;
mod monitor;
mod targets;
mod updater;

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, SystemTime as StdSystemTime};

// ======================== 配置 ========================

const JIANYING_INSTALL_PATHS: &[&str] = &[
    r"D:\JianyingPro\JianyingPro.exe",
    r"C:\Program Files\JianyingPro\JianyingPro.exe",
    r"C:\Program Files (x86)\JianyingPro\JianyingPro.exe",
];

const JIANYING_SCAN_DIRS: &[&str] = &[r"D:\JianyingPro", r"C:\Program Files\JianyingPro"];

const CONFIG_REL: &str = r"JianyingPro\User Data\Config\globalSetting";

// 预渲染缓存阈值：按缓存所在磁盘剩余空间动态计算
pub const PRERENDER_CACHE_KEY: &str = "prerenderCacheThreshold";
pub const PRERENDER_MIN_GB: u64 = 5;
pub const PRERENDER_MAX_GB: u64 = 30;
pub const PRERENDER_FREE_RATIO: f64 = 0.2;
pub const PRERENDER_RESERVE_GB: u64 = 10;
pub const DEFAULT_PRERENDER_GB: u64 = 20;
pub const BYTES_PER_GB: u64 = 1024 * 1024 * 1024;

// ======================== 数据结构 ========================

#[derive(Debug, Clone)]
pub struct OptimizationItem {
    pub key: &'static str,
    pub title: &'static str,
    /// None 表示目标值动态计算（目前仅 prerenderCacheThreshold）
    pub fixed_val: Option<&'static str>,
    pub desc: &'static str,
    pub optional: bool,
}

#[derive(Debug, Clone)]
pub struct Change {
    pub key: String,
    pub old_val: String,
    pub new_val: String,
    pub desc: String,
}

#[derive(Debug, Clone)]
pub struct ProcInfo {
    pub name: String,
    pub pid: String,
}

pub const OPTIMIZATION_ITEMS: &[OptimizationItem] = &[
    OptimizationItem {
        key: "autoRemuxEnable",
        title: "自动转封装",
        fixed_val: Some("true"),
        desc: "对异常素材自动转封装，减少播放卡顿",
        optional: false,
    },
    OptimizationItem {
        key: "autoPrerenderEnable",
        title: "自动预渲染",
        fixed_val: Some("true"),
        desc: "自动生成预览渲染文件，提升时间线预览流畅度",
        optional: false,
    },
    OptimizationItem {
        key: PRERENDER_CACHE_KEY,
        title: "预渲染缓存上限",
        fixed_val: None,
        desc: "达到上限自动清理；按缓存盘剩余空间的 20% 动态计算（5–30 GB）",
        optional: false,
    },
    OptimizationItem {
        key: "cacheDate",
        title: "缓存自动清理周期",
        fixed_val: Some("30"),
        desc: "自动清理 30 天前的旧缓存文件",
        optional: false,
    },
    OptimizationItem {
        key: "hardwareDecodeEnable",
        title: "硬件解码",
        fixed_val: Some("true"),
        desc: "使用 GPU 解码视频，降低 CPU 占用",
        optional: false,
    },
    OptimizationItem {
        key: "hardwareEncodeEnable",
        title: "硬件编码",
        fixed_val: Some("true"),
        desc: "使用 GPU 加速导出编码",
        optional: false,
    },
    OptimizationItem {
        key: "hardwareRenderEnable",
        title: "硬件渲染",
        fixed_val: Some("true"),
        desc: "使用 GPU 渲染特效与合成画面",
        optional: false,
    },
    OptimizationItem {
        key: "enableAutoUpdate",
        title: "关闭自动更新",
        fixed_val: Some("false"),
        desc: "避免后台下载更新占用网络与磁盘",
        optional: true,
    },
    OptimizationItem {
        key: "minimize_to_tray_when_app_quit",
        title: "关闭窗口时直接退出",
        fixed_val: Some("false"),
        desc: "不驻留系统托盘，确保配置修改能写入磁盘",
        optional: false,
    },
];

// ======================== Windows 系统调用 ========================

#[repr(C)]
#[allow(dead_code)]
struct SystemTime {
    w_year: u16,
    w_month: u16,
    w_day_of_week: u16,
    w_day: u16,
    w_hour: u16,
    w_minute: u16,
    w_second: u16,
    w_milliseconds: u16,
}

#[repr(C)]
#[allow(dead_code)]
struct ProcessEntry32W {
    dw_size: u32,
    cnt_usage: u32,
    th32_process_id: u32,
    th32_default_heap_id: usize,
    th32_module_id: u32,
    cnt_threads: u32,
    th32_parent_process_id: u32,
    pc_pri_class_base: i32,
    dw_flags: u32,
    sz_exe_file: [u16; 260],
}

const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

const HKEY_LOCAL_MACHINE: usize = 0x8000_0002;
const HKEY_CURRENT_USER: usize = 0x8000_0001;
const KEY_READ: u32 = 0x20019;
const KEY_WOW64_64KEY: u32 = 0x0100;
const KEY_WOW64_32KEY: u32 = 0x0200;
const ERROR_SUCCESS: i32 = 0;
const ERROR_NO_MORE_ITEMS: i32 = 259;

#[link(name = "kernel32")]
#[allow(non_snake_case)]
extern "system" {
    fn GetLocalTime(lp_system_time: *mut SystemTime);
    fn SetConsoleOutputCP(code_page: u32) -> i32;
    fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> isize;
    fn Process32FirstW(h_snapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(h_snapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
    fn CloseHandle(h_object: isize) -> i32;
    fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> isize;
    fn QueryFullProcessImageNameW(
        h_process: isize,
        dw_flags: u32,
        lp_exe_name: *mut u16,
        lpdw_size: *mut u32,
    ) -> i32;
    fn GetDiskFreeSpaceExW(
        lp_directory_name: *const u16,
        lp_free_bytes_available_to_caller: *mut u64,
        lp_total_number_of_bytes: *mut u64,
        lp_total_number_of_free_bytes: *mut u64,
    ) -> i32;
    fn AttachConsole(dw_process_id: u32) -> i32;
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
    fn RegEnumKeyExW(
        h_key: usize,
        dw_index: u32,
        lp_name: *mut u16,
        lpcch_name: *mut u32,
        lp_reserved: *mut u32,
        lp_class: *mut u16,
        lpcch_class: *mut u32,
        lpft_last_write_time: *mut std::ffi::c_void,
    ) -> i32;
    fn RegQueryValueExW(
        h_key: usize,
        lp_value_name: *const u16,
        lp_reserved: *mut u32,
        lp_type: *mut u32,
        lp_data: *mut u8,
        lpcb_data: *mut u32,
    ) -> i32;
    fn RegCloseKey(h_key: usize) -> i32;
}

fn setup_console() {
    // 让 cmd.exe 等传统控制台正确显示中文
    unsafe {
        SetConsoleOutputCP(65001);
    }
}

/// 返回 (年, 月, 日, 时, 分, 秒)
fn local_time() -> (u16, u16, u16, u16, u16, u16) {
    let mut st = SystemTime {
        w_year: 0,
        w_month: 0,
        w_day_of_week: 0,
        w_day: 0,
        w_hour: 0,
        w_minute: 0,
        w_second: 0,
        w_milliseconds: 0,
    };
    unsafe {
        GetLocalTime(&mut st);
    }
    (
        st.w_year,
        st.w_month,
        st.w_day,
        st.w_hour,
        st.w_minute,
        st.w_second,
    )
}

/// 20261216-162314
pub fn timestamp_compact() -> String {
    let (y, mo, d, h, mi, s) = local_time();
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", y, mo, d, h, mi, s)
}

/// 2026-12-16 16:23:14
pub fn timestamp_readable() -> String {
    let (y, mo, d, h, mi, s) = local_time();
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", y, mo, d, h, mi, s)
}

// ======================== 路径 ========================

pub fn config_path() -> PathBuf {
    let local = env::var("LOCALAPPDATA").unwrap_or_default();
    let base = if local.is_empty() {
        PathBuf::from(r"C:\Users\design02\AppData\Local")
    } else {
        PathBuf::from(local)
    };
    base.join(CONFIG_REL)
}

pub fn runtime_base_dir() -> PathBuf {
    // 优先 exe 所在目录，保证状态目录跟着程序走；取不到再退回当前目录
    env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .or_else(|| env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn backup_dir() -> PathBuf {
    runtime_base_dir().join("backups")
}

/// 用户级状态目录（自动更新标记 / 检查节流状态）：`%LOCALAPPDATA%\RallyTune`。
/// 不放在 exe 目录，避免程序装在只读位置（如 Program Files）时状态写入失败；
/// 依次回退到 `%TEMP%\RallyTune`、exe 所在目录。
pub fn state_dir() -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        if !local.is_empty() {
            candidates.push(PathBuf::from(local).join("RallyTune"));
        }
    }
    candidates.push(env::temp_dir().join("RallyTune"));
    for dir in candidates {
        if fs::create_dir_all(&dir).is_ok() {
            return dir;
        }
    }
    runtime_base_dir()
}

pub fn log_dir() -> PathBuf {
    runtime_base_dir().join("logs")
}

/// 把一次操作的记录写入 logs/<prefix>-<时间戳>.log，并回显路径
pub fn write_run_log(prefix: &str, lines: &[String]) -> Option<PathBuf> {
    let dir = log_dir();
    if let Err(e) = fs::create_dir_all(&dir) {
        println!("[警告] 无法创建日志目录 {}：{}", dir.display(), e);
        return None;
    }
    let file = dir.join(format!("{}-{}.log", prefix, timestamp_compact()));
    let mut content = String::new();
    content.push_str("工具：RallyTune 0.1\n");
    content.push_str(&format!("时间：{}\n", timestamp_readable()));
    content.push_str(&format!("配置文件：{}\n", config_path().display()));
    for line in lines {
        content.push_str(line);
        content.push('\n');
    }
    match fs::write(&file, content.as_bytes()) {
        Ok(_) => {
            println!("[OK] 运行日志已记录到：{}", file.display());
            Some(file)
        }
        Err(e) => {
            println!("[警告] 写入运行日志失败：{}", e);
            None
        }
    }
}

/// 最近一次运行日志（用于界面上的“查看日志”）
pub fn latest_log() -> Option<PathBuf> {
    let dir = log_dir();
    let mut best: Option<(StdSystemTime, PathBuf)> = None;
    if let Ok(rd) = fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_file() || p.extension().map(|x| x != "log").unwrap_or(true) {
                continue;
            }
            if let Ok(m) = fs::metadata(&p).and_then(|m| m.modified()) {
                if best.as_ref().map_or(true, |(t, _)| m > *t) {
                    best = Some((m, p));
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

// ======================== 磁盘空间 / 动态阈值 ========================

#[derive(Debug, Clone)]
pub struct DiskInfo {
    /// 卷标，如 "C:"
    pub volume: String,
    pub root: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub total_gb: u64,
    pub free_gb: u64,
    /// 信息来源的配置键，如 "prerenderCacheLocation"
    pub source: String,
}

/// 从路径中取出盘符根目录（仅支持 Windows 盘符路径，如 "C:\\"）
pub fn drive_root_of(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        let letter = (bytes[0] as char).to_ascii_uppercase();
        return Some(format!("{}:\\", letter));
    }
    None
}

pub fn disk_info_for_root(root: &str, source: &str) -> Option<DiskInfo> {
    let wide = to_wide(root);
    let mut free_to_caller: u64 = 0;
    let mut total: u64 = 0;
    let mut free_total: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_to_caller,
            &mut total,
            &mut free_total,
        )
    };
    if ok == 0 || total == 0 {
        return None;
    }
    let volume = root.trim_end_matches('\\').to_string();
    Some(DiskInfo {
        volume,
        root: root.to_string(),
        total_bytes: total,
        free_bytes: free_total,
        total_gb: total / BYTES_PER_GB,
        free_gb: free_total / BYTES_PER_GB,
        source: source.to_string(),
    })
}

/// 读取预渲染缓存所在磁盘的空间信息（prerenderCacheLocation → currentCachePath → 配置所在盘）
pub fn prerender_disk_info(content: &str) -> Option<DiskInfo> {
    for key in ["prerenderCacheLocation", "currentCachePath"] {
        if let Some(p) = read_general_value(content, key) {
            if let Some(root) = drive_root_of(&p) {
                if let Some(info) = disk_info_for_root(&root, key) {
                    return Some(info);
                }
            }
        }
    }
    let cfg = config_path();
    let root = drive_root_of(&cfg.to_string_lossy())?;
    disk_info_for_root(&root, "配置文件所在盘")
}

/// 动态阈值：取缓存盘剩余空间的 20%，限制在 5–30 GB，并至少预留 10 GB 安全余量
pub fn calc_prerender_threshold_gb(free_bytes: u64) -> u64 {
    let free_gb = free_bytes / BYTES_PER_GB;
    let by_ratio = ((free_gb as f64) * PRERENDER_FREE_RATIO).floor() as u64;
    let v = by_ratio.clamp(PRERENDER_MIN_GB, PRERENDER_MAX_GB);
    let cap = free_gb.saturating_sub(PRERENDER_RESERVE_GB).max(1);
    v.min(cap).max(1)
}

/// 带实际目标值与计算说明的优化项（界面与命令行共用）
#[derive(Debug, Clone)]
pub struct ResolvedItem {
    pub key: String,
    pub title: String,
    pub desc: String,
    pub current: Option<String>,
    pub target: String,
    pub note: String,
    pub optional: bool,
    pub dynamic: bool,
}

impl ResolvedItem {
    pub fn needs_change(&self) -> bool {
        match &self.current {
            Some(c) => c != &self.target,
            None => false,
        }
    }
}

pub fn resolve_items_from(content: &str) -> Vec<ResolvedItem> {
    let disk = prerender_disk_info(content);
    OPTIMIZATION_ITEMS
        .iter()
        .map(|item| {
            let current = read_general_value(content, item.key);
            let (target, note) = match item.fixed_val {
                Some(v) => (v.to_string(), String::new()),
                None => match &disk {
                    Some(d) => {
                        let gb = calc_prerender_threshold_gb(d.free_bytes);
                        (
                            gb.to_string(),
                            format!(
                                "{} 剩余 {} GB / 共 {} GB，按 20% 取 {} GB",
                                d.volume, d.free_gb, d.total_gb, gb
                            ),
                        )
                    }
                    None => (
                        DEFAULT_PRERENDER_GB.to_string(),
                        "无法读取磁盘剩余空间，使用默认值 20 GB".to_string(),
                    ),
                },
            };
            ResolvedItem {
                key: item.key.to_string(),
                title: item.title.to_string(),
                desc: item.desc.to_string(),
                current,
                target,
                note,
                optional: item.optional,
                dynamic: item.fixed_val.is_none(),
            }
        })
        .collect()
}

pub fn resolve_items() -> Vec<ResolvedItem> {
    match fs::read_to_string(config_path()) {
        Ok(c) => resolve_items_from(&c),
        Err(_) => resolve_items_from(""),
    }
}

pub fn print_banner() {
    println!("============================================================");
    println!("  RallyTune 0.1  ·  剪辑配置调优工具");
    println!("  Author: sainabob   © Rallywork");
    println!("============================================================");
    println!();
}

// ======================== 进程 / 程序查找 ========================

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 从正在运行的剪映进程读取真实 exe 路径（最准确，注册表没登记也能找到）
fn find_from_running_process() -> Option<PathBuf> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == -1isize || snap == 0 {
            return None;
        }
        let mut entry: ProcessEntry32W = std::mem::zeroed();
        entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;

        let mut result = None;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let end = entry
                    .sz_exe_file
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.sz_exe_file.len());
                let name = String::from_utf16_lossy(&entry.sz_exe_file[..end]);
                if name.eq_ignore_ascii_case("JianyingPro.exe") {
                    let handle =
                        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.th32_process_id);
                    if handle != 0 {
                        let mut buf = [0u16; 1024];
                        let mut len = buf.len() as u32;
                        if QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) != 0 {
                            let os = OsString::from_wide(&buf[..len as usize]);
                            let p = PathBuf::from(os);
                            if p.is_file() {
                                result = Some(p);
                            }
                        }
                        CloseHandle(handle);
                    }
                    if result.is_some() {
                        break;
                    }
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        result
    }
}

unsafe fn reg_read_sz(hkey: usize, value_name: &str) -> Option<String> {
    let wname = to_wide(value_name);
    let mut ty: u32 = 0;
    let mut size: u32 = 0;
    let rc = RegQueryValueExW(
        hkey,
        wname.as_ptr(),
        std::ptr::null_mut(),
        &mut ty,
        std::ptr::null_mut(),
        &mut size,
    );
    if rc != ERROR_SUCCESS || size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let mut size2 = size;
    let rc = RegQueryValueExW(
        hkey,
        wname.as_ptr(),
        std::ptr::null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut size2,
    );
    if rc != ERROR_SUCCESS {
        return None;
    }
    let chars: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let end = chars.iter().position(|&c| c == 0).unwrap_or(chars.len());
    if end == 0 {
        None
    } else {
        Some(String::from_utf16_lossy(&chars[..end]))
    }
}

/// 从版本目录名（如 12.0.0.15020）提取数字段用于比较
fn version_sort_key(p: &Path) -> Vec<u64> {
    let parent = p
        .parent()
        .and_then(|d| d.file_name())
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    parent
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse().ok())
        .collect()
}

/// 在安装根目录或其版本子目录中找 exe：优先版本子目录里版本号最大的真实主程序，
/// 没有子目录版本时才退回根目录的启动器 exe
fn exe_in_root(root: &Path) -> Option<PathBuf> {
    if !root.is_dir() {
        return None;
    }
    let mut candidates = Vec::new();
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            for name in ["JianyingPro.exe", "JianyingPro64.exe"] {
                let exe = dir.join(name);
                if exe.is_file() {
                    candidates.push(exe);
                }
            }
        }
    }
    if !candidates.is_empty() {
        candidates.sort_by(|a, b| version_sort_key(a).cmp(&version_sort_key(b)));
        return candidates.pop();
    }
    for name in ["JianyingPro.exe", "JianyingPro64.exe"] {
        let p = root.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// 把注册表里的 DisplayIcon / InstallLocation 解析成剪映 exe 路径
fn resolve_install_hint(hint: &str) -> Option<PathBuf> {
    let hint = hint.trim().trim_matches('"').trim();
    if hint.is_empty() {
        return None;
    }
    let p = Path::new(hint);
    if p.is_file() {
        let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if fname.eq_ignore_ascii_case("JianyingPro.exe")
            || fname.eq_ignore_ascii_case("JianyingPro64.exe")
        {
            return Some(p.to_path_buf());
        }
        if let Some(parent) = p.parent() {
            return exe_in_root(parent);
        }
    } else if p.is_dir() {
        return exe_in_root(p);
    } else if let Some(parent) = p.parent() {
        if parent.is_dir() {
            return exe_in_root(parent);
        }
    }
    None
}

/// 查注册表卸载项（HKLM 64/32 位 + HKCU），按 DisplayName 识别剪映
fn find_from_registry() -> Option<PathBuf> {
    let roots: [(usize, &str, u32); 4] = [
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
            KEY_READ | KEY_WOW64_64KEY,
        ),
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
            KEY_READ,
        ),
        (
            HKEY_CURRENT_USER,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
            KEY_READ,
        ),
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
            KEY_READ | KEY_WOW64_32KEY,
        ),
    ];

    for (root, sub, flags) in roots {
        let wsub = to_wide(sub);
        let mut hroot: usize = 0;
        let rc = unsafe { RegOpenKeyExW(root, wsub.as_ptr(), 0, flags, &mut hroot) };
        if rc != ERROR_SUCCESS {
            continue;
        }

        let mut index: u32 = 0;
        loop {
            let mut name_buf = [0u16; 256];
            let mut name_len = name_buf.len() as u32;
            let rc = unsafe {
                RegEnumKeyExW(
                    hroot,
                    index,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            if rc == ERROR_SUCCESS {
                let key_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
                let wname = to_wide(&key_name);
                let mut hsub: usize = 0;
                if unsafe { RegOpenKeyExW(hroot, wname.as_ptr(), 0, KEY_READ, &mut hsub) }
                    == ERROR_SUCCESS
                {
                    let display = unsafe { reg_read_sz(hsub, "DisplayName") }.unwrap_or_default();
                    let lower = display.to_lowercase();
                    let matched = lower.contains("剪映")
                        || lower.contains("jianying")
                        || lower.contains("capcut");

                    let mut found = None;
                    if matched {
                        let icon = unsafe { reg_read_sz(hsub, "DisplayIcon") }.unwrap_or_default();
                        let loc =
                            unsafe { reg_read_sz(hsub, "InstallLocation") }.unwrap_or_default();
                        found = resolve_install_hint(&icon).or_else(|| resolve_install_hint(&loc));
                    }
                    unsafe {
                        RegCloseKey(hsub);
                    }

                    if let Some(exe) = found {
                        unsafe {
                            RegCloseKey(hroot);
                        }
                        return Some(exe);
                    }
                }
            }
            index += 1;
            if index > 4096 {
                break;
            }
        }

        unsafe {
            RegCloseKey(hroot);
        }
    }
    None
}

/// 动态定位剪映：运行中进程 → 注册表卸载信息 → 常见安装路径 → 安装目录扫描
pub fn find_jianying_exe_detailed() -> Option<(PathBuf, &'static str)> {
    if let Some(p) = find_from_running_process() {
        return Some((p, "运行中的剪映进程"));
    }
    if let Some(p) = find_from_registry() {
        return Some((p, "注册表卸载信息"));
    }

    // 常见安装路径
    for path in JIANYING_INSTALL_PATHS {
        let p = Path::new(path);
        if p.is_file() {
            return Some((p.to_path_buf(), "常见安装路径"));
        }
    }

    // 安装目录扫描（含 %LOCALAPPDATA%\JianyingPro 及版本子目录）
    let mut scan_dirs: Vec<PathBuf> = JIANYING_SCAN_DIRS.iter().map(PathBuf::from).collect();
    if let Ok(local) = env::var("LOCALAPPDATA") {
        scan_dirs.push(PathBuf::from(&local).join(r"JianyingPro"));
        scan_dirs.push(PathBuf::from(&local).join(r"JianyingPro\Apps"));
    }
    for base in scan_dirs {
        if let Some(exe) = exe_in_root(&base) {
            return Some((exe, "安装目录扫描"));
        }
    }

    None
}

pub fn find_jianying_exe() -> Option<PathBuf> {
    find_jianying_exe_detailed().map(|(p, _)| p)
}

/// 启动外部命令行工具时不创建控制台黑框（图形界面下尤为重要）
fn hidden_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    cmd
}

/// 用 Toolhelp 快照枚举剪映进程（不依赖 tasklist 外部命令，避免无控制台环境下失败）
pub fn is_jianying_running() -> Vec<ProcInfo> {
    let mut running = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == -1isize || snap == 0 {
            return running;
        }
        let mut entry: ProcessEntry32W = std::mem::zeroed();
        entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let end = entry
                    .sz_exe_file
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.sz_exe_file.len());
                let name = String::from_utf16_lossy(&entry.sz_exe_file[..end]);
                let lower = name.to_ascii_lowercase();
                if lower == "jianyingpro.exe" || lower == "jianyingprotray.exe" {
                    running.push(ProcInfo {
                        name,
                        pid: entry.th32_process_id.to_string(),
                    });
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    running
}

/// 返回当前所有进程的映像名（用于识别远程控制软件等）
pub fn list_process_names() -> Vec<String> {
    let mut names = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == -1isize || snap == 0 {
            return names;
        }
        let mut entry: ProcessEntry32W = std::mem::zeroed();
        entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let end = entry
                    .sz_exe_file
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.sz_exe_file.len());
                if end > 0 {
                    names.push(String::from_utf16_lossy(&entry.sz_exe_file[..end]));
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    names
}

pub fn kill_jianying() -> bool {
    for image in ["JianyingPro.exe", "JianyingProTray.exe"] {
        let _ = hidden_command("taskkill")
            .args(["/IM", image, "/F"])
            .output();
    }

    // 最多等待 5 秒确认退出
    for _ in 0..10 {
        thread::sleep(Duration::from_millis(500));
        if is_jianying_running().is_empty() {
            println!("[OK] 剪映已关闭");
            return true;
        }
    }

    let remaining = is_jianying_running();
    println!("[警告] 仍有 {} 个进程残留，请手动结束", remaining.len());
    for p in &remaining {
        println!("  - {} (PID {})", p.name, p.pid);
    }
    false
}

// ======================== INI 处理 ========================

/// 把一行拆成 (行内容, 换行符)
fn split_line_ending(raw: &str) -> (&str, &str) {
    if let Some(s) = raw.strip_suffix("\r\n") {
        (s, "\r\n")
    } else if let Some(s) = raw.strip_suffix('\n') {
        (s, "\n")
    } else {
        (raw, "")
    }
}

/// 在 [General] 节内按 key 原地替换取值。
/// 保留 BOM、所有节头、注释、空行、行尾和键值对顺序。
/// 返回 (新内容, 找到的 (key, 旧值) 列表)。
pub fn replace_general_keys(
    content: &str,
    replacements: &[(&str, &str)],
) -> (String, Vec<(String, String)>) {
    let (bom, body) = match content.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", content),
    };

    let mut out = String::with_capacity(content.len());
    out.push_str(bom);
    let mut found: Vec<(String, String)> = Vec::new();
    let mut in_general = false;

    for raw in body.split_inclusive('\n') {
        let (line, ending) = split_line_ending(raw);
        let trimmed = line.trim();

        // 节头
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_general = trimmed.eq_ignore_ascii_case("[general]");
            out.push_str(raw);
            continue;
        }

        if in_general
            && !trimmed.is_empty()
            && !trimmed.starts_with('#')
            && !trimmed.starts_with(';')
        {
            if let Some(eq) = line.find('=') {
                let key = line[..eq].trim();
                if let Some((_, new_val)) = replacements.iter().find(|(k, _)| *k == key) {
                    let old_val = line[eq + 1..].trim().to_string();
                    found.push((key.to_string(), old_val.clone()));
                    if old_val != *new_val {
                        out.push_str(&line[..=eq]);
                        out.push_str(new_val);
                        out.push_str(ending);
                    } else {
                        out.push_str(raw);
                    }
                    continue;
                }
            }
        }

        out.push_str(raw);
    }

    (out, found)
}

pub fn read_general_value(content: &str, want_key: &str) -> Option<String> {
    let (_, body) = match content.strip_prefix('\u{feff}') {
        Some(rest) => ("", rest),
        None => ("", content),
    };
    let mut in_general = false;
    for raw in body.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_general = trimmed.eq_ignore_ascii_case("[general]");
            continue;
        }
        if !in_general || trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';')
        {
            continue;
        }
        if let Some(eq) = raw.find('=') {
            if raw[..eq].trim() == want_key {
                return Some(raw[eq + 1..].trim().to_string());
            }
        }
    }
    None
}

// ======================== 备份 / 优化 / 回滚 ========================

pub fn backup_config() -> Option<PathBuf> {
    let cfg = config_path();
    if !cfg.is_file() {
        println!("[错误] 配置文件不存在：{}", cfg.display());
        return None;
    }

    let dir = backup_dir();
    if let Err(e) = fs::create_dir_all(&dir) {
        println!("[错误] 无法创建备份目录 {}：{}", dir.display(), e);
        return None;
    }

    let backup_file = dir.join(format!("globalSetting-{}.bak", timestamp_compact()));
    if let Err(e) = fs::copy(&cfg, &backup_file) {
        println!("[错误] 备份失败：{}", e);
        return None;
    }

    // 元数据
    let meta_file = PathBuf::from(format!("{}.meta", backup_file.display()));
    let size = fs::metadata(&cfg).map(|m| m.len()).unwrap_or(0);
    let exe = find_jianying_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "未知".to_string());
    let meta = format!(
        "备份时间：{}\n源文件：{}\n文件大小：{} 字节\n剪映路径：{}\n",
        timestamp_readable(),
        cfg.display(),
        size,
        exe
    );
    let _ = fs::write(&meta_file, meta.as_bytes());

    // 校验备份与源文件大小一致
    let backup_size = fs::metadata(&backup_file).map(|m| m.len()).unwrap_or(0);
    if backup_size != size {
        println!(
            "[警告] 备份文件大小与源文件不一致（{} vs {}），请检查磁盘",
            backup_size, size
        );
    }

    println!("[OK] 配置已备份到：{}", backup_file.display());
    Some(backup_file)
}

fn verify_config(changes: &[Change]) -> bool {
    let cfg = config_path();
    let content = match fs::read_to_string(&cfg) {
        Ok(c) => c,
        Err(e) => {
            println!("[错误] 校验时无法读取配置：{}", e);
            return false;
        }
    };

    let mut all_ok = true;
    for ch in changes {
        match read_general_value(&content, &ch.key) {
            Some(v) if v == ch.new_val => println!("  [校验OK] {} = {}", ch.key, v),
            Some(v) => {
                println!("  [校验失败] {}：期望 {}，实际 {}", ch.key, ch.new_val, v);
                all_ok = false;
            }
            None => {
                println!("  [校验失败] {}：回读时未找到该配置项", ch.key);
                all_ok = false;
            }
        }
    }
    all_ok
}

#[derive(Debug, Clone)]
pub struct OptimizeOutcome {
    pub changes: Vec<Change>,
    pub verify_ok: bool,
}

/// 仅优化指定的 key 列表（目标值动态解析）。返回 Err 表示读/写配置失败，未做部分写入。
pub fn optimize_selected(keys: &[&str], dry_run: bool) -> Result<OptimizeOutcome, String> {
    let cfg = config_path();
    let content = fs::read_to_string(&cfg)
        .map_err(|e| format!("无法读取配置文件 {}：{}", cfg.display(), e))?;

    let resolved = resolve_items_from(&content);
    let selected: Vec<&ResolvedItem> = resolved
        .iter()
        .filter(|r| keys.contains(&r.key.as_str()))
        .collect();

    let replacements: Vec<(&str, &str)> = selected
        .iter()
        .map(|r| (r.key.as_str(), r.target.as_str()))
        .collect();
    let (new_content, found) = replace_general_keys(&content, &replacements);

    let mut changes = Vec::new();
    for item in &selected {
        match found.iter().find(|(k, _)| k == &item.key) {
            None => println!("  [跳过] {}：配置项不存在", item.key),
            Some((_, cur)) if cur.as_str() == item.target => {
                println!("  [已优化] {} = {}（已是目标值）", item.key, item.target);
            }
            Some((_, cur)) => {
                if dry_run {
                    println!(
                        "  [模拟] {}：{} → {}  {}",
                        item.key, cur, item.target, item.desc
                    );
                } else {
                    println!(
                        "  [已修改] {}：{} → {}  {}",
                        item.key, cur, item.target, item.desc
                    );
                }
                changes.push(Change {
                    key: item.key.clone(),
                    old_val: cur.clone(),
                    new_val: item.target.clone(),
                    desc: item.desc.clone(),
                });
            }
        }
    }

    let mut verify_ok = true;
    if !dry_run && !changes.is_empty() {
        if let Err(e) = fs::write(&cfg, new_content.as_bytes()) {
            println!("[错误] 写入配置失败：{}", e);
            println!("[提示] 原配置备份仍然完好，已中止");
            return Err(format!("写入配置失败：{}（原配置备份仍然完好）", e));
        }
        verify_ok = verify_config(&changes);
        if !verify_ok {
            println!("[警告] 回读校验未全部通过，可使用 --rollback 恢复备份");
        }
    }

    Ok(OptimizeOutcome { changes, verify_ok })
}

/// [General] 节内所有优化项 key
pub fn all_optimization_keys() -> Vec<&'static str> {
    OPTIMIZATION_ITEMS.iter().map(|i| i.key).collect()
}

// ======================== 备份记录列表 ========================

#[derive(Debug, Clone)]
pub struct BackupEntry {
    pub path: PathBuf,
    pub file_name: String,
    pub time: String,
    pub size: u64,
    pub kind: &'static str,
}

fn time_from_backup_name(name: &str) -> String {
    // 从 "...-YYYYMMDD-HHMMSS.bak" 中还原可读时间
    let stem = name.trim_end_matches(".bak");
    let bytes = stem.as_bytes();
    if bytes.len() < 15 {
        return String::new();
    }
    let tail = &stem[stem.len() - 15..];
    let b = tail.as_bytes();
    let digits = |s: &[u8]| s.iter().all(|c| c.is_ascii_digit());
    if b[8] == b'-' && digits(&b[0..8]) && digits(&b[9..15]) {
        format!(
            "{}-{}-{} {}:{}:{}",
            &tail[0..4],
            &tail[4..6],
            &tail[6..8],
            &tail[9..11],
            &tail[11..13],
            &tail[13..15]
        )
    } else {
        String::new()
    }
}

/// 列出 backups/ 下的全部 .bak，按修改时间从新到旧
pub fn list_backups() -> Vec<BackupEntry> {
    let dir = backup_dir();
    let mut raw: Vec<(StdSystemTime, BackupEntry)> = Vec::new();
    if let Ok(rd) = fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            let name = p
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            if !p.is_file() || !name.ends_with(".bak") {
                continue;
            }
            let meta = fs::metadata(&p);
            let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            let modified = meta
                .as_ref()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(StdSystemTime::UNIX_EPOCH);
            let meta_path = PathBuf::from(format!("{}.meta", p.display()));
            let mut time = String::new();
            if let Ok(meta_text) = fs::read_to_string(&meta_path) {
                for line in meta_text.lines() {
                    if let Some(rest) = line.strip_prefix("备份时间：") {
                        time = rest.trim().to_string();
                        break;
                    }
                }
            }
            if time.is_empty() {
                time = time_from_backup_name(&name);
            }
            let kind = if name.starts_with("before-rollback-") {
                "回滚前自动备份"
            } else {
                "优化前备份"
            };
            raw.push((
                modified,
                BackupEntry {
                    path: p,
                    file_name: name,
                    time,
                    size,
                    kind,
                },
            ));
        }
    }
    raw.sort_by(|a, b| b.0.cmp(&a.0));
    raw.into_iter().map(|(_, e)| e).collect()
}

pub fn format_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{} B", bytes)
    }
}

/// 重启剪映（关闭后等待片刻再拉起）
pub fn restart_jianying(exe: &Path) -> bool {
    thread::sleep(Duration::from_millis(800));
    match Command::new(exe).spawn() {
        Ok(_) => {
            println!("[OK] 剪映已重新启动：{}", exe.display());
            true
        }
        Err(e) => {
            println!("[警告] 无法启动剪映：{}", e);
            false
        }
    }
}

fn resolve_backup_path(input: &str) -> Option<PathBuf> {
    let p = PathBuf::from(input);
    if p.is_file() {
        return Some(p);
    }
    let candidate = backup_dir().join(input);
    if candidate.is_file() {
        return Some(candidate);
    }
    None
}

pub fn rollback_config(backup_file: &Path) -> bool {
    if !backup_file.is_file() {
        println!("[错误] 备份文件不存在：{}", backup_file.display());
        return false;
    }

    println!("[回滚] 从 {} 恢复配置...", backup_file.display());

    let mut log_lines = vec![
        "操作：回滚配置".to_string(),
        format!("备份来源：{}", backup_file.display()),
    ];

    let running = is_jianying_running();
    if !running.is_empty() {
        println!("[警告] 剪映正在运行，先关闭...");
        if !kill_jianying() {
            println!("[错误] 剪映未能关闭，回滚中止");
            log_lines.push("关闭剪映：失败，回滚中止".to_string());
            log_lines.push("结果：失败".to_string());
            write_run_log("rollback", &log_lines);
            return false;
        }
        log_lines.push("关闭剪映：强制关闭".to_string());
    } else {
        log_lines.push("关闭剪映：剪映未运行".to_string());
    }

    let cfg = config_path();

    // 回滚前先保存当前状态
    if cfg.is_file() {
        let dir = backup_dir();
        let _ = fs::create_dir_all(&dir);
        let before = dir.join(format!("before-rollback-{}.bak", timestamp_compact()));
        if let Err(e) = fs::copy(&cfg, &before) {
            println!("[警告] 无法备份回滚前状态：{}", e);
            log_lines.push(format!("回滚前状态备份：失败（{}）", e));
        } else {
            println!("[OK] 回滚前状态已备份到：{}", before.display());
            log_lines.push(format!("回滚前状态备份：{}", before.display()));
        }
    }

    // 恢复
    if let Err(e) = fs::copy(backup_file, &cfg) {
        println!("[错误] 恢复配置失败：{}", e);
        log_lines.push(format!("回滚结果：失败（{}）", e));
        write_run_log("rollback", &log_lines);
        return false;
    }
    println!("[OK] 配置已回滚");
    log_lines.push("回滚结果：成功".to_string());

    // 重新打开剪映
    if let Some(exe) = find_jianying_exe() {
        match Command::new(&exe).spawn() {
            Ok(_) => {
                println!("[OK] 剪映已重新启动：{}", exe.display());
                log_lines.push(format!("重启剪映：成功（{}）", exe.display()));
            }
            Err(e) => {
                println!("[警告] 无法启动剪映：{}", e);
                log_lines.push(format!("重启剪映：失败（{}）", e));
            }
        }
    }

    let _ = write_run_log("rollback", &log_lines);
    true
}

// ======================== 输出 ========================

fn show_help() {
    println!("RallyTune {} — 剪辑软件配置调优工具", env!("CARGO_PKG_VERSION"));
    println!("Author: sainabob    Copyright © 2026 Rallywork");
    println!("============================================================");
    println!();
    println!("用法：");
    println!("  RallyTune.exe                    # 打开图形界面（可逐项勾选）");
    println!("  RallyTune.exe --tray             # 直接驻留系统托盘，后台监视剪映运行状态");
    println!("  RallyTune.exe --updated          # 自动更新重启时使用：等待旧实例退出并清理旧版文件");
    println!("  RallyTune.exe --rolledback       # 自动回退后重启时使用：显示已回退提示");
    println!("  RallyTune.exe --rollback <file>  # 回滚配置（file 为备份文件路径或文件名）");
    println!("  RallyTune.exe --dry-run          # 模拟运行（不关闭剪映、不写配置）");
    println!("  RallyTune.exe --list             # 列出可优化项及动态目标值");
    println!("  RallyTune.exe --force            # 剪映运行时不提示，直接强制关闭");
    println!("  RallyTune.exe --version          # 显示版本");
    println!("  RallyTune.exe --help             # 显示帮助");
    println!();
    println!("示例：");
    println!("  RallyTune.exe");
    println!("  RallyTune.exe --rollback backups\\globalSetting-20261216-162314.bak");
    println!("  RallyTune.exe --rollback globalSetting-20261216-162314.bak");
    println!();
    println!("注意事项：");
    println!("  - 不带参数或仅带 --tray / --updated / --rolledback 时启动图形界面；其他参数以命令行模式运行");
    println!("  - 自动更新状态文件保存在 %LOCALAPPDATA%\\RallyTune（旧版在 exe 目录的会自动迁移）");
    println!("  - prerenderCacheThreshold 按预渲染缓存盘剩余空间的 20% 动态计算（5–30 GB）");
    println!("  - --dry-run 只预览将要修改的项，不会关闭剪映、不会备份、不会写配置");
    println!("  - 实际优化前会备份当前配置到 backups/ 目录");
    println!("  - 剪映运行时默认提示：手动关闭 / 工具强制关闭 / 取消");
    println!("  - 优化完成后会自动重新打开剪映");
    println!("  - 回滚前会把当前配置另存为 before-rollback-*.bak");
    println!("  - 每次优化/回滚都会在 logs/ 下生成一份记录（改了哪些键、校验结果、备份路径）");
    println!();
}

fn list_optimizations() {
    println!("可优化配置项：");
    println!("------------------------------------------------------------");

    for item in resolve_items() {
        let current = match &item.current {
            Some(c) => c.clone(),
            None => "(未设置)".to_string(),
        };
        let status = if item.current.is_none() {
            "[未找到]"
        } else if item.needs_change() {
            "[可优化]"
        } else {
            "[已达标]"
        };

        println!("  {}  [{}]  {}", item.title, item.key, status);
        println!("    当前: {}  →  目标: {}", current, item.target);
        println!("    说明：{}", item.desc);
        if !item.note.is_empty() {
            println!("    动态计算：{}", item.note);
        }
        println!();
    }
}

// ======================== 主流程 ========================

fn read_choice() -> Option<String> {
    let mut input = String::new();
    let n = io::stdin().lock().read_line(&mut input).unwrap_or(0);
    if n == 0 {
        None
    } else {
        Some(input.trim().to_string())
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();

    // 无参数：启动图形界面
    if args.len() <= 1 {
        gui::run(gui::RunOptions::default());
        return;
    }

    // 启动参数仅包含图形界面开关：
    // --tray 驻留托盘；--updated 为自动更新后的重启；--rolledback 表示更新失败后自动回退的恢复进程
    if args[1..]
        .iter()
        .all(|a| matches!(a.as_str(), "--tray" | "--updated" | "--rolledback"))
    {
        gui::run(gui::RunOptions {
            start_hidden: args[1..].iter().any(|a| a == "--tray"),
            updated: args[1..].iter().any(|a| a == "--updated"),
            rolled_back: args[1..].iter().any(|a| a == "--rolledback"),
        });
        return;
    }

    // 命令行模式：GUI 子系统下先连接到父控制台，保证输出可见
    unsafe {
        AttachConsole(0xFFFF_FFFF);
    }
    setup_console();
    run_cli(args);
}

fn run_cli(args: Vec<String>) {
    let mut dry_run = false;
    let mut force = false;
    let mut list = false;
    let mut rollback_file: Option<String> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--dry-run" => dry_run = true,
            "--force" => force = true,
            "--list" => list = true,
            "--version" | "-V" => {
                println!("RallyTune {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--rollback" => {
                if i + 1 < args.len() {
                    rollback_file = Some(args[i + 1].clone());
                    i += 1;
                } else {
                    println!("[错误] --rollback 需要指定备份文件路径");
                    std::process::exit(1);
                }
            }
            "--help" | "-h" => {
                show_help();
                return;
            }
            other => {
                println!("[警告] 未知参数：{}（--help 查看用法）", other);
            }
        }
        i += 1;
    }

    if let Some(file) = rollback_file {
        match resolve_backup_path(&file) {
            Some(path) => {
                rollback_config(&path);
            }
            None => {
                println!("[错误] 备份文件不存在：{}", file);
                println!("提示：备份默认保存在 {} 目录下", backup_dir().display());
            }
        }
        return;
    }

    if list {
        list_optimizations();
        return;
    }

    print_banner();

    // 查找剪映（动态读取）
    let (jianying_exe, exe_source) = match find_jianying_exe_detailed() {
        Some((exe, source)) => {
            println!("[OK] 找到剪映：{}（来源：{}）", exe.display(), source);
            (exe, source)
        }
        None => {
            println!("[错误] 未找到剪映可执行文件");
            println!("提示：请确认剪映已安装，并检查安装路径");
            std::process::exit(1);
        }
    };

    // 检测运行状态
    let mut running = is_jianying_running();

    if dry_run {
        if running.is_empty() {
            println!("[OK] 剪映未运行");
        } else {
            println!("[提示] 剪映正在运行：{} 个进程", running.len());
            for p in &running {
                println!("  - {} (PID {})", p.name, p.pid);
            }
        }
        println!();
        println!("[模拟] 仅预览配置改动，不会关闭剪映、不会备份、不会写入配置");
        println!();
        println!("[步骤 模拟] 配置优化预览...");
        let keys = all_optimization_keys();
        if let Err(e) = optimize_selected(&keys, true) {
            println!("[错误] {}", e);
        }
        println!();
        println!("[提示] 以上为模拟结果，去掉 --dry-run 即可实际优化");
        return;
    }

    let mut close_method = "剪映未运行";

    if !running.is_empty() {
        println!("[警告] 剪映正在运行：{} 个进程", running.len());
        for p in &running {
            println!("  - {} (PID {})", p.name, p.pid);
        }
        println!();

        if force {
            println!("[提示] 强制模式：正在关闭剪映...");
            if !kill_jianying() {
                println!("[错误] 无法关闭剪映，已中止");
                std::process::exit(1);
            }
            close_method = "工具强制关闭";
        } else {
            println!("剪映正在运行，优化配置需要先退出剪映。");
            println!("请选择操作：");
            println!("  [1] 我手动关闭剪映，然后继续");
            println!("  [2] 由工具强制关闭剪映（可能丢失未保存的编辑）");
            println!("  [3] 取消");
            print!("请输入选项（1/2/3）：");
            let _ = io::stdout().flush();

            match read_choice().as_deref() {
                Some("1") => {
                    println!("[提示] 请手动关闭剪映（托盘图标右键退出），完成后按回车继续...");
                    if read_choice().is_none() {
                        println!("[取消] 未检测到输入，已取消");
                        return;
                    }
                    thread::sleep(Duration::from_secs(1));
                    running = is_jianying_running();
                    if !running.is_empty() {
                        println!(
                            "[错误] 剪映仍在运行（{} 个进程），请彻底退出后重试",
                            running.len()
                        );
                        for p in &running {
                            println!("  - {} (PID {})", p.name, p.pid);
                        }
                        return;
                    }
                    println!("[OK] 剪映已关闭");
                    close_method = "用户手动关闭";
                }
                Some("2") => {
                    println!("[提示] 正在强制关闭剪映...");
                    if !kill_jianying() {
                        println!("[错误] 无法关闭剪映，已中止");
                        std::process::exit(1);
                    }
                    close_method = "工具强制关闭";
                }
                _ => {
                    println!("[取消] 已取消操作（非交互环境可使用 --force）");
                    return;
                }
            }
        }
    } else {
        println!("[OK] 剪映未运行");
    }

    println!();

    // 备份
    println!("[步骤 1/4] 备份配置...");
    let backup_file = match backup_config() {
        Some(f) => f,
        None => {
            println!("[错误] 备份失败，已中止，未修改任何配置");
            std::process::exit(1);
        }
    };
    println!();

    // 优化
    println!("[步骤 2/4] 优化配置...");
    let keys = all_optimization_keys();
    let outcome = match optimize_selected(&keys, false) {
        Ok(o) => o,
        Err(e) => {
            println!("[错误] {}", e);
            std::process::exit(1);
        }
    };
    let changes = outcome.changes;
    println!();

    // 记录本次运行日志
    let mut log_lines = vec![
        "操作：优化配置".to_string(),
        format!(
            "剪映路径：{}（来源：{}）",
            jianying_exe.display(),
            exe_source
        ),
        format!("关闭剪映方式：{}", close_method),
        format!("备份文件：{}", backup_file.display()),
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
    let _ = write_run_log("optimize", &log_lines);

    // 重启
    println!("[步骤 3/4] 重新启动剪映...");
    thread::sleep(Duration::from_secs(1));
    match Command::new(&jianying_exe).spawn() {
        Ok(_) => println!("[OK] 剪映已重新启动：{}", jianying_exe.display()),
        Err(e) => println!("[警告] 剪映启动失败：{}（可手动打开剪映）", e),
    }
    println!();

    // 完成
    println!("[步骤 4/4] 完成！");
    let backup_path = backup_file.display().to_string();
    if changes.is_empty() {
        println!("配置项均已是最优值，本次未修改配置。");
    } else {
        println!("本次优化了 {} 项：", changes.len());
        for ch in &changes {
            println!(
                "  - {}: {} → {}  {}",
                ch.key, ch.old_val, ch.new_val, ch.desc
            );
        }
    }
    println!();
    println!("备份文件：{}", backup_path);
    println!("如需回滚：RallyTune.exe --rollback \"{}\"", backup_path);
    println!();
}

// ======================== 单元测试 ========================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_replace_preserves_structure() {
        let input =
            "\u{feff}[General]\r\n# 注释\r\nfoo=1\r\nbar=old\r\n\r\n[Other]\r\nbar=keep\r\n";
        let reps = [("bar", "new")];
        let (out, found) = replace_general_keys(input, &reps);
        assert_eq!(found, vec![("bar".to_string(), "old".to_string())]);
        // BOM、注释、节头、CRLF、其他节均保留，且仅 [General] 被修改
        assert_eq!(
            out,
            "\u{feff}[General]\r\n# 注释\r\nfoo=1\r\nbar=new\r\n\r\n[Other]\r\nbar=keep\r\n"
        );
    }

    #[test]
    fn test_replace_same_value_keeps_line_raw() {
        let input = "[General]\nautoRemuxEnable = true \n";
        let (out, found) = replace_general_keys(input, &[("autoRemuxEnable", "true")]);
        assert_eq!(found[0].1, "true");
        assert_eq!(out, input);
    }

    #[test]
    fn test_replace_no_trailing_newline() {
        let input = "[General]\nprerenderCacheThreshold=50";
        let (out, _) = replace_general_keys(input, &[("prerenderCacheThreshold", "20")]);
        assert_eq!(out, "[General]\nprerenderCacheThreshold=20");
    }

    #[test]
    fn test_read_general_value() {
        let input = "[General]\nfoo=1\n[Other]\nbar=2\n";
        assert_eq!(read_general_value(input, "foo").as_deref(), Some("1"));
        assert_eq!(read_general_value(input, "bar"), None);
    }

    #[test]
    fn test_timestamp_format() {
        let ts = timestamp_compact();
        assert_eq!(ts.len(), 15);
        assert_eq!(&ts[8..9], "-");
    }

    #[test]
    fn test_version_sort_key() {
        let k1 = version_sort_key(Path::new(r"D:\JianyingPro\12.0.0.15020\JianyingPro.exe"));
        let k2 = version_sort_key(Path::new(r"D:\JianyingPro\9.1.0.1\JianyingPro.exe"));
        assert!(k1 > k2);
        assert_eq!(k1, vec![12, 0, 0, 15020]);
    }

    #[test]
    fn test_prerender_threshold_scales_with_free_space() {
        let g = |gb: u64| calc_prerender_threshold_gb(gb * BYTES_PER_GB);
        assert_eq!(g(79), 15); // 20% = 15.8 → 15
        assert_eq!(g(35), 7); // 20% = 7
        assert_eq!(g(30), 6);
        assert_eq!(g(20), 5); // 下限 5 GB
        assert_eq!(g(12), 2); // 剩余不足 15 GB 时，至少预留 10 GB
        assert_eq!(g(8), 1);
        assert_eq!(g(0), 1);
        assert_eq!(g(100), 20);
        assert_eq!(g(150), 30); // 上限 30 GB
        assert_eq!(g(1000), 30);
    }

    #[test]
    fn test_drive_root_of() {
        assert_eq!(drive_root_of(r"C:\Users\x\Cache").as_deref(), Some("C:\\"));
        assert_eq!(drive_root_of("d:/JianyingPro").as_deref(), Some("D:\\"));
        assert_eq!(drive_root_of(r"relative\path"), None);
        assert_eq!(drive_root_of(""), None);
    }

    #[test]
    fn test_resolve_items_marks_needs_change() {
        let input = "[General]\r\nautoRemuxEnable=false\r\nautoPrerenderEnable=true\r\nprerenderCacheThreshold=50\r\ncacheDate=30\r\n";
        let items = resolve_items_from(input);
        assert_eq!(items.len(), OPTIMIZATION_ITEMS.len());

        let remux = items.iter().find(|i| i.key == "autoRemuxEnable").unwrap();
        assert_eq!(remux.title, "自动转封装");
        assert_eq!(remux.current.as_deref(), Some("false"));
        assert_eq!(remux.target, "true");
        assert!(remux.needs_change());

        let prerender = items
            .iter()
            .find(|i| i.key == "autoPrerenderEnable")
            .unwrap();
        assert!(!prerender.needs_change());

        let threshold = items.iter().find(|i| i.key == PRERENDER_CACHE_KEY).unwrap();
        assert!(threshold.dynamic);
        assert_eq!(threshold.current.as_deref(), Some("50"));
        let target: u64 = threshold.target.parse().expect("动态阈值应为数字");
        assert!((1..=PRERENDER_MAX_GB).contains(&target));
        assert!(!threshold.note.is_empty());

        let missing = items
            .iter()
            .find(|i| i.key == "hardwareDecodeEnable")
            .unwrap();
        assert!(missing.current.is_none());
        assert!(!missing.needs_change()); // 配置里不存在的键不会被计入改动
    }

    #[test]
    fn test_time_from_backup_name() {
        assert_eq!(
            time_from_backup_name("globalSetting-20261216-162314.bak"),
            "2026-12-16 16:23:14"
        );
        assert_eq!(
            time_from_backup_name("before-rollback-20261216-172829.bak"),
            "2026-12-16 17:28:29"
        );
        assert_eq!(time_from_backup_name("misc.bak"), "");
    }

    #[test]
    fn test_format_size() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(2048), "2 KB");
        assert_eq!(format_size(3 * 1024 * 1024), "3.0 MB");
    }

    /// 需要本机安装剪映，手动运行：cargo test test_dynamic_detection -- --ignored --nocapture
    #[test]
    #[ignore]
    fn test_dynamic_detection() {
        let reg = find_from_registry();
        println!("registry: {:?}", reg);
        let run = find_from_running_process();
        println!("running: {:?}", run);
        let detailed = find_jianying_exe_detailed();
        println!("detailed: {:?}", detailed);
        for item in resolve_items() {
            println!(
                "{}: {:?} -> {} {}",
                item.key, item.current, item.target, item.note
            );
        }
        assert!(detailed.is_some());
    }
}
