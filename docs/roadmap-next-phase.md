# 下一阶段总排期与子代理蜂群拆解

> 更新日期：2026-12-22  
> 状态：全部需求已确认，待完成基线提交后启动并行开发

## 一、已确认范围

### 核心专项方案（分文档）
1. **全本地 OCR 与翻译**：[local-ocr-translate-plan.md](local-ocr-translate-plan.md)（`PP-OCRv5 mobile` 21 MB + `Hy-MT3-1.8B` 1.29 GB + `llama-server` 均不打进主安装包，ModelScope 自动下载，空闲回收）
2. **窗口分屏与 SSH 管理**：[window-mgr-and-ssh-plan.md](window-mgr-and-ssh-plan.md)（`mod-window-mgr` 含二分/三分/四角/恢复原位/DWM 阴影补偿；`mod-ssh` 只读 `~/.ssh/config`，macOS 默认 `Terminal.app`、Windows 优先 `wt.exe`）
3. **统一互联底座**：[unified-link-plan.md](unified-link-plan.md)（`iroh 1.0` 单连接多路复用：文件传输 `mod-drop` + OpenSSH `ProxyCommand` 隧道 + `netdev`/`sysproxy` 代理与 TUN 诊断；开源代码绝不写死私人中继域名）
4. **无账号配置同步与融合草稿纸**：[config-sync-and-scratchpad-plan.md](config-sync-and-scratchpad-plan.md)（加密设备群 + CRDT/LWW + 5 份快照回退 + 盲信箱/同步盘兜底；`mod-scratchpad` 融合 JSON/Base64/URL/Unicode/时间戳/JWT/文本处理）

### 补充确认项
- **常用语（`mod-snippets`）**：短码展开、动态占位符（日期/剪贴板）、`Auto-Paste` 回贴（仅桌角输入框内生效，不挂全局键盘钩子）。
- **暂存格（`mod-stash`）**：临时文件/片段托盘、自动过期清理、双端原生拖出（macOS `NSDraggingSession` / Windows OLE `DoDragDrop`）。
- **计算器升级（`mod-calculator`）**：四则运算增强 + 单位换算 + 汇率查询（本地缓存离线可用）。
- **术语簿（`mod-lexicon`）**：[lexicon-plan.md](lexicon-plan.md)（本地优先业务术语库 + 可选 Gemini `gemini-3.8-flash` 结构化一屏短卡反查、预设范式透镜与受控链式扫盲）。
- **零配置气温角标（轻量替代 `curl`）**：彻底移除 `curl` / `curl.exe` 子进程，改为内置轻量 HTTP；**0 Key、0 手动配置、开箱即用**——`ipwho.is/?lang=zh-CN` 自动获取中文省市与经纬度 + `Open-Meteo` 查实时气温（本地缓存 30 分钟，离线静默隐藏）。

### 明确排除（本轮不做）
- 自由闲聊式 Quick AI 对话框、外部 MCP 网关（`rmcp`）、截图控件吸附（`IUIAutomation`）、WGC 黄框兜底、原图擦字重排翻译、长文档 PDF 大模型。

---

## 二、子代理蜂群排期（防冲突原则）

共享热点文件（`Cargo.toml`、`nookim-platform`、`config.rs`、`window.rs`、`settings_view.rs`、`main.rs`）由单 Coordinator 统一维护，各并行 Worker 独占独立目录/模块：

1. **第 0 步 · 基线收口与契约锁定（串行）**
   - 核对并提交当前脏工作区（截图第 4 项增强 + 双端一致性检查重构 + 全部规划文档），确认 GitHub 双端 CI 绿灯。
   - 校准旧文档（`product-brief.md`、`architecture.md`、`handoff.md`）中的过时表述。
   - 一次性在 `Cargo.toml`、`PlatformParity`、`config.rs` 锁死公共接口与新模块骨架（`get_window_rect` / `set_window_rect`、`start_native_file_drag`、统一轻量 HTTP helper）。
2. **第 1 波 · 纯本地独立模块（6 路并行）**
   - `W1` `mod-window-mgr` ｜ `W2` `mod-ssh` ｜ `W3` `mod-scratchpad` ｜ `W4` `mod-snippets` ｜ `W5` `mod-stash` ｜ `W6` `mod-calculator`（四则/单位/汇率）
3. **第 2 波 · AI 引擎与互联层（4 路并行）**
   - `W7` 本地模型与 `llama-server` 自动下载器 ｜ `W8` `PP-OCRv5`（关 CPU Arena + 同行框合并）+ `Hy-MT3` 推理 Worker ｜ `W9` `iroh 1.0` 互联 Worker（`mod-drop` + `tunnel` + `netdev`/`sysproxy` 诊断）｜ `W10` 无账号多设备配置同步引擎
4. **第 3 波 · 集中收口集成（单人）**
   - 接入 `nookim-shell`（视图、设置页、OCR/翻译浮卡、零配置天气）与 `nookim-app`（CLI 子命令 + 模块注册）。
   - 统一门禁：`python3 scripts/check-platform-parity.py`、`cargo test --workspace`、`cargo check -p nookim-platform --target x86_64-pc-windows-msvc`、GitHub Actions 双端 CI 与 Windows 真机验收清单。
