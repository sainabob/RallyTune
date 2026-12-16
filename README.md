# RallyTune

<p align="center">
  <img src="assets/icon.png" width="128" alt="RallyTune 应用图标">
</p>

> 剪辑配置调优工具 —— 一键优化剪映专业版配置，自动备份、随时回滚、原生图形界面。

<p align="center">
  <img src="docs/screenshot.jpg" width="720" alt="RallyTune 主界面">
</p>

<p align="center"><sub>深色玻璃风格 · 参考剪映专业版：深色底 + 多层渐变光晕、圆角卡片、青蓝渐变主按钮</sub></p>

- **产品名称**：RallyTune
- **版本**：0.1
- **作者**：sainabob
- **版权**：Copyright © 2026 Rallywork
- **平台**：Windows 10/11 x64（macOS 版暂未实现）
- **许可证**：[MIT](LICENSE)

## 功能特性

- **原生图形界面**：无参数启动即打开窗口（纯 Win32 FFI + GDI 自绘，零第三方依赖，单文件约 600 KB）
  - 现代深色界面：程序内逐像素生成的**渐变光晕背景**（左上紫、右下青、右上品红、底部深蓝 + 抖动去色带）、磨砂玻璃卡片、1px 高光描边、圆角与柔和投影、青蓝渐变按钮与彩色外发光；标题栏通过 DWM 切换为深色
- **逐项可勾选**：每个优化项都有独立复选框，默认勾选“当前值 ≠ 目标值”的项目，可自由增删后再应用
- **动态目标值**：`prerenderCacheThreshold` 不再写死，而是按预渲染缓存所在磁盘的**实际剩余空间**计算
- **安全备份**：应用前自动把 `globalSetting` 备份到 `backups/`（带时间戳与 `.meta` 说明）
- **一键回滚**：界面内列出备份记录，二次确认后恢复并重启剪映；回滚前还会另存 `before-rollback-*.bak`
- **剪映运行检测**：通过 Toolhelp 进程快照直接检测 `JianyingPro.exe` / `JianyingProTray.exe`
  - 剪映正在运行时弹窗询问：**我已手动关闭，继续** / **由工具关闭** / **取消**
  - 选择手动关闭后进入等待态，每 500ms 自动检测，退出后自动继续
- **写入后校验**：修改后回读配置逐项比对，校验失败会给出警告并提示回滚
- **格式无损**：保留原文件的 BOM、注释、节头、空行、换行符（CRLF/LF）和键值顺序
- **运行日志**：每次优化/回滚都会在 `logs/` 生成一份记录（改动项、校验结果、备份路径、重启结果）
- **命令行模式**：带参数时以 CLI 运行，支持 `--list` / `--dry-run` / `--rollback` / `--force` 等

## 应用图标

<p>
  <img src="assets/icon.png" width="96" alt="RallyTune 图标">
</p>

图标取名 **「播放环 / Play Ring」**：深靛蓝→紫罗兰渐变的圆角瓦片为底，中央是白色圆角播放三角，外圈是一道白环，右侧约四分之一圈由青色过渡到青柠色——既是视频剪辑的“播放”，也是性能仪表盘上的“高转速区间”，对应 Rally（速度）与 Tune（调校）。

- 针对小尺寸优化过：16×16 与 20×20 仍能看清“圆环 + 播放”轮廓和绿色提速段
- 纯 PIL 脚本绘制（`tools/make_icon.py`），几何计算生成圆角与弧段，无外部素材、无第三方依赖
- 已嵌入 `RallyTune.exe` 资源（图标 ID `101`，9 个尺寸：16/20/24/32/40/48/64/128/256），用于资源管理器、任务栏、窗口标题栏；界面顶部品牌区也使用同一图标
- 仓库内文件：`assets/icon.ico`（多尺寸）、`assets/icon.png`（512px）、`assets/icon-1024.png`（1024px 母版）

重新生成或换配色/换方案：

```bash
python tools/make_icon.py preview   # 生成 4 个候选方案对比图到 tools/preview/candidates.png
python tools/make_icon.py export    # 默认导出“播放环”到 assets/icon.ico
python tools/make_icon.py export gauge_seg   # 备选：速度表盘（指针对准高性能区）
python tools/make_icon.py export bolt        # 备选：播放三角 + 闪电镂空
python tools/make_icon.py export mono        # 备选：R 字母 + 速度弧
```

导出后执行 `cargo build --release` 即可把新图标写入 exe。

## 界面说明

无参数运行 `RallyTune.exe`：

界面为深色玻璃风格，参考剪映专业版的深色底与背景渐变光晕：

<p align="center">
  <img src="docs/screenshot-modal.jpg" width="720" alt="回滚配置弹窗">
</p>

1. **顶部品牌区**：应用图标、产品名、副标题与状态胶囊（剪映未运行 / 运行中 N 个进程 / 未检测到剪映，带彩色状态点）
2. **状态卡片**：剪映程序路径及识别来源、配置文件路径、运行状态提示；右侧是预渲染缓存盘的剩余空间大字、剩余比例渐变进度条与按剩余空间动态计算的目标阈值
3. **优化项列表**：玻璃卡片内逐行展示，每行含渐变复选框、名称（可选“可选”标签）、说明、右侧配置键名与“当前 → 目标”（已达标显示绿色“已达标”），右上角可“全选 / 取消全选”
4. **操作按钮**：青蓝渐变发光的 `应用所选优化 (N)`，以及玻璃描边的 `回滚配置…`、`打开备份目录`、`查看日志`
5. **底部状态行**：彩色状态点 + 实时反馈操作结果或错误原因
6. **弹窗**：深色遮罩 + 圆角弹窗卡片（剪映运行关闭方式选择、等待退出、备份选择、回滚确认、信息提示），按钮同样为渐变 / 玻璃 / 红色警示风格

界面交互流程：

- 点击“应用所选优化”时重新检测剪映；若正在运行则弹出窗口内对话框选择关闭方式
- 回滚：点击“回滚配置…” → 选择备份（显示时间、类型、大小）→ 二次确认 → 恢复并重启剪映
- 优化与回滚在后台线程执行，完成后自动刷新状态、勾选状态和磁盘信息

## 优化项

| 配置键 | 名称 | 目标值 | 说明 |
| --- | --- | --- | --- |
| `autoRemuxEnable` | 自动转封装 | `true` | 对异常素材自动转封装，减少播放卡顿 |
| `autoPrerenderEnable` | 自动预渲染 | `true` | 自动生成预览渲染文件，提升预览流畅度 |
| `prerenderCacheThreshold` | 预渲染缓存上限 | **动态计算** | 按缓存盘剩余空间动态设置（见下） |
| `cacheDate` | 缓存自动清理周期 | `30` | 自动清理 30 天前的旧缓存 |
| `hardwareDecodeEnable` | 硬件解码 | `true` | 使用 GPU 解码 |
| `hardwareEncodeEnable` | 硬件编码 | `true` | 使用 GPU 加速导出编码 |
| `hardwareRenderEnable` | 硬件渲染 | `true` | 使用 GPU 渲染特效与合成 |
| `enableAutoUpdate` | 关闭自动更新（可选） | `false` | 避免后台下载更新占用资源 |
| `minimize_to_tray_when_app_quit` | 关闭窗口时直接退出 | `false` | 不驻留托盘，确保配置能写入磁盘 |

> 只修改白名单中的键，不触碰 `crc_check_*`、`codesign_check_*`、`qt6RenderEngine`、`qualityModel`、`ui_memory_optimize.*` 等内部或枚举未知的配置。

### `prerenderCacheThreshold` 的动态规则

缓存盘优先取配置中的 `prerenderCacheLocation`（其次 `currentCachePath`，再退回配置文件所在盘）。

```
目标值(GB) = clamp(floor(剩余空间GB × 20%), 5, 30)
再取 min(目标值, 剩余空间GB − 10)，且不小于 1
```

- 至少预留 10 GB 安全余量，避免自动清理阈值高于可用空间导致磁盘被写满
- 剩余空间越大阈值越高，上限 30 GB；下限 5 GB
- 例：剩余 78 GB → 20% 为 15.6 → 取 **15 GB**；剩余 12 GB → 预留后取 **2 GB**
- 界面上会同时显示“预渲染缓存盘 C: 剩余 78 GB / 共 464 GB”，`--list` 也会给出计算依据

## 使用方法

### 图形界面（推荐）

双击 `RallyTune.exe` 即可。剪映正在运行时点击“应用所选优化”会弹出关闭方式选择框：

- **我已手动关闭，继续**：请从系统托盘退出剪映，工具检测到进程消失后自动继续
- **由工具关闭剪映**：`taskkill` 强制结束，**未保存的编辑可能丢失**
- **取消**：不做任何修改

优化完成后工具会自动重新启动剪映。

### 命令行模式

```bat
RallyTune.exe                         :: 打开图形界面（无参数）
RallyTune.exe --list                  :: 列出优化项、当前值、动态目标值与计算依据
RallyTune.exe --dry-run               :: 只预览将修改的项，不关闭剪映、不备份、不写配置
RallyTune.exe --force                 :: 不询问，直接强制关闭剪映后优化
RallyTune.exe --rollback <备份文件>   :: 回滚（支持完整路径或 backups 下的文件名）
RallyTune.exe --version               :: 显示版本
RallyTune.exe --help                  :: 显示帮助
```

## 数据目录

工具在**自身 exe 所在目录**下维护：

```
RallyTune.exe
backups/
  globalSetting-YYYYMMDD-HHMMSS.bak        优化前备份
  globalSetting-YYYYMMDD-HHMMSS.bak.meta   备份元数据
  before-rollback-YYYYMMDD-HHMMSS.bak      回滚前自动保存的当前配置
logs/
  optimize-YYYYMMDD-HHMMSS.log             优化记录
  rollback-YYYYMMDD-HHMMSS.log             回滚记录
```

配置文件读取路径为 `%LOCALAPPDATA%\JianyingPro\User Data\Config\globalSetting`，剪映程序路径按“运行中进程 → 注册表卸载信息 → 常见安装路径 → 安装目录扫描（取版本号最大）”动态定位。

## 从源码构建

需要 Rust 稳定版工具链。Windows 下用 MSVC 或 GNU 工具链均可：

```bash
cargo build --release
cargo test
# 产物：target/release/RallyTune.exe
```

版本资源（产品名 / 作者 / 版权 / 版本号）由 `build.rs` + `resource.rc` 写入 exe，**零第三方 crate 依赖**：
优先使用 PATH 中的 `windres`；否则使用 Windows SDK 的 `rc.exe` + Visual Studio 的 `cvtres.exe`；都找不到时只给出警告，不影响构建。

## 自动化构建与发布（GitHub Actions）

工作流：[`.github/workflows/release.yml`](.github/workflows/release.yml)

| 触发条件 | 行为 |
| --- | --- |
| Push 到 `main` / 提交 PR | 构建、测试，上传 `RallyTune-windows-x64` 构建产物（保留 30 天） |
| 手动触发 `workflow_dispatch` | 同上，用于随时出包 |
| 推送 `v*` 标签 | 在以上基础上，自动创建 GitHub Release 并上传发布文件 |

发布内容包含：

- `RallyTune-v<版本>-windows-x64.zip`（内含 `RallyTune.exe`、`README.md`、`LICENSE`）
- `RallyTune-v<版本>-windows-x64.zip.sha256`
- `RallyTune.exe` 单文件

手动发版流程：

```bash
# 更新 Cargo.toml / resource.rc 中的版本号后提交
git tag v0.1.0
git push origin main --tags
```

工作流使用内置的 `GITHUB_TOKEN`（`permissions: contents: write`）创建 Release，无需额外配置 Secret。

## 注意事项与限制

- 修改配置前必须完全退出剪映（包括系统托盘进程），否则剪映退出时可能用内存中的旧值覆盖配置
- “由工具关闭剪映”会强制结束进程，**可能丢失未保存的工程修改**，请优先手动退出
- 工具只操作剪映的明文全局配置，不会修改草稿、素材或剪映程序文件
- 当前仅支持 Windows（使用了 kernel32/advapi32/user32/gdi32/shell32 的 Win32 FFI）
- 剪映版本升级后配置键名可能变化，不存在的键会被跳过并在界面显示“配置中不存在”

## macOS 支持（规划）

核心逻辑（INI 原地替换、备份/回滚、日志、白名单、磁盘阈值计算）是纯标准库 Rust，可跨平台复用；当前 0.1 只构建了 Windows 版。做 macOS 版需要拆出平台适配层并在 Mac 实机上验证：

1. **配置路径**：Windows 为 `%LOCALAPPDATA%\JianyingPro\User Data\Config\globalSetting`；macOS 版剪映专业版一般在 `~/Movies/JianyingPro/User Data/`（`~/Library/Application Support/JianyingPro/` 主要放缓存/草稿），`Config/globalSetting` 是否存在及键名是否一致需在 Mac 上实测确认。
2. **应用定位**：扫描 `/Applications`、`~/Applications` 下的剪映/CapCut `.app`（`Contents/MacOS/`）；用 `pgrep -fl` 或 NSWorkspace 检测进程。
3. **退出/重启**：用 `osascript -e 'tell application "剪映专业版" to quit'` 优雅退出（避免丢草稿），`open -a` 重启，而不是直接 `kill -9`。
4. **平台隔离**：用 `#[cfg(windows)]` / `#[cfg(target_os = "macos")]` 隔离 Win32 FFI、注册表、进程快照、图形界面，替换为 macOS 对应实现（界面可用 AppKit 或 egui）。
5. **构建与分发**：在 Mac 上 `cargo build --release`（可选 universal：`aarch64-apple-darwin` + `x86_64-apple-darwin`）；未签名需右键打开或做 `codesign`/公证。

## 致谢

- 作者：sainabob
- 版权：Copyright © 2026 Rallywork
