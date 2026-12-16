//! 支持范围注册表：描述已支持的剪辑软件与后续规划。
//! 目前仅剪映专业版具备完整的优化 / 监视 / 备份回滚实现，其余为规划项（不提供虚假功能）。

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Support {
    /// 已支持：配置优化 + 后台监视 + 备份回滚
    Ready,
    /// 规划中：尚未实现，仅列入路线图
    Planned,
}

pub struct TargetInfo {
    /// 软件名称
    pub name: &'static str,
    /// 用于监视的主进程名（规划项也预先登记，便于后续接入）
    #[allow(dead_code)]
    pub process: &'static str,
    pub status: Support,
    /// 平台
    pub platform: &'static str,
    /// 当前能力 / 规划说明
    pub note: &'static str,
}

pub const TARGETS: &[TargetInfo] = &[
    TargetInfo {
        name: "剪映专业版",
        process: "JianyingPro.exe",
        status: Support::Ready,
        platform: "Windows",
        note: "配置优化、后台监视、卡顿建议与回滚",
    },
    TargetInfo {
        name: "剪映国际版 CapCut",
        process: "CapCut.exe",
        status: Support::Planned,
        platform: "Windows / macOS",
        note: "配置项调研与监视接入",
    },
    TargetInfo {
        name: "Adobe Premiere Pro",
        process: "Adobe Premiere Pro.exe",
        status: Support::Planned,
        platform: "Windows / macOS",
        note: "首选项调优与媒体缓存清理建议",
    },
    TargetInfo {
        name: "DaVinci Resolve",
        process: "Resolve.exe",
        status: Support::Planned,
        platform: "Windows / macOS",
        note: "缓存与显存优化建议",
    },
    TargetInfo {
        name: "After Effects",
        process: "AfterFX.exe",
        status: Support::Planned,
        platform: "Windows / macOS",
        note: "内存与磁盘缓存调优",
    },
    TargetInfo {
        name: "Final Cut Pro",
        process: "Final Cut Pro",
        status: Support::Planned,
        platform: "macOS",
        note: "随 macOS 版本一起支持",
    },
];

pub fn ready_count() -> usize {
    TARGETS.iter().filter(|t| t.status == Support::Ready).count()
}

pub fn planned_count() -> usize {
    TARGETS.iter().filter(|t| t.status == Support::Planned).count()
}

/// 生成“软件支持范围”弹窗文本
pub fn support_lines() -> Vec<(bool, String)> {
    TARGETS
        .iter()
        .map(|t| {
            let ready = t.status == Support::Ready;
            let tag = if ready { "已支持" } else { "规划中" };
            (
                ready,
                format!("{} · {}（{}）— {}", t.name, tag, t.platform, t.note),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_registry_consistency() {
        assert_eq!(ready_count(), 1);
        assert_eq!(planned_count(), TARGETS.len() - 1);
        let first = &TARGETS[0];
        assert_eq!(first.name, "剪映专业版");
        assert_eq!(first.process, "JianyingPro.exe");
        assert_eq!(first.status, Support::Ready);
        let lines = support_lines();
        assert_eq!(lines.len(), TARGETS.len());
        assert!(lines[0].0 && lines[0].1.contains("已支持"));
        assert!(lines[1..].iter().all(|(ready, text)| !*ready && text.contains("规划中")));
    }
}
