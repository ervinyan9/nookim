# 桌角（Nookim）仓库协作约定

## 目标平台与架构

- 当前仅维护并发布 **macOS arm64**（`aarch64-apple-darwin`）与 **Windows amd64**（`x86_64-pc-windows-msvc`）。
- 界面、交互状态机、内核逻辑与配置模型共用同一套代码，平台差异统一收口在 `crates/nookim-platform/`。
- GitHub 工作流：`.github/workflows/ci.yml` 在 `push`/`pull_request` 上仅做检查与测试（不上传安装包）；`.github/workflows/release.yml` 仅在 `v*` 标签或手动触发时输出上述双平台 zip 与 sha256。

## 双端一致性硬约束（强制）

1. **新增跨平台能力禁止静默空实现**
   - 对象方法优先加入 `crates/nookim-platform/src/lib.rs` 的 `PlatformHal`。
   - 顶层自由函数对应的双端必选能力必须加入 `PlatformParity`（**禁止提供默认方法体**），并在 `macos.rs`（`MacPlatformHal`）、`windows.rs`（`WindowsPlatformHal`）、`fallback.rs`（`FallbackPlatformHal`）同时实现，由 `lib.rs` 通过 `ActivePlatform::...` 静态转发。
2. **单平台能力或暂缓缺口必须显式登记**
   - 仅限确实属于单一系统（`windows-only` / `macos-only`）或已明确记录的暂时缺口（`known-gap`，如 `resize_floating_window`）才允许绕开 `PlatformParity`，并必须在 `scripts/check-platform-parity.py` 的 `NON_PARITY_PUBLIC_FNS` 中写明类别与原因。
3. **跨平台纯算法下沉复用**
   - 不依赖系统 API 的布局/几何/像素/状态机逻辑（如 `capture::compute_pin_toolbar_origin_top_down`、`keymap_engine.rs`）放在无 `#[cfg]` 公共模块并配单元测试，只在系统边界做坐标或格式转换。
4. **Windows 系统调用前先核对权威定义**
   - 调用 Win32 / COM / AppKit API 前核对官方文档或本地已锁定的 crate 源码（`windows` / `windows-sys` / `objc2`），保留合理降级路径。

## 提交前检查

```bash
python3 scripts/check-platform-parity.py
cargo check --workspace
cargo test --workspace --quiet
cargo check -p nookim-platform --target x86_64-pc-windows-msvc
```
