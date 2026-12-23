# 桌角（Nookim）技术架构设计

## 一、架构核心目标

1. **双端像素级一致**：基于 `GPUI` + `gpui-component` 底层 GPU 渲染（macOS Metal / Windows DirectX 11），一套 Rust 代码统管双端视觉、动画与全键盘交互。
2. **顶层骨架恒定**：主窗口外框、顶栏输入区（`CommandBar`）、底栏动作坞（`ActionBar` / `Cmd+K` 面板）、主题 Token、焦点与自动回贴引擎由顶层统一接管，模块无权篡改全局视觉规范。
3. **模块正交与故障隔离**：模块像卡带一样插在内核骨架上。模块之间**零直接代码依赖**；单个模块崩溃（Panic）、超时或报错会被内核舱壁（Bulkhead）原地熔断，绝不拖垮主程序或其他模块。
4. **随时动态启停**：任何非底座模块均可一键开启或关闭。关闭后必须满足可自动化验收的零残留标准：无活动监听器、无已注册全局热键、无后台定时器、无存活 Worker 子进程、无搜索路由与动作暴露，并释放大型缓存资源。
5. **逻辑与 UI 彻底解耦**：业务逻辑全部下沉为不依赖 `gpui` 的无头服务（Headless Service），UI 通过三级标准视图原语按需承载，一套逻辑同时服务「人类界面、搜索框直达、AI/MCP 调用」。

---

## 二、总体分层架构

```mermaid
flowchart TB
    subgraph TopShell["顶层恒定交互壳 (nookim-shell / GPUI)"]
        Frame["浮窗容器 & 全局焦点路由 & Auto-Paste 自动回贴"]
        CmdBar["统一顶栏：CommandBar (搜索框 / 上下文标签 / 即时结果条)"]
        Templates["标准视图舞台：4 套内置模板 + 受控独立 Overlay 画布"]
        ActBar["统一底栏：状态提示 + ActionPanel (Cmd+K / Ctrl+K)"]
    end

    subgraph Kernel["微内核骨架 (nookim-kernel)"]
        Supervisor["模块管理器 & 故障隔离舱壁 (启停状态机 / catch_unwind / 超时熔断)"]
        Router["混合路由器 (nucleo+pinyin 索引 / SmartDetector 嗅探 / 剪贴板秒荐)"]
        IntentBus["跨模块意图总线 (KernelIntent 能力路由，消除模块间硬依赖)"]
        Storage["命名空间隔离存储 (SQLite Scoped Store & 受管缓存目录)"]
        McpHub["AI 运行时 & rmcp 动态工具网关 (仅暴露已启用模块)"]
    end

    subgraph SDK["统一模块契约层 (nookim-sdk)"]
        TraitDef["NookimModule Trait / Manifest / UiSurface 原语 / Capability 声明"]
    end

    subgraph Modules["可插拔内生模块群 (crates: modules/mod-*)"]
        M1["启动与系统：应用文件夹 / localhost 别名直达 / 窗口分屏 / 端口与进程速查"]
        M2["信息与跨端：剪贴板 / 草稿纸 / 暂存格 (Stash) / 隔空传送 (iroh)"]
        M3["开发与计算：计算汇率 / 智能识别 / JSON / 字数统计 / Mock / Snippets"]
        M4["视觉与语言：截屏钉图 & 点字 OCR / 屏幕取色 / 翻译"]
    end

    subgraph Platform["极薄系统适配层 (nookim-platform)"]
        Mac["macOS (objc2: NSPanel / Accessibility 分屏 / 应用图标 / 隐私剪贴板)"]
        Win["Windows (windows-rs: Win32 DWM / 分屏补偿 / 应用扫描 / 隐私剪贴板)"]
    end

    TopShell <--> Kernel
    Kernel --> SDK
    M1 & M2 & M3 & M4 -.->|仅依赖 nookim-sdk| SDK
    Kernel --> Platform
```

---

## 三、模块隔离与动态启停机制（如何保证互不影响）

### 1. 编译期物理隔离（消除网状耦合）
- 每个功能模块都是 `modules/` 下独立的 Rust Crate（如 `mod-clipboard`、`mod-window-mgr`、`mod-drop`）。
- **依赖铁律**：任何 `mod-*` 只能依赖纯数据结构与接口层 `nookim-sdk` 以及各自的第三方开源算法库，**严禁 `mod-a` 引用 `mod-b`**。
- **跨模块协作走“能力意图（Capability Intent）”**：
  - 例如「截屏模块」提取出一段英文后想调用「翻译」，它不知道翻译模块是否存在，只向内核发送 `KernelIntent::InvokeCapability { cap: Capability::Translate, payload }`。
  - 若用户已关闭「翻译模块」，内核自动在截屏浮层上隐藏“翻译”按钮，零报错、零耦合。

### 2. 运行期分层故障舱壁（纯 Rust 异常拦截 + FFI 超时护栏 + 高危子进程托管）
1. **异常捕获与 FFI 护栏（Panic & Native Exception Containment）**：
   - 内核 `Supervisor` 对模块的纯 Rust 逻辑入口包裹 `std::panic::catch_unwind`；涉及 macOS `objc2` 调用强制包裹 `objc2::exception::catch` 拦截 `NSException`。
   - 所有跨进程系统调用强制设硬超时：`AXUIElement` 统一设置 `AXUIElementSetMessagingTimeout(250ms)`，Windows 跨窗口消息禁用 `SendMessage` 改用 `SendMessageTimeoutW`，防止目标应用无响应拖死桌角。
   - **同二进制 Worker 子进程隔离**：重度原生推理或持续网络模块（OCR 推理引擎、`iroh` 传输节点）支持以 `nookim --worker <mod>` 子进程方式按需拉起——底层 C++/驱动崩掉只死 Worker，且用户关闭模块时直接终止子进程，实现 100% 物理内存归零。
2. **热路径限流与异步隔离（Hot-Path Budget & Async Sandbox）**：
   - GPUI 主线程严禁阻塞 I/O；`ClipboardSnapshot` 仅向嗅探链传递**前 64KB 截断样本 + 元数据 + 延迟读取句柄**，防止复制几十 MB 文本/图片卡死唤出链路；`fend-core` 绑定 `evaluate_with_interrupt` 50ms 计算硬中断。
   - 模块后台任务绑定专属 `CancellationToken`。
3. **存储命名空间与安全擦除（Scoped & Encrypted Storage）**：
   - 采用“单写线程 Actor + 读连接池”串行化访问 SQLite，开启 `PRAGMA secure_delete = ON`。
   - 模块仅可访问 `mod_<id>_` 前缀空间与独立缓存目录；剪贴板历史、Snippets 与草稿正文使用系统凭据库（macOS Keychain / Windows DPAPI）托管密钥进行本地字段级加密。

### 3. 动态开启与关闭状态机
每个模块在内核中维护明确生命周期：`Disabled` ⇄ `Starting` → `Active` → `Stopping` → `Disabled`（异常进入 `Faulted`）。

当用户在模块设置中**关闭**某个模块时，内核按序执行原子卸载：
1. 触发该模块的 `CancellationToken`，停止其后台监听/轮询任务（如停掉 `iroh` 节点）；
2. 自动注销该模块注册的所有**全局快捷键**（如关闭窗口管理后，`⌃⌥←/→` 立即归还系统）；
3. 从主搜索框 `Router`、`SmartDetector` 嗅探链以及 `rmcp` MCP Server 工具清单中移除；
4. 释放模块运行态内存（保留磁盘上的用户配置与历史数据，下次开启秒恢复）。

---

## 四、UI 与业务逻辑怎么抽取？（核心解耦模型）

为了同时做到**“视觉严格统一”**和**“开发新模块极度省力”**，每个模块内部按 **「无头逻辑层 + 三级视图原语」** 抽取：

### 1. 内部纵向切分：Headless Engine + Thin Surface
- **`Engine`（无头逻辑层，纯 Rust，不引入 `gpui`）**：
  - 封装开源库（如 `fend-core`、`xcap`、`iroh`、`uni-ocr`、`fake`），实现纯数据输入输出。
  - 同时作为三个入口的唯一底座：**UI 界面调用**、**后台快捷键静默调用**、**AI / MCP Tool 调用**。
- **`Surface`（视图映射层）**：
  - 不手写底层布局、边距、颜色或键盘事件，而是把 `Engine` 的状态声明为内核提供的 **三级标准 UI 形态（3-Tier UI Surfaces）** 之一。

### 2. 横向归纳：三级 UI 视图原语（覆盖全部 15 个模块）

| 视图层级 | 形态说明 | 模块需要写什么 UI 代码？ | 归属此层级的模块 |
| :--- | :--- | :--- | :--- |
| **Tier 1：内联 / 静默态**<br>`Inline & Headless` | 结果直接呈现在主搜索框下方的即时卡片或标准候选行，或纯后台快捷键静默执行 | **0 行 UI 布局代码**。<br>仅返回结构化的 `CandidateItem`、`InlineAnswerCard` 与 `Action` 列表。 | • 应用与常用文件夹直达<br>• 快捷搜索 (Quicklinks)<br>• 实时计算 / 汇率 / 单位换算<br>• 智能识别微工具 (时间戳/编码/色值)<br>• 窗口分屏管理 (快捷键静默+搜索列表) |
| **Tier 2：标准壳模板态**<br>`Shell Templates` | 复用顶层基于 `gpui-component` 精调的 **5 套标准工作台模板**（支持 `StateStream` 响应式异步流刷新），键盘导航、`Cmd+K` 动作坞、主题样式全自动继承 | **不碰像素与样式**。<br>仅实现对应模板的数据源或异步状态流接口。 | • **`MasterDetail`（左列表+右预览）**：剪贴板历史、常用语 Snippets、开发端口/进程速查、Mock 假数据<br>• **`DualPane`（双栏输入/输出）**：JSON 格式化 (带高亮折叠)、文本翻译、文字统计<br>• **`MultiTabEditor`（多页签编辑）**：草稿纸<br>• **`DropGrid`（拖拽卡片托盘）**：暂存格 (Stash)、隔空传送 (Drop)<br>• **`StreamConsole`（流式时间线）**：Quick AI 与 Agent 多步工具串联 |
| **Tier 3：独立浮窗画布态**<br>`Custom GPUI Overlay` | 脱离主搜索面板、在屏幕任意位置绘制的透明全屏/置顶交互层 | **使用 GPUI 画布自绘交互区**，但复用顶层统一的 `Theme` Token、气泡组件与 `KernelIntent` 总线。 | • 截屏框选 + 钉图浮窗 + **点字 OCR / 原地翻译热区**<br>• 屏幕取色像素放大镜 (Eyedropper Loupe) |

> 这套抽取方式的直接收益：**85% 以上的模块完全不需要自己排版画界面**，天然杜绝了不同模块字体、间距、快捷键手感不一致的问题；未来加一个新开发小工具，只需写百来行纯 Rust 逻辑填进 Tier 1 或 Tier 2 模板即可。

---

## 五、统一模块契约草案（`nookim-sdk`）

```rust
pub enum SupportedOs {
    All,
    WindowsOnly,
    MacOsOnly,
}

/// 模块静态元信息（无论模块是否启用，内核启动时均可零开销读取，用于展示模块开关列表）
pub struct ModuleManifest {
    pub id: &'static str,                  // 如 "builtin.clipboard"
    pub name: &'static str,                // 如 "剪贴板历史"
    pub description: &'static str,
    pub supported_os: SupportedOs,         // 平台作用域（如 Windows 独有 Mac 键位模块声明为 WindowsOnly）
    pub triggers: &'static [&'static str], // 搜索触发词/别名（内核自动生成拼音/简拼索引）
    pub capabilities: &'static [Capability], // 对外声明可处理的意图，如 [Capability::Translate]
    pub default_enabled: bool,
    pub core_locked: bool,                 // 仅应用启动底座为 true，其余模块均可自由关闭
}

/// 每个可插拔模块实现的统一骨架契约
#[async_trait]
pub trait NookimModule: Send + Sync + 'static {
    fn manifest(&self) -> &ModuleManifest;

    /// 模块启用时调用：挂载后台监听、注册模块专属全局热键、初始化命名空间表
    async fn on_enable(&self, ctx: &ModuleContext) -> Result<()>;

    /// 模块关闭或熔断时调用：清理状态（内核也会自动 cancel 其所有任务与热键）
    async fn on_disable(&self) -> Result<()> { Ok(()) }

    /// 1. 主搜索框输入检索与智能识别（Tier 1 入口）
    fn query(&self, input: &QueryContext) -> Vec<QueryHit> { Vec::new() }

    /// 2. 剪贴板/上下文秒荐钩子（刚复制 JSON/英文/时间戳/图片时返回高优推荐动作）
    fn suggest_on_context(&self, clip: &ClipboardSnapshot) -> Option<ContextSuggestion> { None }

    /// 3. 打开模块专属视图（返回支持 StateStream 响应式更新的 Tier 2 模板句柄，或请求唤起 Tier 3 Overlay）
    fn open_surface(&self, entry_id: &str, payload: Option<Payload>, ctx: &ModuleContext) -> Result<UiSurfaceHandle>;

    /// 4. 执行具体动作（回车、Cmd+K 菜单项、全局热键或跨模块 Capability 调用）
    async fn execute(&self, action_id: &str, payload: Payload, ctx: &ModuleContext) -> Result<ActionOutcome>;

    /// 5. 暴露给内置 AI Agent 与外部 rmcp MCP Server 的结构化工具定义
    fn tools(&self) -> Vec<ToolSpec> { Vec::new() }
}
```

其中 `ActionOutcome` 原生内置两个高频底座手感动作：
- `ActionOutcome::CopyToClipboard(Data)`：仅写入剪贴板并提示。
- `ActionOutcome::AutoPaste(Data)`：**自动隐藏桌角浮窗，并将内容直接粘贴回唤出前的光标窗口**。

---

## 六、开源积木整合总表（拒绝重复造轮子）

| 领域 | 选定开源方案 (Rust Crates) | 在桌角中的职责 |
| :--- | :--- | :--- |
| **GPU UI 与组件** | `gpui` + `gpui-component` | Metal / DX11 120FPS 跨平台渲染、命令面板、虚拟列表、分栏、Tree-sitter 高亮编辑器 |
| **模糊与拼音检索** | `nucleo-matcher` + `pinyin` | 毫秒级英文模糊匹配 + 中文全拼/首字母简拼混合检索 |
| **全局热键 & 托盘** | `global-hotkey` + `tray-icon` + `muda` | 主面板呼出、窗口管理分屏热键、截屏/取色热键与系统托盘菜单 |
| **计算 / 换算 / 汇率** | `fend-core` | 数学表达式、进制、单位换算，配合内核定时缓存的离线汇率表实现实时汇率转换 |
| **剪贴板读写监听** | `clipboard-rs` | 跨平台文本、HTML、图片、文件列表剪贴板监听与回写 |
| **屏幕捕获 & 取色** | `xcap` + `image` | 跨平台显示器/窗口高速抓帧，同时支撑「截屏钉图」与「像素放大镜取色」 |
| **离线多端 OCR** | `uni-ocr`（默认）/ `ocr-rs`（可选） | 默认零体积直调 macOS Vision 与 Windows Media OCR 返回文字与坐标框；可选 PaddleOCR 离线模型 |
| **P2P 隔空传送** | `iroh` + `iroh-blobs` | 局域网直连 + 跨网 QUIC NAT 打洞加密传文件/剪贴板；支持配置“打洞失败即报错，禁大流量中转” |
| **Mock 假数据** | `fake` + `rand` + `uuid` | 一键生成中英文姓名、邮箱、手机号、地址、测试段落、UUID v4/v7 等开发测试数据 |
| **进程与端口速查** | `listeners` (`0.6.1`) + `sysinfo` (`0.40.5`) | 跨平台原生 API 按需获取「TCP 监听端口 → PID → 进程元数据」，零外部子进程、支持进程树安全终止 |
| **本地存储** | `rusqlite` + `serde` | 单文件本地 SQLite 存储（WAL 模式），按模块命名空间隔离历史、Snippets 与配置 |
| **AI & MCP 协议** | `rmcp` + `reqwest` | 官方 Rust MCP SDK 暴露启用模块能力；流式调用大模型 API 驱动 Quick AI 与翻译润色 |

---

## 七、Cargo Workspace 仓库目录规划

```text
nookim/
├── Cargo.toml                  # Workspace 根配置（统一锁版本）
├── crates/
│   ├── nookim-app/             # 二进制入口：组装 Kernel、Shell 与编译进包的内生模块清单
│   ├── nookim-sdk/             # 纯契约层：NookimModule Trait、UiSurface 数据模型、Intent、ToolSpec（零重依赖）
│   ├── nookim-kernel/          # 微内核：Supervisor 启停与异常舱壁、Router、SmartDetector、ScopedStorage、rmcp 网关
│   ├── nookim-shell/           # 顶层 GPUI 交互壳：主浮窗、CommandBar、4 套标准模板渲染器、ActionPanel、Theme
│   └── nookim-platform/        # 极薄 OS 适配层：macOS (objc2) 与 Windows (windows-rs) 窗口/分屏/图标/AutoPaste 实现
└── modules/                    # 互相完全隔离的功能模块（均只依赖 nookim-sdk）
    ├── mod-launcher/           # 应用、常用文件夹直达、快捷搜索 Quicklinks
    ├── mod-bookmarks/          # 浏览器书签检索（只读 Chromium JSON + 文件 mtime 监听，Safari 需显式授权后开启）
    ├── mod-calc/               # 实时计算、单位换算、离线缓存汇率计算 (fend-core)
    ├── mod-detector/           # 智能识别微工具（时间戳、Base64/URL/JWT、色值转换、UUID）
    ├── mod-window-mgr/         # 窗口分屏管理（二分/三分/四角/多屏/恢复/应用忽略）
    ├── mod-clipboard/          # 剪贴板历史（文本/图片/置顶/隐私源忽略 + 高熵密钥外发熔断）
    ├── mod-snippets/           # 常用语与文本片段（主面板搜索与短码展开，不挂全局键盘记录钩子）
    ├── mod-scratchpad/         # 多页签草稿纸
    ├── mod-stash/              # 暂存格（临时文件拖拽托盘 + 原生拖出桥接 + 自动过期）
    ├── mod-drop/               # 隔空传送（iroh P2P 直连门控传文件与剪贴板）
    ├── mod-devtools/           # 纯文本开发微工具：JSON 格式化校验、文字统计、Mock 假数据
    ├── mod-proc/               # ✅ 已落地：跨平台按需开发端口与进程速查/进程树终止（listeners + sysinfo）
    ├── mod-ssh/                # SSH Config 管理（解析 ~/.ssh/config 主机清单，只读元数据，绝不读取私钥正文）
    ├── mod-capture/            # 截屏（每屏独立 Overlay）、钉图、点字 OCR/翻译热区、冻结帧放大镜取色
    └── mod-translate/          # 文本多引擎翻译与大模型流式润色
```

---

## 八、系统底层边界与风险管控铁律（硬性工程约束）

1. **普通用户权限铁律（应对 Windows UIPI）**：
   - 主进程强制以标准普通权限（Windows `asInvoker` / macOS 非 root）运行，**严禁为绕过 UIPI 全局提权**（否则会导致外部文件无法拖入暂存格，且启动的所有日常软件意外继承管理员权限）。
   - 热键按下第 0 毫秒（主面板激活接管中文输入法前）同步快照前序前台窗口句柄与特权等级；若目标窗口为管理员权限，`Auto-Paste` 与窗口分屏自动走**优雅降级路径（仅写剪贴板不注入按键 + 底栏状态微标）**。
2. **macOS TCC 权限与安全输入诊断**：
   - 模块未启用前严禁提前触发对应 TCC 权限弹窗；开发与分发绑定稳定签名证书，内置 `PermissionDoctor` 自动识别重编译后 TCC 签名失配（如截屏仅剩壁纸）并引导一键重置，同时实时检测 `SecureEventInput` 占用进程。
3. **GPU 显存回收与混合 DPI 统一坐标契约**：
   - 截屏遮罩、取色放大镜等临时窗口用完**必须 `destroy` 彻底销毁 Metal/DX11 Swapchain**，严禁 `hide` 驻留显存；取色器默认基于呼出瞬间的冻结快照做 120FPS 放大采样。
   - 多显示器截屏采用**每块物理显示器独立 1:1 DPI Overlay 窗口**；`nookim-platform` 将 macOS Vision（左下原点）与 Windows Media OCR（左上像素）统一转换为**左上角原点 `[0.0, 1.0]` 归一化浮点坐标**，Windows 跨屏分屏执行两段式 DPI 与 `DWMWA_EXTENDED_FRAME_BOUNDS` 阴影补偿。
4. **`Auto-Paste` 五步防竞态与防死循环**：
   - 自写剪贴板附加私有标记跳过历史入库；发键前校验物理修饰键净空、识别终端窗口类别，并采用延迟 CAS 校验（期间用户无新复制才按策略恢复或保留新剪贴板），防止 Electron/远程桌面异步粘贴读到旧内容。
5. **原生拖出补齐**：
   - `nookim-platform` 显式封装 macOS `NSDraggingSession` 与 Windows OLE `DoDragDrop`，确保 `mod-stash` 暂存文件可直接拖出至微信、浏览器与文件管理器。
6. **`iroh` 两阶段直连门控（杜绝偷跑中转流量）**：
   - 信令握手期间严禁直接推送 `iroh-blobs` 文件流；必须在超时窗口（`3s–5s`）内监测到 `ConnectionType::Direct` 升级成功后才放行数据面，超时仍处 `Relay` 则立即断开并提示直连失败；仅接受已配对信任簿（`Ed25519 NodeId`）设备的连接。
7. **敏感凭据外发熔断**：
   - 本地嗅探命中疑似高熵凭据（PEM 私钥、`sk-`/`ghp_`/`AKIA`/Bearer Token/连接串密码）时，**硬性阻断向外部云端翻译或大模型 API 的上下文秒荐**。
8. **MCP 最小暴露与物理按键确认**：
   - **模块启用 ≠ MCP 暴露**（默认外部 MCP 零暴露，需按工具显式开启）。外部通过 `nookim mcp-stdio` 经当前用户专属权限的 Unix Domain Socket（`0600`）/ Windows Named Pipe 通信，**默认严禁监听 localhost TCP/HTTP 端口**。
   - 进程终止（`mod-proc`）、后台截屏、剪贴板全量读取永久禁止外部 Agent 静默执行；任何敏感或变更类调用必须弹出桌角顶层物理确认卡。
9. **双端平台层一致性的编译期与静态强制检查**：
   - `crates/nookim-platform` 中所有双端必选能力统一收口至 `PlatformHal` 或 `PlatformParity`（**禁止默认方法体**），确保 `MacPlatformHal`、`WindowsPlatformHal`、`FallbackPlatformHal` 缺任意一项即在编译期报错。
   - 仓库根目录 [AGENTS.md](../AGENTS.md) 与 [scripts/check-platform-parity.py](../scripts/check-platform-parity.py)（已接入 `.github/workflows/ci.yml`）强制拦截未分类的新增顶层 `pub fn`、默认方法体和过期豁免项；单平台能力（`windows-only` / `macos-only`）与已知缺口（`known-gap`，如 `resize_floating_window`）必须显式登记原因。

---

## 九、分阶段落地路线图

> **2026-12-19 修订说明**：正式开发迭代以 [V1 需求基线与迭代路线（M0 → M5）](v1-baseline.md) 为准，核心调整为以「逐个卸载现有日常工具（M1 替 Flow Launcher → M2 替 Kanata → M3 剪贴板秒荐 → M4 替 Snipaste → M5 个人双端打包）」作为阶段验收标准，并在内核前置 `Action Registry`、`Hotkey Registry` 与四层配置模型。

长期全模块演进全景保留如下：
1. **Phase 1（对应 M0–M1）**：微内核骨架、Action/Hotkey/Config 底座与双端统一启动器。
2. **Phase 2（对应 M2–M3）**：Windows 独有 Mac 键位 Worker、剪贴板历史 + 30 秒空态秒荐 + Auto-Paste 与基础开发识别。
3. **Phase 3（对应 M4–M5）**：多屏框选截屏与桌面钉图、四层配置打包导入导出与双端个人安装分发。
4. **Phase 4（V1 Later 演进）**：按需补齐窗口分屏、点字 OCR/翻译/取色、SSH 管理、暂存格 + `iroh` P2P 隔空传送及 Quick AI / 可选 `rmcp` MCP 薄壳。
