# 窗口分屏管理与 SSH 主机快捷管理方案规划

> 记录日期：2026-12-22  
> 状态：方案已确认，待与其他规划项统一排期后进入实现

---

## 一、窗口分屏管理（`mod-window-mgr`）

### 1. 交互入口与已确认默认值

- **搜索直达**：输入 `win` / `分屏` / `左半` / `三分` / `最大化` / `下一屏` / `恢复`，回车直接作用到唤出启动器前的目标窗口（复用现有 `previous_frontmost` 快照）。
- **默认全局快捷键（Rectangle / Mac 风格，均可在「设置 → 快捷键」修改或解绑）**：
  - macOS：`Ctrl+Opt+←/→/↑/↓`（二分）、`Ctrl+Opt+Enter`（最大化）、`Ctrl+Opt+C`（居中）、`Ctrl+Opt+Backspace`（恢复原位）、`Ctrl+Opt+D/F/G`（左/中/右三分）、`Ctrl+Opt+Cmd+←/→`（上一/下一显示器）；四角分屏默认留空按需绑定。
  - Windows：`Win+Alt+←/→/↑/↓`（二分）、`Win+Alt+Enter`（最大化）、`Win+Alt+C`（居中）、`Win+Alt+Backspace`（恢复原位）、`Win+Alt+D/F/G`（左/中/右三分）、`Ctrl+Win+Alt+←/→`（上一/下一显示器）；四角分屏默认留空按需绑定。若遇到系统/外部软件占用，复用现有 `HotkeyRegistry` 明确提示冲突并支持改绑。
- **窗口间隙偏好（`Shared` 层）**：默认 `0px` 紧贴，支持切换 `6px` 呼吸留白。

### 2. 纯算法层与跨平台边界

- **无 `#[cfg]` 公共算法（`nookim-platform` 内，配单元测试）**：
  - 基于 `MonitorInfo` 的工作区矩形（`work_x, work_y, work_width, work_height`，已排除菜单栏/Dock/任务栏）计算二分、三分（左/中/右）、四角、最大化、居中目标矩形（含 `gap` 补偿）。
  - 跨屏移动时按相对比例缩放并 clamp 进目标屏工作区，兼容混合 DPI。
  - 内存恢复表：`HashMap<u64, WindowRect>` 按 `window_id` 记录最近一次分屏前位置与尺寸，不落盘；窗口失效自动清理。
- **新增平台原语（纳入 `PlatformParity`，macOS / Windows / fallback 同步实现）**：
  - `get_window_rect(snapshot)`
  - `set_window_rect(snapshot, rect)`
- **平台实现与避坑**：
  - **macOS**：`AXUIElement`（`kAXPositionAttribute` / `kAXSizeAttribute`），设置 `≤250ms` 超时防卡死；未获辅助功能权限时明确提示授权入口；遇全屏 Space 窗口或不可缩放对话框优雅跳过。
  - **Windows**：
    - 使用 `DWMWA_EXTENDED_FRAME_BOUNDS` 计算与 `GetWindowRect` 的透明阴影边框差值并补偿，消除分屏四周缝隙；
    - 最大化/最小化窗口先 `SW_RESTORE` 再调用 `SetWindowPos`；
    - 复用现有完整性级别判断（`TargetPrivilege`），遇管理员窗口明确提示跳过，不强行提权。

### 3. 本期不做

- 鼠标拖拽至屏幕边缘触发预览遮罩（需全局鼠标钩子）。
- 自定义多栏比例网格编辑器。

---

## 二、SSH 主机快捷管理（`mod-ssh`）

### 1. 交互入口与已确认默认值

- **触发**：启动器输入 `ssh` / `主机` 列出所有主机；支持别名、IP、备注模糊匹配（复用现有中文/拼音/模糊检索）。
- **默认主动作（`Enter`）**：打开系统终端执行 `ssh <alias>`。
  - macOS 默认 **`Terminal.app`**（设置中保留下拉切换 `iTerm2` / `Warp` / `Ghostty` 等已安装终端）。
  - Windows 优先 **`wt.exe`（Windows Terminal）**，缺失时回退 PowerShell / `cmd`。
- **副动作菜单（`⌘K / Ctrl+K`）**：
  1. 在 **VS Code** Remote SSH 打开（`code --remote ssh-remote+<alias>`）
  2. 复制 `ssh <alias>` 命令
  3. 复制 `user@host` / IP
  4. 手动触发 TCP 端口连通性快测（绝不后台轮询扫描）

### 2. 配置解析与安全红线

- **纯 Rust 只读解析 `~/.ssh/config`**（Windows 为 `%USERPROFILE%\.ssh\config`）：
  - 支持递归展开 `Include`（防循环引用），自动忽略 `*` 通配与 `!` 否定规则；
  - 仅提取展示字段：`Host`、`HostName`、`User`、`Port`（默认 22）、`ProxyJump`（展示跳板标识），以及紧邻 `Host` 上方的 `# 注释` 作为短备注；
  - 按文件 `mtime` 热加载，改完配置免重启即时生效。
- **安全红线**：
  - 严禁读取、缓存或展示 `IdentityFile` 指向的私钥正文、口令或 `known_hosts` 敏感内容；
  - 启动终端与 `ssh` 时严格使用参数数组并校验别名合法字符，严禁拼接 Shell 命令字符串。

### 3. 本期不做

- 内置 SSH 终端界面、SFTP 文件管理、密码/私钥托管。
