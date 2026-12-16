//! 运行状态监视：采样剪映进程的 CPU / 内存 / 窗口响应，并据此生成优化建议。
//! 采样实现只读系统信息，不修改剪映任何状态。

use crate::DiskInfo;
use std::ffi::c_void;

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
}

#[link(name = "user32")]
#[allow(non_snake_case)]
extern "system" {
    fn EnumWindows(lp_enum_func: Option<unsafe extern "system" fn(HWND, isize) -> i32>, l_param: isize) -> i32;
    fn GetWindowThreadProcessId(h_wnd: HWND, lpdw_process_id: *mut u32) -> u32;
    fn IsWindowVisible(h_wnd: HWND) -> i32;
    fn IsHungAppWindow(h_wnd: HWND) -> i32;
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

#[derive(Clone, Debug, Default)]
pub struct Metrics {
    pub running: bool,
    pub proc_count: usize,
    pub pid: Option<u32>,
    pub cpu_pct: f32,
    /// 主进程工作集（字节）
    pub mem_bytes: u64,
    /// 占物理内存百分比（0–100）
    pub mem_pct: f32,
    pub hung: bool,
    /// 连续采样中 CPU 偏高的次数
    pub high_cpu_streak: u32,
    pub total_mem_bytes: u64,
}

/// 有状态的采样器：保存上一次 CPU 时间以计算区间占用率
pub struct Sampler {
    last_pid: Option<u32>,
    last_cpu: u64,
    last_tick: u64,
    high_streak: u32,
}

impl Sampler {
    pub fn new() -> Self {
        Sampler {
            last_pid: None,
            last_cpu: 0,
            last_tick: 0,
            high_streak: 0,
        }
    }

    fn reset(&mut self) {
        self.last_pid = None;
        self.last_cpu = 0;
        self.last_tick = 0;
        self.high_streak = 0;
    }

    pub fn sample(&mut self) -> Metrics {
        let mut m = Metrics::default();
        m.total_mem_bytes = total_phys_bytes();
        let procs = crate::is_jianying_running();
        if procs.is_empty() {
            self.reset();
            return m;
        }
        m.running = true;
        m.proc_count = procs.len();

        // 选出主进程：优先 JianyingPro.exe，其次取工作集最大的那个
        let mut best: Option<(bool, u64, u32, u64)> = None; // (is_main, mem, pid, cpu)
        for p in &procs {
            let pid = match p.pid.parse::<u32>() {
                Ok(v) => v,
                Err(_) => continue,
            };
            let (cpu, mem) = match process_usage(pid) {
                Some(v) => v,
                None => continue,
            };
            let is_main = p.name.eq_ignore_ascii_case("JianyingPro.exe");
            let better = match &best {
                None => true,
                Some((b_main, b_mem, _, _)) => (is_main, mem) > (*b_main, *b_mem),
            };
            if better {
                best = Some((is_main, mem, pid, cpu));
            }
        }

        if let Some((_, mem, pid, cpu)) = best {
            let now_tick = unsafe { GetTickCount64() };
            if self.last_pid == Some(pid) {
                let dt = now_tick.saturating_sub(self.last_tick) as f64 / 1000.0;
                if (0.3..30.0).contains(&dt) && cpu >= self.last_cpu {
                    let ncpu = processor_count().max(1) as f64;
                    // GetProcessTimes 单位为 100ns，即 10_000_000 / 秒
                    let pct = (cpu - self.last_cpu) as f64 / 10_000_000.0 / dt / ncpu * 100.0;
                    m.cpu_pct = pct.clamp(0.0, 100.0 * ncpu as f64) as f32;
                }
            } else {
                self.high_streak = 0;
            }
            self.last_pid = Some(pid);
            self.last_cpu = cpu;
            self.last_tick = now_tick;
            if m.cpu_pct >= 80.0 {
                self.high_streak = (self.high_streak + 1).min(1000);
            } else {
                self.high_streak = 0;
            }
            m.pid = Some(pid);
            m.mem_bytes = mem;
            m.mem_pct = if m.total_mem_bytes > 0 {
                (mem as f64 / m.total_mem_bytes as f64 * 100.0) as f32
            } else {
                0.0
            };
            m.hung = process_hung(pid);
        }
        m.high_cpu_streak = self.high_streak;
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
            "剪映未运行。启动后会每 2 秒分析 CPU、内存与窗口响应，出现卡顿风险时自动给出优化建议。",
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
                "剪映内存占用 {:.1} GB，已达物理内存的 {:.0}%。建议立即保存工程并重启剪映释放内存，同时关闭浏览器等占用内存较多的程序。",
                m.mem_bytes as f64 / crate::BYTES_PER_GB as f64,
                m.mem_pct
            ),
        ));
    }

    if m.high_cpu_streak >= 2 || m.cpu_pct >= 85.0 {
        out.push(Advice::new(
            Level::Warn,
            format!(
                "剪映 CPU 占用持续偏高（{:.0}%），预览与拖动时间线容易掉帧。建议把预览分辨率调为 1/2 或开启代理剪辑，并关闭其他占用 CPU/显卡的程序。",
                m.cpu_pct
            ),
        ));
    } else if m.cpu_pct >= 60.0 {
        out.push(Advice::new(
            Level::Recommend,
            format!(
                "剪映 CPU 占用达到 {:.0}%，正在持续观察。若感到预览卡顿，可把预览分辨率调为 1/2 或开启代理剪辑。",
                m.cpu_pct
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
        out.push(Advice::new(
            Level::Good,
            format!(
                "剪映运行状态良好：CPU {:.0}%，内存 {:.1} GB，窗口响应正常，{} 项配置优化均已生效。",
                m.cpu_pct,
                m.mem_bytes as f64 / crate::BYTES_PER_GB as f64,
                crate::OPTIMIZATION_ITEMS.len()
            ),
        ));
    }
    out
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
            mem_pct: 25.0,
            hung: false,
            high_cpu_streak: 0,
            total_mem_bytes: 8 * crate::BYTES_PER_GB,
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
}
