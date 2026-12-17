# RallyTune

<p align="center">
  <img src="assets/icon.png" width="128" alt="RallyTune 应用图标">
</p>

> 剪辑配置调优与后台监视工具 —— 一键优化剪映专业版配置、托盘常驻实时监视卡顿风险、持续记录性能曲线、一键采集卡顿现场报告、自动升级，原生图形界面。

<p align="center">
  <img src="docs/screenshot.jpg" width="720" alt="RallyTune 主界面">
</p>

<p align="center"><sub>深色玻璃风格 · 参考剪映专业版：深色底 + 多层渐变光晕、圆角卡片、青蓝渐变主按钮、实时监视条</sub></p>

- **产品名称**：RallyTune
- **版本**：0.3.0
- **作者**：sainabob
- **版权**：Copyright © 2026 Rallywork
- **平台**：Windows 10/11 x64（macOS 版暂未实现）
- **许可证**：[MIT](LICENSE)

## 功能特性

- **原生图形界面**：无参数启动即打开窗口（纯 Win32 FFI + GDI 自绘，零第三方依赖，单文件约 760 KB）
  - 现代深色界面：程序内逐像素生成的**渐变光晕背景**、磨砂玻璃卡片、1px 高光描边、圆角与柔和投影、青蓝渐变按钮与彩色外发光；标题栏通过 DWM 切换为深色
- **系统托盘与后台常驻**：关闭窗口不再退出，而是隐藏到托盘继续监视；支持开机自启（后台模式）与单实例唤起
- **实时运行监视（按进程组汇总）**：每 2 秒对剪映**全部进程**（`JianyingPro.exe` + `JianyingProTray.exe` 等）分别取 `GetProcessTimes` 差值并求和，得到整个剪映进程组的 **CPU 占用、内存占用（工作集合计，GB / 占物理内存百分比）与窗口响应状态**；不再只看主进程，避免渲染/编码子进程的负载被漏掉
- **GPU 采样**：动态加载 NVIDIA 管理库 `nvml.dll`（无需安装 SDK，没有 NVIDIA 显卡时静默降级为“未检测到”），采集显卡型号、**GPU 占用率、显存已用 / 总量、温度**
- **远程控制软件与虚拟显示器检测**：识别 GameViewer、RustDesk、P2VNC、向日葵、ToDesk、TeamViewer、AnyDesk、VNC、TightVNC、Parsec 等远程工具，以及 OrayIddDriver、USB Mobile Monitor、GameViewer Virtual Display、Parsec、spacedesk 等虚拟显示器；检测到时会提示“**本机屏幕卡顿、而远程画面看起来正常**”的可能原因
- **持续监测与性能曲线**：监视数据每 2 秒落盘到 `monitor_history.csv`（保留最近 900 个样本，约 30 分钟），点击主界面监视条即可查看 **CPU / 内存 / GPU 占用与 GPU 温度**历史曲线，以及“应用优化 / 回滚配置”事件标记；优化前后的曲线变化一目了然
- **一键采集 30 秒卡顿现场报告**：在“优化建议”或“性能曲线”弹窗中点击即可连续 30 秒每秒采样一次，生成纯文本报告（系统环境、远程软件与虚拟显示器、GPU 与显存、CPU/内存/GPU 统计、逐秒采样表、优化建议、配置状态）并保存到 `logs/lag-report-*.txt`，可一键打开
- **卡顿优化建议**：根据进程组采样、GPU 负载与温度、远程控制软件 / 虚拟显示器、待优化项与缓存盘剩余空间自动生成分级建议（良好 / 提示 / 建议 / 警告）；窗口无响应、内存或 CPU 持续偏高、GPU 过载时在托盘中弹出气泡提醒，主界面出现“优化建议 (N)”按钮，可一键跳转优化
- **自动升级**：启动后自动检查 GitHub Releases（12 小时内不重复请求），发现新版本可一键下载、校验 SHA-256、自动替换并重启到新版本；也可随时手动“检查更新”。新版本需通过 12 秒启动自检才算升级成功，启动即崩溃会自动回退到上一版本并弹窗提示
- **逐项可勾选**：每个优化项都有独立复选框，默认勾选“当前值 ≠ 目标值”的项目，可自由增删后再应用
- **动态目标值**：`prerenderCacheThreshold` 不再写死，而是按预渲染缓存所在磁盘的**实际剩余空间**计算
- **安全备份**：应用前自动把 `globalSetting` 备份到 `backups/`（带时间戳与 `.meta` 说明）
- **一键回滚**：界面内列出备份记录，二次确认后恢复并重启剪映；回滚前还会另存 `before-rollback-*.bak`
- **剪映运行检测**：通过 Toolhelp 进程快照直接检测 `JianyingPro.exe` / `JianyingProTray.exe`
  - 优化时剪映正在运行会弹窗询问：**我已手动关闭，继续** / **由工具关闭** / **取消**
  - 选择手动关闭后进入等待态，每 500ms 自动检测，退出后自动继续
- **写入后校验**：修改后回读配置逐项比对，校验失败会给出警告并提示回滚
- **格式无损**：保留原文件的 BOM、注释、节头、空行、换行符（CRLF/LF）和键值顺序
- **运行日志**：每次优化/回滚都会在 `logs/` 生成一份记录（改动项、校验结果、备份路径、重启结果）
- **命令行模式**：带参数时以 CLI 运行，支持 `--list` / `--dry-run` / `--rollback` / `--force` / `--tray` 等
- **软件支持范围**：当前完整支持剪映专业版；CapCut、Premiere Pro、DaVinci Resolve、After Effects、Final Cut Pro 已列入路线图（界面内“支持范围”可随时查看，不提供未实现的功能）

## 界面说明

<p align="center">
  <img src="docs/screenshot.jpg" width="720" alt="RallyTune 主界面">
</p>

1. **顶部品牌区**：应用图标、产品名、副标题（剪辑配置调优 · 后台监视 · 自动升级）与状态胶囊（剪映未运行 / 运行中 N 个进程 / 未检测到剪映，带彩色状态点）
2. **状态卡片**：剪映程序路径及识别来源、配置文件路径、运行状态提示；右侧是预渲染缓存盘的剩余空间大字、剩余比例渐变进度条与按剩余空间动态计算的目标阈值
3. **优化项列表**：玻璃卡片内逐行展示，每行含渐变复选框、名称（可选“可选”标签）、说明、右侧配置键名与“当前 → 目标”（已达标显示绿色“已达标”），右上角可“全选 / 取消全选”
4. **实时监视条**：列表下方。显示 `CPU X% · 内存 X.X GB · GPU X% XX°C · 响应正常/窗口无响应 · 已优化 a/b 项`（没有 NVIDIA GPU 时省略 GPU 段；剪映未运行时显示 `剪映未运行 · 启动后自动分析 CPU、内存、GPU 与窗口响应`），右侧是最近 60 个样本的 **CPU（蓝）/ 内存（绿）/ GPU（橙）迷你曲线**、`运行良好 / 优化建议 (N)` 与“支持范围”按钮；**点击监视条**打开“性能曲线与历史”弹窗
5. **操作按钮**：青蓝渐变发光的 `应用所选优化 (N)`，以及玻璃描边的 `回滚配置…`、`打开备份目录`、`查看日志`；右下角为更新按钮（`检查更新` / `检查中…` / `升级 vX.Y.Z` / `下载中 N%`）
6. **底部状态行**：彩色状态点 + 实时反馈操作结果或错误原因
7. **弹窗**：深色遮罩 + 圆角弹窗卡片（关闭方式选择、等待退出、备份选择、回滚确认、优化建议、性能曲线与历史、卡顿报告采集中 / 已生成、软件支持范围、发现新版本、下载进度、信息提示），按钮同样为渐变 / 玻璃 / 红色警示风格

界面交互流程：

- 点击“应用所选优化”时重新检测剪映；若正在运行则弹出窗口内对话框选择关闭方式
- 回滚：点击“回滚配置…” → 选择备份（显示时间、类型、大小）→ 二次确认 → 恢复并重启剪映
- 优化与回滚在后台线程执行，完成后自动刷新状态、勾选状态和磁盘信息；成功时在性能曲线对应时间点标记“应用优化 / 回滚配置”
- 点击“优化建议 (N)”查看全部建议；若有未优化项，弹窗中的“一键优化”会直接进入应用流程；弹窗内也可直接“采集 30 秒卡顿报告”
- 点击监视条打开“性能曲线与历史”，弹窗内同样可以“采集 30 秒卡顿报告”；采集期间显示不可取消的进度条，完成后弹出摘要，可“打开报告”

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

## 实时运行监视与卡顿建议

RallyTune 驻留后台（或窗口打开）时，每 **2 秒**采样一次剪映运行状态（只读系统信息，不修改剪映任何状态）：

| 指标 | 采样方式 |
| --- | --- |
| 运行状态 | Toolhelp 进程快照中 `JianyingPro.exe` / `JianyingProTray.exe` 的数量 |
| 进程组 | 对快照中**全部剪映进程**逐个采样后汇总；主进程优先取 `JianyingPro.exe`（否则取工作集最大者） |
| CPU 占用 | 每个进程 `GetProcessTimes`（内核 + 用户）时间增量求和 ÷ 实际经过时间 ÷ 逻辑处理器数（`GetActiveProcessorCount`） |
| 内存占用 | 每个进程 `K32GetProcessMemoryInfo` 工作集求和（同时记录主进程工作集），占物理内存百分比由 `GlobalMemoryStatusEx` 计算 |
| 窗口响应 | 枚举主进程可见顶层窗口，`IsHungAppWindow` 判定“未响应”（任一剪映进程无响应即视为无响应） |
| GPU | 动态加载 `nvml.dll`：`nvmlDeviceGetUtilizationRates`、`nvmlDeviceGetMemoryInfo`、`nvmlDeviceGetTemperature`、`nvmlDeviceGetName`；加载失败时该项为“未检测到 NVIDIA GPU” |
| 远程控制软件 | 进程快照映像名匹配：`GameViewerServer/Service/Healthd`、`rustdesk`、`p2vncs`、`sunlogin*`、`todesk*`、`teamviewer*`、`anydesk`、`vncserver/winvnc4`、`tvnserver`、`parsec/parsecd` |
| 虚拟显示器 | `EnumDisplayDevicesW` 枚举全部显示设备，按名称关键词（virtual / idd / oray / gameviewer / usb mobile / parsec / spacedesk / indirect / mirror / remote / dummy / rdpdd）识别并去重 |

建议规则（按严重程度排序，可能同时出现多条）：

| 触发条件 | 级别 | 建议内容 |
| --- | --- | --- |
| 剪映未运行 | 提示 | 启动后会自动分析 CPU、内存、GPU 与窗口响应 |
| 主窗口无响应 | **警告** | 先等待约 10 秒；仍无响应可在任务管理器中结束 `JianyingPro.exe` 后重开（未保存的编辑可能丢失） |
| 进程组内存 ≥ 物理内存的 70% | **警告** | 保存工程并重启剪映释放内存，关闭浏览器等内存占用大的程序 |
| CPU ≥ 85%，或连续 2 次采样 ≥ 80% | **警告** | 预览分辨率调为 1/2 或开启代理剪辑，关闭其他占用 CPU/显卡的程序 |
| CPU ≥ 60%（未达警告） | 建议 | 持续观察，卡顿时可降低预览分辨率或使用代理剪辑 |
| GPU 占用 ≥ 95%，或温度 ≥ 88°C | **警告** | GPU 负载过高（导出/特效/渲染），暂停预览或降低分辨率，检查显卡散热 |
| GPU 占用 ≥ 80%，或温度 ≥ 82°C（未达警告） | 建议 | GPU 占用偏高，留意温度与风扇，关闭其他占用显卡的程序 |
| 检测到远程控制软件或虚拟显示器 | 建议 | 列出软件与虚拟显示器名称，提示“它们会持续占用 GPU 与显示输出，可能导致本机屏幕掉帧、而远程画面看起来正常”，建议无人远程时退出并停用不用的虚拟显示器 |
| 存在未优化配置项 | 建议 | 说明有几项尚未优化，可在弹窗内“一键优化” |
| 缓存盘剩余 < 10 GB 或 < 10% | 建议 | 清理预渲染缓存，或把缓存目录迁移到更大的磁盘 |
| 以上均不满足 | 良好 | 显示当前 CPU、内存、GPU 占用 / 温度与“运行状态良好” |

- 主界面监视条：正常为浅色文本，“窗口无响应”时变红；右侧小曲线实时显示最近 60 个样本的 CPU（蓝）、内存（绿，按自身最大值归一）、GPU（橙）；右侧按钮在有待处理建议时显示 `优化建议 (N)`（琥珀色）
- 托盘气泡提醒：仅在窗口隐藏到托盘时触发；同一组建议 **10 分钟内最多提醒一次**，警告级别使用警示图标

<p align="center">
  <img src="docs/screenshot-advice.jpg" width="440" alt="运行监视与优化建议弹窗（运行良好）">
  <img src="docs/screenshot-advice-warn.jpg" width="440" alt="运行监视与优化建议弹窗（卡顿告警）">
</p>

<p align="center"><sub>左：运行良好；右：告警样式（为展示效果以模拟的高负载状态渲染：窗口无响应、内存 11.0 GB / 72%、CPU 93%）</sub></p>

<p align="center">
  <img src="docs/screenshot-advice-remote.jpg" width="520" alt="检测到远程控制软件与虚拟显示器时的优化建议">
</p>

<p align="center"><sub>真实环境截图：检测到 RustDesk、GameViewer 远程、P2VNC 与 3 个虚拟显示器时给出的建议，弹窗内可直接“采集 30 秒卡顿报告”</sub></p>

## 性能曲线与历史记录

- **持续记录**：只要剪映在运行，每次 2 秒采样都会追加到 `%LOCALAPPDATA%\RallyTune\monitor_history.csv`（格式 `时间戳,cpu%,内存MB,gpu占用%,gpu温度°C,running`；无 GPU 时两项为 `-1`），内存中保留最近 **900 个样本（约 30 分钟）**，文件超过 256 KB 时自动压缩为最近 900 条
- **查看方式**：点击主界面监视条打开“性能曲线与历史”弹窗
  - 顶部统计：`最近 N 分钟 · N 个样本 · CPU 平均 / 峰值 · 内存平均 / 峰值`，以及 GPU 型号、当前 / 峰值占用与温度（未检测到 NVIDIA GPU 时说明原因）
  - 三块图表：**CPU（0–100%，蓝）**、**内存（按峰值 ×1.15 自适应刻度，绿）**、**GPU 占用（0–100%，橙）与温度（0–100°C，红）**，均带网格线、Y 轴刻度、时间轴（“-N 分钟 / 现在”，不足 60 秒显示秒）与事件竖线
  - **事件标记**：每次“应用优化 / 回滚配置”成功后在曲线上画一条竖线，方便对比优化前后的负载变化
- **重启不丢**：历史从 CSV 恢复，关闭再打开 RallyTune 仍能看到之前的曲线

<p align="center">
  <img src="docs/screenshot-history.jpg" width="640" alt="性能曲线与历史弹窗">
</p>

<p align="center"><sub>真实环境截图：RTX 3090 上剪映空闲时的 CPU / 内存 / GPU 曲线，底部可“采集 30 秒卡顿报告”</sub></p>

## 30 秒卡顿现场报告

在“优化建议”或“性能曲线与历史”弹窗中点击 **采集 30 秒卡顿报告**：

- 若剪映当前未运行，会提示无法采集（需要剪映运行时的现场数据）
- 否则进入不可取消的进度弹窗，后台线程使用独立的采样器 **每秒采样一次，共 30 次**（实时显示百分比），不干扰主界面的 2 秒监视节奏
- 完成后写入 `logs/lag-report-YYYYMMDD-HHMMSS.txt`，并弹出摘要（采样时长与样本数、CPU / 内存 / GPU 平均与峰值、GPU 温度峰值、远程软件或虚拟显示器提醒），可一键“打开报告”
- 报告内容（纯文本，UTF-8）：
  1. **系统与运行环境**：程序版本、逻辑处理器、物理内存、显卡型号与显存、远程控制软件、虚拟显示器列表、剪映进程数、主进程与进程组工作集
  2. **采样统计**：CPU 平均 / 峰值（占整机）、内存平均 / 峰值、GPU 平均 / 峰值 / 温度峰值、剪映未运行采样次数
  3. **逐秒采样**：`时间 / CPU% / 内存GB / GPU% / 温度 / 状态` 表格
  4. **优化建议**：与界面相同的规则计算出的建议（含远程软件 / 虚拟显示器提醒）
  5. **配置状态**：尚未优化的配置项数量、预渲染缓存盘剩余空间与阈值来源

<p align="center">
  <img src="docs/screenshot-reporting.jpg" width="440" alt="正在采集 30 秒卡顿报告">
  <img src="docs/screenshot-report.jpg" width="440" alt="卡顿现场报告已生成">
</p>

<p align="center"><sub>真实环境截图：采集进度弹窗与完成后的摘要弹窗（本机 9 个剪映进程、RTX 3090，检测到远程控制软件与 3 个虚拟显示器）</sub></p>


## 系统托盘与后台常驻

- **关闭即隐藏**：点击窗口关闭按钮时窗口隐藏到系统托盘（首次隐藏会弹出气泡说明“RallyTune 仍在后台运行”），监视、自动更新检查继续进行；`Alt+F4` 同样只是隐藏
- **`--tray` 启动**：启动后不显示主窗口，直接驻留托盘（开机自启即使用此方式）；若托盘图标创建失败（极少数精简系统）会自动退回显示窗口
- **托盘图标**：提示文本随监视数据刷新，例如 `RallyTune · 剪映运行中 · CPU 12% · 内存 2.6GB` 或 `RallyTune · 后台监视剪映运行状态`
- **鼠标操作**：左键单击 / 双击托盘图标回到主界面；右键弹出菜单
- **托盘右键菜单**：
  - `打开 RallyTune`：显示并前置主窗口
  - `应用推荐优化…`：打开窗口并进入应用所选优化流程（剪映运行时会先询问关闭方式）
  - `检查更新` / `正在检查更新…` / `安装新版本 vX.Y.Z…` / `正在下载更新 N%`：随更新状态变化，点击后打开窗口并执行对应操作
  - `开机自动启动（后台监视）`：带勾选态，勾选/取消立即写入注册表
  - `退出 RallyTune`：真正退出（移除托盘图标并销毁窗口）
- **开机自启**：写入 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`，值名 `RallyTune`，数据为 `"<exe 完整路径>" --tray`；只需当前用户权限，不需要管理员
- **单实例**：使用命名互斥体 `Local\RallyTune_SingleInstance` 保证只有一个实例；再次启动（双击图标或快捷方式）不会开第二个进程，而是唤起已有实例的窗口（即使它正隐藏在托盘）

## 自动升级

- **检测地址**：`https://api.github.com/repos/sainabob/RallyTune/releases/latest`
- **触发时机**：
  - 启动约 6 秒后自动检查一次，之后每 6 小时检查一次，但**距上次自动检查不足 12 小时会跳过**（节流记录保存在 `%LOCALAPPDATA%\RallyTune\update_last_check.txt`）
  - 手动点击右下角“检查更新”或托盘菜单“检查更新”时立即检查，不受节流限制
- **发现新版本时**：
  - 主界面右下角按钮变为青蓝渐变的 `升级 vX.Y.Z`，底部状态行提示“发现新版本 vX.Y.Z，点击“升级”按钮即可下载安装”
  - 若窗口隐藏在托盘，会弹出气泡提醒新版本已发布
  - 手动检查会直接弹出确认框：当前版本 → 新版本、更新说明（取自 Release 正文，最多 4 条、每条约 60 字）、校验与重启说明
- **下载与安装**：
  - 弹窗展示不可取消的进度条：`已下载 X MB / Y MB` 与百分比
  - 下载到 `%TEMP%\RallyTune-update\RallyTune.exe`；完成后再下载同一 Release 中配对的 `.sha256`（优先与所选 exe 同名的 `RallyTune-vX.Y.Z-windows-x64.exe.sha256`）并计算本地文件 SHA-256 进行比对，不一致会删除文件并报错
  - 校验通过后：写出待确认标记（`update_pending.txt`）→ 当前 exe 改名为 `RallyTune.exe.old` → 新文件放到当前 exe 位置 → 旧进程释放单实例互斥体并以 `--updated` 参数启动新版本 → 旧进程隐藏窗口、移除托盘图标，转入后台监管（不立即退出）
  - 替换任一步骤失败都会尝试回滚改名、清理待确认标记并弹窗提示手动下载
- **启动自检与健康回退**：
  - 新版本启动后需连续正常运行 **12 秒**才算通过自检：届时删除待确认标记，并清理 `.old` / `.failed` 文件
  - 若新版本启动即崩溃、被杀或很快退出：仍在后台监管的旧进程（最多等待 40 秒）会立即发现，把失败的新程序改名为 `RallyTune.exe.failed`，将 `.old` 换回 `RallyTune.exe`，再以 `--updated --rolledback` 拉起恢复版本；由恢复版本弹窗提示“已自动回退到上一版本”
  - 若旧进程也已不在（例如期间重启或断电）：下次启动时若发现同一新版本已经启动过一次却仍未通过自检，会在创建窗口前直接完成同样的文件回退并重启恢复版本
  - 若回退本身失败（如目录无写入权限、文件被占用）：旧进程继续运行并弹窗说明原因，同时给出 Releases 手动下载地址
- **失败提示**：未发布任何版本、GitHub API 频率限制、网络不可达或超时等都会给出中文原因，并给出 Releases 页面地址
- **网络**：使用 WinHTTP（支持系统代理，也会读取 `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` 环境变量，忽略 `socks://`）；自动跟随 302 重定向
- **发布资产约定**（自动升级依赖）：
  - `RallyTune-vX.Y.Z-windows-x64.exe`：最新版单文件程序（与 zip 同一命名风格）
  - `RallyTune-vX.Y.Z-windows-x64.exe.sha256`：纯文本，格式为 `<64 位小写 SHA-256>  RallyTune-vX.Y.Z-windows-x64.exe`（与 `sha256sum` 输出格式一致）
  - 更新器会优先选择符合 `RallyTune-v*-windows-x64.exe` 命名规则的资产并配对同名 `.sha256`；若 Release 中只有旧命名 `RallyTune.exe` / `RallyTune.exe.sha256`，仍会回退兼容
  - 仓库的 GitHub Actions 工作流已按此约定生成并上传这些资产
  - **从 0.2.1 及更早版本升级到 0.3.0**：旧版更新器只识别 `RallyTune.exe` 这个资产名，找不到时会提示“最新版本未提供自动更新安装包”，需要**手动下载一次 0.3.0**；升级到 0.3.0 之后的新版本即可继续自动更新

<p align="center">
  <img src="docs/screenshot-update.jpg" width="440" alt="发现新版本确认弹窗">
  <img src="docs/screenshot-updating.jpg" width="440" alt="下载更新进度弹窗">
</p>

<p align="center"><sub>自动更新弹窗示意（以模拟的新版本发布信息渲染）；真实检查更新在仓库尚未发布版本时的提示见下</sub></p>

<p align="center">
  <img src="docs/screenshot-update-check.jpg" width="520" alt="检查更新：仓库尚未发布任何版本">
</p>

<p align="center">
  <img src="docs/screenshot-rollback.jpg" width="520" alt="更新失败后自动回退提示">
</p>

<p align="center"><sub>新版本未能通过启动自检时，恢复版本启动后弹出的回退提示（通过模拟未通过自检的待确认标记走完真实回退流程）</sub></p>

## 软件支持范围

界面上“实时监视条”右侧的 **支持范围** 按钮可随时查看当前支持情况：

<p align="center">
  <img src="docs/screenshot-support.jpg" width="560" alt="软件支持范围弹窗">
</p>

| 软件 | 主进程 | 状态 | 平台 | 说明 |
| --- | --- | --- | --- | --- |
| 剪映专业版 | `JianyingPro.exe` | **已支持** | Windows | 配置优化、后台监视、卡顿建议与回滚 |
| 剪映国际版 CapCut | `CapCut.exe` | 规划中 | Windows / macOS | 配置项调研与监视接入 |
| Adobe Premiere Pro | `Adobe Premiere Pro.exe` | 规划中 | Windows / macOS | 首选项调优与媒体缓存清理建议 |
| DaVinci Resolve | `Resolve.exe` | 规划中 | Windows / macOS | 缓存与显存优化建议 |
| After Effects | `AfterFX.exe` | 规划中 | Windows / macOS | 内存与磁盘缓存调优 |
| Final Cut Pro | `Final Cut Pro` | 规划中 | macOS | 随 macOS 版本一起支持 |

扩展方式：支持清单集中在 `src/targets.rs` 注册表（名称、主进程、状态、平台、说明），后续按“**配置方案 + 进程监视**”逐个接入——先调研目标软件的真实配置键与默认值，再加入白名单与监视采样，只开放经过验证的优化项；规划中的软件不会显示虚假的“优化”能力。

## 应用图标

<p>
  <img src="assets/icon.png" width="96" alt="RallyTune 图标">
</p>

图标取名 **「播放环 / Play Ring」**：深靛蓝→紫罗兰渐变的圆角瓦片为底，中央是白色圆角播放三角，外圈是一道白环，右侧约四分之一圈由青色过渡到青柠色——既是视频剪辑的“播放”，也是性能仪表盘上的“高转速区间”，对应 Rally（速度）与 Tune（调校）。

- 针对小尺寸优化过：16×16 与 20×20 仍能看清“圆环 + 播放”轮廓和绿色提速段
- 纯 PIL 脚本绘制（`tools/make_icon.py`），几何计算生成圆角与弧段，无外部素材、无第三方依赖
- 已嵌入 `RallyTune.exe` 资源（图标 ID `101`，9 个尺寸：16/20/24/32/40/48/64/128/256），用于资源管理器、任务栏、窗口标题栏、系统托盘；界面顶部品牌区也使用同一图标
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

## 使用方法

### 图形界面（推荐）

双击 `RallyTune.exe` 打开主界面；之后可以一直留在后台：

- 点关闭按钮 → 隐藏到托盘继续监视；要真正退出请用托盘右键菜单的“退出 RallyTune”
- 想开机就在后台待命：托盘右键菜单勾选“开机自动启动（后台监视）”，或把快捷方式的目标设为 `"RallyTune.exe" --tray`
- 剪映正在运行时点击“应用所选优化”会弹出关闭方式选择框：
  - **我已手动关闭，继续**：请从系统托盘退出剪映，工具检测到进程消失后自动继续
  - **由工具关闭剪映**：`taskkill` 强制结束，**未保存的编辑可能丢失**
  - **取消**：不做任何修改
- 优化完成后工具会自动重新启动剪映

### 命令行模式

```bat
RallyTune.exe                         :: 打开图形界面
RallyTune.exe --tray                  :: 不显示窗口，直接驻留托盘后台监视 + 自动检查更新
RallyTune.exe --updated               :: 自动更新重启时使用（等待旧实例退出并清理旧版 exe）
RallyTune.exe --rolledback            :: 自动回退后重启时使用（显示“已自动回退”提示）
RallyTune.exe --list                  :: 列出优化项、当前值、动态目标值与计算依据
RallyTune.exe --dry-run               :: 只预览将修改的项，不关闭剪映、不备份、不写配置
RallyTune.exe --force                 :: 不询问，直接强制关闭剪映后优化
RallyTune.exe --rollback <备份文件>   :: 回滚（支持完整路径或 backups 下的文件名）
RallyTune.exe --version               :: 显示版本
RallyTune.exe --help                  :: 显示帮助
```

> 仅带 `--tray` / `--updated` / `--rolledback`（或其组合）时进入图形界面模式；带其他参数时以命令行模式运行。

## 数据目录

工具在**自身 exe 所在目录**下维护：

```
RallyTune.exe
RallyTune.exe.old                         自动更新时临时保留的旧版本（通过 12 秒自检后自动清理）
RallyTune.exe.failed                      未通过自检的失败版本（回退后启动恢复版本时自动清理）
RallyTune.exe.new                         替换过程中的中间文件（异常中断后下次启动清理）
backups/
  globalSetting-YYYYMMDD-HHMMSS.bak        优化前备份
  globalSetting-YYYYMMDD-HHMMSS.bak.meta   备份元数据
  before-rollback-YYYYMMDD-HHMMSS.bak      回滚前自动保存的当前配置
logs/
  optimize-YYYYMMDD-HHMMSS.log             优化记录
  rollback-YYYYMMDD-HHMMSS.log             回滚记录
  lag-report-YYYYMMDD-HHMMSS.txt           30 秒卡顿现场报告（纯文本）
```

用户状态目录 `%LOCALAPPDATA%\RallyTune\`（不可写时依次回退到 `%TEMP%\RallyTune` 与 exe 所在目录）：

```
update_last_check.txt                     上次自动检查更新的 Unix 时间戳（用于 12 小时节流）
update_pending.txt                        待确认的更新标记（新版本、旧版本、尝试次数、.old 路径）
update_rollback.txt                       自动回退说明（恢复版本读取后删除）
monitor_history.csv                       性能历史（时间戳,cpu%,内存MB,gpu占用%,gpu温度°C,running，保留最近 900 条）
```

- 状态文件与备份/日志分开存放：程序放在只读安装目录时，更新检查节流与自检标记仍可正常写入
- 从 0.2.0 升级时，exe 目录下的旧 `update_last_check.txt` 会在首次启动时自动迁移到 `%LOCALAPPDATA%\RallyTune\` 并删除旧文件
- 自动更新下载的临时文件位于 `%TEMP%\RallyTune-update\`

配置文件读取路径为 `%LOCALAPPDATA%\JianyingPro\User Data\Config\globalSetting`，剪映程序路径按“运行中进程 → 注册表卸载信息 → 常见安装路径 → 安装目录扫描（取版本号最大）”动态定位。

> 自动更新会替换 exe 文件，因此建议把 RallyTune 放在当前用户有写入权限的目录（例如 `%LOCALAPPDATA%\Programs\RallyTune\` 或任意用户目录），不要放在 `Program Files` 下，否则写入新版本时可能因权限不足而失败。

## 从源码构建

需要 Rust 稳定版工具链。Windows 下用 MSVC 或 GNU 工具链均可：

```bash
cargo build --release
cargo test
# 产物：target/release/RallyTune.exe
```

当前测试：41 个单元测试通过；另有 3 个默认忽略的联网测试（GitHub API 检查、带重定向的文件下载、真实发布包 SHA-256），可用 `cargo test -- --ignored` 手动运行。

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

- `RallyTune-v<版本>-windows-x64.zip`（内含 `RallyTune.exe`、`README.md`、`LICENSE`、`assets/`）
- `RallyTune-v<版本>-windows-x64.zip.sha256`
- `RallyTune-v<版本>-windows-x64.exe` 单文件（自动升级使用，与 zip 同命名风格）
- `RallyTune-v<版本>-windows-x64.exe.sha256`（自动升级校验使用，格式 `<hash>  RallyTune-v<版本>-windows-x64.exe`）

手动发版流程：

```bash
# 更新 Cargo.toml / resource.rc 中的版本号后提交
git tag v0.3.0
git push origin main --tags
```

工作流使用内置的 `GITHUB_TOKEN`（`permissions: contents: write`）创建 Release，无需额外配置 Secret。发布完成后，0.3.0 及以上版本会在下次自动检查时发现并升级到该版本（需保证 Release 为最新且已附带上述资产；草稿或预发布版本不会被 `/releases/latest` 返回）；0.2.1 及更早版本因只认旧资产名，需要手动下载一次 0.3.0。

## 注意事项与限制

- 修改配置前必须完全退出剪映（包括系统托盘进程），否则剪映退出时可能用内存中的旧值覆盖配置
- “由工具关闭剪映”会强制结束进程，**可能丢失未保存的工程修改**，请优先手动退出
- 工具只操作剪映的明文全局配置，不会修改草稿、素材或剪映程序文件
- 当前仅支持 Windows（使用了 kernel32/advapi32/user32/gdi32/shell32/winhttp/bcrypt 的 Win32 FFI）
- 剪映版本升级后配置键名可能变化，不存在的键会被跳过并在界面显示“配置中不存在”
- 建议规则基于进程组采样与常见阈值，仅作为卡顿排查参考，不会自动结束或修改剪映
- GPU 采样仅支持 NVIDIA 显卡（通过 `nvml.dll`），且驱动过旧时可能不可用；AMD / Intel 显卡会显示“未检测到 NVIDIA GPU”，其余监视与建议不受影响
- 远程控制软件与虚拟显示器检测基于进程名与显示设备名称关键词，未列出的同类软件可能识别不到；检测到只代表“存在”，是否正在被远程连接仍需结合实际情况判断
- 性能历史每 2 秒一条、保留约 30 分钟（900 条），超出后自动丢弃最旧样本；历史文件损坏的行会被跳过
- 自动更新目前只替换 `RallyTune.exe` 本体（不更新 README、assets 等附带文件），且没有代码签名证书，首次运行可能触发 SmartScreen 提示；替换需要程序目录可写（放在 `Program Files` 下会失败并弹窗提示手动下载）
- 自动更新尚未做发布者签名验证：SHA-256 校验能防止下载损坏，但它与 exe 来自同一个 Release，无法防仓库账号被盗后的替换；对高安全要求场景请手动核对 Release 页面
- 健康回退以“新版本连续运行 12 秒”和“旧进程监管 40 秒”为判据，极端情况下（新版本 12 秒后才崩溃）不会被自动回退
- 若 Windows 通知设置中关闭了托盘气泡通知，隐藏到托盘与发现新版本的气泡可能不会显示，此时可随时打开主窗口查看状态

## macOS 支持（规划）

核心逻辑（INI 原地替换、备份/回滚、日志、白名单、磁盘阈值计算、建议规则、版本比较与 JSON 解析）是纯标准库 Rust，可跨平台复用；当前 0.2 只构建了 Windows 版。做 macOS 版需要拆出平台适配层并在 Mac 实机上验证：

1. **配置路径**：Windows 为 `%LOCALAPPDATA%\JianyingPro\User Data\Config\globalSetting`；macOS 版剪映专业版一般在 `~/Movies/JianyingPro/User Data/`（`~/Library/Application Support/JianyingPro/` 主要放缓存/草稿），`Config/globalSetting` 是否存在及键名是否一致需在 Mac 上实测确认。
2. **应用定位**：扫描 `/Applications`、`~/Applications` 下的剪映/CapCut `.app`（`Contents/MacOS/`）；用 `pgrep -fl` 或 NSWorkspace 检测进程。
3. **退出/重启**：用 `osascript -e 'tell application "剪映专业版" to quit'` 优雅退出（避免丢草稿），`open -a` 重启，而不是直接 `kill -9`。
4. **平台隔离**：用 `#[cfg(windows)]` / `#[cfg(target_os = "macos")]` 隔离 Win32 FFI、注册表、进程快照、托盘、图形界面，替换为 macOS 对应实现（托盘用 NSStatusItem，界面可用 AppKit 或 egui）；自动更新需改为替换 `.app` 包。
5. **构建与分发**：在 Mac 上 `cargo build --release`（可选 universal：`aarch64-apple-darwin` + `x86_64-apple-darwin`）；未签名需右键打开或做 `codesign`/公证。

## 致谢

- 作者：sainabob
- 版权：Copyright © 2026 Rallywork
