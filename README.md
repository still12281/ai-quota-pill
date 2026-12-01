# AI Quota Pill

[![Platform](https://img.shields.io/badge/Platform-Windows%2011%20x64-0078D6?style=flat-square&logo=windows11)](https://github.com/still12281/ai-quota-pill)
[![Language](https://img.shields.io/badge/Rust-Win32%20%2B%20Direct2D-DEA584?style=flat-square&logo=rust)](https://www.rust-lang.org/)
[![Binary](https://img.shields.io/badge/Portable%20EXE-0.60%20MB-29CC9E?style=flat-square)](#实测资源占用)
[![License](https://img.shields.io/badge/License-MIT-blue?style=flat-square)](LICENSE)

极简、超轻量的 **Windows 11 原生磨砂悬浮胶囊**，实时监控本机运行中的 AI 客户端配额（**Codex / Antigravity / Claude**），支持跨双屏高 DPI 自由拖拽与 **Windhawk `Dynamic Island for Windows`** 实时无缝吸附避让。

纯 **Rust + 原生 Win32 / Direct2D / DirectWrite / WIC / WinHTTP** 编译，无 Electron、无 WebView2、无 .NET/Python 外部运行时依赖，单文件便携 EXE 仅 **0.60 MB**。

---

## 目录

- [核心特性](#核心特性)
- [实测资源占用](#实测资源占用)
- [系统架构与关键 Win32 设计](#系统架构与关键-win32-设计)
- [数据源契约与安全隐私边界](#数据源契约与安全隐私边界)
- [交互与快捷键速查](#交互与快捷键速查)
- [开发者快速开始](#开发者快速开始)
- [配置 Schema 说明](#配置-schema-说明)
- [扩展新的 AI Provider](#扩展新的-ai-provider)
- [License](#license)

---

## 核心特性

- **原生 Acrylic 双层磨砂胶囊**：复刻 Windhawk 灵动岛的 `Graphite` 暗色毛玻璃质感与 36dp 圆角比例，支持 Per-Monitor DPI V2（实测 100% / 150% 混合双屏拖拽无模糊）及 Windows 11 UTF-8 Beta（Code Page 65001）零乱码。
- **按需动态出现**：基于 Win32 ToolHelp 轻量进程快照，**仅展示当前后台正在运行的 AI 工具**；全部未运行时自动隐藏仅留系统托盘。
- **方案 B 紧凑胶囊 + 悬停磨砂详情卡**：
  - 收起态优先展示 5 小时短窗口已用百分比与颜色编码迷你配额环（`<65%` 翡翠青 / `65~85%` 琥珀黄 / `≥85%` 珊瑚红）。
  - 鼠标悬停后在胶囊下方 6dp 处滑出同材质独立磨砂卡片，展示 5 小时 / 7 天窗口进度条、Antigravity 全模型组配额、重置倒计时、**多久前刷新**相对计时（每秒本地刷新），以及底部 **`吸附左侧` / `吸附右侧` / `立即刷新`** 快捷按钮。
- **官方原生图标运行时动态提取**：通过 `QueryFullProcessImageNameW` + `PrivateExtractIconsW` / WIC，运行时直接从本机已安装的 Codex / Antigravity / Claude 客户端加载官方 64×64 高清图标（零闭源图标资产入库，100% 开源合规），并内置 Anthropic 12 瓣标准星芒等精准 Direct2D 矢量兜底。
- **Windhawk 灵动岛高精度吸附 & 磁吸回归**：实时追踪 `DynamicIslandBackdrop` 窗口并集边界，在灵动岛悬停变宽/收起变窄时以 ~120Hz 指数阻尼平滑避让；自由拖走后，再次拖回灵动岛左右边缘松手即可**自动磁吸回弹**。
- **全屏自动避让 & 一键显隐**：自动检测全屏游戏 / 视频 / 演示模式隐藏；支持 `Ctrl + Alt + Q` 或左键单击托盘图标一键显隐，配合「灵动岛隐藏时跟随隐藏」可与 Windhawk `Ctrl + Alt + D` 同步一键显隐。

---

## 实测资源占用

基于 Windows 11 x64（双屏 1080p@100% + 1440p@150%，开启 Windhawk 灵动岛吸附模式）下 Release 产物实测：

| 指标 | 实测数值 | 说明 |
| :--- | :--- | :--- |
| 单文件 EXE 体积 | **0.60 MB** (`630 KB`) | LTO + `strip = true`，零外部 DLL/运行时依赖 |
| 便携 ZIP 体积 | **0.31 MB** (`325 KB`) | 含 EXE、`README.md`、`LICENSE` |
| 私有独占内存 (Private Memory) | **~5.6 ~ 14.7 MB** | 稳态启动 ~5.6 MB，完整交互桌面态（含 DWM/WIC/TLS/字体缓存）~14.7 MB |
| 总工作集 (Working Set) | **~21.4 ~ 42.9 MB** | 含 Windows 共享系统 DLL（`d2d1`/`dwrite`/`winhttp`/`dwmapi`）映射 |
| 稳态空闲 CPU 占用（v0.1.1） | **~5.2 ms/s（任务管理器 `0%`）** | 句柄缓存 + O(1) 单文件 `stat` 监听 + 4s 进程快照，较 v0.1.0 降低 ~83% |
| 依赖 Crate 数量 | **4 个直接依赖** | `windows 0.58`、`serde`、`serde_json`、`chrono` |

---

## 系统架构与关键 Win32 设计

```mermaid
flowchart LR
    subgraph Poller["后台采集线程 (src/providers/)"]
        PROC["ToolHelp32 进程快照<br/>2s 扫描"] --> CODEX["Codex 双通道<br/>2s 本地 JSONL + 4m wham/usage"]
        PROC --> AGY["Antigravity 回环<br/>10s 127.0.0.1 RPC"]
        PROC --> CLAUDE["Claude 纯本地<br/>5s stats-cache + JSONL"]
    end

    Poller -- "Arc&lt;SharedPollerState&gt; + PostMessageW" --> UI

    subgraph UI["UI 线程 (src/app.rs)"]
        ISLAND["Windhawk 追踪 & 全屏检测<br/>(src/island.rs)"] --> LAYOUT["高刷阻尼插值 & 布局计算"]
        LAYOUT --> OVERLAY["前景 Overlay 窗口<br/>WS_EX_LAYERED + Direct2D/DWrite"]
        LAYOUT --> BACKDROP["双 Acrylic 背板窗口<br/>SetWindowCompositionAttribute + HRGN"]
        ICONS["WIC 官方图标提取<br/>(src/icons.rs)"] --> OVERLAY
        TRAY["系统托盘 & 自动收起右键菜单<br/>(src/tray.rs)"] --> UI
    end
```

### 面向开发者的 4 个关键 Win32 实现细节

1. **为什么使用「双层窗口」实现 Acrylic 圆角胶囊？**
   - 在 Windows 10/11 上，带有 `WS_EX_LAYERED` + `UpdateLayeredWindow` 的透明窗口无法同时应用 `SetWindowCompositionAttribute(ACCENT_ENABLE_ACRYLICBLURBEHIND)`。
   - 本项目复用与 Windhawk 灵动岛一致的方案：
     - **底层背板（`src/backdrop.rs`）**：独立非 owned `WS_POPUP`（不设 `WS_EX_LAYERED`，加 `WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`），通过 `WCA_ACCENT_POLICY (flags = 0x10)` + `CreateRoundRectRgn` 裁剪出胶囊与展开卡片的真 Acrylic 模糊。
     - **前景内容层（`src/renderer.rs`）**：`WS_EX_LAYERED` 窗口通过 Direct2D `ID2D1DCRenderTarget`（`D2D1_RENDER_TARGET_TYPE_SOFTWARE`，避免加载数十 MB GPU 驱动栈）绘制到 32bpp PBGRA DIBSection，经 `UpdateLayeredWindow` 合成；每次同步将背板 `SetWindowPos` 严格置于 Overlay 正后方。
2. **为什么吸附 Windhawk v1.4.0 不能只追踪 `Windhawk.DynamicIslandForWindows`？**
   - 经核查 `dynamic-island-for-windows` v1.4.0 源码，其主窗口启用了 `UsesFixedStage = true`，是一个**固定约 936×364px 的透明大舞台**，灵动岛展开/收起时主窗口 `GetWindowRect` 不会改变。
   - 因此 `src/island.rs` **优先追踪可见的 `DynamicIslandBackdrop` 窗口并集外接矩形**（支持分体双胶囊并实时反映展开/收起宽度），仅在无背板时回退主窗口估算；同时记忆灵动岛收起态高度作为垂直居中基准，防止灵动岛向下展开为媒体大卡片时额度胶囊跟着下坠。
   - **低功耗句柄缓存（v0.1.1）**：常规帧直接对缓存的 1~2 个 `DynamicIslandBackdrop` 句柄调用 `IsWindowVisible` + `GetWindowRect`（< 0.01ms，零堆分配），仅在句柄失效或每 1.5s 通过栈上 UTF-16 比对刷新一次 `EnumWindows`，静止态 50ms 节能退避、动 1px 瞬间切回 ~120Hz 阻尼插值。
3. **右键菜单失焦与移出自动关闭的 Win32 陷阱**
   - 若直接以带 `WS_EX_NOACTIVATE` 的悬浮窗口调用 `TrackPopupMenu`，点击外部或移走鼠标时菜单容易残留。
   - `src/app.rs` 使用一个独立的隐藏可激活宿主窗口 `AiQuotaPill.MenuHost` 承载菜单并转发 `WM_COMMAND`；右键前立即收起悬停卡片，菜单开启期间通过 `#32768` 窗口矩形检测鼠标距离，远离菜单 > 64px 持续 240ms 即自动调用 `EndMenu()` 收起。
4. **零 Tokio / 零 OpenSSL：纯原生 WinHTTP 隔离网络层**
   - `src/http_client.rs` 直接封装 Windows 原生 `WinHttp*` API：外网路径自动读取环境变量与 `WinHttpGetIEProxyConfigForCurrentUser` 系统代理；回环路径从函数签名级别**硬编码主机为 `"127.0.0.1"`**、强制 `WINHTTP_ACCESS_TYPE_NO_PROXY`，并仅对本机回环 HTTPS 允许跳过自签证书校验。

---

## 数据源契约与安全隐私边界

**核心安全红线**：
- 绝不修改、覆盖或续期任何 AI 客户端的登录凭据文件；
- 零第三方遥测、零统计上报、零云端同步；
- 仅在检测到目标进程运行时才读取对应数据源。

| 模块 | 进程匹配 | 读取路径 / 端点 | 刷新策略与防风控机制 | 安全边界 |
| :--- | :--- | :--- | :--- | :--- |
| **Codex**<br>`src/providers/codex.rs` | `codex.exe`<br>`ChatGPT.exe` | **主源**：只读 `%USERPROFILE%\.codex\auth.json` (`tokens.access_token`, `tokens.account_id`) → GET `https://chatgpt.com/backend-api/wham/usage`<br>**实时/兜底**：只读 `%USERPROFILE%\.codex\sessions\**\*.jsonl` 尾部 `event_msg` / `token_count` 的 `rate_limits` | **双通道融合**：每 **2s** 零开销监测最新 `.jsonl` 文件尺寸/mtime（做任务时秒级跟进，0 网络请求）+ 每 **240s（4 分钟）** 联网校准一次；手动刷新带 **30s 冷却**；遇 HTTP 429 自动 **60s → 900s 指数退避**并自动降级本地日志 | 仅只读凭据，不续期；支持系统代理 |
| **Antigravity**<br>`src/providers/antigravity.rs` | `Antigravity.exe`<br>`agy.exe` | 扫描 `%USERPROFILE%\.gemini\antigravity\daemon\hub_*.json`（存活 PID 优先）→ POST `https://127.0.0.1:<httpsPort>/exa.language_server_pb.LanguageServerService/RetrieveUserQuotaSummary` | 每 **10s** 轮询 + 悬停展开即刷（实测单次 RPC `4.9ms`，读取本机 `language_server.exe` 内存缓存，不穿透上游后端）；自动将 `remainingFraction` 换算为 `used_percent = (1 - remainingFraction) * 100` | **代码级硬编码仅限 `127.0.0.1` + 禁用代理**，绝不外连，不回退 Gemini CLI |
| **Claude**<br>`src/providers/claude.rs` | `claude.exe` | 只读 `%USERPROFILE%\.claude\stats-cache.json`、当日 `%USERPROFILE%\.claude\projects\**\*.jsonl`（及预留非凭据 `quota-cache.json`） | 每 **5s** 本地检测 + 悬停展开即刷；展示今日 Token/消息统计与历史累计（无官方百分比缓存时胶囊显示今日紧凑 Token 或 `本地`） | **编译期零网络隔离**：模块不导入 `http_client`，绝不读 OAuth Token，绝不连 `api.anthropic.com` |

---

## 交互与快捷键速查

| 操作 | 效果 |
| :--- | :--- |
| **鼠标悬停胶囊** | 平滑向下展开磨砂详情卡片，并静默触发本地/回环即时刷新 |
| **左键按住胶囊拖拽** | 拖动 > 5px 自动切入自由位置，跨双屏摆放并自动保存坐标 |
| **拖拽回灵动岛左/右边缘松手** | 自动**磁吸回归**并锁定吸附对应侧（水平 ≤ 48dp、垂直 ≤ 56dp） |
| **点击卡片底栏按钮** | 一键切换 `吸附左侧`、`吸附右侧` 或 `立即刷新` |
| **右键胶囊 / 卡片 / 托盘图标** | 打开设置菜单（切换模式、灵动岛隐藏策略、模块开关、全屏避让、开机自启、退出）；移出菜单或点外部自动关闭 |
| **`Ctrl + Alt + Q`** 或 **左键单击托盘图标** | 一键隐藏 / 恢复额度胶囊（仅留托盘） |
| **`Ctrl + Alt + D`**（Windhawk 热键） | 在菜单开启「灵动岛隐藏时：跟随隐藏」后，可与灵动岛同步一键隐藏 / 恢复 |

---

## 开发者快速开始

### 环境要求

- Windows 11 (x64)
- Rust 工具链（`stable-x86_64-pc-windows-msvc`，建议 Rust 1.85+）
- Visual Studio 2022 Build Tools（MSVC 链接器 + Windows SDK）

### 常用命令

```powershell
# 1. 运行单元测试
cargo test

# 2. 命令行诊断模式（不启动悬浮窗，直接打印进程检测、图标提取、灵动岛窗口与三大数据源实测结果）
cargo run -- --probe

# 3. 自动化 GUI 冒烟运行（运行 3.5 秒后自动干净退出，验证渲染、内存与退出码）
cargo run --release -- --smoke-ms=3500

# 4. 一键测试、Release 编译并打包便携单文件 + ZIP（输出至 dist/）
pwsh -NoProfile -ExecutionPolicy Bypass -File .\scripts\build.ps1
```

### `--probe` 诊断输出示例

```text
=== AI Quota Pill Diagnostic Probe ===
Running AI processes: codex=true, antigravity=true, claude=false
Windhawk Dynamic Island: found (backdrop=true) rect=(770,8,1150,44) size=380x36

[Codex] enabled=true running=true source=实时接口 pill=9% icon=native(64x64)
  plan: Plus
  - 5 小时窗口: 9.0% (4小时46分 后重置)
  - 7 天窗口: 75.0% (31分钟 后重置)
  updated: 22:23:30 (刚刚刷新)

[Antigravity] enabled=true running=true source=本机回环 pill=25% icon=native(64x64)
  - Gemini · 5 小时: 24.5% (3小时40分 后重置)
  - Gemini · 7 天: 78.1% (2天3小时 后重置)
  - 第三方模型 · 5 小时: 0.0% (重置时间未知)
  - 第三方模型 · 7 天: 0.0% (重置时间未知)
  note: 127.0.0.1:64548
  updated: 22:23:30 (刚刚刷新)
```

### 目录结构

```text
ai-quota-pill/
├── app.manifest            # PerMonitorV2 DPI + UTF-8 ActiveCodePage 清单
├── build.rs                # MSVC 链接时通过 /MANIFEST:EMBED 自动嵌入清单
├── Cargo.toml              # 极简 4 依赖 + Release LTO/Strip 配置
├── scripts/build.ps1       # 一键单测、Release 编译与 dist 便携包构建脚本
└── src/
    ├── main.rs             # 入口、单实例互斥体、--probe / --smoke-ms CLI 入口
    ├── app.rs              # Overlay 窗口、高刷跟随、悬停卡片、拖拽磁吸、热键与菜单宿主
    ├── backdrop.rs         # 原生 Win32 Acrylic 圆角背板窗口 (SetWindowCompositionAttribute)
    ├── renderer.rs         # Direct2D / DirectWrite 胶囊、圆环、品牌图标与展开卡片渲染
    ├── icons.rs            # Windows WIC + PrivateExtractIconsW 官方原生图标动态提取
    ├── island.rs           # Windhawk DynamicIslandBackdrop 追踪、多屏 DPI 与全屏检测
    ├── tray.rs             # 内存生成 32x32 托盘图标、Win32 上下文菜单与自动收起辅助
    ├── config.rs           # %APPDATA%\ai-quota-pill\config.json 原子持久化与开机自启
    ├── process.rs          # ToolHelp32 进程快照与 QueryFullProcessImageNameW 路径解析
    ├── http_client.rs      # 原生 WinHTTP（系统代理外网路径 + 硬编码 127.0.0.1 回环路径）
    ├── models.rs           # 统一配额模型、倒计时、相对刷新时间与 Token 紧凑格式化
    └── providers/
        ├── mod.rs          # 后台差异轮询调度线程与手动刷新防抖
        ├── codex.rs        # Codex 双通道（2s 本地 JSONL 实时增量 + 4m wham/usage 校准）
        ├── antigravity.rs  # Antigravity 严格 127.0.0.1 回环采集
        └── claude.rs       # Claude 纯本地只读统计（零网络导入）
```

---

## 配置 Schema 说明

配置文件位于 `%APPDATA%\ai-quota-pill\config.json`（首次修改设置后自动原子写入）：

```json
{
  "dock_mode": "island_right",
  "island_hidden_behavior": "fallback_top",
  "free_x": 1263,
  "free_y": 25,
  "dock_gap_px": 8,
  "enable_codex": true,
  "enable_antigravity": true,
  "enable_claude": true,
  "hide_on_fullscreen": true,
  "codex_refresh_secs": 240,
  "antigravity_refresh_secs": 10,
  "claude_refresh_secs": 5
}
```

- `dock_mode`: `"free"` | `"island_left"` | `"island_right"`
- `island_hidden_behavior`: `"fallback_top"` | `"follow_hide"`

---

## 扩展新的 AI Provider

1. 在 `src/models.rs` 的 `ProviderKind` 中新增枚举项及品牌配色；
2. 在 `src/process.rs` 中添加目标进程名匹配与可执行路径提取；
3. 在 `src/providers/` 下新建独立采集模块，返回归一化 `ProviderSnapshot`（如需网络访问请通过 `http_client.rs` 显式区分外网/回环，纯本地模块禁止引入 `http_client`）；
4. 在 `src/icons.rs` 与 `src/renderer.rs` 中补充原生图标加载逻辑与 Direct2D 矢量兜底。

---

## License

[MIT License](LICENSE) — 自由使用、修改与分发。项目不包含任何第三方闭源图标或专有二进制文件，所有客户端品牌图标均在用户本机运行时动态读取。
