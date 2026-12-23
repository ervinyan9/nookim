# 桌角（Nookim）开发交接文档

> **归档提示**：本文为早期架构交接记录，最新下一阶段发车基线与范围已收口至 [docs/roadmap-next-phase.md](roadmap-next-phase.md)（已移除 Quick AI / `rmcp` MCP 网关计划项）。
>
> 更新时间：2026-12-19
> 用途：跨设备 / 跨会话无缝接手开发。接手前建议按顺序快速浏览本文件 → [design/prototype.html](../design/prototype.html) → [docs/architecture.md](architecture.md) → [docs/design-system.md](design-system.md)。

---

## 一、仓库与环境快照

| 项目 | 当前事实 |
| :--- | :--- |
| **仓库名称** | `ervinyan9/nookim`（GitHub 开源仓库） |
| **Remote** | `https://github.com/ervinyan9/nookim.git` |
| **分支** | `main` |
| **本机工作区** | `~/projects/nookim` |
| **已验证工具链** | macOS + `rustc 1.100.1` / `cargo 1.100.1` + Xcode CLT |
| **核心 UI 依赖** | `gpui = "0.3.0"`、`gpui_platform = { version = "0.3.0", features = ["font-kit"] }` |

> 提醒：新设备拉取仓库后，可根据自身平台配置 `config/` 下的本地路径与快捷键。

---

## 二、已敲定的核心产品与架构决策

### 1. 技术路线（全栈 Rust，双端视觉严格一致）
- **UI 层**：`GPUI 0.3` + `gpui-component`（计划接入），macOS 直连 Metal、Windows 直连 DirectX 11，一套代码确保双端严格一致。
- **架构模式**：微内核骨架（`nookim-kernel`）+ 正交隔离模块（`modules/mod-*`）+ 极薄系统适配层（`nookim-platform`）。
  - 模块之间**严禁互相依赖**，只能单向依赖 `nookim-sdk`；跨模块协作走内核 `Capability` 意图路由。
  - 模块支持**动态开启/关闭**，关闭后立即从搜索路由、后台任务、热键与 MCP 暴露中卸载；单模块纯 Rust Panic 由 `catch_unwind` 原地熔断。
- **底层边界防护铁律（已通过独立审计落盘，详见 [docs/architecture.md](architecture.md)）**：
  1. 主进程强制**普通用户权限**运行（Windows `asInvoker`），遇管理员窗口时 `Auto-Paste` 优雅降级为仅复制并提示；
  2. `objc2` 包裹 `NSException` 捕获，`AXUIElement` / Win32 跨进程消息设 `≤ 250ms` 超时；重型 OCR / `iroh` 网络后续走同二进制 Worker 子进程托管；
  3. 截屏遮罩 / 取色放大镜关闭即彻底销毁 GPU Swapchain，多屏截屏每屏独立 1:1 DPI 窗口，OCR 热区统一归一化为左上角原点 `[0.0, 1.0]`；
  4. `iroh` P2P 隔空传送（`mod-drop`）必须等连接升级为 `Direct` 后才放行文件流，超时仍处 `Relay` 立即中止并提示直连失败；
  5. 剪贴板/草稿敏感内容本地加密且开启 SQLite `secure_delete = ON`，命中疑似高熵凭据/私钥硬性阻断外发云端翻译/AI；
  6. 外部 MCP 默认零暴露，仅通过 `stdio` CLI 桥接本机受权限保护的 Unix Socket / Named Pipe，高危操作须人工按键确认。

### 2. 视觉语言与交互原型（已定稿）
- **定稿原型**：[design/prototype.html](../design/prototype.html)（拟真 macOS 桌面环境，内置可隐藏的「演示场景」浮条，涵盖全部已确认视图与交互）。
- **材质配色**（详见 [docs/design-system.md](design-system.md)）：
  - 深色默认：**烟熏钛灰（Smoked Titanium）**
  - 浅色默认：**阳极亮银（Anodized Silver）**
- **已明确的设计底线**：
  - **禁用红绿圆点色块**替代语义图标；状态统一用 Lucide 线性图标 + 精炼中文短词表达；
  - **外部应用 vs 内置工具视觉分层**：外部软件用真实应用圆角图标 + 名称，桌角内置工具用单色线性图标 + 精炼文字；
  - **顶栏纯净**：搜索栏左侧仅搜索/返回图标，右侧仅在有输入时显示清空按钮；
  - **上下文快捷入口（免找软件）**：输入网址直接弹出指定浏览器打开（Chrome / Edge / Safari / 豆包浏览器 / 无痕 / Markdown / 隔空）；输入普通关键词直达 Google / GitHub / Edge / 翻译；输入目录名选访达 / VS Code / Antigravity / 终端；输入 `> 命令` 直接运行；输入 `ssh` 筛选主机；输入 `bm ` 或无前缀直搜浏览器书签。

---

## 三、完整功能模块版图（均计划可独立启停）

- **启动与直达**：应用与常用目录（核心锁定）、**浏览器书签检索**（只读 Chromium JSON 无前缀融合直搜 + 可选 `bm ` 前缀；Safari 因需完全磁盘访问权限默认关闭）、网址选浏览器快捷入口、终端命令直跑（`> cmd`）。
- **系统与开发效率**：窗口分屏管理（对标 Rectangle，含二分/三分/四角/多屏/恢复）、`localhost:<端口>` 快捷别名直达、`nookim notify` Agent 通知 CLI/IPC、**SSH Config 管理**（只读 `~/.ssh/config` 主机元数据，绝不读私钥正文）、开发端口/进程速查（独立 `mod-proc`，已落地）。
- **信息流与跨设备**：剪贴板历史（含自动回贴与上下文秒荐）、常用语 Snippets（仅桌角输入框内展开，不挂全局键盘钩子）、多页签草稿纸、暂存格 Stash（需补 `NSDraggingSession` / `DoDragDrop` 原生拖出）、隔空传送 Drop（`iroh` P2P）。
- **计算与文本**：实时计算 / 单位 / 离线汇率（`fend-core`）、智能识别微工具（时间戳/编码/JWT/色值/UUID）、JSON 格式化、文字统计、Mock 假数据（`fake`）。
- **视觉与语言**：截屏 / 桌面钉图 / 本地 OCR 与翻译（外置按需下载 `PP-OCRv5 mobile` + `Hy-MT3-1.8B`）。
- **明确不做**：Quick AI 流式控制台与外部 `rmcp` MCP 网关（已从后续路线移除）。

---

## 四、当前代码实现状态

### 已有 Workspace 目录
```text
nookim/
├── Cargo.toml / Cargo.lock / .gitignore / README.md
├── design/prototype.html                # 已定稿的拟真 macOS 桌面交互原型（含全部核心场景）
├── docs/
│   ├── product-brief.md                 # 产品需求简报（已同步 SSH Config 与浏览器书签）
│   ├── architecture.md                  # 微内核架构、契约、风险管控铁律
│   ├── design-system.md                 # 烟熏钛灰/阳极亮银规范与布局自检清单
│   ├── competitor-research.md           # 竞品调研（uTools / HapiGo / Raycast）
│   └── handoff.md                       # 本交接文档
├── crates/
│   ├── nookim-sdk/                      # 纯契约层：NookimModule、Manifest、UiSurface、PermissionReport、NormalizedRect
│   ├── nookim-platform/                 # macOS / Windows / fallback 适配层（已接 macOS 只读 AX/录屏/SecureInput 体检）
│   ├── nookim-kernel/                   # ScopedStorage(WAL+secure_delete)、guardrails(64KB截断+密钥嗅探)、router(nucleo+pinyin)、ModuleSupervisor(Panic隔离+动态启停+MCP门控)
│   ├── nookim-shell/                    # 早期 GPUI 0.3 烟熏钛灰/阳极亮银浮窗骨架（待按 design/prototype.html 重构）
│   └── nookim-app/                      # 二进制入口（支持 `--doctor` 权限体检）
└── modules/
    ├── mod-system-doctor/               # 核心锁定权限体检模块
    └── mod-quick-run/                   # 示范可启停模块（URL 与 `> ` 命令入口）
```

### 已验证项与未验证项
- **已验证（macOS）**：
  - `cargo check --workspace` 与 `cargo test --workspace` 通过（`nookim-kernel` 2 个单元测试覆盖故障隔离、动态启停、密钥嗅探、命名空间隔离）。
  - `cargo run -p nookim-app -- --doctor` 实机成功读取系统只读权限状态。
  - `design/prototype.html` 内联 JS 语法校验通过（`node --check`）。
- **未验证 / 已知待办**：
  - `nookim-shell` 目前是早期最小骨架，**尚未按最新版 [design/prototype.html](../design/prototype.html)（去红绿点、Lucide 图标、真实应用图标、分组快捷入口、各子视图模板）重构**。
  - `font-kit` 已在 [Cargo.toml](../Cargo.toml) 开启并编译通过，但重启后尚未由用户二次目测确认文字渲染与输入框交互。
  - 全局热键唤出、真实应用扫描与图标提取、Auto-Paste 按键回贴、Windows 平台分支实测均尚未接入。

---

## 五、已踩过的关键坑（接手必看，别重复踩）

1. **`gpui 0.3` 打开窗口返回异步 `Task`**：必须 `.detach()` 或持有该 Task，否则窗口会立刻被取消导致“进程在 Dock 里跑着但没窗口”。
2. **`gpui_platform 0.3` 默认未开启 `font-kit`**：不加 `features = ["font-kit"]` 时 macOS 上所有文字会渲染为空白占位框。
3. **内置 0-Key HTTP 客户端**：不再依赖外部 `curl` / `curl.exe` 子进程；天气（`ipwho.is` + `Open-Meteo`）与汇率缓存统一走内置纯 Rust `ureq`。
4. **每次交付 UI 改动时用户偏好**：用户希望**先确认网页原型、再落地原生 UI**，且原生端每次完成改动后要**确保程序处于可运行状态**便于直接查看实物。

---

## 六、接手后的推荐开发顺序

1. **对齐原型重做 `nookim-shell` 顶层壳**：
   - 按 [design/prototype.html](../design/prototype.html) 与 [docs/design-system.md](design-system.md) 清理现有红绿点、补齐标准 Lucide SVG 图标渲染与 `CommandBar` / 分组候选 / `MasterDetail` / `DualPane` / `DropGrid` / `StreamConsole` 模板、`⌘K` 动作面板、收拢/展开态。
   - 接入 `global-hotkey`（热键唤出前第 0 毫秒快照前序前台窗口句柄）与 `tray-icon` 托盘常驻。
2. **落地第一批每日必用真实模块（立竿见影替代多个工具）**：
   - `mod-launcher`：扫描 macOS 应用（含 `/System/Applications`、`~/Applications` 与 `zh-Hans` 本地化名称）并异步缓存真实图标 + 常用文件夹直达 + **输入网址指定浏览器打开（Chrome / Edge / Safari / 豆包）**。
   - `mod-bookmarks`：只读解析 Chromium 系 `Bookmarks` JSON，支持无前缀融合直搜 + `bm ` 前缀 + `mtime` 热加载。
   - `mod-quick-run` 增强：粘贴终端命令一键确认运行并流式展示输出。
   - `mod-ssh`：只读解析 `~/.ssh/config`，支持 `ssh` 前缀筛选、终端连接、VS Code Remote SSH。
3. **第二批桌面效率模块**：
   - `mod-window-mgr`（`AXUIElement` 设 250ms 超时 + 记住原位可恢复）、`mod-clipboard`（Keychain 加密 + 隐私源忽略 + 密钥外发熔断）、`mod-calc`（`fend-core` 50ms 中断 + 离线汇率）、`mod-devtools` / `mod-proc`（已落地）。
4. **第三批视觉与跨端闭环**：
   - `mod-capture`（每屏独立 Overlay + `uni-ocr` 归一化热区 + 冻结帧取色 + 钉图销毁 Swapchain）、`mod-translate`、`mod-stash`（原生拖出）+ `mod-drop`（`iroh` 两阶段 `Direct` 门控）。
5. **Windows 端补齐与联调**：补全 `nookim-platform/src/windows.rs`（UIPI 特权检测、DWM 边框补偿、OLE 拖出、MSIX 应用扫描），并在 Windows 实机编译验证。
