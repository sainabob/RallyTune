//! 运行状态监视：按进程组采样剪映的 CPU / 内存 / 窗口响应，并采集 GPU、远程控制软件与虚拟显示器信息，
//! 据此生成优化建议、历史曲线与卡顿现场报告。所有采样均为只读，不修改剪映任何状态。

use crate::DiskInfo;
use std::collections::{HashMap, VecDeque};
use std::ffi::{c_char, c_void, CStr};
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::Path;

type HWND = *mut c_void;

#[repr(C)]
struct MemoryStatusEx {
    dw_length: u32,
    dw_memory_load: u32,
    ull_total_phys: u64,
    ull_avail_phys: u64,
    ull_total_page_file: u64,
    ull_avail_page_file: u64,
    ull_total_virtual: u64,
    ull_avail_virtual: u64,
    ull_avail_extended_virtual: u64,
}

#[repr(C)]
struct ProcessMemoryCounters {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FileTime {
    low: u32,
    high: u32,
}

impl FileTime {
    fn as_u64(&self) -> u64 {
        ((self.high as u64) << 32) | self.low as u64
    }
}

#[repr(C)]
struct DisplayDeviceW {
    cb: u32,
    device_name: [u16; 32],
    device_string: [u16; 128],
    state_flags: u32,
    device_id: [u16; 128],
    device_key: [u16; 128],
}

#[link(name = "kernel32")]
#[allow(non_snake_case)]
extern "system" {
    fn GetTickCount64() -> u64;
    fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> isize;
    fn CloseHandle(h_object: isize) -> i32;
    fn GetProcessTimes(
        h_process: *mut c_void,
        lp_creation_time: *mut FileTime,
        lp_exit_time: *mut FileTime,
        lp_kernel_time: *mut FileTime,
        lp_user_time: *mut FileTime,
    ) -> i32;
    fn K32GetProcessMemoryInfo(
        process: *mut c_void,
        ppsmem_counters: *mut ProcessMemoryCounters,
        cb: u32,
    ) -> i32;
    fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
    fn GetActiveProcessorCount(group_number: u16) -> u32;
    fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
    fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
}

#[link(name = "user32")]
#[allow(non_snake_case)]
extern "system" {
    fn EnumWindows(lp_enum_func: Option<unsafe extern "system" fn(HWND, isize) -> i32>, l_param: isize) -> i32;
    fn GetWindowThreadProcessId(h_wnd: HWND, lpdw_process_id: *mut u32) -> u32;
    fn IsWindowVisible(h_wnd: HWND) -> i32;
    fn IsHungAppWindow(h_wnd: HWND) -> i32;
    fn EnumDisplayDevicesW(
        lp_device: *const u16,
        i_dev_num: u32,
        lp_display_device: *mut DisplayDeviceW,
        dw_flags: u32,
    ) -> i32;
}

const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

fn total_phys_bytes() -> u64 {
    let mut ms: MemoryStatusEx = unsafe { std::mem::zeroed() };
    ms.dw_length = std::mem::size_of::<MemoryStatusEx>() as u32;
    let ok = unsafe { GlobalMemoryStatusEx(&mut ms) };
    if ok != 0 {
        ms.ull_total_phys
    } else {
        0
    }
}

fn processor_count() -> u32 {
    let n = unsafe { GetActiveProcessorCount(0xFFFF) };
    if n == 0 {
        1
    } else {
        n
    }
}

/// 读取单个进程的累计 CPU 时间（100ns）与当前工作集（字节）
fn process_usage(pid: u32) -> Option<(u64, u64)> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h == 0 {
            return None;
        }
        let hp = h as *mut c_void;
        let mut creation = FileTime::default();
        let mut exit = FileTime::default();
        let mut kernel = FileTime::default();
        let mut user = FileTime::default();
        let ok = GetProcessTimes(hp, &mut creation, &mut exit, &mut kernel, &mut user);
        if ok == 0 {
            CloseHandle(h);
            return None;
        }
        let cpu = kernel.as_u64() + user.as_u64();
        let mut pmc: ProcessMemoryCounters = std::mem::zeroed();
        pmc.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
        let mem = if K32GetProcessMemoryInfo(hp, &mut pmc, pmc.cb) != 0 {
            pmc.working_set_size as u64
        } else {
            0
        };
        CloseHandle(h);
        Some((cpu, mem))
    }
}

struct EnumCtx {
    pid: u32,
    hung: bool,
}

unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: isize) -> i32 {
    let ctx = &mut *(lparam as *mut EnumCtx);
    let mut wpid: u32 = 0;
    GetWindowThreadProcessId(hwnd, &mut wpid);
    if wpid == ctx.pid && IsWindowVisible(hwnd) != 0 && IsHungAppWindow(hwnd) != 0 {
        ctx.hung = true;
        return 0; // 停止枚举
    }
    1
}

/// 进程是否拥有“未响应”的可见顶层窗口
fn process_hung(pid: u32) -> bool {
    let mut ctx = EnumCtx { pid, hung: false };
    unsafe {
        EnumWindows(Some(enum_windows_cb), &mut ctx as *mut EnumCtx as isize);
    }
    ctx.hung
}

// ======================== GPU（NVML 动态加载） ========================

#[derive(Clone, Debug, Default)]
pub struct GpuInfo {
    pub name: String,
    /// GPU 核心占用率（0–100）
    pub util_pct: f32,
    pub mem_used_bytes: u64,
    pub mem_total_bytes: u64,
    pub temp_c: u32,
}

#[repr(C)]
struct NvmlUtilization {
    gpu: u32,
    memory: u32,
}

#[repr(C)]
struct NvmlMemory {
    total: u64,
    free: u64,
    used: u64,
}

type NvmlInitFn = unsafe extern "system" fn() -> i32;
type NvmlShutdownFn = unsafe extern "system" fn() -> i32;
type NvmlGetHandleFn = unsafe extern "system" fn(u32, *mut *mut c_void) -> i32;
type NvmlGetUtilFn = unsafe extern "system" fn(*mut c_void, *mut NvmlUtilization) -> i32;
type NvmlGetMemFn = unsafe extern "system" fn(*mut c_void, *mut NvmlMemory) -> i32;
type NvmlGetTempFn = unsafe extern "system" fn(*mut c_void, u32, *mut u32) -> i32;
type NvmlGetNameFn = unsafe extern "system" fn(*mut c_void, *mut c_char, u32) -> i32;

/// 通过动态加载 nvml.dll 读取 NVIDIA 显卡状态；无 NVIDIA 显卡或加载失败时静默降级
struct GpuSampler {
    module: *mut c_void,
    device: *mut c_void,
    shutdown: NvmlShutdownFn,
    get_util: NvmlGetUtilFn,
    get_mem: NvmlGetMemFn,
    get_temp: NvmlGetTempFn,
    name: String,
    mem_total: u64,
}

impl GpuSampler {
    fn new() -> Option<GpuSampler> {
        unsafe {
            let wide: Vec<u16> = "nvml.dll\0".encode_utf16().collect();
            let module = LoadLibraryW(wide.as_ptr());
            if module.is_null() {
                return None;
            }
            let sym = |name: &[u8]| -> *mut c_void { GetProcAddress(module, name.as_ptr()) };
            let init_p = sym(b"nvmlInit_v2\0");
            let shutdown_p = sym(b"nvmlShutdown\0");
            let handle_p = sym(b"nvmlDeviceGetHandleByIndex_v2\0");
            let util_p = sym(b"nvmlDeviceGetUtilizationRates\0");
            let mem_p = sym(b"nvmlDeviceGetMemoryInfo\0");
            let temp_p = sym(b"nvmlDeviceGetTemperature\0");
            let name_p = sym(b"nvmlDeviceGetName\0");
            if init_p.is_null()
                || shutdown_p.is_null()
                || handle_p.is_null()
                || util_p.is_null()
                || mem_p.is_null()
                || temp_p.is_null()
            {
                FreeLibrary(module);
                return None;
            }
            let init: NvmlInitFn = std::mem::transmute(init_p);
            let shutdown: NvmlShutdownFn = std::mem::transmute(shutdown_p);
            let get_handle: NvmlGetHandleFn = std::mem::transmute(handle_p);
            if init() != 0 {
                FreeLibrary(module);
                return None;
            }
            let mut device: *mut c_void = std::ptr::null_mut();
            if get_handle(0, &mut device) != 0 || device.is_null() {
                shutdown();
                FreeLibrary(module);
                return None;
            }
            let mut name = String::new();
            if !name_p.is_null() {
                let get_name: NvmlGetNameFn = std::mem::transmute(name_p);
                let mut buf = [0i8; 96];
                if get_name(device, buf.as_mut_ptr(), buf.len() as u32) == 0 {
                    name = CStr::from_ptr(buf.as_ptr()).to_string_lossy().to_string();
                }
            }
            let get_mem: NvmlGetMemFn = std::mem::transmute(mem_p);
            let mut mem = NvmlMemory {
                total: 0,
                free: 0,
                used: 0,
            };
            let mem_total = if get_mem(device, &mut mem) == 0 { mem.total } else { 0 };
            Some(GpuSampler {
                module,
                device,
                shutdown,
                get_util: std::mem::transmute(util_p),
                get_mem,
                get_temp: std::mem::transmute(temp_p),
                name,
                mem_total,
            })
        }
    }

    fn sample(&self) -> Option<GpuInfo> {
        unsafe {
            let mut util = NvmlUtilization { gpu: 0, memory: 0 };
            if (self.get_util)(self.device, &mut util) != 0 {
                return None;
            }
            let mut mem = NvmlMemory {
                total: self.mem_total,
                free: 0,
                used: 0,
            };
            let _ = (self.get_mem)(self.device, &mut mem);
            let mut temp: u32 = 0;
            let _ = (self.get_temp)(self.device, 0, &mut temp);
            Some(GpuInfo {
                name: self.name.clone(),
                util_pct: (util.gpu as f32).clamp(0.0, 100.0),
                mem_used_bytes: mem.used,
                mem_total_bytes: if mem.total > 0 { mem.total } else { self.mem_total },
                temp_c: temp,
            })
        }
    }
}

impl Drop for GpuSampler {
    fn drop(&mut self) {
        unsafe {
            (self.shutdown)();
            FreeLibrary(self.module);
        }
    }
}

// ======================== 远程控制软件 / 虚拟显示器检测 ========================

/// 进程名（小写）到友好名称的映射
const REMOTE_TOOLS: &[(&str, &str)] = &[
    ("gameviewerserver.exe", "GameViewer 远程"),
    ("gameviewerservice.exe", "GameViewer 远程"),
    ("gameviewerhealthd.exe", "GameViewer 远程"),
    ("rustdesk.exe", "RustDesk"),
    ("p2vncs.exe", "P2VNC"),
    ("sunloginclient.exe", "向日葵远程"),
    ("sunloginservice.exe", "向日葵远程"),
    ("todesk.exe", "ToDesk"),
    ("todesk_service.exe", "ToDesk"),
    ("teamviewer.exe", "TeamViewer"),
    ("teamviewer_service.exe", "TeamViewer"),
    ("anydesk.exe", "AnyDesk"),
    ("vncserver.exe", "VNC"),
    ("winvnc4.exe", "VNC"),
    ("tvnserver.exe", "TightVNC"),
    ("parsec.exe", "Parsec"),
    ("parsecd.exe", "Parsec"),
];

/// 从进程名列表里识别正在运行的远程控制软件（去重，保持顺序）
pub fn match_remote_tools(process_names: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in process_names {
        let lower = raw.to_ascii_lowercase();
        if let Some((_, label)) = REMOTE_TOOLS.iter().find(|(n, _)| *n == lower) {
            if !out.iter().any(|x| x == label) {
                out.push((*label).to_string());
            }
        }
    }
    out
}

fn is_virtual_display_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "virtual",
        "idd",
        "oray",
        "gameviewer",
        "usb mobile",
        "parsec",
        "spacedesk",
        "indirect",
        "mirror",
        "remote",
        "dummy",
        "rdpdd",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

/// 枚举当前处于活动状态的虚拟显示适配器名称（去重）
pub fn detect_virtual_displays() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    unsafe {
        for idx in 0..64u32 {
            let mut dd: DisplayDeviceW = std::mem::zeroed();
            dd.cb = std::mem::size_of::<DisplayDeviceW>() as u32;
            if EnumDisplayDevicesW(std::ptr::null(), idx, &mut dd, 0) == 0 {
                break;
            }
            let end = dd
                .device_string
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(dd.device_string.len());
            let name = String::from_utf16_lossy(&dd.device_string[..end]);
            if name.is_empty() || !is_virtual_display_name(&name) {
                continue;
            }
            if !out.iter().any(|x| x == &name) {
                out.push(name);
            }
        }
    }
    out
}

// ======================== 采样器 ========================

#[derive(Clone, Debug, Default)]
pub struct Metrics {
    pub running: bool,
    /// 剪映进程组进程数（含 JianyingPro.exe 与 JianyingProTray.exe）
    pub proc_count: usize,
    /// 主进程 PID
    pub pid: Option<u32>,
    /// 进程组合计 CPU 占用率（占整机逻辑处理器百分比）
    pub cpu_pct: f32,
    /// 进程组合计工作集（字节）
    pub mem_bytes: u64,
    /// 主进程工作集（字节）
    pub main_mem_bytes: u64,
    /// 进程组合计工作集占物理内存百分比（0–100）
    pub mem_pct: f32,
    pub hung: bool,
    /// 连续采样中 CPU 偏高的次数
    pub high_cpu_streak: u32,
    pub total_mem_bytes: u64,
    pub gpu: Option<GpuInfo>,
    /// 检测到的远程控制软件名称
    pub remote_tools: Vec<String>,
    /// 检测到的活动虚拟显示适配器名称
    pub virtual_displays: Vec<String>,
}

/// 有状态的采样器：按 PID 保存上一次 CPU 时间，汇总整个剪映进程组
pub struct Sampler {
    last_cpu: HashMap<u32, u64>,
    last_tick: u64,
    high_streak: u32,
    gpu: Option<GpuSampler>,
}

impl Sampler {
    pub fn new() -> Self {
        Sampler {
            last_cpu: HashMap::new(),
            last_tick: 0,
            high_streak: 0,
            gpu: GpuSampler::new(),
        }
    }

    fn reset(&mut self) {
        self.last_cpu.clear();
        self.last_tick = 0;
        self.high_streak = 0;
    }

    pub fn sample(&mut self) -> Metrics {
        let mut m = Metrics::default();
        m.total_mem_bytes = total_phys_bytes();
        m.gpu = self.gpu.as_ref().and_then(|g| g.sample());
        m.remote_tools = match_remote_tools(&crate::list_process_names());
        m.virtual_displays = detect_virtual_displays();

        let procs = crate::is_jianying_running();
        if procs.is_empty() {
            self.reset();
            return m;
        }
        m.running = true;
        m.proc_count = procs.len();

        let mut current: HashMap<u32, u64> = HashMap::new();
        let mut total_mem: u64 = 0;
        let mut main: Option<(bool, u64, u32)> = None; // (is_main, mem, pid)
        let mut hung = false;
        for p in &procs {
            let pid = match p.pid.parse::<u32>() {
                Ok(v) => v,
                Err(_) => continue,
            };
            let (cpu, mem) = match process_usage(pid) {
                Some(v) => v,
                None => continue,
            };
            total_mem = total_mem.saturating_add(mem);
            current.insert(pid, cpu);
            if process_hung(pid) {
                hung = true;
            }
            let is_main = p.name.eq_ignore_ascii_case("JianyingPro.exe");
            let better = match &main {
                None => true,
                Some((b_main, b_mem, _)) => (is_main, mem) > (*b_main, *b_mem),
            };
            if better {
                main = Some((is_main, mem, pid));
            }
        }

        let now_tick = unsafe { GetTickCount64() };
        if self.last_tick != 0 {
            let dt = now_tick.saturating_sub(self.last_tick) as f64 / 1000.0;
            if (0.3..30.0).contains(&dt) {
                let mut delta_cpu: u64 = 0;
                for (pid, cpu) in &current {
                    if let Some(prev) = self.last_cpu.get(pid) {
                        if *cpu >= *prev {
                            delta_cpu = delta_cpu.saturating_add(*cpu - *prev);
                        }
                    }
                }
                let ncpu = processor_count().max(1) as f64;
                // GetProcessTimes 单位为 100ns，即 10_000_000 / 秒
                let pct = delta_cpu as f64 / 10_000_000.0 / dt / ncpu * 100.0;
                m.cpu_pct = pct.clamp(0.0, 100.0) as f32;
            }
        }
        if m.cpu_pct >= 80.0 {
            self.high_streak = (self.high_streak + 1).min(1000);
        } else {
            self.high_streak = 0;
        }
        self.last_cpu = current;
        self.last_tick = now_tick;
        m.high_cpu_streak = self.high_streak;

        if let Some((_, main_mem, pid)) = main {
            m.pid = Some(pid);
            m.main_mem_bytes = main_mem;
        }
        m.mem_bytes = total_mem;
        m.mem_pct = if m.total_mem_bytes > 0 {
            (total_mem as f64 / m.total_mem_bytes as f64 * 100.0) as f32
        } else {
            0.0
        };
        m.hung = hung;
        m
    }
}

// ======================== 建议规则 ========================

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    /// 状态良好
    Good,
    /// 说明性信息
    Info,
    /// 可操作的优化建议
    Recommend,
    /// 检测到卡顿风险
    Warn,
}

#[derive(Clone, Debug)]
pub struct Advice {
    pub level: Level,
    pub text: String,
}

impl Advice {
    fn new(level: Level, text: impl Into<String>) -> Self {
        Advice {
            level,
            text: text.into(),
        }
    }
    /// 是否需要用户采取行动（用于计数与托盘气泡提醒）
    pub fn actionable(&self) -> bool {
        matches!(self.level, Level::Recommend | Level::Warn)
    }
}

/// 根据实时指标 + 待优化项数量 + 缓存盘空间生成建议列表（按严重程度排序）
pub fn build_advice(m: &Metrics, pending_items: usize, disk: Option<&DiskInfo>) -> Vec<Advice> {
    let mut out = Vec::new();
    if !m.running {
        out.push(Advice::new(
            Level::Info,
            "剪映未运行。启动后会每 2 秒分析 CPU、内存、GPU 与窗口响应，出现卡顿风险时自动给出优化建议。",
        ));
        return out;
    }

    if m.hung {
        out.push(Advice::new(
            Level::Warn,
            "剪映主窗口无响应，可能正在处理复杂合成，或已经卡死。建议先等待约 10 秒；仍无响应可在任务管理器中结束 JianyingPro.exe 后重新打开（未保存的编辑可能丢失）。",
        ));
    }

    if m.mem_pct >= 70.0 {
        out.push(Advice::new(
            Level::Warn,
            format!(
                "剪映进程组内存占用 {:.1} GB，已达物理内存的 {:.0}%。建议立即保存工程并重启剪映释放内存，同时关闭浏览器等占用内存较多的程序。",
                m.mem_bytes as f64 / crate::BYTES_PER_GB as f64,
                m.mem_pct
            ),
        ));
    }

    if m.high_cpu_streak >= 2 || m.cpu_pct >= 85.0 {
        out.push(Advice::new(
            Level::Warn,
            format!(
                "剪映进程组 CPU 占用持续偏高（{:.0}%），预览与拖动时间线容易掉帧。建议把预览分辨率调为 1/2 或开启代理剪辑，并关闭其他占用 CPU/显卡的程序。",
                m.cpu_pct
            ),
        ));
    } else if m.cpu_pct >= 60.0 {
        out.push(Advice::new(
            Level::Recommend,
            format!(
                "剪映进程组 CPU 占用达到 {:.0}%，正在持续观察。若感到预览卡顿，可把预览分辨率调为 1/2 或开启代理剪辑。",
                m.cpu_pct
            ),
        ));
    }

    if let Some(g) = &m.gpu {
        if g.util_pct >= 95.0 || g.temp_c >= 88 {
            out.push(Advice::new(
                Level::Warn,
                format!(
                    "GPU 负载过高（占用 {:.0}%，温度 {}°C）。本机预览和导出都会明显变慢，建议关闭其他占用显卡的程序，并检查机箱散热与显卡风扇。",
                    g.util_pct, g.temp_c
                ),
            ));
        } else if g.util_pct >= 80.0 || g.temp_c >= 82 {
            out.push(Advice::new(
                Level::Recommend,
                format!(
                    "GPU 占用 {:.0}%、温度 {}°C，已接近高负载。若本机画面开始掉帧，可降低预览分辨率，并留意是否有远程串流或虚拟显示器在同时占用显卡。",
                    g.util_pct, g.temp_c
                ),
            ));
        }
    }

    if !m.remote_tools.is_empty() || !m.virtual_displays.is_empty() {
        let mut parts: Vec<String> = Vec::new();
        if !m.remote_tools.is_empty() {
            parts.push(format!("远程控制软件：{}", m.remote_tools.join("、")));
        }
        if !m.virtual_displays.is_empty() {
            parts.push(format!(
                "{} 个虚拟显示器（{}）",
                m.virtual_displays.len(),
                m.virtual_displays.join("、")
            ));
        }
        out.push(Advice::new(
            Level::Recommend,
            format!(
                "检测到{}。它们会持续占用 GPU 与显示输出，可能导致本机屏幕掉帧、而远程画面看起来正常。如果当前无人远程连接，建议退出这些软件，并在显示设置中停用不用的虚拟显示器。",
                parts.join("；")
            ),
        ));
    }

    if pending_items > 0 {
        out.push(Advice::new(
            Level::Recommend,
            format!(
                "检测到 {} 项配置尚未优化。开启自动转封装、自动预渲染与硬件编解码/渲染，并按磁盘空间设置预渲染缓存上限，通常可以明显改善预览卡顿。",
                pending_items
            ),
        ));
    }

    if let Some(d) = disk {
        let ratio = if d.total_bytes > 0 {
            d.free_bytes as f64 / d.total_bytes as f64
        } else {
            0.0
        };
        if d.free_gb < 10 || ratio < 0.10 {
            out.push(Advice::new(
                Level::Recommend,
                format!(
                    "预渲染缓存所在磁盘 {} 仅剩余 {} GB（{:.0}%）。建议清理预渲染缓存，或在剪映设置中把缓存目录迁移到空间更大的磁盘。",
                    d.volume,
                    d.free_gb,
                    ratio * 100.0
                ),
            ));
        }
    }

    if out.is_empty() {
        let gpu_text = match &m.gpu {
            Some(g) => format!("，GPU {:.0}% / {}°C", g.util_pct, g.temp_c),
            None => String::new(),
        };
        out.push(Advice::new(
            Level::Good,
            format!(
                "剪映运行状态良好：进程组 CPU {:.0}%，内存 {:.1} GB{}，窗口响应正常，{} 项配置优化均已生效。",
                m.cpu_pct,
                m.mem_bytes as f64 / crate::BYTES_PER_GB as f64,
                gpu_text,
                crate::OPTIMIZATION_ITEMS.len()
            ),
        ));
    }
    out
}

// ======================== 历史曲线 ========================

/// 一次采样的精简记录（用于历史曲线、CSV 与卡顿报告）
#[derive(Clone, Copy, Debug, Default)]
pub struct Sample {
    /// Unix 秒
    pub t: u64,
    pub cpu_pct: f32,
    pub mem_bytes: u64,
    pub gpu_util: Option<f32>,
    pub gpu_temp: Option<u32>,
    pub running: bool,
}

impl Sample {
    pub fn from_metrics(m: &Metrics, t: u64) -> Sample {
        Sample {
            t,
            cpu_pct: m.cpu_pct,
            mem_bytes: m.mem_bytes,
            gpu_util: m.gpu.as_ref().map(|g| g.util_pct),
            gpu_temp: m.gpu.as_ref().map(|g| g.temp_c),
            running: m.running,
        }
    }
}

#[derive(Clone, Debug)]
pub struct HistoryEvent {
    pub t: u64,
    pub label: String,
}

#[derive(Clone, Debug, Default)]
pub struct HistoryStats {
    pub samples: usize,
    pub running_samples: usize,
    pub cpu_avg: f32,
    pub cpu_max: f32,
    pub mem_avg_gb: f32,
    pub mem_max_gb: f32,
    pub gpu_avg: Option<f32>,
    pub gpu_max: Option<f32>,
    pub gpu_temp_max: Option<u32>,
    pub span_secs: u64,
}

impl HistoryStats {
    pub fn from_samples(samples: &[Sample]) -> HistoryStats {
        let mut st = HistoryStats::default();
        let mut run: Vec<&Sample> = samples.iter().filter(|s| s.running).collect();
        st.samples = samples.len();
        st.running_samples = run.len();
        if run.is_empty() {
            return st;
        }
        run.sort_by_key(|s| s.t);
        let first = run.first().unwrap().t;
        let last = run.last().unwrap().t;
        st.span_secs = last.saturating_sub(first);
        let n = run.len() as f32;
        let mut cpu_sum = 0.0f32;
        let mut mem_sum = 0.0f32;
        let mut gpu_sum = 0.0f32;
        let mut gpu_n = 0.0f32;
        for s in &run {
            cpu_sum += s.cpu_pct;
            let gb = s.mem_bytes as f32 / crate::BYTES_PER_GB as f32;
            mem_sum += gb;
            st.cpu_max = st.cpu_max.max(s.cpu_pct);
            st.mem_max_gb = st.mem_max_gb.max(gb);
            if let Some(g) = s.gpu_util {
                gpu_sum += g;
                gpu_n += 1.0;
                st.gpu_max = Some(st.gpu_max.map_or(g, |v| v.max(g)));
            }
            if let Some(t) = s.gpu_temp {
                st.gpu_temp_max = Some(st.gpu_temp_max.map_or(t, |v| v.max(t)));
            }
        }
        st.cpu_avg = cpu_sum / n;
        st.mem_avg_gb = mem_sum / n;
        if gpu_n > 0.0 {
            st.gpu_avg = Some(gpu_sum / gpu_n);
        }
        st
    }
}

/// 环形历史缓冲（内存中保留最近 `cap` 个运行样本，并记录优化/回滚等事件）
pub struct History {
    samples: VecDeque<Sample>,
    events: Vec<HistoryEvent>,
    cap: usize,
}

const EVENT_KEEP_SECS: u64 = 3600;

impl History {
    pub fn new(cap: usize) -> History {
        History {
            samples: VecDeque::with_capacity(cap.min(4096)),
            events: Vec::new(),
            cap: cap.max(2),
        }
    }

    pub fn from_samples(samples: Vec<Sample>, cap: usize) -> History {
        let mut h = History::new(cap);
        let start = samples.len().saturating_sub(h.cap);
        for s in &samples[start..] {
            h.samples.push_back(*s);
        }
        h
    }

    pub fn push(&mut self, s: Sample) {
        if self.samples.len() >= self.cap {
            self.samples.pop_front();
        }
        self.samples.push_back(s);
        let cutoff = s.t.saturating_sub(EVENT_KEEP_SECS);
        self.events.retain(|e| e.t >= cutoff);
    }

    pub fn mark(&mut self, t: u64, label: &str) {
        self.events.push(HistoryEvent {
            t,
            label: label.to_string(),
        });
    }

    pub fn samples(&self) -> &VecDeque<Sample> {
        &self.samples
    }

    pub fn stats(&self) -> HistoryStats {
        let v: Vec<Sample> = self.samples.iter().copied().collect();
        HistoryStats::from_samples(&v)
    }

    /// 返回事件在样本序列中的下标（用于在曲线上画竖线）
    pub fn event_positions(&self) -> Vec<(usize, String)> {
        let mut out = Vec::new();
        if self.samples.is_empty() {
            return out;
        }
        for e in &self.events {
            if e.t < self.samples.front().unwrap().t || e.t > self.samples.back().unwrap().t {
                continue;
            }
            let pos = self
                .samples
                .iter()
                .position(|s| s.t >= e.t)
                .unwrap_or(self.samples.len() - 1);
            out.push((pos, e.label.clone()));
        }
        out
    }
}

fn sample_to_csv(s: &Sample) -> String {
    format!(
        "{},{:.2},{},{},{},{}\n",
        s.t,
        s.cpu_pct,
        s.mem_bytes / (1024 * 1024),
        s.gpu_util
            .map(|v| format!("{:.1}", v))
            .unwrap_or_else(|| "-1".to_string()),
        s.gpu_temp
            .map(|v| v.to_string())
            .unwrap_or_else(|| "-1".to_string()),
        if s.running { 1 } else { 0 }
    )
}

fn parse_csv_line(line: &str) -> Option<Sample> {
    let parts: Vec<&str> = line.trim().split(',').collect();
    if parts.len() < 6 {
        return None;
    }
    let t: u64 = parts[0].parse().ok()?;
    let cpu_pct: f32 = parts[1].parse().ok()?;
    let mem_mb: u64 = parts[2].parse().ok()?;
    let gpu: f32 = parts[3].parse().ok()?;
    let temp: i32 = parts[4].parse().ok()?;
    let running = parts[5].trim() == "1";
    Some(Sample {
        t,
        cpu_pct,
        mem_bytes: mem_mb * 1024 * 1024,
        gpu_util: if gpu >= 0.0 { Some(gpu) } else { None },
        gpu_temp: if temp >= 0 { Some(temp as u32) } else { None },
        running,
    })
}

/// 从 CSV 文件读取历史（仅保留最后 `cap` 条有效记录）
pub fn load_history(path: &Path, cap: usize) -> Vec<Sample> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(_) => return Vec::new(),
    };
    let mut all: Vec<Sample> = text.lines().filter_map(parse_csv_line).collect();
    if all.len() > cap {
        all.drain(..all.len() - cap);
    }
    all
}

/// 追加一条历史记录到 CSV（失败时静默忽略，不影响监视）
pub fn append_history(path: &Path, s: &Sample) {
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(sample_to_csv(s).as_bytes());
    }
}

/// 历史文件过大时压缩为最近 `cap` 条，避免无限增长
pub fn compact_history(path: &Path, cap: usize) {
    if let Ok(meta) = fs::metadata(path) {
        if meta.len() > 256 * 1024 {
            let keep = load_history(path, cap);
            let mut out = String::new();
            for s in &keep {
                out.push_str(&sample_to_csv(s));
            }
            let _ = fs::write(path, out);
        }
    }
}

// ======================== 卡顿现场报告 ========================

/// 生成 30 秒卡顿现场报告文本（纯函数，便于测试）
pub fn build_report(
    samples: &[Sample],
    last: &Metrics,
    pending_items: usize,
    disk: Option<&DiskInfo>,
) -> String {
    let stats = HistoryStats::from_samples(samples);
    let mut out = String::new();
    let _ = writeln!(out, "RallyTune 卡顿现场报告");
    let _ = writeln!(out, "生成时间：{}", crate::timestamp_readable());
    let _ = writeln!(out, "程序版本：v{}", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(out);
    let _ = writeln!(out, "一、系统与运行环境");
    let _ = writeln!(out, "- 逻辑处理器：{} 线程", processor_count());
    let total_gb = last.total_mem_bytes as f64 / crate::BYTES_PER_GB as f64;
    let _ = writeln!(out, "- 物理内存：{:.1} GB", total_gb);
    if let Some(g) = &last.gpu {
        let _ = writeln!(
            out,
            "- 显卡：{}（显存 {:.1} / {:.1} GB）",
            if g.name.is_empty() { "NVIDIA GPU" } else { &g.name },
            g.mem_used_bytes as f64 / crate::BYTES_PER_GB as f64,
            g.mem_total_bytes as f64 / crate::BYTES_PER_GB as f64
        );
    } else {
        let _ = writeln!(out, "- 显卡：未检测到 NVIDIA GPU（NVML 不可用）");
    }
    let _ = writeln!(
        out,
        "- 远程控制软件：{}",
        if last.remote_tools.is_empty() {
            "未检测到".to_string()
        } else {
            last.remote_tools.join("、")
        }
    );
    let _ = writeln!(
        out,
        "- 虚拟显示器：{}",
        if last.virtual_displays.is_empty() {
            "未检测到".to_string()
        } else {
            format!(
                "{} 个（{}）",
                last.virtual_displays.len(),
                last.virtual_displays.join("、")
            )
        }
    );
    let _ = writeln!(out, "- 剪映进程数：{}", last.proc_count);
    let _ = writeln!(
        out,
        "- 主进程工作集：{:.2} GB；进程组合计：{:.2} GB",
        last.main_mem_bytes as f64 / crate::BYTES_PER_GB as f64,
        last.mem_bytes as f64 / crate::BYTES_PER_GB as f64
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "二、采样统计（{} 秒，每 1 秒一次）", stats.span_secs.max(1));
    let _ = writeln!(
        out,
        "- CPU：平均 {:.1}% / 峰值 {:.1}%（进程组合计，占整机）",
        stats.cpu_avg, stats.cpu_max
    );
    let _ = writeln!(
        out,
        "- 内存：平均 {:.2} GB / 峰值 {:.2} GB（进程组合计）",
        stats.mem_avg_gb, stats.mem_max_gb
    );
    match (stats.gpu_avg, stats.gpu_max) {
        (Some(avg), Some(max)) => {
            let _ = writeln!(
                out,
                "- GPU：平均 {:.0}% / 峰值 {:.0}%；温度峰值 {}°C",
                avg,
                max,
                stats
                    .gpu_temp_max
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "未知".to_string())
            );
        }
        _ => {
            let _ = writeln!(out, "- GPU：未采集到数据（NVML 不可用）");
        }
    }
    let _ = writeln!(
        out,
        "- 剪映未运行采样：{} 次",
        stats.samples.saturating_sub(stats.running_samples)
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "三、逐秒采样");
    let _ = writeln!(out, "  时间    CPU%    内存GB   GPU%   温度   状态");
    let base_t = samples.first().map(|s| s.t).unwrap_or(0);
    for s in samples {
        let _ = writeln!(
            out,
            "  +{:<4}s {:>6.1}  {:>7.2}  {:>5}  {:>4}   {}",
            s.t.saturating_sub(base_t),
            s.cpu_pct,
            s.mem_bytes as f64 / crate::BYTES_PER_GB as f64,
            s.gpu_util
                .map(|v| format!("{:.0}", v))
                .unwrap_or_else(|| "-".to_string()),
            s.gpu_temp
                .map(|v| format!("{}°C", v))
                .unwrap_or_else(|| "-".to_string()),
            if s.running { "运行中" } else { "未运行" }
        );
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "四、优化建议");
    let advice = build_advice(last, pending_items, disk);
    for a in &advice {
        let tag = match a.level {
            Level::Good => "良好",
            Level::Info => "提示",
            Level::Recommend => "建议",
            Level::Warn => "警告",
        };
        let _ = writeln!(out, "[{}] {}", tag, a.text);
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "五、配置状态");
    let _ = writeln!(
        out,
        "- 尚未优化的配置项：{} / {}",
        pending_items,
        crate::OPTIMIZATION_ITEMS.len()
    );
    if let Some(d) = disk {
        let _ = writeln!(
            out,
            "- 预渲染缓存磁盘 {}：剩余 {} GB / 共 {} GB（来源 {}）",
            d.volume, d.free_gb, d.total_gb, d.source
        );
    }
    out
}

/// 报告弹窗里显示的简短摘要
pub fn report_summary(samples: &[Sample], last: &Metrics) -> String {
    let st = HistoryStats::from_samples(samples);
    let mut s = format!(
        "采样 {} 秒（{} 个样本）\nCPU：平均 {:.1}% / 峰值 {:.1}%\n内存：平均 {:.2} GB / 峰值 {:.2} GB\n",
        st.span_secs.max(1),
        st.running_samples,
        st.cpu_avg,
        st.cpu_max,
        st.mem_avg_gb,
        st.mem_max_gb
    );
    if let Some(g) = &last.gpu {
        s.push_str(&format!(
            "GPU：平均 {:.0}% / 峰值 {:.0}%{}，温度峰值 {}°C\n",
            st.gpu_avg.unwrap_or(0.0),
            st.gpu_max.unwrap_or(0.0),
            if g.name.is_empty() {
                String::new()
            } else {
                format!("（{}）", g.name)
            },
            st.gpu_temp_max
                .map(|v| v.to_string())
                .unwrap_or_else(|| "未知".to_string())
        ));
    }
    if !last.remote_tools.is_empty() || !last.virtual_displays.is_empty() {
        s.push_str("注意：检测到远程控制软件或虚拟显示器，详见报告。\n");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Metrics {
        Metrics {
            running: true,
            proc_count: 2,
            pid: Some(1234),
            cpu_pct: 10.0,
            mem_bytes: 2 * crate::BYTES_PER_GB,
            main_mem_bytes: crate::BYTES_PER_GB,
            mem_pct: 25.0,
            hung: false,
            high_cpu_streak: 0,
            total_mem_bytes: 8 * crate::BYTES_PER_GB,
            gpu: None,
            remote_tools: Vec::new(),
            virtual_displays: Vec::new(),
        }
    }

    fn disk(free_gb: u64, total_gb: u64) -> DiskInfo {
        DiskInfo {
            volume: "C:".to_string(),
            root: "C:\\".to_string(),
            free_gb,
            total_gb,
            free_bytes: free_gb * crate::BYTES_PER_GB,
            total_bytes: total_gb * crate::BYTES_PER_GB,
            source: "测试".to_string(),
        }
    }

    #[test]
    fn test_not_running_is_info() {
        let m = Metrics::default();
        let a = build_advice(&m, 3, None);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].level, Level::Info);
        assert!(!a[0].actionable());
    }

    #[test]
    fn test_all_good() {
        let a = build_advice(&base(), 0, Some(&disk(80, 200)));
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].level, Level::Good);
        assert!(a[0].text.contains("运行状态良好"));
        assert!(!a[0].actionable());
    }

    #[test]
    fn test_hung_memory_cpu_and_pending_ordering() {
        let mut m = base();
        m.hung = true;
        m.mem_pct = 82.0;
        m.mem_bytes = 13 * crate::BYTES_PER_GB;
        m.cpu_pct = 91.0;
        m.high_cpu_streak = 2;
        let a = build_advice(&m, 4, Some(&disk(80, 200)));
        let levels: Vec<Level> = a.iter().map(|x| x.level).collect();
        assert_eq!(levels[0], Level::Warn);
        assert!(a[0].text.contains("无响应"));
        assert!(a[1].text.contains("内存"));
        assert!(a[2].text.contains("CPU"));
        assert!(a[3].text.contains("4 项配置"));
        assert!(a.iter().all(|x| x.actionable()));
    }

    #[test]
    fn test_short_cpu_spike_is_recommend_not_warn() {
        let mut m = base();
        m.cpu_pct = 65.0;
        m.high_cpu_streak = 0;
        let a = build_advice(&m, 0, Some(&disk(80, 200)));
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].level, Level::Recommend);
    }

    #[test]
    fn test_low_disk_space_advice() {
        let a = build_advice(&base(), 0, Some(&disk(5, 200)));
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].level, Level::Recommend);
        assert!(a[0].text.contains("仅剩余 5 GB"));
        // 剩余空间尚可（10 GB）但占比不足 10% 也会提示
        let a2 = build_advice(&base(), 0, Some(&disk(10, 150)));
        assert!(a2.iter().any(|x| x.text.contains("预渲染缓存所在磁盘")));
        let a3 = build_advice(&base(), 0, Some(&disk(15, 100)));
        assert!(a3.iter().all(|x| !x.text.contains("预渲染缓存所在磁盘")));
    }

    #[test]
    fn test_gpu_and_remote_advice() {
        let mut m = base();
        m.gpu = Some(GpuInfo {
            name: "RTX 3090".to_string(),
            util_pct: 96.0,
            mem_used_bytes: 4 * crate::BYTES_PER_GB,
            mem_total_bytes: 24 * crate::BYTES_PER_GB,
            temp_c: 77,
        });
        let a = build_advice(&m, 0, Some(&disk(80, 200)));
        assert!(a
            .iter()
            .any(|x| x.level == Level::Warn && x.text.contains("GPU 负载过高")));

        let mut m2 = base();
        m2.gpu = Some(GpuInfo {
            name: "RTX 3090".to_string(),
            util_pct: 12.0,
            mem_used_bytes: crate::BYTES_PER_GB,
            mem_total_bytes: 24 * crate::BYTES_PER_GB,
            temp_c: 70,
        });
        m2.remote_tools = vec!["RustDesk".to_string()];
        m2.virtual_displays = vec!["GameViewer Virtual Display Adapter".to_string()];
        let a2 = build_advice(&m2, 0, Some(&disk(80, 200)));
        let remote = a2
            .iter()
            .find(|x| x.text.contains("远程控制软件"))
            .expect("应给出远程/虚拟显示器建议");
        assert_eq!(remote.level, Level::Recommend);
        assert!(remote.text.contains("RustDesk"));
        assert!(remote.text.contains("虚拟显示器"));
    }

    #[test]
    fn test_match_remote_tools_dedup() {
        let names: Vec<String> = [
            "GameViewerServer.exe",
            "GameViewerService.exe",
            "rustdesk.exe",
            "explorer.exe",
            "p2vncs.exe",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let found = match_remote_tools(&names);
        assert_eq!(found, vec!["GameViewer 远程", "RustDesk", "P2VNC"]);
        assert!(match_remote_tools(&["notepad.exe".to_string()]).is_empty());
    }

    #[test]
    fn test_virtual_display_names() {
        assert!(is_virtual_display_name("GameViewer Virtual Display Adapter"));
        assert!(is_virtual_display_name("OrayIddDriver Device"));
        assert!(is_virtual_display_name("USB Mobile Monitor Virtual Display"));
        assert!(!is_virtual_display_name("NVIDIA GeForce RTX 3090"));
        assert!(!is_virtual_display_name("Generic PnP Monitor"));
    }

    #[test]
    fn test_history_push_stats_and_events() {
        let mut h = History::new(4);
        for i in 0..6u64 {
            h.push(Sample {
                t: 1000 + i * 2,
                cpu_pct: (i as f32) * 10.0,
                mem_bytes: (i + 1) * crate::BYTES_PER_GB,
                gpu_util: Some(20.0 + i as f32),
                gpu_temp: Some(60 + i as u32),
                running: true,
            });
        }
        assert_eq!(h.samples().len(), 4);
        assert_eq!(h.samples().front().unwrap().t, 1004);
        let st = h.stats();
        assert_eq!(st.running_samples, 4);
        assert_eq!(st.cpu_max, 50.0);
        assert!((st.cpu_avg - 35.0).abs() < 0.01);
        assert_eq!(st.mem_max_gb, 6.0);
        assert_eq!(st.gpu_max, Some(25.0));
        assert_eq!(st.gpu_temp_max, Some(65));
        h.mark(1006, "应用优化");
        h.mark(2000, "过期事件");
        let pos = h.event_positions();
        assert_eq!(pos.len(), 1);
        assert_eq!(pos[0].0, 1);
        assert_eq!(pos[0].1, "应用优化");
    }

    #[test]
    fn test_history_csv_roundtrip() {
        let s = Sample {
            t: 1700000000,
            cpu_pct: 12.34,
            mem_bytes: 3 * crate::BYTES_PER_GB,
            gpu_util: Some(16.5),
            gpu_temp: Some(71),
            running: true,
        };
        let line = sample_to_csv(&s);
        let back = parse_csv_line(&line).expect("应能解析");
        assert_eq!(back.t, s.t);
        assert!((back.cpu_pct - 12.34).abs() < 0.01);
        assert_eq!(back.mem_bytes, 3 * crate::BYTES_PER_GB);
        assert_eq!(back.gpu_util, Some(16.5));
        assert_eq!(back.gpu_temp, Some(71));
        assert!(back.running);
        let no_gpu = Sample {
            gpu_util: None,
            gpu_temp: None,
            running: false,
            ..s
        };
        let back2 = parse_csv_line(&sample_to_csv(&no_gpu)).unwrap();
        assert_eq!(back2.gpu_util, None);
        assert_eq!(back2.gpu_temp, None);
        assert!(!back2.running);
        assert!(parse_csv_line("bad line").is_none());
    }

    #[test]
    fn test_build_report_contains_key_sections() {
        let mut samples = Vec::new();
        for i in 0..3u64 {
            samples.push(Sample {
                t: 1000 + i,
                cpu_pct: 30.0 + i as f32,
                mem_bytes: 4 * crate::BYTES_PER_GB,
                gpu_util: Some(15.0),
                gpu_temp: Some(70),
                running: true,
            });
        }
        let mut m = base();
        m.gpu = Some(GpuInfo {
            name: "RTX 3090".to_string(),
            util_pct: 15.0,
            mem_used_bytes: 5 * crate::BYTES_PER_GB,
            mem_total_bytes: 24 * crate::BYTES_PER_GB,
            temp_c: 70,
        });
        m.remote_tools = vec!["RustDesk".to_string()];
        m.virtual_displays = vec!["OrayIddDriver Device".to_string()];
        let report = build_report(&samples, &m, 2, Some(&disk(80, 200)));
        assert!(report.contains("RallyTune 卡顿现场报告"));
        assert!(report.contains("远程控制软件：RustDesk"));
        assert!(report.contains("OrayIddDriver Device"));
        assert!(report.contains("峰值 32.0%"));
        assert!(report.contains("四、优化建议"));
        assert!(report.contains("尚未优化的配置项：2"));
        let summary = report_summary(&samples, &m);
        assert!(summary.contains("采样 2 秒"));
        assert!(summary.contains("远程控制软件或虚拟显示器"));
    }
}
