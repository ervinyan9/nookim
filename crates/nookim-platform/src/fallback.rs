use nookim_sdk::{PermissionKind, PermissionReport, TargetPrivilege};

use crate::{
    AutoPasteOutcome, FrontmostWindowSnapshot, MonitorInfo, PlatformError, PlatformHal,
    PlatformResult,
};

pub struct FallbackPlatformHal;

impl PlatformHal for FallbackPlatformHal {
    fn os_name(&self) -> &'static str {
        std::env::consts::OS
    }

    fn inspect_permissions(&self) -> PermissionReport {
        PermissionReport {
            items: Vec::new(),
            secure_input_active: false,
            secure_input_pid: None,
            frontmost_privilege: TargetPrivilege::Unknown,
        }
    }

    fn open_permission_settings(&self, _kind: PermissionKind) -> PlatformResult<()> {
        Err(PlatformError::Unsupported("unsupported platform".into()))
    }

    fn snapshot_frontmost_window(&self) -> FrontmostWindowSnapshot {
        FrontmostWindowSnapshot::default()
    }

    fn list_monitors(&self) -> Vec<MonitorInfo> {
        Vec::new()
    }

    fn open_external(&self, _target: &str) -> PlatformResult<()> {
        Err(PlatformError::Unsupported("unsupported platform".into()))
    }

    fn spawn_detached(&self, _program: &str, _args: &[String]) -> PlatformResult<()> {
        Err(PlatformError::Unsupported("unsupported platform".into()))
    }

    fn copy_text(&self, _text: &str) -> PlatformResult<()> {
        Err(PlatformError::Unsupported("unsupported platform".into()))
    }

    fn read_clipboard_text(&self) -> PlatformResult<Option<String>> {
        Err(PlatformError::Unsupported("unsupported platform".into()))
    }

    fn auto_paste_text(
        &self,
        _text: &str,
        _target: Option<&FrontmostWindowSnapshot>,
    ) -> PlatformResult<AutoPasteOutcome> {
        Err(PlatformError::Unsupported("unsupported platform".into()))
    }

    fn run_shell_command(&self, _command: &str) -> PlatformResult<(i32, String)> {
        Err(PlatformError::Unsupported("unsupported platform".into()))
    }
}
