# 桌角（Nookim）零中断迁移与双端同步指南

本指南用于把主力机上的旧工具链（**Flow Launcher**、**Kanata**、**Snipaste**）分阶段无痛切换为 **Nookim**，并打通 **Windows ↔ macOS** 的四层配置同步。

> **核心原则**：先并存验证，再逐个交接热键，最后卸载旧工具；全程不打断日常工作流。

---

## 一、安装与环境自检

### 1. Windows 打包与安装

在仓库根目录执行（PowerShell）：

```powershell
# 打包（默认先跑 cargo test --workspace，可加 -SkipTests 跳过）
.\scripts\package-windows.ps1

# 安装到 %LOCALAPPDATA%\Nookim\bin，创建开始菜单快捷方式并开启开机自启
.\scripts\install-windows.ps1 -EnableAutoStart
```

- 产物位置：`dist\nookim-windows-x64.zip` 与 `dist\nookim-windows-x64.sha256.txt`
- 程序位置：`%LOCALAPPDATA%\Nookim\bin\nookim-app.exe`
- 数据目录：`%LOCALAPPDATA%\Nookim\`
  - 分层配置：`%LOCALAPPDATA%\Nookim\config\`
  - 图标缓存：`%LOCALAPPDATA%\Nookim\cache\icons\`
  - 剪贴板库：`%LOCALAPPDATA%\Nookim\modules\builtin.clipboard\history.db`

### 2. macOS 打包与安装

```bash
./scripts/package-macos.sh
rm -rf /Applications/Nookim.app && cp -R dist/Nookim.app /Applications/Nookim.app
```

- 数据目录：`~/.local/share/nookim/`
- 首次启动按系统提示授予「辅助功能（Accessibility）」与「屏幕录制（Screen Recording）」权限。

### 3. 运行内置自检（`--doctor`）

```powershell
& "$env:LOCALAPPDATA\Nookim\bin\nookim-app.exe" --doctor
```

可一次性确认：OS、数据目录、开机自启状态、`KanataRunning`（是否检测到 `kanata.exe`）、已索引应用数量、多屏 DPI 与权限状态。

---

## 二、三阶段零中断工具替换（Windows）

### 阶段 1：替换 Flow Launcher（`Alt+Space`）

1. **并行共存期（零冲突）**
   - 保持 Flow Launcher 照常占用 `Alt+Space`，Kanata 照常运行。
   - 启动 Nookim：检测到 `Alt+Space` 已被外部占用时，Nookim 会自动回退为 **`Ctrl+Alt+Space`** 唤出主面板，并在设置中标注外部冲突来源。
   - 先用 `Ctrl+Alt+Space` 体验应用启动、中文全拼/简拼模糊匹配、白名单工作区目录、Quicklinks 以及剪贴板历史（含 30 秒空态秒荐）。
2. **正式接管 `Alt+Space`**
   - 打开 Flow Launcher 设置，停用或修改它的 `Alt+Space` 热键，并取消其开机自启后退出。
   - 重启 Nookim（或打开 `Ctrl+,` 设置中心 →「快捷键」确认 `launcher.toggle` 已成功绑定为 `Alt+Space`）。
3. **验证与卸载**
   - 连续日用确认应用检索、频率加权与剪贴板回贴稳定后，卸载 Flow Launcher。

---

### 阶段 2：替换 Kanata（`D:\Tools\kanata\mac.kbd` → Nookim Mac 键位层）

Nookim 内置独立隔离的 Windows Keymap Worker（`nookim-app.exe --worker keymap`），精确复现 `D:\Tools\kanata\mac.kbd` 的日常键位语义：

- 物理 `LAlt` 作为 Mac `Command` 层：
  - `LAlt + A~Z / 0~9 / 符号` → `Ctrl + 对应键`
  - `LAlt + Q` → `Alt + F4`
  - `LAlt + Tab` → `Alt + Tab`、`LAlt + Space` → `Alt + Space`
  - `LAlt + Backspace` → `Shift + Home + Backspace`（删至行首）
  - `LAlt + ← / →` → `Home / End`；`LAlt + ↑ / ↓` → `Ctrl + Home / End`
- 物理 `LCtrl` 完整保留给终端与命令行（如 `Ctrl+C` 中断）。

**无痛切换步骤：**

1. **防双改保护确认**
   - 只要 `kanata.exe` 仍在运行，Nookim 会自动检测到并阻止启动自身的 Keymap Worker，彻底杜绝双重改键或卡键（可用 `nookim-app.exe --doctor` 检查 `KanataRunning: true`）。
2. **停用 Kanata 并切换**
   - 停止正在运行的 `kanata.exe`，并取消 Kanata 的开机自启计划任务/启动项。
   - 在 Nookim 按 `Ctrl+,` 打开设置中心 →「Mac 键位（仅 Windows）」，开启 **Windows Mac 键位层**（此时 `--doctor` 中 `KanataRunning` 为 `false`，Keymap Worker 自动启动）。
3. **自动挂起与紧急逃生安全网**
   - 前台切换到远程桌面（如 `GameViewer` / `mstsc.exe`）、排除名单应用或管理员权限窗口（UIPI 边界）时，键位层会自动挂起并恢复原生按键。
   - **物理紧急逃生键**：任何时候按下 **`LCtrl + Space + Esc`**，可绕过主界面直接紧急停止改键并释放修饰键；系统托盘也常驻「暂停改键」与「紧急停止」入口。
4. **验证与清理**
   - 连续日用确认文字编辑、终端 `Ctrl+C` 与远程桌面自动挂起均无异常后，可归档或移除旧 Kanata 启动项（原 `D:\Tools\kanata\mac.kbd` 可留作备份）。

---

### 阶段 3：替换 Snipaste（`F1` 截屏与桌面钉图）

1. **并行共存期（零冲突）**
   - 保持 Snipaste 占用 `F1`；Nookim 检测到 `F1` 被占用后自动回退到 **`Ctrl+Shift+A`**。
   - 先用 `Ctrl+Shift+A` 测试核心截屏流程：
     - 跨屏混合 DPI 实时捕获与自动窗口识别；
     - 框选、选区边缘拖拽缩放与整体移动；
     - 复制到剪贴板、保存文件，以及 **桌面钉图**（拖动、滚轮缩放、关闭）；
     - 任意状态下按 `Esc` 无条件退出截屏。
2. **正式接管 `F1`**
   - 在 Snipaste 偏好设置中取消 `F1` 截屏热键并取消开机自启，退出 Snipaste。
   - 重启 Nookim 或在 `Ctrl+,` →「快捷键」确认 `capture.region` 已绑定为 `F1`。
3. **验证与卸载**
   - 确认多屏框选、窗口识别与桌面钉图满足日常使用后，卸载 Snipaste。

---

## 三、跨设备同步流程（Windows ↔ macOS）

Nookim 采用 **「共享意图，设备解析」四层配置模型**，天然避免不同系统的路径与快捷键互相污染：

| 配置层 | 存放内容 | 跨端策略 |
| :--- | :--- | :--- |
| **`Shared`** | 主题、逻辑工作区（ID / 名称 / 别名）、Quicklinks、收藏、剪贴板秒荐与隐私排除列表 | **随配置包导出/导入** |
| **`Platform`** | Windows 与 macOS 各自的快捷键绑定、Windows Mac 键位设置、模块开关 | **按 OS 隔离保存**，同系统复用 |
| **`Device`** | 本机真实目录路径（如 `D:\project\nookim` vs `~/projects/nookim`）、回退热键 | **仅本机保存**，跨机导入后重绑 |
| **`Secrets`** | 凭据/密钥（系统 Keychain / DPAPI） | **永不进入导出包** |

> 剪贴板历史（`modules\builtin.clipboard\history.db`）与图标缓存（`cache\icons\`）默认仅存本机，不随配置包迁移。

### 导出与导入步骤

1. **在源设备导出配置包**（例如在 Windows 设备上）：
   ```powershell
   & "$env:LOCALAPPDATA\Nookim\bin\nookim-app.exe" --export-config "$env:USERPROFILE\Desktop\nookim-bundle.json"
   ```
   （不指定路径时默认导出到程序数据目录，也可在设置中心「设备与同步」中执行导出。）

2. **将配置包传到目标设备**（例如传到 macOS 设备）：
   - 通过 Git 私有仓、局域网或 UU 远程拷贝 `nookim-bundle.json`。

3. **在目标设备导入配置包**（例如在 macOS 设备上）：
   ```bash
   /Applications/Nookim.app/Contents/MacOS/nookim-app --import-config ~/Downloads/nookim-bundle.json
   ```

4. **重绑工作区本机路径**
   - 导入后，所有逻辑工作区（如 `ws.nookim`、别名 `nk`）与 Quicklinks 会立即就绪，但各设备真实路径仍保持独立。
   - 在目标设备打开设置中心（`⌘,` / `Ctrl+,`）→「设备与同步」（或编辑本机 `config/device.json`），将缺失的逻辑工作区绑定到当前设备的真实目录：
     - Windows 设备：`ws.nookim` → `D:\project\nookim`
     - macOS 设备：`ws.nookim` → `~/projects/nookim`
   - 之后无论在哪台设备改了主题、Quicklinks 或新增逻辑工作区，重新导出/导入都不会覆盖另一台设备的本机路径。

---

## 四、回滚与卸载

如需在 Windows 上卸载 Nookim：

```powershell
.\scripts\install-windows.ps1 -Uninstall
```

该命令会停止所有 `nookim-app` 进程，删除 `%LOCALAPPDATA%\Nookim\bin`、开始菜单快捷方式及 `HKCU\...\Run\Nookim` 自启项，并**默认保留** `%LOCALAPPDATA%\Nookim\config\` 与本地数据库，方便随时重装恢复或平滑回滚。
