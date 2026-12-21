<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="design/brand/master/app-icon-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="design/brand/master/app-icon-light.svg">
    <img src="design/brand/master/app-icon-dark.svg" width="84" height="84" alt="Nookim logo">
  </picture>
  <h1>桌角 · Nookim</h1>
  <p><strong>顺手的一角</strong> — 开源、跨平台（macOS & Windows）、可按自己习惯改造的桌面工具台。</p>
  <p>基于 <strong>Rust + GPUI</strong> 构建 · 微内核 + 独立可启停模块 · 开箱即用，也方便交给 AI 定制成你自己的专属工具。</p>
</div>

<p align="center">
  <img src="docs/assets/preview.png" alt="Nookim 桌面浮窗交互效果预览" width="900">
</p>

---

## 为什么要做桌角？

无论市面上的效率软件做得多精致、功能多丰富，也很难完全贴合你自己的日常习惯。

有人喜欢把应用启动、剪贴板、截图钉图、查端口这些高频动作揉在同一个入口里；有人只想要其中两三样，再加一个贴合自己工作流的专属命令。过去要自己整合这些工具成本太高，但现在有 AI 帮忙，**改一个小工具、接一个独立模块其实非常快**。

**很多时候，最符合自己习惯的产品，才是最好的产品。**

桌角的定位很纯粹：既是一款**可以直接拿来用的桌面工具**，也是一副**干净、一体、方便改造的跨平台底子**。你可以在这套框架上自由替换、增删模块，打造真正属于你自己的桌面工作台。

---

## 设计取向

- **一体感与双端一致**：用 Rust + GPUI 直接调用系统 GPU 渲染（macOS Metal / Windows DX11），两套系统共享同一套视觉语言和键盘手感。
- **好改、好扩展（AI 友好）**：内核与界面壳恒定，具体功能全部拆成 `modules/mod-*` 下彼此零依赖的独立模块。想加新能力或改旧逻辑，只需在单个模块里动手，不用怕牵动整个应用。
- **轻量、不折腾**：没有复杂插件商店，没有后台常驻扫描，也没有重型 Web 壳；常用本地地址通过 `http://localhost:<端口>` + 别名直达，进程与端口按需查询。
- **可被外部脚本与 Agent 调用**：内置精简 CLI（`nookim notify` / `proc` / `ping`）与本机单用户 IPC（Unix Socket），不占 TCP 端口，方便接入任意脚本或 Agent 工作流。

---

## 当前已实现

| 模块 / 入口 | 作用 |
| :--- | :--- |
| **启动器** (`mod-launcher`) | 应用扫描、中文全拼/简拼模糊搜索、目录直达、浏览器书签检索、自定义 `localhost:<端口>` 快捷别名 |
| **剪贴板历史** (`mod-clipboard`) | 文本历史检索、隐私应用排除、30s 空态智能秒荐、自动回贴（Auto-Paste） |
| **截屏与钉图** (`mod-screenshot`) | 跨屏框选截屏、复制、保存、桌面置顶钉图 |
| **进程与端口** (`mod-proc`) | 基于 `listeners` + `sysinfo` 原生 API 按需查询监听端口、打开对应 `localhost` 地址、带保护名单的进程树安全结束 |
| **实时计算** (`mod-calculator`) | 搜索框内即时计算表达式 |
| **快捷命令与体检** | `mod-quick-run`、`mod-system-doctor` |
| **CLI 与本机 IPC** (`nookim`) | `notify`（Agent/脚本弹系统通知）、`proc`（命令行查端口）、`ping`（IPC 探活）、`--doctor`、`--export-config` / `--import-config` |
| **分层配置与 Windows 键位** | `Shared / Platform / Device / Secrets` 四层配置导入导出；Windows 独有 Mac Command 键位层 Worker |

> 窗口分屏、SSH Config 管理、草稿纸、暂存格、点字 OCR/翻译/取色、P2P 隔空传送、可选 `rmcp` MCP 薄壳等处于规划阶段，详见 [架构设计](docs/architecture.md)。

---

## 快速开始

需要 Rust 工具链（Edition 2024）。

```sh
# 1. 构建主程序
cargo build -p nookim-app

# 2. 挂载 CLI 入口（macOS 示例）
ln -sf "$(pwd)/target/debug/nookim-app" ~/.local/bin/nookim

# 3. 常用命令
nookim --doctor                                     # 环境与权限体检
nookim proc                                         # 按需查看监听中的本地端口与进程
nookim proc 3000                                    # 按端口或关键词筛选
nookim notify --title "任务完成" --body "可以回来查看了"  # 发送桌面通知（运行中走 IPC，未运行直弹系统通知）
```

在桌角配置文件中（macOS：`~/.local/share/nookim/config/shared.json`，Windows：`%LOCALAPPDATA%\Nookim\config\shared.json`），可以通过 `quicklinks` 给常用本地服务配置别名，输入别名回车直接打开浏览器：

```json
{
  "quicklinks": [
    {
      "id": "ql.local.app",
      "title": "本地主应用",
      "url_template": "http://localhost:3000",
      "keyword": "app"
    }
  ]
}
```

---

## 改成你自己的版本

所有扩展都遵循同一个简单约束：**一个功能一个独立 crate**（位于 `modules/mod-*`），只依赖 `nookim-sdk`，不碰其他模块，也不依赖 GPUI。

可以直接把下面这句话发给你的 AI 编码助手：

> 请阅读 `docs/customize-and-cli.md` 和 `crates/nookim-sdk/src/module.rs`，在 `modules/` 下新建一个独立的 `mod-<名字>`（仅依赖 `nookim-sdk`，兼容 macOS 与 Windows），实现 `<你想要的功能>`，接入 `nookim-app` 并跑通 `cargo test -p mod-<名字>` 与 `cargo check -p nookim-app`。

详细骨架代码、CLI/IPC 协议与双端边界说明见 **[自定义开发与 CLI 指南](docs/customize-and-cli.md)**。

---

## 文档导航

- [自定义开发与 CLI 指南](docs/customize-and-cli.md) — `localhost` 别名配置、CLI/IPC 用法、5 分钟新增模块骨架
- [技术架构设计](docs/architecture.md) — 微内核隔离、三级 UI 原语、`NookimModule` 契约与目录结构
- [产品需求简报](docs/product-brief.md) — 产品原则、功能边界与完整版图
- [V1 基线与交互契约](docs/v1-baseline.md) — 焦点栈、快捷键录制、Windows 键位层与里程碑
- [视觉语言与布局规范](docs/design-system.md) · [品牌识别规范](docs/brand-guidelines.md)
- [零中断迁移与双端同步指南](docs/migration-guide.md)

## License

Dual-licensed under **MIT OR Apache-2.0**.
