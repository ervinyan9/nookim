use serde::{Deserialize, Serialize};

use crate::manifest::ModuleId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RowSignal {
    None,
    Ok,
    Warn,
    Err,
}

/// 严格受设计规范约束的标准列表行：最多 3 组视觉元素（图标+短名 / 极简元信息 / 键帽或状态点）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListRow {
    pub id: String,
    pub icon: String,
    pub title: String,
    pub meta: Option<String>,
    pub shortcut: Option<String>,
    pub signal: RowSignal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PreviewContent {
    PlainText(String),
    Code { language: String, content: String },
    KeyValue(Vec<(String, String)>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MasterDetailData {
    pub rows: Vec<ListRow>,
    pub selected_index: usize,
    pub preview: Option<PreviewContent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DualPaneData {
    pub left_label: String,
    pub left_content: String,
    pub right_label: String,
    pub right_content: String,
    pub diagnostic: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum StreamEvent {
    AppendChunk(String),
    Status(String),
    Done,
    Error(String),
}

/// Tier 2 / Tier 3 视图原语声明：85% 模块只需填充结构化槽位，严禁触碰底层颜色与布局像素。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum UiSurfaceSpec {
    MasterDetail(MasterDetailData),
    DualPane(DualPaneData),
    MultiTabEditor { tabs: Vec<(String, String)>, active: usize },
    DropGrid { items: Vec<ListRow> },
    StreamConsole { title: String, lines: Vec<String> },
    /// Tier 3：仅限截屏/取色等屏幕级交互，由顶层按需创建并在关闭时彻底销毁 GPU Swapchain。
    CustomOverlay { overlay_kind: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiSurfaceHandle {
    pub module_id: String,
    pub surface_id: String,
    pub spec: UiSurfaceSpec,
}

impl UiSurfaceHandle {
    pub fn new(module_id: ModuleId, surface_id: impl Into<String>, spec: UiSurfaceSpec) -> Self {
        Self {
            module_id: module_id.to_string(),
            surface_id: surface_id.into(),
            spec,
        }
    }
}
