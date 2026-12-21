use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    manifest::{Capability, McpExposurePolicy, ModuleId, ModuleManifest},
    permission::PermissionReport,
    surface::{RowSignal, UiSurfaceHandle},
};

pub type ActionId = String;

#[derive(Debug, Error)]
pub enum ModuleError {
    #[error("permission missing: {0}")]
    PermissionMissing(String),
    #[error("module faulted: {0}")]
    Fault(String),
    #[error("invalid payload: {0}")]
    InvalidPayload(String),
    #[error("execution failed: {0}")]
    Execution(String),
}

pub type ModuleResult<T> = Result<T, ModuleError>;

/// 剪贴板截断样本：严禁向热路径模块直接透传几十 MB 原文，默认仅传前 64KB + 敏感标记。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardSample {
    pub head_text: String,
    pub total_bytes: usize,
    pub truncated: bool,
    /// 高熵密钥/私钥命中时为 true，内核强制熔断向外部云端翻译/AI 的秒荐。
    pub contains_secret: bool,
    pub mime: String,
}

#[derive(Debug, Clone)]
pub struct QueryContext {
    pub raw_input: String,
    pub clipboard: Option<ClipboardSample>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Action {
    pub id: ActionId,
    pub label: String,
    pub icon: String,
    pub shortcut: Option<String>,
    pub requires_confirmation: bool,
}

/// Tier 1 搜索候选命中项（直接渲染在主面板紧凑列表或内联答案卡中）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryHit {
    pub module_id: String,
    pub id: String,
    pub icon: String,
    /// 可选真实彩色应用图标本地缓存 PNG 路径（存在时优先于内置单色 SVG 渲染）。
    #[serde(default)]
    pub icon_image: Option<std::path::PathBuf>,
    pub title: String,
    pub meta: Option<String>,
    pub inline_answer: Option<String>,
    pub score: u32,
    pub signal: RowSignal,
    pub primary_action: Action,
    pub secondary_actions: Vec<Action>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Payload {
    Empty,
    Text(String),
    Path(String),
    Json(serde_json::Value),
}

/// 动作执行结果：底座统一接管自动回贴、复制、打开视图与跨模块能力转发。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ActionOutcome {
    Done,
    StatusHint(String),
    CopyToClipboard(String),
    /// 隐藏浮窗并将文本回贴至唤出前焦点窗口（遇 Windows 管理员窗口自动降级为 CopyToClipboard）
    AutoPaste(String),
    OpenSurface(UiSurfaceHandle),
    OpenExternalUrl(String),
    /// 以分离方式启动指定程序（例如用 VS Code / Windows Terminal 打开目录，不阻塞主进程）。
    SpawnDetached {
        program: String,
        args: Vec<String>,
    },
    InvokeCapability {
        capability: Capability,
        payload: Payload,
    },
}

/// 暴露给内置 Agent / 外部 rmcp 的工具声明（默认受 ModuleManifest.mcp_policy 约束）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
    pub policy: McpExposurePolicy,
}

/// 注入给模块的受控内核上下文（命名空间隔离，不暴露其他模块实例）
#[derive(Debug, Clone)]
pub struct ModuleContext {
    pub module_id: String,
    pub data_dir: std::path::PathBuf,
    pub permissions: PermissionReport,
}

/// 每个正交内生模块必须实现的统一骨架契约（纯无头逻辑，不依赖 GPUI）。
pub trait NookimModule: Send + Sync + 'static {
    fn manifest(&self) -> &ModuleManifest;

    fn on_enable(&self, _ctx: &ModuleContext) -> ModuleResult<()> {
        Ok(())
    }

    fn on_disable(&self) -> ModuleResult<()> {
        Ok(())
    }

    /// 同步热路径查询（严禁阻塞 I/O，执行预算 < 5ms）
    fn query(&self, _input: &QueryContext) -> Vec<QueryHit> {
        Vec::new()
    }

    fn open_surface(
        &self,
        _entry_id: &str,
        _payload: Option<Payload>,
        _ctx: &ModuleContext,
    ) -> ModuleResult<UiSurfaceHandle> {
        Err(ModuleError::Execution("surface not supported".into()))
    }

    fn execute(
        &self,
        _action_id: &str,
        _payload: Payload,
        _ctx: &ModuleContext,
    ) -> ModuleResult<ActionOutcome> {
        Ok(ActionOutcome::Done)
    }

    fn tools(&self) -> Vec<ToolSpec> {
        Vec::new()
    }
}

pub fn module_storage_prefix(module_id: ModuleId) -> String {
    let sanitized: String = module_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("mod_{sanitized}_")
}
