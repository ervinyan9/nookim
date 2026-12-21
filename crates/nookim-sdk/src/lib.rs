pub mod action;
pub mod geometry;
pub mod manifest;
pub mod module;
pub mod permission;
pub mod surface;

pub use action::{
    ActionSpec, HotkeyConflictKind, HotkeyModifier, HotkeyRegistrationState, HotkeySpec, TrayState,
};
pub use geometry::NormalizedRect;
pub use manifest::{
    Capability, McpExposurePolicy, ModuleId, ModuleManifest, PermissionKind, SupportedOs,
};
pub use module::{
    Action, ActionId, ActionOutcome, ClipboardSample, ModuleContext, ModuleError, ModuleResult,
    NookimModule, Payload, QueryContext, QueryHit, ToolSpec,
};
pub use permission::{PermissionItem, PermissionReport, PermissionState, TargetPrivilege};
pub use surface::{
    DualPaneData, ListRow, MasterDetailData, PreviewContent, RowSignal, StreamEvent,
    UiSurfaceHandle, UiSurfaceSpec,
};
