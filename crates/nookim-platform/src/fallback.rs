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

impl crate::PlatformParity for FallbackPlatformHal {
    fn capture_active_monitor() -> PlatformResult<crate::capture::CapturedScreen> {
        Err(PlatformError::Unsupported("unsupported platform".into()))
    }

    fn copy_image_to_clipboard(_width: u32, _height: u32, _rgba: &[u8]) -> PlatformResult<()> {
        Err(PlatformError::Unsupported("unsupported platform".into()))
    }

    fn read_clipboard_image() -> PlatformResult<Option<crate::ClipboardImageData>> {
        Ok(None)
    }

    fn copy_png_bytes_to_clipboard(_png_bytes: &[u8]) -> PlatformResult<()> {
        Err(PlatformError::Unsupported("unsupported platform".into()))
    }

    fn auto_paste_png_file(
        path: &std::path::Path,
        _target: Option<&FrontmostWindowSnapshot>,
    ) -> PlatformResult<AutoPasteOutcome> {
        crate::copy_png_file_to_clipboard(path)?;
        Ok(AutoPasteOutcome::FallbackCopied(
            "已复制图片到剪贴板，可按 Ctrl+V 粘贴".into(),
        ))
    }

    fn position_native_window_exact(
        _raw_window_id: isize,
        _x: i32,
        _y: i32,
        _width: i32,
        _height: i32,
        _activate: bool,
    ) {
    }

    fn set_native_window_opacity(_raw_window_id: isize, _alpha: f32) {}

    fn show_pin_toolbar(
        _pin_window_id: isize,
        _toolbar_window_id: isize,
        _width: f32,
        _height: f32,
    ) {
    }

    fn hide_pin_toolbar(_pin_window_id: isize, _toolbar_window_id: isize) {}

    fn nudge_native_window(_raw_window_id: isize, _dx: f32, _dy_down: f32) {}

    fn extract_app_icons_batch(_jobs: &[(String, std::path::PathBuf)], _size_px: u32) -> usize {
        0
    }

    fn local_clock_label() -> String {
        String::new()
    }

    fn fetch_local_temp_short() -> Option<String> {
        None
    }

    fn clipboard_sequence_number() -> u32 {
        0
    }

    fn is_autostart_enabled() -> bool {
        false
    }

    fn set_autostart_enabled(_enabled: bool) -> PlatformResult<()> {
        Err(PlatformError::Unsupported("unsupported platform".into()))
    }

    fn configure_floating_window(_raw_window_id: isize) {}

    fn configure_edge_drawer_window(
        _raw_window_id: isize,
        _edge: crate::DesktopEdge,
        _width: f32,
        _height: f32,
        _visible: bool,
    ) {
    }

    fn show_and_focus_native_window(_raw_window_id: isize, _recenter: bool) {}

    fn hide_native_window(_raw_window_id: isize, _restore_target: Option<u64>) {}

    fn list_work_monitors() -> Vec<MonitorInfo> {
        Vec::new()
    }

    fn get_window_rect(_target: &FrontmostWindowSnapshot) -> PlatformResult<crate::WindowRect> {
        Err(PlatformError::Unsupported("unsupported platform".into()))
    }

    fn set_window_rect(
        _target: &FrontmostWindowSnapshot,
        _rect: crate::WindowRect,
    ) -> PlatformResult<()> {
        Err(PlatformError::Unsupported("unsupported platform".into()))
    }

    fn start_native_file_drag(
        _raw_window_id: isize,
        _paths: &[std::path::PathBuf],
    ) -> PlatformResult<()> {
        Err(PlatformError::Unsupported("unsupported platform".into()))
    }

    fn save_secret(_account: &str, _secret: &[u8]) -> PlatformResult<()> {
        Err(PlatformError::Unsupported("unsupported platform".into()))
    }

    fn load_secret(_account: &str) -> PlatformResult<Option<Vec<u8>>> {
        Err(PlatformError::Unsupported("unsupported platform".into()))
    }

    fn delete_secret(_account: &str) -> PlatformResult<()> {
        Err(PlatformError::Unsupported("unsupported platform".into()))
    }
}
