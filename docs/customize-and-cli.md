# 桌角（Nookim）自定义开发、CLI 与 IPC 指南

> 面向希望在桌角骨架上**快速增删模块、替换实现、或接入外部脚本与 Agent** 的开发者。

---

## 一、核心设计：为什么适合自己和 AI 一起改？

- **顶层外壳恒定**：统一的 GPU 浮窗（macOS Metal / Windows DX11）、键盘焦点栈、中文拼音模糊搜索与分层配置。
- **模块彼此正交**：所有功能都在 `modules/mod-*` 下作为独立 crate 存在，彼此**零直接依赖**，只实现轻量的 `NookimModule` Trait。
- **改一块不会炸一片**：内核对模块做了异常捕获与独立启停；AI 只需要理解 `nookim-sdk` 和目标模块本身，就可以安全完成定制。

---

## 二、仓库实际模块一览

### 已落地

| 路径 | 职责 |
| :--- | :--- |
| `crates/nookim-sdk` | 纯契约层：`NookimModule`、`ActionOutcome`、`QueryHit`、`ModuleManifest`、`HotkeySpec` |
| `crates/nookim-platform` | 双端系统适配（macOS / Windows）：热键托盘、截图/钉图、剪贴板、Auto-Paste、系统原生通知与单用户 IPC |
| `crates/nookim-kernel` | 微内核：`ModuleSupervisor` 故障隔离、四层配置 `ConfigService`、`ActionRegistry`、`HotkeyRegistry` |
| `crates/nookim-shell` | 顶层 GPUI 交互壳：主浮窗、搜索框、剪贴板视图、设置中心、截图与钉图画布 |
| `crates/nookim-app` | 桌面主程序与 CLI 子命令入口（`notify`、`ping`、`proc`、`--doctor`、`--worker`、`--export-config` 等） |
| `modules/mod-launcher` | 应用扫描、目录直达、浏览器书签检索、`localhost:<端口>` 快捷别名 |
| `modules/mod-proc` | 跨平台按需进程与端口速查、安全结束进程树（`listeners 0.6.1` + `sysinfo 0.40.5`） |
| `modules/mod-clipboard` | 剪贴板历史、隐私排除、30s 空态秒荐 |
| `modules/mod-screenshot` | 跨屏框选截屏与桌面钉图 |
| `modules/mod-calculator` | 实时计算 |
| `modules/mod-quick-run` | 受控快捷命令 |
| `modules/mod-system-doctor` | 权限与环境体检 |

### 规划中

窗口分屏（`mod-window-mgr`）、SSH Config 只读管理（`mod-ssh`）、草稿纸（`mod-scratchpad`）、暂存格（`mod-stash`）、隔空传送（`mod-drop` / `iroh`）、点字 OCR 与翻译（`mod-translate` / `mod-capture` 增强）、JSON/Mock 开发微工具（`mod-devtools`）、可选 MCP 薄壳（`rmcp`）。

---

## 三、本地服务别名配置（`localhost:<端口>`）

给常用本地服务配一个短别名，唤出桌角输入别名回车即可用浏览器打开。推荐使用 `http://localhost:<端口>`，直接映射固定端口即可，无需额外配置域名或代理。

配置文件位置：
- macOS：`~/.local/share/nookim/config/shared.json`
- Windows：`%LOCALAPPDATA%\Nookim\config\shared.json`

```json
{
  "quicklinks": [
    {
      "id": "ql.local.app",
      "title": "主应用 (localhost:3000)",
      "url_template": "http://localhost:3000",
      "keyword": "app"
    },
    {
      "id": "ql.local.api",
      "title": "调试台 (localhost:4000)",
      "url_template": "http://localhost:4000",
      "keyword": "api"
    }
  ]
}
```

> **跨平台提示**：macOS / Windows 下 `localhost` 可能优先解析 IPv6 `::1`，本地服务监听时建议使用 `localhost` 或兼容 IPv4/IPv6 双栈，避免偶发连接延迟。

---

## 四、CLI 与本机单用户 IPC

### 1. 命令一览

| 命令 | 用途 |
| :--- | :--- |
| `nookim notify --title <标题> [--body <正文>] [--subtitle <副标题>] [--url <链接>] [--json]` | 发送桌面通知。桌角运行中时走本机 IPC（`"via":"ipc"`），未运行时自动直接调用系统原生通知（`"via":"direct"`）。 |
| `nookim ping` | 检查桌角本机 IPC 是否在线。 |
| `nookim proc [端口/关键字/PID]` | 命令行按需查看监听中的本地 TCP 端口、PID 与内存占用（与桌角 `mod-proc` 共用同一份 Rust 逻辑）。 |
| `nookim --doctor` | 输出操作系统、显示器 DPI、权限状态、索引应用数与自启状态。 |
| `nookim --export-config [path]` | 导出 `Shared + Platform` 配置包（不含本机路径与密钥）。 |
| `nookim --import-config [path]` | 导入跨端配置包，并提示需要本机重绑的目录。 |
| `nookim --worker keymap` | Windows 独有 Mac 键位隔离子进程入口。 |

### 2. IPC 机制

- **macOS / Unix**：`/tmp/nookim-ipc-<uid>/ipc.sock`（目录权限 `0700`，socket 权限 `0600`），按行传输 JSON（`{"cmd":"ping"}`、`{"cmd":"notify","title":"...","body":"..."}`）。
- **零网络端口**：不监听本地 TCP 端口，不触发防火墙提示，其他用户不可访问。
- **安全传参**：macOS 使用 `osascript` 的 `on run argv` 参数传递，Windows 使用环境变量传递，避免特殊字符触发脚本注入。

### 3. CLI 与 MCP 的取舍

- **通知与简单入口默认走 CLI**：任何脚本、定时任务、Git Hook、Agent 都能一行命令调用，平时**零常驻开销、零上下文窗口占用**。
- **MCP 作为未来可选薄壳**：需要让外部 Agent 主动发现并组合桌角的多项结构化能力时，再在 IPC 之上封装一层薄的 `rmcp`。

---

## 五、进程（`mod-proc`）

- **跨平台原生 API**：使用 `listeners 0.6.1` 获取监听端口与 PID 映射，`sysinfo 0.40.5` 获取进程元数据（内存、可执行路径、命令行、工作目录），不依赖 `lsof` / `ps` 等外部命令。
- **按需刷新与筛选视图**：仅在搜索 `proc` / `port` / `kill` / `进程` / `端口` / `:端口号`（或执行 `nookim proc`）时触发扫描，平时后台零轮询；内存内保留 `1.5s` 短缓存。进入「进程」视图后支持切换 `监听中` / `高占用` / `全部` 三档；在 `监听中` 视图输入关键字时会自动检索全部非受保护进程。
- **安全机制与快捷动作**：
  - Web 端口回车打开 `http://localhost:<端口>`，数据库/中间件（如 PostgreSQL、Redis）与无端口进程默认动作改为「结束进程树」；`kill` 前缀或 `⌘⌫` / `Ctrl+⌫` 直达终止；
  - 所有带 `requires_confirmation: true` 的终止动作（无论是回车、快捷键还是 `⌘K`）统一经过底部两步内联确认（再按 Enter 确认 / Esc 取消），结束后留在列表并即时刷新；
  - 自动去重外层包装进程（只展示真正监听端口的子进程），并折叠多端口为 `+N 端口`；
  - 内置 macOS / Windows 系统核心进程与桌角自身保护名单；
  - 结束进程时按**先子节点后父节点**发送温和终止（`TERM`），等待 `800ms`（跳过僵尸进程）后再强杀仍存活进程，防止杀父留子继续占端口。

---

## 六、新增或定制一个模块（5 分钟流程）

### 三条开发铁律
1. `modules/mod-<name>` 只能依赖 `nookim-sdk` 和自身算法库，**严禁引用其他 `mod-*`**。
2. 保持纯 Rust 无头逻辑（不依赖 `gpui`），`query()` 热路径控制 `< 5ms`，严禁阻塞 I/O。
3. 危险操作（终止进程、写入/删除文件等）必须声明 `requires_confirmation: true`。

### 最小骨架示例

```rust
use nookim_sdk::{
    Action, ActionOutcome, McpExposurePolicy, ModuleContext, ModuleManifest,
    ModuleResult, NookimModule, Payload, QueryContext, QueryHit, RowSignal, SupportedOs,
};

pub struct MyModule {
    manifest: ModuleManifest,
}

impl Default for MyModule {
    fn default() -> Self {
        Self {
            manifest: ModuleManifest {
                id: "custom.my_tool",
                name: "我的小工具",
                icon: "bolt",
                triggers: &["my"],
                capabilities: &[],
                required_permissions: &[],
                supported_os: SupportedOs::All,
                default_enabled: true,
                core_locked: false,
                mcp_policy: McpExposurePolicy::Disabled,
            },
        }
    }
}

impl NookimModule for MyModule {
    fn manifest(&self) -> &ModuleManifest { &self.manifest }

    fn query(&self, input: &QueryContext) -> Vec<QueryHit> {
        if !input.raw_input.trim().starts_with("my") {
            return Vec::new();
        }
        vec![QueryHit {
            module_id: self.manifest.id.into(),
            id: "demo".into(),
            icon: "bolt".into(),
            icon_image: None,
            title: "打开我的工作台".into(),
            meta: Some("localhost:3000".into()),
            inline_answer: None,
            score: 880,
            signal: RowSignal::Ok,
            primary_action: Action {
                id: "open".into(),
                label: "浏览器打开".into(),
                icon: "web".into(),
                shortcut: None,
                requires_confirmation: false,
            },
            secondary_actions: Vec::new(),
        }]
    }

    fn execute(&self, action_id: &str, _payload: Payload, _ctx: &ModuleContext) -> ModuleResult<ActionOutcome> {
        match action_id {
            "open" => Ok(ActionOutcome::OpenExternalUrl("http://localhost:3000".into())),
            _ => Ok(ActionOutcome::Done),
        }
    }
}
```

### 接入步骤
1. 在根 `Cargo.toml` 的 `members` 与 `[workspace.dependencies]` 中加入 `mod-<name>`。
2. 在 `crates/nookim-app/Cargo.toml` 引入 `mod-<name>.workspace = true`。
3. 在 `crates/nookim-app/src/main.rs` 中调用 `supervisor.register(Box::new(MyModule::default()))`。
