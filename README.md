# AI Quota Pill

极简、超轻量的 Windows 11 原生磨砂悬浮胶囊，用于实时监控本机运行中的 AI 客户端配额使用率，支持自由拖拽与 **Windhawk Dynamic Island for Windows** 灵动岛无缝吸附跟随。

> Inspired by Muelle Dynamic Island & BrimDeck Quota Rings · Built with pure Rust + Win32 + Direct2D / DirectWrite + Native Acrylic.

---

## 核心特性

- **原生 Acrylic 深灰磨砂毛玻璃**：采用与 Windhawk 灵动岛同源的双层窗口架构（`SetWindowCompositionAttribute` Acrylic 背板 + Direct2D 抗锯齿前景层），高度 36dp、精致圆角与微光描边，视觉风格与 Windhawk Graphite 主题高度统一。
- **按需动态显示**：仅在胶囊中展示**当前进程正在运行**的 AI 客户端（Codex / Antigravity / Claude），未启动绝不占位置；全部未运行时自动隐身至系统托盘。
- **收起胶囊 + 悬停磨砂详情卡**：
  - 收起态横向紧凑展示：`[官方原生品牌图标] [5 小时窗口已用百分比] [迷你配额圆环]`（运行时通过 Windows WIC 自动从已安装的 Codex / Antigravity / Claude 程序提取原生高清图标，并内置 Anthropic 12 瓣标准星芒等精准矢量兜底）。
  - 鼠标悬停后平滑向下滑出同材质磨砂详情卡片，完整展示 5 小时 / 7 天窗口进度条、Antigravity 全模型组配额、重置倒计时、**多久前刷新**相对时间，以及底部一键 **`吸附左侧` / `吸附右侧` / `立即刷新`** 快捷按钮。
- **Windhawk 灵动岛实时吸附与磁吸回归**：
  - 默认开启「吸附灵动岛右侧」，支持**三种重新吸附方式**：
    1. **自由拖拽磁吸回归**：将胶囊拖回灵动岛左/右边缘附近松手，自动磁吸回弹并贴合；
    2. **悬停卡片底栏按钮**：直接点击卡片底部 **`吸附左侧`** 或 **`吸附右侧`**；
    3. **右键菜单**：右键胶囊、详情卡片或系统托盘图标随时切换。
  - 精准追踪 `DynamicIslandBackdrop` 窗口实时轮廓（兼容 Windhawk v1.4.0 Fixed Stage 与分体双胶囊）；当灵动岛悬停展开变宽或收起变窄时，胶囊以 120Hz 高刷指数阻尼平滑避让，不重叠、不掉队。
- **准实时多通道刷新策略（任务不滞后、零风控风险）**：
  - **Codex 双通道融合**：每 2 秒零开销监听本地 `~/.codex/sessions/**/*.jsonl` 尾部变更（做任务时每轮对话结束 2 秒内实时跟进额度变化，0 网络请求、0 429 风险）+ 每 4 分钟后台联网校准 `wham/usage`（含手动刷新 30 秒防抖与 429 自动指数退避）。
  - **Antigravity 准实时回环**：纯本机 `127.0.0.1` 回环内存缓存（实测 < 5ms）10 秒自动刷新 + 悬停展开卡片即刻刷新，零公网流量。
  - **Claude 实时本地监控**：纯本地只读 5 秒轻量检测 + 悬停即刻刷新，零外连。
- **一键快速显隐**：
  - `Ctrl + Alt + Q` 或左键单击右下角系统托盘图标：随时一键隐藏/恢复额度胶囊。
  - 在右键菜单勾选「灵动岛隐藏时：跟随隐藏」后，按 Windhawk 灵动岛快捷键（默认 `Ctrl + Alt + D`）即可将灵动岛与额度胶囊**同步一键隐藏/恢复**。
- **极致性能与桌面礼仪**：
  - 纯 Rust 原生单文件 EXE（无 Electron、无 WebView、无外部运行时），常驻内存约 **8~18 MB**，空闲 CPU ≈ 0%。
  - 支持多显示器 Per-Monitor DPI V2（如 100% + 150% 混合缩放）与 Windows 11 UTF-8 Beta（CP 65001）零乱码。
  - 始终置顶但不进任务栏与 `Alt+Tab`；检测到全屏游戏、全屏视频或演示模式自动隐藏，退出恢复。

---

## 数据源与安全隐私边界

本项目严格遵守**凭据零写入、零第三方遥测、最小网络权限**原则：

| 客户端 | 进程检测 | 数据源与隐私边界 |
| :--- | :--- | :--- |
| **Codex** | `codex.exe`、`ChatGPT.exe` | **只读** `%USERPROFILE%\.codex\auth.json` 中的 `access_token` 与 `account_id`，经系统代理每 4 分钟请求 `https://chatgpt.com/backend-api/wham/usage`（遇 429 自动指数退避）；网络异常时自动**降级只读** `%USERPROFILE%\.codex\sessions\**\*.jsonl` 尾部 `rate_limits`。绝不修改或续期凭据。 |
| **Antigravity** | `Antigravity.exe`、`agy.exe` | **严格仅限 `127.0.0.1` 本机回环**（代码中硬编码主机且强制禁用代理）：扫描 `%USERPROFILE%\.gemini\antigravity\daemon\hub_*.json`，POST `RetrieveUserQuotaSummary` 获取全模型组配额。绝不外连，不回退 Gemini CLI。 |
| **Claude** | `claude.exe` | **严格纯本地只读，零网络代码路径**：仅读取 `~/.claude/stats-cache.json` 与当日 `~/.claude/projects\**\*.jsonl` 统计本地用量（及未来可能存在的非凭据本地缓存），**绝对不读取 OAuth Token，绝对不访问 `api.anthropic.com` 或任何远程接口**。 |

---

## 快速构建与运行

### 环境要求

- Windows 11 64-bit
- Rust 工具链（`stable-x86_64-pc-windows-msvc`）与 Visual Studio Build Tools（C++ 链接器）

### 一键构建便携版

```powershell
pwsh -File .\scripts\build.ps1
```

构建产物输出至 `dist/`：
- `dist\ai-quota-pill.exe`：单文件绿色便携版
- `dist\ai-quota-pill-win64-portable.zip`：可直接分发的压缩包

### 命令行诊断模式

可在不启动悬浮窗的情况下直接检验进程检测、灵动岛窗口识别与三大数据源解析结果：

```powershell
# 注意：release 版本为 GUI 子系统，建议用 cargo run 或查看日志进行命令行诊断
cargo run -- --probe
```

---

## 交互说明

- **左键拖拽胶囊**：拖动超过 5px 自动进入自由位置模式，支持跨双屏摆放并自动保存坐标至 `%APPDATA%\ai-quota-pill\config.json`。
- **鼠标悬停胶囊**：自动向下展开磨砂详情卡片；移出后平滑收起。
- **右键胶囊或系统托盘图标**：
  - 切换定位模式：`自由位置` / `吸附灵动岛左侧` / `吸附灵动岛右侧`
  - 切换灵动岛隐藏策略：`回退顶部位置` / `跟随隐藏`
  - 单独开关 Codex / Antigravity / Claude 监控
  - 开关全屏自动隐藏、开机自启（`HKCU\...\Run`）、立即刷新、退出

---

## 目录结构

```text
ai-quota-pill/
├── app.manifest            # PerMonitorV2 DPI 与 UTF-8 ActiveCodePage 清单
├── build.rs                # MSVC 链接时自动嵌入清单
├── scripts/build.ps1       # 一键测试、Release 编译与便携包打包脚本
└── src/
    ├── main.rs             # 入口、单实例互斥体与 --probe 诊断模式
    ├── app.rs              # 主悬浮窗口、高刷缓动跟随、悬停展开与拖拽交互
    ├── backdrop.rs         # 原生 Win32 Acrylic 圆角背板窗口
    ├── renderer.rs         # Direct2D / DirectWrite 矢量图标、圆环与详情卡片渲染
    ├── island.rs           # Windhawk DynamicIslandBackdrop 精确追踪与全屏检测
    ├── tray.rs             # 内存生成托盘图标与右键菜单
    ├── config.rs           # 配置持久化与开机自启管理
    ├── process.rs          # Win32 ToolHelp 轻量进程快照
    ├── http_client.rs      # 原生 WinHTTP（支持系统代理 + 硬编码 127.0.0.1 回环隔离）
    ├── models.rs           # 统一配额模型与时间/Token 格式化
    └── providers/
        ├── mod.rs          # 后台差异轮询调度线程
        ├── codex.rs        # Codex wham/usage + 本地 jsonl 兜底
        ├── antigravity.rs  # Antigravity 本机回环配额采集
        └── claude.rs       # Claude 纯本地只读统计（零网络依赖）
```

## License

MIT License
