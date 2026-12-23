use std::ffi::{c_char, c_void};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nookim_sdk::{
    PermissionItem, PermissionKind, PermissionReport, PermissionState, TargetPrivilege,
};

use crate::capture::{CapturedScreen, DetectedRect, DetectedWindow, encode_rgba_to_png};
use crate::{
    AutoPasteOutcome, FrontmostWindowSnapshot, MonitorInfo, PlatformError, PlatformHal,
    PlatformResult, WindowRect,
};

type CGDirectDisplayID = u32;
type CGError = i32;
type CGFloat = f64;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGPoint {
    x: CGFloat,
    y: CGFloat,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGSize {
    width: CGFloat,
    height: CGFloat,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> u8;
    static kAXTrustedCheckOptionPrompt: *const c_void;
    fn AXUIElementCreateApplication(pid: i32) -> *mut c_void;
    fn AXUIElementSetMessagingTimeout(element: *mut c_void, timeout_in_seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: *mut c_void,
        attribute: *const c_void,
        value: *mut *const c_void,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: *mut c_void,
        attribute: *const c_void,
        value: *const c_void,
    ) -> i32;
    fn AXValueCreate(the_type: i32, value_ptr: *const c_void) -> *mut c_void;
    fn AXValueGetValue(value: *const c_void, the_type: i32, value_ptr: *mut c_void) -> bool;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGGetActiveDisplayList(
        max_displays: u32,
        active_displays: *mut CGDirectDisplayID,
        display_count: *mut u32,
    ) -> CGError;
    fn CGMainDisplayID() -> CGDirectDisplayID;
    fn CGDisplayBounds(display: CGDirectDisplayID) -> CGRect;
    fn CGDisplayPixelsWide(display: CGDirectDisplayID) -> usize;
    fn CGDisplayCopyDisplayMode(display: CGDirectDisplayID) -> *const c_void;
    fn CGDisplayModeGetPixelWidth(mode: *const c_void) -> usize;
    fn CGDisplayModeRelease(mode: *const c_void);
    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> *const c_void;
    fn CGImageGetWidth(image: *const c_void) -> usize;
    fn CGImageGetHeight(image: *const c_void) -> usize;
    fn CGImageGetBytesPerRow(image: *const c_void) -> usize;
    fn CGImageGetBitsPerPixel(image: *const c_void) -> usize;
    fn CGImageGetBitmapInfo(image: *const c_void) -> u32;
    fn CGImageGetDataProvider(image: *const c_void) -> *const c_void;
    fn CGDataProviderCopyData(provider: *const c_void) -> *const c_void;
    fn CGEventSourceCreate(state_id: i32) -> *const c_void;
    fn CGEventCreateKeyboardEvent(
        source: *const c_void,
        virtual_key: u16,
        key_down: bool,
    ) -> *const c_void;
    fn CGEventSetFlags(event: *const c_void, flags: u64);
    fn CGEventSetIntegerValueField(event: *const c_void, field: u32, value: i64);
    fn CGEventPost(tap: u32, event: *const c_void);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
    fn CFDataGetLength(data: *const c_void) -> isize;
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFStringCreateWithCString(
        alloc: *const c_void,
        c_str: *const c_char,
        encoding: u32,
    ) -> *const c_void;
    fn CFDictionaryCreate(
        allocator: *const c_void,
        keys: *const *const c_void,
        values: *const *const c_void,
        num_values: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> *const c_void;
    static kCFBooleanTrue: *const c_void;
    static kCFTypeDictionaryKeyCallBacks: u8;
    static kCFTypeDictionaryValueCallBacks: u8;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> bool;
}

#[link(name = "ScreenCaptureKit", kind = "framework")]
unsafe extern "C" {}

#[link(name = "ServiceManagement", kind = "framework")]
unsafe extern "C" {}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSFontAttributeName: *const objc2::runtime::AnyObject;
    static NSForegroundColorAttributeName: *const objc2::runtime::AnyObject;
    static NSCalibratedRGBColorSpace: *const objc2::runtime::AnyObject;
}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *const c_void;
    fn sel_registerName(name: *const c_char) -> *const c_void;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

struct AutoreleasePool(*mut c_void);

impl AutoreleasePool {
    fn new() -> Self {
        // SAFETY: libobjc autorelease pool push，成对在 Drop 中 pop 释放。
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for AutoreleasePool {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: 配对释放由 objc_autoreleasePoolPush 返回的池令牌。
            unsafe { objc_autoreleasePoolPop(self.0) };
        }
    }
}

struct TempFileGuard(PathBuf);

impl TempFileGuard {
    fn new(prefix: &str, ext: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let filename = format!("{prefix}_{}_{nanos}_{seq}.{ext}", std::process::id());
        Self(std::env::temp_dir().join(filename))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

const LAUNCH_AGENT_LABEL: &str = "com.nookim.desktop";
const LAUNCH_AGENT_FILENAME: &str = "com.nookim.desktop.plist";

pub struct MacPlatformHal;

impl crate::PlatformParity for MacPlatformHal {
    fn capture_active_monitor() -> PlatformResult<crate::capture::CapturedScreen> {
        capture_active_monitor_macos()
    }

    fn copy_image_to_clipboard(width: u32, height: u32, rgba: &[u8]) -> PlatformResult<()> {
        copy_image_to_clipboard_macos(width, height, rgba)
    }

    fn read_clipboard_image() -> PlatformResult<Option<crate::ClipboardImageData>> {
        read_clipboard_image_macos()
    }

    fn copy_png_bytes_to_clipboard(png_bytes: &[u8]) -> PlatformResult<()> {
        copy_png_bytes_to_clipboard_macos(png_bytes)
    }

    fn auto_paste_png_file(
        path: &std::path::Path,
        _target: Option<&FrontmostWindowSnapshot>,
    ) -> PlatformResult<AutoPasteOutcome> {
        auto_paste_png_file_macos(path)
    }

    fn position_native_window_exact(
        raw_window_id: isize,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        activate: bool,
    ) {
        position_native_window_exact(raw_window_id, x, y, width, height, activate);
    }

    fn set_native_window_opacity(raw_window_id: isize, alpha: f32) {
        set_native_window_opacity(raw_window_id, alpha);
    }

    fn show_pin_toolbar(pin_window_id: isize, toolbar_window_id: isize, width: f32, height: f32) {
        show_pin_toolbar(pin_window_id, toolbar_window_id, width, height);
    }

    fn hide_pin_toolbar(pin_window_id: isize, toolbar_window_id: isize) {
        hide_pin_toolbar(pin_window_id, toolbar_window_id);
    }

    fn nudge_native_window(raw_window_id: isize, dx: f32, dy_down: f32) {
        nudge_native_window(raw_window_id, dx, dy_down);
    }

    fn extract_app_icons_batch(jobs: &[(String, std::path::PathBuf)], size_px: u32) -> usize {
        extract_icons_batch_macos(jobs, size_px)
    }

    fn local_clock_label() -> String {
        local_clock_label()
    }

    fn fetch_local_temp_short() -> Option<String> {
        fetch_local_temp_short()
    }

    fn clipboard_sequence_number() -> u32 {
        clipboard_sequence_number()
    }

    fn is_autostart_enabled() -> bool {
        is_autostart_enabled()
    }

    fn set_autostart_enabled(enabled: bool) -> PlatformResult<()> {
        set_autostart_enabled(enabled)
    }

    fn configure_floating_window(raw_window_id: isize) {
        configure_floating_window(raw_window_id);
    }

    fn configure_edge_drawer_window(
        raw_window_id: isize,
        edge: crate::DesktopEdge,
        width: f32,
        height: f32,
        visible: bool,
    ) {
        configure_edge_drawer_window(raw_window_id, edge, width, height, visible);
    }

    fn show_and_focus_native_window(raw_window_id: isize, recenter: bool) {
        show_and_focus_native_window(raw_window_id, recenter);
    }

    fn hide_native_window(raw_window_id: isize, restore_target: Option<u64>) {
        hide_native_window(raw_window_id, restore_target);
    }

    fn list_work_monitors() -> Vec<MonitorInfo> {
        list_work_monitors_macos()
    }

    fn get_window_rect(target: &FrontmostWindowSnapshot) -> PlatformResult<WindowRect> {
        get_window_rect_macos(target)
    }

    fn set_window_rect(target: &FrontmostWindowSnapshot, rect: WindowRect) -> PlatformResult<()> {
        set_window_rect_macos(target, rect)
    }

    fn start_native_file_drag(raw_window_id: isize, paths: &[PathBuf]) -> PlatformResult<()> {
        start_native_file_drag_macos(raw_window_id, paths)
    }

    fn save_secret(account: &str, secret: &[u8]) -> PlatformResult<()> {
        security_framework::passwords::set_generic_password(LAUNCH_AGENT_LABEL, account, secret)
            .map_err(|e| PlatformError::System(format!("Keychain 写入失败: {e}")))
    }

    fn load_secret(account: &str) -> PlatformResult<Option<Vec<u8>>> {
        match security_framework::passwords::get_generic_password(LAUNCH_AGENT_LABEL, account) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.code() == -25300 => Ok(None), // errSecItemNotFound
            Err(e) => Err(PlatformError::System(format!("Keychain 读取失败: {e}"))),
        }
    }

    fn delete_secret(account: &str) -> PlatformResult<()> {
        match security_framework::passwords::delete_generic_password(LAUNCH_AGENT_LABEL, account) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == -25300 => Ok(()),
            Err(e) => Err(PlatformError::System(format!("Keychain 删除失败: {e}"))),
        }
    }
}

impl PlatformHal for MacPlatformHal {
    fn os_name(&self) -> &'static str {
        "macOS"
    }

    fn inspect_permissions(&self) -> PermissionReport {
        // SAFETY: 三者均为 macOS 系统框架无副作用只读查询，不会主动触发授权弹窗。
        let ax_trusted = unsafe { AXIsProcessTrusted() };
        let screen_trusted = unsafe { CGPreflightScreenCaptureAccess() };
        let secure_input = unsafe { IsSecureEventInputEnabled() };

        PermissionReport {
            items: vec![
                PermissionItem {
                    kind: PermissionKind::Accessibility,
                    state: if ax_trusted {
                        PermissionState::Granted
                    } else {
                        PermissionState::Denied
                    },
                    settings_uri: Some(
                        "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
                            .into(),
                    ),
                },
                PermissionItem {
                    kind: PermissionKind::ScreenRecording,
                    state: if screen_trusted {
                        PermissionState::Granted
                    } else {
                        PermissionState::Denied
                    },
                    settings_uri: Some(
                        "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
                            .into(),
                    ),
                },
                PermissionItem {
                    kind: PermissionKind::LocalNetwork,
                    state: PermissionState::Unknown,
                    settings_uri: Some(
                        "x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork"
                            .into(),
                    ),
                },
            ],
            secure_input_active: secure_input,
            secure_input_pid: None,
            frontmost_privilege: TargetPrivilege::Standard,
        }
    }

    fn open_permission_settings(&self, kind: PermissionKind) -> PlatformResult<()> {
        if kind == PermissionKind::Accessibility {
            let _ = prompt_accessibility_trust_macos();
        }
        let uri = match kind {
            PermissionKind::Accessibility => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
            PermissionKind::ScreenRecording => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
            }
            PermissionKind::LocalNetwork => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork"
            }
        };
        self.open_external(uri)
    }

    fn snapshot_frontmost_window(&self) -> FrontmostWindowSnapshot {
        snapshot_frontmost_macos()
    }

    fn list_monitors(&self) -> Vec<MonitorInfo> {
        list_monitors_cg()
    }

    fn open_external(&self, target: &str) -> PlatformResult<()> {
        let status = Command::new("open")
            .arg(target)
            .status()
            .map_err(|e| PlatformError::System(e.to_string()))?;
        if status.success() {
            Ok(())
        } else {
            Err(PlatformError::System(format!(
                "open exited with status {status}"
            )))
        }
    }

    fn spawn_detached(&self, program: &str, args: &[String]) -> PlatformResult<()> {
        Command::new(program)
            .args(args)
            .spawn()
            .map(|_| ())
            .map_err(|e| PlatformError::System(format!("failed to spawn {program}: {e}")))
    }

    fn copy_text(&self, text: &str) -> PlatformResult<()> {
        pasteboard_write_string(text)
    }

    fn read_clipboard_text(&self) -> PlatformResult<Option<String>> {
        Ok(pasteboard_read_string())
    }

    fn auto_paste_text(
        &self,
        text: &str,
        _target: Option<&FrontmostWindowSnapshot>,
    ) -> PlatformResult<AutoPasteOutcome> {
        self.copy_text(text)?;

        // SAFETY: AXIsProcessTrusted 为只读权限查询，不会弹出授权框。
        let ax_trusted = unsafe { AXIsProcessTrusted() };
        if !ax_trusted {
            return Ok(AutoPasteOutcome::FallbackCopied(
                "已复制到剪贴板（未授予辅助功能权限，可按 ⌘V 粘贴）".into(),
            ));
        }

        // 留出前序窗口焦点恢复的短暂窗口
        thread::sleep(Duration::from_millis(35));
        if post_command_v_keystroke() {
            Ok(AutoPasteOutcome::Pasted)
        } else {
            Ok(AutoPasteOutcome::FallbackCopied(
                "已复制到剪贴板（自动按键发送失败，可按 ⌘V 粘贴）".into(),
            ))
        }
    }

    fn run_shell_command(&self, command: &str) -> PlatformResult<(i32, String)> {
        let output = Command::new("/bin/zsh")
            .arg("-lc")
            .arg(command)
            .output()
            .map_err(|e| PlatformError::System(e.to_string()))?;
        let code = output.status.code().unwrap_or(-1);
        let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
        if !output.stderr.is_empty() {
            if !combined.is_empty() {
                combined.push('\n');
            }
            combined.push_str(&String::from_utf8_lossy(&output.stderr));
        }
        const MAX_OUTPUT: usize = 8192;
        if combined.len() > MAX_OUTPUT {
            let mut cut = MAX_OUTPUT;
            while cut > 0 && !combined.is_char_boundary(cut) {
                cut -= 1;
            }
            combined.truncate(cut);
            combined.push_str("\n...[truncated]");
        }
        Ok((code, combined.trim().to_string()))
    }
}

fn list_monitors_cg() -> Vec<MonitorInfo> {
    const MAX_DISPLAYS: usize = 32;
    let mut displays = [0 as CGDirectDisplayID; MAX_DISPLAYS];
    let mut count: u32 = 0;

    // SAFETY: displays 为栈上有效数组，长度由 MAX_DISPLAYS 限定，count 为合法输出指针。
    let err = unsafe {
        CGGetActiveDisplayList(MAX_DISPLAYS as u32, displays.as_mut_ptr(), &mut count)
    };
    if err != 0 || count == 0 {
        return Vec::new();
    }

    // SAFETY: CGMainDisplayID 为无副作用只读查询。
    let main_id = unsafe { CGMainDisplayID() };
    let len = (count as usize).min(MAX_DISPLAYS);
    let mut monitors = Vec::with_capacity(len);

    for &display_id in &displays[..len] {
        // SAFETY: display_id 来自 CGGetActiveDisplayList 返回的活跃显示器列表。
        let bounds = unsafe { CGDisplayBounds(display_id) };
        let mode = unsafe { CGDisplayCopyDisplayMode(display_id) };
        let mode_pixel_width = if !mode.is_null() {
            // SAFETY: mode 非空且由 CGDisplayCopyDisplayMode 返回，读取后立即释放。
            let pw = unsafe { CGDisplayModeGetPixelWidth(mode) };
            unsafe { CGDisplayModeRelease(mode) };
            pw
        } else {
            0
        };
        let fallback_width = unsafe { CGDisplayPixelsWide(display_id) };
        let pixel_width = if mode_pixel_width > 0 {
            mode_pixel_width
        } else {
            fallback_width
        };

        let scale_factor = if bounds.size.width > 0.0 && pixel_width > 0 {
            let raw = (pixel_width as f64 / bounds.size.width) as f32;
            if raw.is_finite() && raw > 0.0 {
                raw
            } else {
                1.0
            }
        } else {
            1.0
        };

        let is_primary = display_id == main_id;
        let name = if is_primary {
            format!("Display {display_id} (Main)")
        } else {
            format!("Display {display_id}")
        };

        monitors.push(MonitorInfo {
            name,
            is_primary,
            work_x: bounds.origin.x.round() as i32,
            work_y: bounds.origin.y.round() as i32,
            work_width: bounds.size.width.round() as i32,
            work_height: bounds.size.height.round() as i32,
            scale_factor,
        });
    }

    monitors.sort_by_key(|m| !m.is_primary);
    monitors
}

/// 返回简洁的本地星期与时间文案（如 `周六 19:45`，供顶栏右侧静默环境条使用）。
pub fn local_clock_label() -> String {
    let Ok(output) = Command::new("date").arg("+%u %H:%M").output() else {
        return String::new();
    };
    if !output.status.success() {
        return String::new();
    }
    let raw = String::from_utf8_lossy(&output.stdout);
    let mut parts = raw.split_whitespace();
    let Some(day_num) = parts.next() else {
        return String::new();
    };
    let Some(hm) = parts.next() else {
        return String::new();
    };
    let weekday = match day_num {
        "1" => "周一",
        "2" => "周二",
        "3" => "周三",
        "4" => "周四",
        "5" => "周五",
        "6" => "周六",
        "7" => "周日",
        _ => return String::new(),
    };
    format!("{weekday} {hm}")
}

pub fn fetch_local_temp_short() -> Option<String> {
    crate::weather::fetch_local_temp_short_http()
}

fn list_work_monitors_macos() -> Vec<MonitorInfo> {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSRect;

    let _pool = AutoreleasePool::new();
    // SAFETY: NSScreen.screens 只读查询；若为空或异常则返回 CoreGraphics 回退列表。
    let monitors: Vec<MonitorInfo> = unsafe {
        let screens: *mut AnyObject = msg_send![class!(NSScreen), screens];
        if screens.is_null() {
            return list_monitors_cg();
        }
        let count: usize = msg_send![screens, count];
        if count == 0 {
            return list_monitors_cg();
        }
        let primary: *mut AnyObject = msg_send![screens, objectAtIndex: 0usize];
        let primary_frame: NSRect = msg_send![primary, frame];
        let primary_h = primary_frame.size.height;

        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let scr: *mut AnyObject = msg_send![screens, objectAtIndex: i];
            if scr.is_null() {
                continue;
            }
            let vis: NSRect = msg_send![scr, visibleFrame];
            let scale: f64 = msg_send![scr, backingScaleFactor];
            let top_y = primary_h - (vis.origin.y + vis.size.height);
            let is_primary = i == 0;
            out.push(MonitorInfo {
                name: if is_primary {
                    format!("Display {} (Main)", i + 1)
                } else {
                    format!("Display {}", i + 1)
                },
                is_primary,
                work_x: vis.origin.x.round() as i32,
                work_y: top_y.round() as i32,
                work_width: vis.size.width.round() as i32,
                work_height: vis.size.height.round() as i32,
                scale_factor: if scale.is_finite() && scale > 0.0 {
                    scale as f32
                } else {
                    1.0
                },
            });
        }
        out
    };
    if monitors.is_empty() {
        list_monitors_cg()
    } else {
        monitors
    }
}

const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const AX_VALUE_CGPOINT_TYPE: i32 = 1;
const AX_VALUE_CGSIZE_TYPE: i32 = 2;
const AX_ERROR_API_DISABLED: i32 = -25211;
const AX_TIMEOUT_SECS: f32 = 0.25;

struct CfGuard(*const c_void);

impl Drop for CfGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: 配对释放由 CoreFoundation / AX Create/Copy API 返回的对象。
            unsafe { CFRelease(self.0) };
        }
    }
}

fn resolve_target_pid_macos(target: &FrontmostWindowSnapshot) -> Option<i32> {
    if let Some(pid) = target.pid
        && pid > 0
        && pid != std::process::id()
    {
        return Some(pid as i32);
    }
    let snap = snapshot_frontmost_macos();
    snap.pid
        .filter(|&p| p > 0 && p != std::process::id())
        .map(|p| p as i32)
}

fn prompt_accessibility_trust_macos() -> bool {
    // SAFETY: AXIsProcessTrustedWithOptions 使用官方 kAXTrustedCheckOptionPrompt=kCFBooleanTrue 字典触发系统级授权登记与提示框。
    unsafe {
        if AXIsProcessTrusted() {
            return true;
        }
        let key = kAXTrustedCheckOptionPrompt;
        let val = kCFBooleanTrue;
        if key.is_null() || val.is_null() {
            return false;
        }
        let keys = [key];
        let vals = [val];
        let dict = CfGuard(CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            vals.as_ptr(),
            1,
            (&raw const kCFTypeDictionaryKeyCallBacks).cast::<c_void>(),
            (&raw const kCFTypeDictionaryValueCallBacks).cast::<c_void>(),
        ));
        if dict.0.is_null() {
            return AXIsProcessTrusted();
        }
        AXIsProcessTrustedWithOptions(dict.0) != 0
    }
}

fn open_focused_ax_window(target: &FrontmostWindowSnapshot) -> PlatformResult<CfGuard> {
    // SAFETY: AXIsProcessTrusted 为只读权限查询，不弹出系统授权框。
    if !unsafe { AXIsProcessTrusted() } {
        return Err(PlatformError::PermissionDenied(
            "需要辅助功能权限以移动窗口".into(),
        ));
    }
    let pid = resolve_target_pid_macos(target)
        .ok_or_else(|| PlatformError::System("未找到可操作的前台窗口".into()))?;
    // SAFETY: AXUIElementCreateApplication / SetMessagingTimeout / CopyAttributeValue 配对 CfGuard 释放。
    unsafe {
        let app = CfGuard(AXUIElementCreateApplication(pid) as *const c_void);
        if app.0.is_null() {
            return Err(PlatformError::System("创建 AX 应用句柄失败".into()));
        }
        let _ = AXUIElementSetMessagingTimeout(app.0 as *mut c_void, AX_TIMEOUT_SECS);
        let focused_attr = CfGuard(CFStringCreateWithCString(
            std::ptr::null(),
            c"AXFocusedWindow".as_ptr(),
            CF_STRING_ENCODING_UTF8,
        ));
        let mut win_val: *const c_void = std::ptr::null();
        let mut err =
            AXUIElementCopyAttributeValue(app.0 as *mut c_void, focused_attr.0, &mut win_val);
        if err == AX_ERROR_API_DISABLED {
            return Err(PlatformError::PermissionDenied(
                "需要辅助功能权限以移动窗口".into(),
            ));
        }
        if err != 0 || win_val.is_null() {
            let main_attr = CfGuard(CFStringCreateWithCString(
                std::ptr::null(),
                c"AXMainWindow".as_ptr(),
                CF_STRING_ENCODING_UTF8,
            ));
            win_val = std::ptr::null();
            err = AXUIElementCopyAttributeValue(app.0 as *mut c_void, main_attr.0, &mut win_val);
            if err == AX_ERROR_API_DISABLED {
                return Err(PlatformError::PermissionDenied(
                    "需要辅助功能权限以移动窗口".into(),
                ));
            }
        }
        if err != 0 || win_val.is_null() {
            return Err(PlatformError::System(format!(
                "读取焦点窗口失败 (AXError={err})"
            )));
        }
        let _ = AXUIElementSetMessagingTimeout(win_val as *mut c_void, AX_TIMEOUT_SECS);
        Ok(CfGuard(win_val))
    }
}

fn get_window_rect_macos(target: &FrontmostWindowSnapshot) -> PlatformResult<WindowRect> {
    let win = open_focused_ax_window(target)?;
    // SAFETY: win 为有效 AXUIElementRef，已设置 250ms 超时；返回 CF 对象均通过 CfGuard 释放。
    unsafe {
        let pos_attr = CfGuard(CFStringCreateWithCString(
            std::ptr::null(),
            c"AXPosition".as_ptr(),
            CF_STRING_ENCODING_UTF8,
        ));
        let size_attr = CfGuard(CFStringCreateWithCString(
            std::ptr::null(),
            c"AXSize".as_ptr(),
            CF_STRING_ENCODING_UTF8,
        ));

        let mut pos_val: *const c_void = std::ptr::null();
        let pos_err = AXUIElementCopyAttributeValue(win.0 as *mut c_void, pos_attr.0, &mut pos_val);
        if pos_err != 0 || pos_val.is_null() {
            return Err(PlatformError::System(format!(
                "读取窗口位置失败 (AXError={pos_err})"
            )));
        }
        let pos_guard = CfGuard(pos_val);
        let mut pt = CGPoint::default();
        if !AXValueGetValue(
            pos_guard.0,
            AX_VALUE_CGPOINT_TYPE,
            (&mut pt as *mut CGPoint).cast::<c_void>(),
        ) {
            return Err(PlatformError::System("解析窗口位置失败".into()));
        }

        let mut size_val: *const c_void = std::ptr::null();
        let size_err =
            AXUIElementCopyAttributeValue(win.0 as *mut c_void, size_attr.0, &mut size_val);
        if size_err != 0 || size_val.is_null() {
            return Err(PlatformError::System(format!(
                "读取窗口尺寸失败 (AXError={size_err})"
            )));
        }
        let size_guard = CfGuard(size_val);
        let mut sz = CGSize::default();
        if !AXValueGetValue(
            size_guard.0,
            AX_VALUE_CGSIZE_TYPE,
            (&mut sz as *mut CGSize).cast::<c_void>(),
        ) {
            return Err(PlatformError::System("解析窗口尺寸失败".into()));
        }

        Ok(WindowRect {
            x: pt.x.round() as i32,
            y: pt.y.round() as i32,
            width: sz.width.round() as i32,
            height: sz.height.round() as i32,
        })
    }
}

fn set_window_rect_macos(target: &FrontmostWindowSnapshot, rect: WindowRect) -> PlatformResult<()> {
    let win = open_focused_ax_window(target)?;
    // SAFETY: win 为有效 AXUIElementRef，已设置 250ms 超时；先设位置再设尺寸，必要时二次校准位置防跨屏钳制。
    unsafe {
        let pos_attr = CfGuard(CFStringCreateWithCString(
            std::ptr::null(),
            c"AXPosition".as_ptr(),
            CF_STRING_ENCODING_UTF8,
        ));
        let size_attr = CfGuard(CFStringCreateWithCString(
            std::ptr::null(),
            c"AXSize".as_ptr(),
            CF_STRING_ENCODING_UTF8,
        ));

        let pt = CGPoint {
            x: rect.x as f64,
            y: rect.y as f64,
        };
        let sz = CGSize {
            width: rect.width.max(100) as f64,
            height: rect.height.max(80) as f64,
        };

        let pos_val = CfGuard(AXValueCreate(
            AX_VALUE_CGPOINT_TYPE,
            (&pt as *const CGPoint).cast::<c_void>(),
        ) as *const c_void);
        let size_val = CfGuard(AXValueCreate(
            AX_VALUE_CGSIZE_TYPE,
            (&sz as *const CGSize).cast::<c_void>(),
        ) as *const c_void);
        if pos_val.0.is_null() || size_val.0.is_null() {
            return Err(PlatformError::System("构造 AX 几何值失败".into()));
        }

        let err_pos = AXUIElementSetAttributeValue(win.0 as *mut c_void, pos_attr.0, pos_val.0);
        if err_pos == AX_ERROR_API_DISABLED {
            return Err(PlatformError::PermissionDenied(
                "需要辅助功能权限以移动窗口".into(),
            ));
        }
        let err_size = AXUIElementSetAttributeValue(win.0 as *mut c_void, size_attr.0, size_val.0);
        let _ = AXUIElementSetAttributeValue(win.0 as *mut c_void, pos_attr.0, pos_val.0);

        if err_pos != 0 && err_size != 0 {
            return Err(PlatformError::System(format!(
                "设置窗口位置/尺寸失败 (pos={err_pos}, size={err_size})"
            )));
        }
        Ok(())
    }
}

fn ensure_drag_source_class() -> &'static objc2::runtime::AnyClass {
    use objc2::declare::ClassBuilder;
    use objc2::runtime::{AnyClass, AnyObject, Sel};
    use std::sync::OnceLock;

    static CLS: OnceLock<&'static AnyClass> = OnceLock::new();
    CLS.get_or_init(|| {
        if let Some(existing) = AnyClass::get(c"NookimDragSource") {
            return existing;
        }
        let mut builder = ClassBuilder::new(c"NookimDragSource", AnyClass::get(c"NSObject").unwrap())
            .expect("create NookimDragSource class");
        extern "C" fn drag_ops(
            _this: *mut AnyObject,
            _cmd: Sel,
            _session: *mut AnyObject,
            _context: isize,
        ) -> usize {
            1 // NSDragOperationCopy
        }
        // SAFETY: 签名符合 -[NSDraggingSource draggingSession:sourceOperationMaskForDraggingContext:]。
        unsafe {
            builder.add_method(
                objc2::sel!(draggingSession:sourceOperationMaskForDraggingContext:),
                drag_ops as extern "C" fn(*mut AnyObject, Sel, *mut AnyObject, isize) -> usize,
            );
        }
        builder.register()
    })
}

fn start_native_file_drag_macos(raw_window_id: isize, paths: &[PathBuf]) -> PlatformResult<()> {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    if paths.is_empty() {
        return Err(PlatformError::System("没有可拖出的文件".into()));
    }
    if raw_window_id == 0 {
        return Err(PlatformError::System("缺少原生窗口句柄".into()));
    }
    let valid: Vec<&PathBuf> = paths.iter().filter(|p| p.exists()).collect();
    if valid.is_empty() {
        return Err(PlatformError::System("文件不存在，无法拖出".into()));
    }

    let _pool = AutoreleasePool::new();
    // SAFETY: 仅在 AppKit 主线程拖拽事件回调期内调用 beginDraggingSessionWithItems。
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return Err(PlatformError::System("无法获取 NSApplication".into()));
        }
        let event: *mut AnyObject = msg_send![app, currentEvent];
        if event.is_null() {
            return Err(PlatformError::System("当前无有效拖拽鼠标事件".into()));
        }
        let view = raw_window_id as *mut AnyObject;
        let ns_window: *mut AnyObject = msg_send![view, window];
        if ns_window.is_null() {
            return Err(PlatformError::System("无法获取所属 NSWindow".into()));
        }
        let loc_in_win: NSPoint = msg_send![event, locationInWindow];
        let items: *mut AnyObject = msg_send![class!(NSMutableArray), array];
        let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];

        for path in valid {
            let ns_path = NSString::from_str(&path.to_string_lossy());
            let url: *mut AnyObject = msg_send![class!(NSURL), fileURLWithPath: &*ns_path];
            if url.is_null() {
                continue;
            }
            let item: *mut AnyObject = msg_send![class!(NSDraggingItem), alloc];
            let item: *mut AnyObject = msg_send![item, initWithPasteboardWriter: url];
            if item.is_null() {
                continue;
            }
            let icon: *mut AnyObject = msg_send![workspace, iconForFile: &*ns_path];
            let frame = NSRect::new(
                NSPoint::new(loc_in_win.x - 16.0, loc_in_win.y - 16.0),
                NSSize::new(32.0, 32.0),
            );
            let _: () = msg_send![item, setDraggingFrame: frame, contents: icon];
            let _: () = msg_send![items, addObject: item];
            let _: () = msg_send![item, release];
        }

        let count: usize = msg_send![items, count];
        if count == 0 {
            return Err(PlatformError::System("构建拖拽项失败".into()));
        }

        let source_cls = ensure_drag_source_class();
        let source: *mut AnyObject = msg_send![source_cls, new];
        let _session: *mut AnyObject =
            msg_send![view, beginDraggingSessionWithItems: items, event: event, source: source];
        let _: () = msg_send![source, release];
        Ok(())
    }
}

/// 无锁只读查询系统剪贴板变更计数（`[[NSPasteboard generalPasteboard] changeCount]`，微秒级零争用）。
pub fn clipboard_sequence_number() -> u32 {
    let _pool = AutoreleasePool::new();
    // SAFETY:
    // 1. AppKit 与 libobjc 已通过 #[link] 声明链接，NSPasteboard 类与选择器有效。
    // 2. objc_msgSend 显式转换为非变参函数指针签名后再调用，严格符合 arm64/x86_64 ABI。
    // 3. 外层由 AutoreleasePool 保护，可在任意后台轮询线程安全调用。
    unsafe {
        let cls = objc_getClass(c"NSPasteboard".as_ptr());
        if cls.is_null() {
            return 0;
        }
        let sel_general = sel_registerName(c"generalPasteboard".as_ptr());
        let sel_change_count = sel_registerName(c"changeCount".as_ptr());
        if sel_general.is_null() || sel_change_count.is_null() {
            return 0;
        }

        let msg_send_ptr = objc_msgSend as *const ();
        let msg_send_obj = std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(*const c_void, *const c_void) -> *const c_void,
        >(msg_send_ptr);
        let msg_send_isize = std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(*const c_void, *const c_void) -> isize,
        >(msg_send_ptr);

        let pasteboard = msg_send_obj(cls, sel_general);
        if pasteboard.is_null() {
            return 0;
        }
        msg_send_isize(pasteboard, sel_change_count) as u32
    }
}

fn launch_agent_plist_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join("Library")
            .join("LaunchAgents")
            .join(LAUNCH_AGENT_FILENAME),
    )
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// 当前进程是否运行在正式 `.app` 应用包内（SMAppService 仅支持带 Bundle 标识的应用）。
fn running_in_app_bundle() -> bool {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    let _pool = AutoreleasePool::new();
    // SAFETY: NSBundle mainBundle 只读查询。
    unsafe {
        let bundle: *mut AnyObject = msg_send![class!(NSBundle), mainBundle];
        if bundle.is_null() {
            return false;
        }
        let ident: *mut NSString = msg_send![bundle, bundleIdentifier];
        let path: *mut NSString = msg_send![bundle, bundlePath];
        !ident.is_null() && !path.is_null() && (*path).to_string().ends_with(".app")
    }
}

/// macOS 13+ `SMAppService.mainAppService`（系统设置「登录项」可直接管理）；未打包开发态返回 None。
fn main_app_login_service() -> Option<*mut objc2::runtime::AnyObject> {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};

    if !running_in_app_bundle() {
        return None;
    }
    let cls = AnyClass::get(c"SMAppService")?;
    // SAFETY: mainAppService 为类属性只读访问，返回单例。
    let service: *mut AnyObject = unsafe { msg_send![cls, mainAppService] };
    (!service.is_null()).then_some(service)
}

/// 查询开机自启是否已启用（正式应用包走 SMAppService，开发态回退 LaunchAgent）。
pub fn is_autostart_enabled() -> bool {
    use objc2::msg_send;

    let _pool = AutoreleasePool::new();
    if let Some(service) = main_app_login_service() {
        // SMAppServiceStatusEnabled = 1
        // SAFETY: status 为只读属性。
        let status: isize = unsafe { msg_send![service, status] };
        return status == 1;
    }
    launch_agent_plist_path().is_some_and(|path| path.is_file())
}

/// 切换开机自启：正式应用包走 `SMAppService` 注册/注销并清理旧 LaunchAgent；
/// 未打包开发态无法使用 SMAppService，回退写入 `~/Library/LaunchAgents`。
pub fn set_autostart_enabled(enabled: bool) -> PlatformResult<()> {
    use objc2::msg_send;
    use objc2::runtime::{AnyObject, Bool};
    use objc2_foundation::NSString;

    let _pool = AutoreleasePool::new();
    if let Some(service) = main_app_login_service() {
        let mut error: *mut AnyObject = std::ptr::null_mut();
        // SAFETY: register/unregister 以 NSError** 输出错误，指针指向栈上局部变量。
        let ok: Bool = unsafe {
            if enabled {
                msg_send![service, registerAndReturnError: &mut error]
            } else {
                msg_send![service, unregisterAndReturnError: &mut error]
            }
        };
        if ok == Bool::YES {
            if let Some(path) = launch_agent_plist_path() {
                let _ = fs::remove_file(path);
            }
            return Ok(());
        }
        let reason = if error.is_null() {
            "未知错误".to_string()
        } else {
            // SAFETY: error 为系统返回的 autorelease NSError。
            unsafe {
                let desc: *mut NSString = msg_send![error, localizedDescription];
                if desc.is_null() {
                    "未知错误".to_string()
                } else {
                    (*desc).to_string()
                }
            }
        };
        return Err(PlatformError::System(format!("更新登录项失败: {reason}")));
    }
    set_launch_agent_enabled(enabled)
}

fn set_launch_agent_enabled(enabled: bool) -> PlatformResult<()> {
    let path = launch_agent_plist_path()
        .ok_or_else(|| PlatformError::System("无法定位用户 HOME 目录".into()))?;

    if enabled {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| PlatformError::System(format!("创建 LaunchAgents 目录失败: {e}")))?;
        }
        let exe = std::env::current_exe()
            .map_err(|e| PlatformError::System(format!("获取当前可执行文件路径失败: {e}")))?;
        let exe_str = exe.to_string_lossy();
        let escaped_exe = xml_escape(&exe_str);
        let plist = format!(
            concat!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
                "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" ",
                "\"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
                "<plist version=\"1.0\">\n",
                "<dict>\n",
                "    <key>Label</key>\n",
                "    <string>{label}</string>\n",
                "    <key>ProgramArguments</key>\n",
                "    <array>\n",
                "        <string>{exe}</string>\n",
                "    </array>\n",
                "    <key>RunAtLoad</key>\n",
                "    <true/>\n",
                "    <key>KeepAlive</key>\n",
                "    <false/>\n",
                "</dict>\n",
                "</plist>\n",
            ),
            label = LAUNCH_AGENT_LABEL,
            exe = escaped_exe,
        );
        fs::write(&path, plist)
            .map_err(|e| PlatformError::System(format!("写入 LaunchAgent plist 失败: {e}")))?;
    } else if let Err(err) = fs::remove_file(&path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        return Err(PlatformError::System(format!(
            "移除 LaunchAgent plist 失败: {err}"
        )));
    }

    Ok(())
}

/// 捕获鼠标当前所在 macOS 显示器的完整物理画面，并快照可见应用窗口边界（供截屏悬停智能识别与冻结底图使用）。
pub fn capture_active_monitor_macos() -> PlatformResult<CapturedScreen> {
    let monitors = list_monitors_cg();
    let primary_logical_h = monitors
        .iter()
        .find(|m| m.is_primary)
        .map(|m| m.work_height as f64)
        .unwrap_or(1080.0);
    let (cursor_quartz_x, cursor_quartz_y) = current_cursor_quartz_logical(primary_logical_h);

    let active_mon = monitors
        .iter()
        .find(|m| {
            let mx = m.work_x as f64;
            let my = m.work_y as f64;
            let mw = m.work_width as f64;
            let mh = m.work_height as f64;
            cursor_quartz_x >= mx
                && cursor_quartz_x < mx + mw
                && cursor_quartz_y >= my
                && cursor_quartz_y < my + mh
        })
        .or_else(|| monitors.iter().find(|m| m.is_primary))
        .or_else(|| monitors.first());

    let (mon_lx, mon_ly, mon_lw, mon_lh, scale_factor) = match active_mon {
        Some(m) => (
            m.work_x,
            m.work_y,
            m.work_width.max(1),
            m.work_height.max(1),
            m.scale_factor.max(1.0),
        ),
        None => (0, 0, 1920, 1080, 1.0),
    };

    let (width, height, rgba) = if unsafe { CGPreflightScreenCaptureAccess() }
        && let Some(frame) = capture_rect_rgba_sck(mon_lx, mon_ly, mon_lw, mon_lh)
    {
        frame
    } else {
        capture_region_via_screencapture(mon_lx, mon_ly, mon_lw, mon_lh)?
    };

    let effective_scale = if mon_lw > 0 && width > 0 {
        (width as f32 / mon_lw as f32).max(1.0)
    } else {
        scale_factor
    };
    let monitor_phys_x = (mon_lx as f32 * effective_scale).round() as i32;
    let monitor_phys_y = (mon_ly as f32 * effective_scale).round() as i32;
    let rel_cursor_x = ((cursor_quartz_x - mon_lx as f64) * effective_scale as f64)
        .round()
        .clamp(0.0, width.saturating_sub(1) as f64) as i32;
    let rel_cursor_y = ((cursor_quartz_y - mon_ly as f64) * effective_scale as f64)
        .round()
        .clamp(0.0, height.saturating_sub(1) as f64) as i32;

    let windows = snapshot_visible_windows_macos(
        mon_lx,
        mon_ly,
        mon_lw,
        mon_lh,
        effective_scale,
        width,
        height,
    );

    Ok(CapturedScreen {
        monitor_x: monitor_phys_x,
        monitor_y: monitor_phys_y,
        width,
        height,
        scale_factor: effective_scale,
        rgba,
        cursor_x: rel_cursor_x,
        cursor_y: rel_cursor_y,
        windows,
    })
}

/// 通过 ScreenCaptureKit `SCScreenshotManager.captureImageInRect:completionHandler:`（macOS 15.2+）
/// 进程内抓取目标显示器原生分辨率整帧像素（零子进程、零编解码，热路径约 20~30ms）。
fn capture_rect_rgba_sck(
    mon_lx: i32,
    mon_ly: i32,
    mon_lw: i32,
    mon_lh: i32,
) -> Option<(u32, u32, Vec<u8>)> {
    use block2::RcBlock;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2::{msg_send, sel};
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    use std::sync::mpsc;

    let manager = AnyClass::get(c"SCScreenshotManager")?;
    let _pool = AutoreleasePool::new();
    // SAFETY: 仅查询类是否响应该选择子，旧系统返回 NO 后走 screencapture 兜底。
    let supported: Bool = unsafe {
        msg_send![manager, respondsToSelector: sel!(captureImageInRect:completionHandler:)]
    };
    if supported != Bool::YES {
        return None;
    }

    let (tx, rx) = mpsc::channel::<Option<(u32, u32, Vec<u8>)>>();
    let handler = RcBlock::new(move |image: *const c_void, _error: *mut AnyObject| {
        // SAFETY: CGImageRef 在回调期间有效，仅在回调内同步读取像素。
        let frame = if image.is_null() {
            None
        } else {
            unsafe { cgimage_to_rgba(image) }
        };
        let _ = tx.send(frame);
    });
    let rect = NSRect::new(
        NSPoint::new(mon_lx as f64, mon_ly as f64),
        NSSize::new(mon_lw as f64, mon_lh as f64),
    );
    // SAFETY: 类方法签名为 (CGRect, void (^)(CGImageRef, NSError *))，block 由 RcBlock 持有并被系统拷贝。
    unsafe {
        let _: () = msg_send![manager, captureImageInRect: rect, completionHandler: &*handler];
    }
    rx.recv_timeout(Duration::from_secs(3)).ok().flatten()
}

/// 按 CGImage 位图字节序与 Alpha 布局将 32 位像素统一转换为不透明 RGBA8888。
unsafe fn cgimage_to_rgba(image: *const c_void) -> Option<(u32, u32, Vec<u8>)> {
    unsafe {
        let w = CGImageGetWidth(image);
        let h = CGImageGetHeight(image);
        let bpr = CGImageGetBytesPerRow(image);
        if w == 0 || h == 0 || CGImageGetBitsPerPixel(image) != 32 || bpr < w * 4 {
            return None;
        }
        let info = CGImageGetBitmapInfo(image);
        let alpha_info = info & 0x1f;
        let byte_order = info & 0x7000;
        let alpha_first = matches!(alpha_info, 2 | 4 | 6);
        let alpha_last = matches!(alpha_info, 1 | 3 | 5);
        let (ri, gi, bi) = match byte_order {
            0x2000 if alpha_first => (2, 1, 0),
            0x2000 if alpha_last => (3, 2, 1),
            0 | 0x4000 if alpha_first => (1, 2, 3),
            0 | 0x4000 if alpha_last => (0, 1, 2),
            _ => return None,
        };

        let provider = CGImageGetDataProvider(image);
        if provider.is_null() {
            return None;
        }
        let data = CGDataProviderCopyData(provider);
        if data.is_null() {
            return None;
        }
        let len = CFDataGetLength(data).max(0) as usize;
        let ptr = CFDataGetBytePtr(data);
        if ptr.is_null() || len < bpr * (h - 1) + w * 4 {
            CFRelease(data);
            return None;
        }
        let src = std::slice::from_raw_parts(ptr, len);
        let mut out = vec![0u8; w * h * 4];
        for (y, dst_row) in out.chunks_exact_mut(w * 4).enumerate() {
            let src_row = &src[y * bpr..y * bpr + w * 4];
            for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                d[0] = s[ri];
                d[1] = s[gi];
                d[2] = s[bi];
                d[3] = 255;
            }
        }
        CFRelease(data);
        Some((w as u32, h as u32, out))
    }
}

/// 兜底路径：调用系统 `screencapture` 抓取指定逻辑区域并解码（无录屏权限时由系统接管授权提示）。
fn capture_region_via_screencapture(
    mon_lx: i32,
    mon_ly: i32,
    mon_lw: i32,
    mon_lh: i32,
) -> PlatformResult<(u32, u32, Vec<u8>)> {
    let region_arg = format!("{mon_lx},{mon_ly},{mon_lw},{mon_lh}");
    let tmp = TempFileGuard::new("nookim_capture", "png");
    let output = Command::new("screencapture")
        .args(["-x", "-R", &region_arg, "-t", "png"])
        .arg(tmp.path())
        .output()
        .map_err(|e| PlatformError::System(format!("调用 screencapture 失败: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(PlatformError::System(format!(
            "screencapture 执行失败 ({}): {}",
            output.status,
            stderr.trim()
        )));
    }
    let png_bytes = fs::read(tmp.path())
        .map_err(|e| PlatformError::System(format!("读取临时截屏 PNG 失败: {e}")))?;
    let decoded = crate::capture::decode_png_to_cropped(&png_bytes)?;
    Ok((decoded.width, decoded.height, decoded.rgba))
}

fn current_cursor_quartz_logical(primary_logical_h: f64) -> (f64, f64) {
    use objc2::{class, msg_send};
    use objc2_foundation::NSPoint;

    let _pool = AutoreleasePool::new();
    // SAFETY: NSEvent.mouseLocation 为只读查询，返回 AppKit 主屏左下原点全局逻辑坐标。
    let mouse: NSPoint = unsafe { msg_send![class!(NSEvent), mouseLocation] };
    (mouse.x, primary_logical_h - mouse.y)
}

fn snapshot_visible_windows_macos(
    mon_lx: i32,
    mon_ly: i32,
    mon_lw: i32,
    mon_lh: i32,
    scale: f32,
    phys_w: u32,
    phys_h: u32,
) -> Vec<DetectedWindow> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use objc2_foundation::NSString;

    // kCGWindowListOptionOnScreenOnly (1) | kCGWindowListExcludeDesktopElements (16) = 17
    const OPTIONS: u32 = 1 | 16;
    let _pool = AutoreleasePool::new();
    let self_pid = std::process::id() as i32;
    let mut detected = Vec::new();

    // SAFETY: CGWindowListCopyWindowInfo 返回 CFArrayRef（与 NSArray 免费桥接），末尾成对 CFRelease。
    unsafe {
        let list_ref = CGWindowListCopyWindowInfo(OPTIONS, 0);
        if list_ref.is_null() {
            return detected;
        }
        let arr = list_ref as *const AnyObject;
        let count: usize = msg_send![arr, count];
        let k_layer = NSString::from_str("kCGWindowLayer");
        let k_alpha = NSString::from_str("kCGWindowAlpha");
        let k_onscreen = NSString::from_str("kCGWindowIsOnscreen");
        let k_owner = NSString::from_str("kCGWindowOwnerName");
        let k_pid = NSString::from_str("kCGWindowOwnerPID");
        let k_bounds = NSString::from_str("kCGWindowBounds");
        let k_x = NSString::from_str("X");
        let k_y = NSString::from_str("Y");
        let k_w = NSString::from_str("Width");
        let k_h = NSString::from_str("Height");

        let mon_x0 = mon_lx as f64;
        let mon_y0 = mon_ly as f64;
        let mon_x1 = (mon_lx + mon_lw) as f64;
        let mon_y1 = (mon_ly + mon_lh) as f64;

        for idx in 0..count {
            let dict: *const AnyObject = msg_send![arr, objectAtIndex: idx];
            if dict.is_null() {
                continue;
            }
            let layer_obj: *const AnyObject = msg_send![dict, objectForKey: &*k_layer];
            if layer_obj.is_null() {
                continue;
            }
            let layer: i64 = msg_send![layer_obj, integerValue];
            // 仅保留正常应用窗口层（layer == 0），排除系统状态栏（24）与程序坞透明全屏层（20）
            if layer != 0 {
                continue;
            }

            let alpha_obj: *const AnyObject = msg_send![dict, objectForKey: &*k_alpha];
            if !alpha_obj.is_null() {
                let alpha: f64 = msg_send![alpha_obj, doubleValue];
                if alpha <= 0.05 {
                    continue;
                }
            }

            let onscreen_obj: *const AnyObject = msg_send![dict, objectForKey: &*k_onscreen];
            if !onscreen_obj.is_null() {
                let onscreen: objc2::runtime::Bool = msg_send![onscreen_obj, boolValue];
                if onscreen == objc2::runtime::Bool::NO {
                    continue;
                }
            }

            let pid_obj: *const AnyObject = msg_send![dict, objectForKey: &*k_pid];
            if !pid_obj.is_null() {
                let pid: i32 = msg_send![pid_obj, intValue];
                if pid == self_pid {
                    continue;
                }
            }

            let owner_obj: *const NSString = msg_send![dict, objectForKey: &*k_owner];
            if !owner_obj.is_null() {
                let owner = (*owner_obj).to_string();
                if matches!(
                    owner.as_str(),
                    "Dock"
                        | "Wallpaper"
                        | "Window Server"
                        | "WindowManager"
                        | "SystemUIServer"
                        | "Control Center"
                        | "Notification Center"
                ) {
                    continue;
                }
            }

            let b_dict: *const AnyObject = msg_send![dict, objectForKey: &*k_bounds];
            if b_dict.is_null() {
                continue;
            }
            let x_obj: *const AnyObject = msg_send![b_dict, objectForKey: &*k_x];
            let y_obj: *const AnyObject = msg_send![b_dict, objectForKey: &*k_y];
            let w_obj: *const AnyObject = msg_send![b_dict, objectForKey: &*k_w];
            let h_obj: *const AnyObject = msg_send![b_dict, objectForKey: &*k_h];
            if x_obj.is_null() || y_obj.is_null() || w_obj.is_null() || h_obj.is_null() {
                continue;
            }

            let wx: f64 = msg_send![x_obj, doubleValue];
            let wy: f64 = msg_send![y_obj, doubleValue];
            let ww: f64 = msg_send![w_obj, doubleValue];
            let wh: f64 = msg_send![h_obj, doubleValue];

            // 与当前目标显示器求交集
            let ix0 = wx.max(mon_x0);
            let iy0 = wy.max(mon_y0);
            let ix1 = (wx + ww).min(mon_x1);
            let iy1 = (wy + wh).min(mon_y1);
            if ix1 - ix0 < 36.0 || iy1 - iy0 < 36.0 {
                continue;
            }

            let rx = ((ix0 - mon_x0) * scale as f64).round().max(0.0) as i32;
            let ry = ((iy0 - mon_y0) * scale as f64).round().max(0.0) as i32;
            let rw = ((ix1 - ix0) * scale as f64)
                .round()
                .clamp(1.0, (phys_w as i32 - rx).max(1) as f64) as u32;
            let rh = ((iy1 - iy0) * scale as f64)
                .round()
                .clamp(1.0, (phys_h as i32 - ry).max(1) as f64) as u32;

            // 过滤覆盖整块物理屏幕的透明桌面背景层（最大化应用窗口受顶部菜单栏限制，高度 < 99.5% 仍正常保留）
            if rw >= ((phys_w as f64) * 0.995) as u32 && rh >= ((phys_h as f64) * 0.995) as u32 {
                continue;
            }

            detected.push(DetectedWindow {
                rect: DetectedRect {
                    x: rx,
                    y: ry,
                    width: rw,
                    height: rh,
                },
                children: Vec::new(),
            });
        }

        CFRelease(list_ref);
    }

    detected
}

/// 直接将 PNG 字节写入 macOS 系统剪贴板（毫秒级零子进程）。
pub fn copy_png_bytes_to_clipboard_macos(png_bytes: &[u8]) -> PlatformResult<()> {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    let _pool = AutoreleasePool::new();
    let png_type = NSString::from_str("public.png");

    // SAFETY: NSPasteboard 与 NSData 调用在 AutoreleasePool 内执行，dataWithBytes:length: 传入合法只读指针与长度。
    unsafe {
        let pb: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
        if pb.is_null() {
            return Err(PlatformError::System("获取 NSPasteboard 失败".into()));
        }
        let data: *mut AnyObject = msg_send![
            class!(NSData),
            dataWithBytes: png_bytes.as_ptr().cast::<c_void>(),
            length: png_bytes.len()
        ];
        if data.is_null() {
            return Err(PlatformError::System("构建剪贴板 NSData 失败".into()));
        }
        let _: isize = msg_send![pb, clearContents];
        let ok: objc2::runtime::Bool = msg_send![pb, setData: data, forType: &*png_type];
        if ok == objc2::runtime::Bool::YES {
            Ok(())
        } else {
            Err(PlatformError::System("写入 NSPasteboard public.png 失败".into()))
        }
    }
}

/// 将 RGBA8888 图像编码为 PNG 并直接写入 macOS 系统剪贴板。
pub fn copy_image_to_clipboard_macos(width: u32, height: u32, rgba: &[u8]) -> PlatformResult<()> {
    let png_bytes = encode_rgba_to_png(width, height, rgba)?;
    copy_png_bytes_to_clipboard_macos(&png_bytes)
}

/// 无子进程读取 macOS 系统剪贴板中的 PNG 或 TIFF 图片并统一标准化为 PNG 字节流（上限 24 MB）。
pub fn read_clipboard_image_macos() -> PlatformResult<Option<crate::ClipboardImageData>> {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    const MAX_CLIP_IMAGE_BYTES: usize = 24 * 1024 * 1024;
    let _pool = AutoreleasePool::new();
    let png_type = NSString::from_str("public.png");
    let tiff_type = NSString::from_str("public.tiff");

    // SAFETY: 仅只读查询 NSPasteboard 数据，-[NSData bytes] 使用 *const c_void 类型编码接收再转换。
    unsafe {
        let pb: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
        if pb.is_null() || pasteboard_has_privacy_marker(pb) {
            return Ok(None);
        }

        let png_data: *mut AnyObject = msg_send![pb, dataForType: &*png_type];
        if !png_data.is_null() {
            let len: usize = msg_send![png_data, length];
            if len > 0 && len <= MAX_CLIP_IMAGE_BYTES {
                let ptr: *const c_void = msg_send![png_data, bytes];
                if !ptr.is_null() {
                    let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), len).to_vec();
                    if let Some((width, height)) = crate::capture::read_png_dimensions(&bytes) {
                        return Ok(Some(crate::ClipboardImageData {
                            width,
                            height,
                            png_bytes: bytes,
                        }));
                    }
                }
            }
        }

        let tiff_data: *mut AnyObject = msg_send![pb, dataForType: &*tiff_type];
        if !tiff_data.is_null() {
            let len: usize = msg_send![tiff_data, length];
            if len > 0 && len <= MAX_CLIP_IMAGE_BYTES {
                let rep: *mut AnyObject =
                    msg_send![class!(NSBitmapImageRep), imageRepWithData: tiff_data];
                if !rep.is_null() {
                    let props: *mut AnyObject = msg_send![class!(NSDictionary), dictionary];
                    // NSBitmapImageFileTypePNG = 4
                    let converted: *mut AnyObject =
                        msg_send![rep, representationUsingType: 4usize, properties: props];
                    if !converted.is_null() {
                        let c_len: usize = msg_send![converted, length];
                        if c_len > 0 && c_len <= MAX_CLIP_IMAGE_BYTES {
                            let c_ptr: *const c_void = msg_send![converted, bytes];
                            if !c_ptr.is_null() {
                                let bytes =
                                    std::slice::from_raw_parts(c_ptr.cast::<u8>(), c_len).to_vec();
                                if let Some((width, height)) =
                                    crate::capture::read_png_dimensions(&bytes)
                                {
                                    return Ok(Some(crate::ClipboardImageData {
                                        width,
                                        height,
                                        png_bytes: bytes,
                                    }));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(None)
}

/// 将指定 PNG 文件写入 macOS 系统剪贴板；若已获辅助功能授权则自动触发 ⌘V 回贴。
pub fn auto_paste_png_file_macos(path: &Path) -> PlatformResult<AutoPasteOutcome> {
    let png_bytes = fs::read(path)
        .map_err(|e| PlatformError::System(format!("读取剪贴板图片文件失败: {e}")))?;
    copy_png_bytes_to_clipboard_macos(&png_bytes)?;

    // SAFETY: AXIsProcessTrusted 为只读权限查询，不会弹出授权框。
    let ax_trusted = unsafe { AXIsProcessTrusted() };
    if !ax_trusted {
        return Ok(AutoPasteOutcome::FallbackCopied(
            "已复制图片到剪贴板（未授予辅助功能权限，可按 ⌘V 粘贴）".into(),
        ));
    }

    thread::sleep(Duration::from_millis(35));
    if post_command_v_keystroke() {
        Ok(AutoPasteOutcome::Pasted)
    } else {
        Ok(AutoPasteOutcome::FallbackCopied(
            "已复制图片到剪贴板（自动按键发送失败，可按 ⌘V 粘贴）".into(),
        ))
    }
}

/// 进程内直接写入系统剪贴板纯文本（`NSPasteboard`，替代 `pbcopy` 子进程）。
fn pasteboard_write_string(text: &str) -> PlatformResult<()> {
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    let _pool = AutoreleasePool::new();
    let ns_text = NSString::from_str(text);
    let string_type = NSString::from_str("public.utf8-plain-text");
    // SAFETY: 在 AutoreleasePool 内调用 NSPasteboard 标准写入接口。
    unsafe {
        let pb: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
        if pb.is_null() {
            return Err(PlatformError::System("获取 NSPasteboard 失败".into()));
        }
        let _: isize = msg_send![pb, clearContents];
        let ok: Bool = msg_send![pb, setString: &*ns_text, forType: &*string_type];
        if ok == Bool::YES {
            Ok(())
        } else {
            Err(PlatformError::System("写入 NSPasteboard 文本失败".into()))
        }
    }
}

/// 进程内直接读取系统剪贴板纯文本（`NSPasteboard`，替代 `pbpaste` 子进程）；
/// 密码管理器等标记为隐藏/临时的内容直接返回 None，不进入历史。
fn pasteboard_read_string() -> Option<String> {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    let _pool = AutoreleasePool::new();
    let string_type = NSString::from_str("public.utf8-plain-text");
    // SAFETY: 只读查询，返回的 NSString 为 autorelease 对象，在 pool 内立即转为 Rust String。
    unsafe {
        let pb: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
        if pb.is_null() || pasteboard_has_privacy_marker(pb) {
            return None;
        }
        let s: *mut NSString = msg_send![pb, stringForType: &*string_type];
        if s.is_null() {
            None
        } else {
            Some((*s).to_string())
        }
    }
}

/// 按 nspasteboard.org 约定识别密码管理器写入的隐藏/临时/自动生成标记（1Password、Bitwarden、钥匙串等）。
unsafe fn pasteboard_has_privacy_marker(pb: *mut objc2::runtime::AnyObject) -> bool {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use objc2_foundation::NSString;

    const PRIVACY_TYPES: &[&str] = &[
        "org.nspasteboard.ConcealedType",
        "org.nspasteboard.TransientType",
        "org.nspasteboard.AutoGeneratedType",
        "com.agilebits.onepassword",
        "de.petermaurer.TransientPasteboardType",
    ];
    unsafe {
        let types: *mut AnyObject = msg_send![pb, types];
        if types.is_null() {
            return false;
        }
        let count: usize = msg_send![types, count];
        for idx in 0..count {
            let t: *mut NSString = msg_send![types, objectAtIndex: idx];
            if !t.is_null() && PRIVACY_TYPES.contains(&(*t).to_string().as_str()) {
                return true;
            }
        }
        false
    }
}

/// 通过 Quartz Event Services 发送 ⌘V（替代 osascript + System Events），并打上桌角自注入标记。
fn post_command_v_keystroke() -> bool {
    const KVK_ANSI_V: u16 = 9;
    const HID_SYSTEM_STATE: i32 = 1;
    const HID_EVENT_TAP: u32 = 0;
    const FLAG_MASK_COMMAND: u64 = 0x0010_0000;
    const FIELD_SOURCE_USER_DATA: u32 = 42;

    // SAFETY: CGEventSource 与 CGEvent 均为本地创建的 CF 对象，发送后成对 CFRelease。
    unsafe {
        let source = CGEventSourceCreate(HID_SYSTEM_STATE);
        let down = CGEventCreateKeyboardEvent(source, KVK_ANSI_V, true);
        let up = CGEventCreateKeyboardEvent(source, KVK_ANSI_V, false);
        let ok = !down.is_null() && !up.is_null();
        if ok {
            for ev in [down, up] {
                CGEventSetFlags(ev, FLAG_MASK_COMMAND);
                CGEventSetIntegerValueField(
                    ev,
                    FIELD_SOURCE_USER_DATA,
                    crate::NOOKIM_INJECT_EXTRA_INFO as i64,
                );
                CGEventPost(HID_EVENT_TAP, ev);
            }
        }
        for obj in [down, up, source] {
            if !obj.is_null() {
                CFRelease(obj);
            }
        }
        ok
    }
}

/// 计算 macOS AppKit 左下角原点坐标系下的 `top-mid` 窗口左下角坐标 `(origin_x, origin_y)`：
/// - 水平居中于当前屏幕可用工作区 `visibleFrame`；
/// - 窗口顶边位于 `visibleFrame` 顶部往下 `18%`（至少 `48pt`），与 Spotlight / Raycast 及 Windows 端一致。
pub(crate) fn compute_top_mid_origin_macos(
    visible_x: f64,
    visible_y: f64,
    visible_w: f64,
    visible_h: f64,
    win_w: f64,
    win_h: f64,
) -> (f64, f64) {
    let origin_x = (visible_x + (visible_w - win_w) * 0.5).round();
    let top_offset = (visible_h * 0.18).max(48.0).round();
    let target_top_y = visible_y + visible_h - top_offset;
    let origin_y = (target_top_y - win_h).max(visible_y).round();
    (origin_x, origin_y)
}

/// 在 AppKit 左下角原点坐标系下保持窗口顶边 `maxY` 不变，计算新高度对应的 `origin_y`（向下展开/收拢）。
pub(crate) fn compute_top_anchored_origin_y_macos(
    old_origin_y: f64,
    old_height: f64,
    new_height: f64,
) -> f64 {
    let top_y = old_origin_y + old_height;
    (top_y - new_height).round()
}

struct MainQueueWindowJob {
    raw_ns_view: isize,
    op: MainQueueWindowOp,
}

enum MainQueueWindowOp {
    Configure,
    EdgeDrawer {
        edge: crate::DesktopEdge,
        width: f64,
        height: f64,
        visible: bool,
    },
    ShowAndFocus { recenter: bool },
    ResizeTopAnchored { width: f64, height: f64 },
    PositionExactPhysical {
        phys_x: i32,
        phys_y: i32,
        phys_w: i32,
        phys_h: i32,
        activate: bool,
    },
    SetOpacity { alpha: f64 },
    Nudge { dx: f64, dy_down: f64 },
    Hide { restore_pid: Option<i32> },
}

fn schedule_on_main_window(raw_ns_view: isize, op: MainQueueWindowOp) {
    use dispatch2::DispatchQueue;
    use objc2::msg_send;
    use objc2::runtime::AnyObject;

    if raw_ns_view == 0 {
        return;
    }
    let view_ptr = raw_ns_view as *mut AnyObject;
    let job = Box::new(MainQueueWindowJob { raw_ns_view, op });
    // SAFETY: view_ptr 来自 GPUI Window 的 RawWindowHandle::AppKit(ns_view)，入队前 retain 防止异步执行前悬垂；
    // Box::into_raw 构造的上下文指针在 run_main_window_job 中唯一消费并配对释放。
    unsafe {
        let _: *mut AnyObject = msg_send![view_ptr, retain];
        DispatchQueue::main().exec_async_f(Box::into_raw(job).cast::<c_void>(), run_main_window_job);
    }
}

extern "C" fn run_main_window_job(ctx: *mut c_void) {
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send, sel};
    use objc2_foundation::{NSPoint, NSRect, NSSize};

    let _pool = AutoreleasePool::new();
    // SAFETY: ctx 由 schedule_on_main_window 中 Box::into_raw 构造，仅在此回调消费一次。
    let job = unsafe { Box::from_raw(ctx.cast::<MainQueueWindowJob>()) };
    let view_ptr = job.raw_ns_view as *mut AnyObject;
    if view_ptr.is_null() {
        return;
    }

    // SAFETY: 主线程执行 AppKit 窗口操作，最后成对 release view_ptr。
    unsafe {
        let ns_window: *mut AnyObject = msg_send![view_ptr, window];
        if !ns_window.is_null() {
            match job.op {
                MainQueueWindowOp::Configure => {
                    let _: () = msg_send![ns_window, setAnimationBehavior: 2isize];
                    let responds_hides: Bool =
                        msg_send![ns_window, respondsToSelector: sel!(setHidesOnDeactivate:)];
                    if responds_hides == Bool::YES {
                        let _: () = msg_send![ns_window, setHidesOnDeactivate: Bool::NO];
                    }
                    let _: () = msg_send![ns_window, setOpaque: Bool::YES];
                    let bg: *mut AnyObject = msg_send![
                        class!(NSColor),
                        colorWithSRGBRed: 0.129f64,
                        green: 0.145f64,
                        blue: 0.169f64,
                        alpha: 1.0f64
                    ];
                    let _: () = msg_send![ns_window, setBackgroundColor: bg];
                    let _: () = msg_send![ns_window, setAlphaValue: 1.0f64];
                    let _: () = msg_send![ns_window, setHasShadow: Bool::YES];
                    let _: () = msg_send![ns_window, invalidateShadow];
                }
                MainQueueWindowOp::EdgeDrawer {
                    edge,
                    width,
                    height,
                    visible,
                } => {
                    if !visible {
                        let _: () =
                            msg_send![ns_window, orderOut: std::ptr::null_mut::<AnyObject>()];
                    } else {
                        let screens: *mut AnyObject = msg_send![class!(NSScreen), screens];
                        let primary_screen: *mut AnyObject = if !screens.is_null() {
                            let count: usize = msg_send![screens, count];
                            if count > 0 {
                                msg_send![screens, objectAtIndex: 0usize]
                            } else {
                                msg_send![class!(NSScreen), mainScreen]
                            }
                        } else {
                            msg_send![class!(NSScreen), mainScreen]
                        };
                        let vis: NSRect = if primary_screen.is_null() {
                            msg_send![ns_window, frame]
                        } else {
                            msg_send![primary_screen, visibleFrame]
                        };
                        let w = width.round().max(4.0);
                        let h = height.round().max(32.0).min((vis.size.height - 16.0).max(64.0));
                        let (ox, oy) = crate::compute_edge_drawer_origin(
                            vis.origin.x,
                            vis.origin.y,
                            vis.size.width,
                            vis.size.height,
                            w,
                            h,
                            edge,
                        );
                        // NonactivatingPanel (1 << 7) + Borderless：点击把手或拖入文件时不抢占当前应用焦点
                        let _: () = msg_send![ns_window, setStyleMask: 128usize];
                        let _: () = msg_send![ns_window, setAnimationBehavior: 2isize];
                        let _: () = msg_send![ns_window, setLevel: 5isize];
                        // CanJoinAllSpaces (1) | Stationary (16) | FullScreenAuxiliary (256)
                        let _: () = msg_send![ns_window, setCollectionBehavior: (1usize | 16usize | 256usize)];
                        let responds_hides: Bool =
                            msg_send![ns_window, respondsToSelector: sel!(setHidesOnDeactivate:)];
                        if responds_hides == Bool::YES {
                            let _: () = msg_send![ns_window, setHidesOnDeactivate: Bool::NO];
                        }
                        let responds_key: Bool = msg_send![
                            ns_window,
                            respondsToSelector: sel!(setBecomesKeyOnlyIfNeeded:)
                        ];
                        if responds_key == Bool::YES {
                            let _: () = msg_send![ns_window, setBecomesKeyOnlyIfNeeded: Bool::YES];
                        }
                        let _: () = msg_send![ns_window, setMovable: Bool::NO];
                        let _: () = msg_send![ns_window, setOpaque: Bool::NO];
                        let clear: *mut AnyObject = msg_send![class!(NSColor), clearColor];
                        let _: () = msg_send![ns_window, setBackgroundColor: clear];
                        let has_shadow = if w <= 10.0 { Bool::NO } else { Bool::YES };
                        let _: () = msg_send![ns_window, setHasShadow: has_shadow];
                        let _: () = msg_send![ns_window, setAlphaValue: 1.0f64];

                        let frame = NSRect::new(NSPoint::new(ox, oy), NSSize::new(w, h));
                        let _: () = msg_send![ns_window, setFrame: frame, display: Bool::NO];
                        let view_bounds = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h));
                        let _: () = msg_send![view_ptr, setFrame: view_bounds];
                        let _: () =
                            msg_send![ns_window, orderFront: std::ptr::null_mut::<AnyObject>()];
                        force_gpui_layer_redraw(view_ptr);
                        let _: () = msg_send![ns_window, invalidateShadow];
                    }
                }
                MainQueueWindowOp::ShowAndFocus { recenter } => {
                    let _ = snapshot_frontmost_macos();
                    if recenter {
                        let mouse: NSPoint = msg_send![class!(NSEvent), mouseLocation];
                        let target_screen = find_screen_at_point(mouse);
                        if !target_screen.is_null() {
                            let vf: NSRect = msg_send![target_screen, visibleFrame];
                            let cur_frame: NSRect = msg_send![ns_window, frame];
                            let win_w = cur_frame.size.width.max(400.0);
                            let win_h = cur_frame.size.height.max(40.0);
                            let (ox, oy) = compute_top_mid_origin_macos(
                                vf.origin.x,
                                vf.origin.y,
                                vf.size.width,
                                vf.size.height,
                                win_w,
                                win_h,
                            );
                            let next_frame =
                                NSRect::new(NSPoint::new(ox, oy), NSSize::new(win_w, win_h));
                            let _: () =
                                msg_send![ns_window, setFrame: next_frame, display: Bool::YES];
                        }
                    }
                    let _: () = msg_send![ns_window, setAnimationBehavior: 2isize];
                    let responds_hides: Bool =
                        msg_send![ns_window, respondsToSelector: sel!(setHidesOnDeactivate:)];
                    if responds_hides == Bool::YES {
                        let _: () = msg_send![ns_window, setHidesOnDeactivate: Bool::NO];
                    }
                    let _: () = msg_send![ns_window, setOpaque: Bool::YES];
                    activate_current_app();
                    let _: () = msg_send![ns_window, setAlphaValue: 1.0f64];
                    let _: () =
                        msg_send![ns_window, makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()];
                    force_gpui_layer_redraw(view_ptr);
                    let _: () = msg_send![ns_window, invalidateShadow];
                }
                MainQueueWindowOp::ResizeTopAnchored { width, height } => {
                    let cur_frame: NSRect = msg_send![ns_window, frame];
                    let next_w = width.round().max(100.0);
                    let next_h = height.round().max(32.0);
                    if (cur_frame.size.width - next_w).abs() > 0.5
                        || (cur_frame.size.height - next_h).abs() > 0.5
                    {
                        let next_y = compute_top_anchored_origin_y_macos(
                            cur_frame.origin.y,
                            cur_frame.size.height,
                            next_h,
                        );
                        let next_frame = NSRect::new(
                            NSPoint::new(cur_frame.origin.x, next_y),
                            NSSize::new(next_w, next_h),
                        );
                        // 先同步更新窗口与 GPUIView drawableSize，再立即强制 CAMetalLayer 按新尺寸同步重绘一帧，
                        // 彻底杜绝 draw_after_input 旧高纹理被 kCAGravityResize 纵向挤压到顶部。
                        let _: () = msg_send![ns_window, setFrame: next_frame, display: Bool::NO];
                        force_gpui_layer_redraw(view_ptr);
                        let _: () = msg_send![ns_window, invalidateShadow];
                    }
                }
                MainQueueWindowOp::PositionExactPhysical {
                    phys_x,
                    phys_y,
                    phys_w,
                    phys_h,
                    activate,
                } => {
                    let monitors = list_monitors_cg();
                    let primary_logical_h = monitors
                        .iter()
                        .find(|m| m.is_primary)
                        .map(|m| m.work_height as f64)
                        .unwrap_or(1080.0);
                    // 根据目标物理中心点匹配所属显示器缩放比例
                    let center_px_x = phys_x as f64 + phys_w as f64 * 0.5;
                    let center_px_y = phys_y as f64 + phys_h as f64 * 0.5;
                    let matched_mon = monitors
                        .iter()
                        .find(|m| {
                            let s = m.scale_factor.max(1.0) as f64;
                            let mx0 = m.work_x as f64 * s;
                            let my0 = m.work_y as f64 * s;
                            let mx1 = mx0 + m.work_width as f64 * s;
                            let my1 = my0 + m.work_height as f64 * s;
                            center_px_x >= mx0
                                && center_px_x < mx1
                                && center_px_y >= my0
                                && center_px_y < my1
                        })
                        .or_else(|| monitors.iter().find(|m| m.is_primary))
                        .or_else(|| monitors.first());

                    let (scale, mon_lw, mon_lh) = match matched_mon {
                        Some(m) => (
                            m.scale_factor.max(1.0) as f64,
                            m.work_width as f64,
                            m.work_height as f64,
                        ),
                        None => (2.0, 1920.0, 1080.0),
                    };

                    let (ax, ay, lw, lh) = quartz_physical_to_appkit_rect(
                        phys_x,
                        phys_y,
                        phys_w,
                        phys_h,
                        scale,
                        primary_logical_h,
                    );
                    let is_fullscreen_overlay =
                        lw >= (mon_lw - 2.0).max(320.0) && lh >= (mon_lh - 2.0).max(240.0);

                    if is_fullscreen_overlay {
                        // 禁用系统弹窗动画、剥离 Titled 窗口边框为纯 Borderless (0)，并提升至 NSScreenSaverWindowLevel (1000)，
                        // 防止 AppKit constrainFrameRect 将窗口限制在顶部菜单栏下方导致截屏画面整体下移偏移。
                        let _: () = msg_send![ns_window, setAnimationBehavior: 2isize];
                        let _: () = msg_send![ns_window, setStyleMask: 0usize];
                        let _: () = msg_send![ns_window, setLevel: 1000isize];
                        let _: () = msg_send![ns_window, setMovable: Bool::NO];
                        let _: () = msg_send![ns_window, setHasShadow: Bool::NO];
                    } else {
                        // 桌面置顶钉图窗口：纯 Borderless 无边框消除 macOS 系统圆角蒙版，0px 锐利直角方便像素比对
                        let _: () = msg_send![ns_window, setAnimationBehavior: 2isize];
                        let _: () = msg_send![ns_window, setStyleMask: 0usize];
                        let _: () = msg_send![ns_window, setLevel: 5isize];
                        let _: () = msg_send![ns_window, setMovable: Bool::YES];
                        let _: () = msg_send![ns_window, setHasShadow: Bool::YES];
                    }
                    let _: () = msg_send![ns_window, setAlphaValue: 1.0f64];
                    let target_frame = NSRect::new(NSPoint::new(ax, ay), NSSize::new(lw, lh));
                    let _: () = msg_send![ns_window, setFrame: target_frame, display: Bool::NO];
                    let view_bounds = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(lw, lh));
                    let _: () = msg_send![view_ptr, setFrame: view_bounds];
                    force_gpui_layer_redraw(view_ptr);
                    if !is_fullscreen_overlay {
                        let _: () = msg_send![ns_window, invalidateShadow];
                    }
                    if activate {
                        activate_current_app();
                        let _: () = msg_send![
                            ns_window,
                            makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()
                        ];
                        let _: Bool = msg_send![ns_window, makeFirstResponder: view_ptr];
                    }
                }
                MainQueueWindowOp::SetOpacity { alpha } => {
                    let clamped = alpha.clamp(0.25, 1.0);
                    let _: () = msg_send![ns_window, setAlphaValue: clamped];
                }
                MainQueueWindowOp::Nudge { dx, dy_down } => {
                    let cur_frame: NSRect = msg_send![ns_window, frame];
                    let next_origin =
                        NSPoint::new((cur_frame.origin.x + dx).round(), (cur_frame.origin.y - dy_down).round());
                    let _: () = msg_send![ns_window, setFrameOrigin: next_origin];
                }
                MainQueueWindowOp::Hide { restore_pid } => {
                    let _: () =
                        msg_send![ns_window, orderOut: std::ptr::null_mut::<AnyObject>()];
                    if let Some(pid) = restore_pid
                        && pid > 0
                    {
                        let running_app: *mut AnyObject = msg_send![
                            class!(NSRunningApplication),
                            runningApplicationWithProcessIdentifier: pid
                        ];
                        if !running_app.is_null() {
                            reactivate_running_app(running_app);
                        }
                    }
                }
            }
        }
        let _: () = msg_send![view_ptr, release];
    }
}

/// 计算钉图外置操作栏在 AppKit（左下原点）坐标系下的左下角位置：
/// 优先「下方外侧右对齐 → 上方外侧 → 右侧外侧 → 左侧外侧」，四面均无空间时才退入钉图内右下角。
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_pin_toolbar_origin(
    pin_x: f64,
    pin_y: f64,
    pin_w: f64,
    pin_h: f64,
    vis_x: f64,
    vis_y: f64,
    vis_w: f64,
    vis_h: f64,
    bar_w: f64,
    bar_h: f64,
) -> (f64, f64, bool) {
    let (tx, ty, inside) = crate::capture::compute_pin_toolbar_origin_top_down(
        pin_x,
        -(pin_y + pin_h),
        pin_w,
        pin_h,
        vis_x,
        -(vis_y + vis_h),
        vis_w,
        vis_h,
        bar_w,
        bar_h,
        6.0,
        4.0,
    );
    (tx, -(ty + bar_h), inside)
}

struct PinToolbarJob {
    parent_view: isize,
    child_view: isize,
    attach_size: Option<(f64, f64)>,
}

fn schedule_pin_toolbar_job(parent_view: isize, child_view: isize, attach_size: Option<(f64, f64)>) {
    use dispatch2::DispatchQueue;
    use objc2::msg_send;
    use objc2::runtime::AnyObject;

    if parent_view == 0 || child_view == 0 {
        return;
    }
    let job = Box::new(PinToolbarJob {
        parent_view,
        child_view,
        attach_size,
    });
    // SAFETY: 两个 NSView 均来自 GPUI RawWindowHandle，入队前 retain，在 run_pin_toolbar_job 中成对 release。
    unsafe {
        let _: *mut AnyObject = msg_send![parent_view as *mut AnyObject, retain];
        let _: *mut AnyObject = msg_send![child_view as *mut AnyObject, retain];
        DispatchQueue::main().exec_async_f(Box::into_raw(job).cast::<c_void>(), run_pin_toolbar_job);
    }
}

extern "C" fn run_pin_toolbar_job(ctx: *mut c_void) {
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send, sel};
    use objc2_foundation::{NSPoint, NSRect, NSSize};

    let _pool = AutoreleasePool::new();
    // SAFETY: ctx 由 schedule_pin_toolbar_job 中 Box::into_raw 构造，仅在此消费一次。
    let job = unsafe { Box::from_raw(ctx.cast::<PinToolbarJob>()) };
    let parent_view = job.parent_view as *mut AnyObject;
    let child_view = job.child_view as *mut AnyObject;

    // SAFETY: 主线程执行 AppKit 窗口操作，结束时成对 release 两个视图。
    unsafe {
        let parent_window: *mut AnyObject = msg_send![parent_view, window];
        let child_window: *mut AnyObject = msg_send![child_view, window];
        if !parent_window.is_null() && !child_window.is_null() {
            match job.attach_size {
                Some((bar_w, bar_h)) => {
                    let pin_frame: NSRect = msg_send![parent_window, frame];
                    let mut screen: *mut AnyObject = msg_send![parent_window, screen];
                    if screen.is_null() {
                        screen = msg_send![class!(NSScreen), mainScreen];
                    }
                    let vis: NSRect = if screen.is_null() {
                        pin_frame
                    } else {
                        msg_send![screen, visibleFrame]
                    };
                    let (ox, oy, _inside) = compute_pin_toolbar_origin(
                        pin_frame.origin.x,
                        pin_frame.origin.y,
                        pin_frame.size.width,
                        pin_frame.size.height,
                        vis.origin.x,
                        vis.origin.y,
                        vis.size.width,
                        vis.size.height,
                        bar_w,
                        bar_h,
                    );

                    // 纯无边框 + NonactivatingPanel(1 << 7)：点击按钮不抢走钉图键盘焦点
                    let _: () = msg_send![child_window, setStyleMask: 128usize];
                    let _: () = msg_send![child_window, setAnimationBehavior: 2isize];
                    let _: () = msg_send![child_window, setLevel: 5isize];
                    let _: () = msg_send![child_window, setHasShadow: Bool::YES];
                    let _: () = msg_send![child_window, setOpaque: Bool::NO];
                    let clear: *mut AnyObject = msg_send![class!(NSColor), clearColor];
                    let _: () = msg_send![child_window, setBackgroundColor: clear];
                    let responds: Bool =
                        msg_send![child_window, respondsToSelector: sel!(setBecomesKeyOnlyIfNeeded:)];
                    if responds == Bool::YES {
                        let _: () = msg_send![child_window, setBecomesKeyOnlyIfNeeded: Bool::YES];
                    }
                    let layer: *mut AnyObject = msg_send![child_view, layer];
                    if !layer.is_null() {
                        let _: () = msg_send![layer, setCornerRadius: 7.0f64];
                        let _: () = msg_send![layer, setMasksToBounds: Bool::YES];
                    }

                    let frame = NSRect::new(NSPoint::new(ox, oy), NSSize::new(bar_w, bar_h));
                    let _: () = msg_send![child_window, setFrame: frame, display: Bool::NO];
                    let bounds = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(bar_w, bar_h));
                    let _: () = msg_send![child_view, setFrame: bounds];
                    // NSWindowAbove = 1：挂为子窗口后拖动钉图时操作栏自动跟随
                    let _: () = msg_send![parent_window, addChildWindow: child_window, ordered: 1isize];
                    let _: () = msg_send![child_window, orderFront: std::ptr::null_mut::<AnyObject>()];
                    force_gpui_layer_redraw(child_view);
                    let _: () = msg_send![child_window, invalidateShadow];
                }
                None => {
                    let _: () = msg_send![parent_window, removeChildWindow: child_window];
                    let _: () = msg_send![child_window, orderOut: std::ptr::null_mut::<AnyObject>()];
                }
            }
        }
        let _: () = msg_send![child_view, release];
        let _: () = msg_send![parent_view, release];
    }
}

/// 将钉图操作栏窗口挂到钉图窗口外侧（自动选择下/上/右/左，无空间才退入图内），并随钉图拖动。
pub fn show_pin_toolbar(parent_view: isize, child_view: isize, width: f32, height: f32) {
    schedule_pin_toolbar_job(parent_view, child_view, Some((width as f64, height as f64)));
}

/// 从钉图窗口卸下并隐藏操作栏窗口。
pub fn hide_pin_toolbar(parent_view: isize, child_view: isize) {
    schedule_pin_toolbar_job(parent_view, child_view, None);
}

/// 激活桌角自身：macOS 14+ 使用 `NSApp.activate`（替代即将弃用的 `activateIgnoringOtherApps:`），旧系统回退。
unsafe fn activate_current_app() {
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send, sel};

    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return;
        }
        let modern: Bool = msg_send![app, respondsToSelector: sel!(activate)];
        if modern == Bool::YES {
            let _: () = msg_send![app, activate];
        } else {
            let _: () = msg_send![app, activateIgnoringOtherApps: Bool::YES];
        }
    }
}

/// 将焦点协作式交还给前序应用：macOS 14+ 先 `yieldActivationToApplication:` 再
/// `activateFromApplication:options:`（替代已弃用的 `NSApplicationActivateIgnoringOtherApps`）。
unsafe fn reactivate_running_app(running_app: *mut objc2::runtime::AnyObject) {
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send, sel};

    unsafe {
        let modern: Bool = msg_send![
            running_app,
            respondsToSelector: sel!(activateFromApplication:options:)
        ];
        if modern == Bool::YES {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            if !app.is_null() {
                let _: () = msg_send![app, yieldActivationToApplication: running_app];
            }
            let current: *mut AnyObject =
                msg_send![class!(NSRunningApplication), currentApplication];
            let _: Bool =
                msg_send![running_app, activateFromApplication: current, options: 0usize];
        } else {
            // NSApplicationActivateIgnoringOtherApps = 1 << 1（仅 macOS 13 及更早版本兼容路径）
            let _: Bool = msg_send![running_app, activateWithOptions: 2usize];
        }
    }
}

unsafe fn force_gpui_layer_redraw(view_ptr: *mut objc2::runtime::AnyObject) {
    use objc2::runtime::{AnyObject, Bool};
    use objc2::msg_send;

    unsafe {
        let _: () = msg_send![view_ptr, setNeedsDisplay: Bool::YES];
        let layer: *mut AnyObject = msg_send![view_ptr, layer];
        if !layer.is_null() {
            let _: () = msg_send![layer, setNeedsDisplay];
            let _: () = msg_send![layer, displayIfNeeded];
        }
    }
}

unsafe fn find_screen_at_point(pt: objc2_foundation::NSPoint) -> *mut objc2::runtime::AnyObject {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSRect;

    unsafe {
        let screens: *mut AnyObject = msg_send![class!(NSScreen), screens];
        if !screens.is_null() {
            let count: usize = msg_send![screens, count];
            for idx in 0..count {
                let scr: *mut AnyObject = msg_send![screens, objectAtIndex: idx];
                if !scr.is_null() {
                    let frame: NSRect = msg_send![scr, frame];
                    if pt.x >= frame.origin.x
                        && pt.x < frame.origin.x + frame.size.width
                        && pt.y >= frame.origin.y
                        && pt.y < frame.origin.y + frame.size.height
                    {
                        return scr;
                    }
                }
            }
        }
        msg_send![class!(NSScreen), mainScreen]
    }
}

pub fn configure_floating_window(raw_ns_view: isize) {
    schedule_on_main_window(raw_ns_view, MainQueueWindowOp::Configure);
}

pub fn configure_edge_drawer_window(
    raw_ns_view: isize,
    edge: crate::DesktopEdge,
    width: f32,
    height: f32,
    visible: bool,
) {
    schedule_on_main_window(
        raw_ns_view,
        MainQueueWindowOp::EdgeDrawer {
            edge,
            width: width as f64,
            height: height as f64,
            visible,
        },
    );
}

pub fn set_native_window_opacity(raw_ns_view: isize, alpha: f32) {
    schedule_on_main_window(
        raw_ns_view,
        MainQueueWindowOp::SetOpacity {
            alpha: alpha as f64,
        },
    );
}

pub fn nudge_native_window(raw_ns_view: isize, dx: f32, dy_down: f32) {
    schedule_on_main_window(
        raw_ns_view,
        MainQueueWindowOp::Nudge {
            dx: dx as f64,
            dy_down: dy_down as f64,
        },
    );
}

pub fn show_and_focus_native_window(raw_ns_view: isize, recenter: bool) {
    schedule_on_main_window(raw_ns_view, MainQueueWindowOp::ShowAndFocus { recenter });
}

pub fn resize_floating_window(raw_ns_view: isize, width: f32, height: f32) {
    schedule_on_main_window(
        raw_ns_view,
        MainQueueWindowOp::ResizeTopAnchored {
            width: width as f64,
            height: height as f64,
        },
    );
}

pub fn position_native_window_exact(
    raw_ns_view: isize,
    phys_x: i32,
    phys_y: i32,
    phys_w: i32,
    phys_h: i32,
    activate: bool,
) {
    schedule_on_main_window(
        raw_ns_view,
        MainQueueWindowOp::PositionExactPhysical {
            phys_x,
            phys_y,
            phys_w,
            phys_h,
            activate,
        },
    );
}

pub(crate) fn quartz_physical_to_appkit_rect(
    phys_x: i32,
    phys_y: i32,
    phys_w: i32,
    phys_h: i32,
    scale: f64,
    primary_logical_h: f64,
) -> (f64, f64, f64, f64) {
    let s = scale.max(1.0);
    let lx = phys_x as f64 / s;
    let ly_top = phys_y as f64 / s;
    let lw = (phys_w as f64 / s).max(1.0);
    let lh = (phys_h as f64 / s).max(1.0);
    let appkit_y = primary_logical_h - ly_top - lh;
    (lx, appkit_y, lw, lh)
}

pub fn hide_native_window(raw_ns_view: isize, restore_target: Option<u64>) {
    let restore_pid = restore_target.and_then(|v| i32::try_from(v).ok());
    schedule_on_main_window(raw_ns_view, MainQueueWindowOp::Hide { restore_pid });
}

/// 微秒级无弹窗快照当前前台外部应用（若当前焦点正是 Nookim 自身，则返回最近一次记录的外部前台应用）。
pub fn snapshot_frontmost_macos() -> FrontmostWindowSnapshot {
    use std::sync::{Mutex, OnceLock};
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    static LAST_EXTERNAL: OnceLock<Mutex<Option<FrontmostWindowSnapshot>>> = OnceLock::new();
    let cache = LAST_EXTERNAL.get_or_init(|| Mutex::new(None));

    let _pool = AutoreleasePool::new();
    let self_pid = std::process::id() as i32;

    // SAFETY: NSWorkspace.sharedWorkspace.frontmostApplication 为无副作用只读查询，零 TCC 权限弹窗。
    unsafe {
        let ws: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
        if !ws.is_null() {
            let app: *mut AnyObject = msg_send![ws, frontmostApplication];
            if !app.is_null() {
                let pid: i32 = msg_send![app, processIdentifier];
                if pid > 0 && pid != self_pid {
                    let name_obj: *mut NSString = msg_send![app, localizedName];
                    let app_name = if !name_obj.is_null() {
                        (*name_obj).to_string()
                    } else {
                        format!("PID:{pid}")
                    };
                    let snap = FrontmostWindowSnapshot {
                        app_name,
                        pid: Some(pid as u32),
                        window_id: Some(pid as u64),
                        privilege: TargetPrivilege::Standard,
                    };
                    if let Ok(mut guard) = cache.lock() {
                        *guard = Some(snap.clone());
                    }
                    return snap;
                }
            }
        }
    }

    if let Ok(guard) = cache.lock()
        && let Some(prev) = guard.clone()
    {
        return prev;
    }

    FrontmostWindowSnapshot {
        app_name: "Unknown".into(),
        pid: None,
        window_id: None,
        privilege: TargetPrivilege::Standard,
    }
}

/// 读取 macOS `.app` 包的本地化中文显示名称（优先 `zh-Hans.lproj/InfoPlist.strings`，其次 `NSFileManager displayNameAtPath:`）。
pub fn localized_app_display_name(app_path: &Path) -> Option<String> {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    let _pool = AutoreleasePool::new();
    let resources_dir = app_path.join("Contents").join("Resources");
    for locale_dir in ["zh-Hans.lproj", "zh_CN.lproj", "zh-Hans-CN.lproj"] {
        let strings_path = resources_dir.join(locale_dir).join("InfoPlist.strings");
        if strings_path.is_file()
            && let Some(name) = read_plist_display_name(&strings_path)
        {
            return Some(name);
        }
    }

    if let Some(path_str) = app_path.to_str() {
        // SAFETY: NSFileManager.defaultManager.displayNameAtPath 为只读本地化文件名查询。
        unsafe {
            let fm: *mut AnyObject = msg_send![class!(NSFileManager), defaultManager];
            if !fm.is_null() {
                let ns_path = NSString::from_str(path_str);
                let disp: *mut NSString = msg_send![fm, displayNameAtPath: &*ns_path];
                if !disp.is_null() {
                    let raw = (*disp).to_string();
                    let cleaned = raw
                        .strip_suffix(".app")
                        .or_else(|| raw.strip_suffix(".APP"))
                        .unwrap_or(&raw)
                        .trim();
                    if !cleaned.is_empty() {
                        let stem = app_path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                        if cleaned != stem {
                            return Some(cleaned.to_string());
                        }
                    }
                }
            }
        }
    }

    let info_plist = app_path.join("Contents").join("Info.plist");
    if info_plist.is_file()
        && let Some(name) = read_plist_display_name(&info_plist)
    {
        return Some(name);
    }

    None
}

fn read_plist_display_name(plist_or_strings_path: &Path) -> Option<String> {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    let path_str = plist_or_strings_path.to_str()?;
    // SAFETY: NSDictionary dictionaryWithContentsOfFile 支持 XML/Binary plist 与 UTF-8/UTF-16 .strings。
    unsafe {
        let ns_path = NSString::from_str(path_str);
        let dict: *mut AnyObject =
            msg_send![class!(NSDictionary), dictionaryWithContentsOfFile: &*ns_path];
        if dict.is_null() {
            return None;
        }
        for key in ["CFBundleDisplayName", "CFBundleName"] {
            let ns_key = NSString::from_str(key);
            let val: *mut AnyObject = msg_send![dict, objectForKey: &*ns_key];
            if !val.is_null() {
                let is_str: objc2::runtime::Bool =
                    msg_send![val, isKindOfClass: class!(NSString)];
                if is_str.as_bool() {
                    let s = (*(val as *const NSString)).to_string();
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        return Some(trimmed.to_string());
                    }
                }
            }
        }
    }
    None
}

/// 通过 `[[NSWorkspace sharedWorkspace] iconForFile:]` 批量提取 macOS 应用原版高清彩色图标（含 `.icns` 与 `Assets.car` 图标）。
pub fn extract_icons_batch_macos(jobs: &[(String, PathBuf)], size_px: u32) -> usize {
    let target_px = (size_px.saturating_mul(2)).clamp(64, 128) as isize;
    let mut ok_count = 0usize;

    for (idx, (icon_source, dst_path)) in jobs.iter().enumerate() {
        if dst_path.is_file() {
            ok_count += 1;
            continue;
        }
        if let Some(parent) = dst_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if extract_single_icon_macos(icon_source, dst_path, target_px, idx) {
            ok_count += 1;
        }
    }

    ok_count
}

fn extract_single_icon_macos(
    icon_source: &str,
    dst_path: &Path,
    target_px: isize,
    seq_idx: usize,
) -> bool {
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    let _pool = AutoreleasePool::new();
    // SAFETY: 使用线程局部 NSGraphicsContext 将 NSWorkspace 返回的 NSImage 光栅化至独立 NSBitmapImageRep 并导出 PNG。
    unsafe {
        let ws: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
        if ws.is_null() {
            return false;
        }
        let ns_src = NSString::from_str(icon_source);
        let icon: *mut AnyObject = msg_send![ws, iconForFile: &*ns_src];
        if icon.is_null() {
            return false;
        }

        let color_space = NSString::from_str("NSCalibratedRGBColorSpace");
        let rep: *mut AnyObject = msg_send![class!(NSBitmapImageRep), alloc];
        let rep: *mut AnyObject = msg_send![
            rep,
            initWithBitmapDataPlanes: std::ptr::null_mut::<*mut u8>(),
            pixelsWide: target_px,
            pixelsHigh: target_px,
            bitsPerSample: 8isize,
            samplesPerPixel: 4isize,
            hasAlpha: Bool::YES,
            isPlanar: Bool::NO,
            colorSpaceName: &*color_space,
            bytesPerRow: 0isize,
            bitsPerPixel: 0isize
        ];
        if rep.is_null() {
            return false;
        }
        let rep: *mut AnyObject = msg_send![rep, autorelease];
        let dim = target_px as f64;
        let _: () = msg_send![rep, setSize: NSSize::new(dim, dim)];

        let ctx: *mut AnyObject =
            msg_send![class!(NSGraphicsContext), graphicsContextWithBitmapImageRep: rep];
        if ctx.is_null() {
            return false;
        }

        let _: () = msg_send![class!(NSGraphicsContext), saveGraphicsState];
        let _: () = msg_send![class!(NSGraphicsContext), setCurrentContext: ctx];
        // NSImageInterpolationHigh = 3
        let _: () = msg_send![ctx, setImageInterpolation: 3usize];
        let dst_rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(dim, dim));
        let zero_rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
        // NSCompositingOperationSourceOver = 2
        let _: () = msg_send![
            icon,
            drawInRect: dst_rect,
            fromRect: zero_rect,
            operation: 2usize,
            fraction: 1.0f64
        ];
        let _: () = msg_send![ctx, flushGraphics];
        let _: () = msg_send![class!(NSGraphicsContext), restoreGraphicsState];

        let empty_props: *mut AnyObject = msg_send![class!(NSDictionary), dictionary];
        // NSBitmapImageFileTypePNG = 4
        let png_data: *mut AnyObject = msg_send![
            rep,
            representationUsingType: 4usize,
            properties: empty_props
        ];
        if png_data.is_null() {
            return false;
        }
        let len: usize = msg_send![png_data, length];
        let ptr: *const c_void = msg_send![png_data, bytes];
        if len == 0 || ptr.is_null() {
            return false;
        }
        let slice = std::slice::from_raw_parts(ptr.cast::<u8>(), len);

        let tmp_path = dst_path.with_extension(format!("tmp.{}.{seq_idx}.png", std::process::id()));
        if fs::write(&tmp_path, slice).is_err() {
            let _ = fs::remove_file(&tmp_path);
            return false;
        }
        if fs::rename(&tmp_path, dst_path).is_err() {
            let _ = fs::remove_file(&tmp_path);
            return false;
        }
        true
    }
}

/// 使用 AppKit / CoreText 将中英文多行文字按物理像素字号高清抗锯齿合成到 RGBA 截屏缓冲区。
pub(crate) fn rasterize_text_macos(
    rgba: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    x: f32,
    y: f32,
    text: &str,
    color: [u8; 4],
    font_size_px: f32,
) {
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    if text.trim().is_empty() || dst_w == 0 || dst_h == 0 {
        return;
    }

    let _pool = AutoreleasePool::new();
    let ns_str = NSString::from_str(text);
    let size_pt = font_size_px.clamp(8.0, 240.0) as f64;

    // SAFETY: AppKit NSFont / NSColor / NSBitmapImageRep / NSGraphicsContext 离屏渲染均在局部零初始化缓冲与
    // AutoreleasePool 内执行，所有 alloc 对象均成对 release，且 save/restoreGraphicsState 成对保护。
    unsafe {
        let mut font: *mut AnyObject =
            msg_send![class!(NSFont), systemFontOfSize: size_pt, weight: 0.40f64];
        if font.is_null() {
            font = msg_send![class!(NSFont), boldSystemFontOfSize: size_pt];
        }
        let ns_color: *mut AnyObject = msg_send![
            class!(NSColor),
            colorWithCalibratedRed: color[0] as f64 / 255.0,
            green: color[1] as f64 / 255.0,
            blue: color[2] as f64 / 255.0,
            alpha: color[3] as f64 / 255.0
        ];
        let attrs: *mut AnyObject =
            msg_send![class!(NSMutableDictionary), dictionaryWithCapacity: 2usize];
        if attrs.is_null() {
            return;
        }
        if !font.is_null() && !NSFontAttributeName.is_null() {
            let _: () = msg_send![attrs, setObject: font, forKey: NSFontAttributeName];
        }
        if !ns_color.is_null() && !NSForegroundColorAttributeName.is_null() {
            let _: () =
                msg_send![attrs, setObject: ns_color, forKey: NSForegroundColorAttributeName];
        }

        let measured: NSSize = msg_send![&*ns_str, sizeWithAttributes: attrs];
        let bw = (measured.width.ceil() as isize + 12).clamp(4, 8192);
        let bh = (measured.height.ceil() as isize + 12).clamp(4, 8192);
        let mut buf = vec![0u8; (bw as usize) * (bh as usize) * 4];
        let mut plane_ptr: *mut u8 = buf.as_mut_ptr();

        let rep_alloc: *mut AnyObject = msg_send![class!(NSBitmapImageRep), alloc];
        if rep_alloc.is_null() || NSCalibratedRGBColorSpace.is_null() {
            return;
        }
        let rep: *mut AnyObject = msg_send![
            rep_alloc,
            initWithBitmapDataPlanes: &mut plane_ptr,
            pixelsWide: bw,
            pixelsHigh: bh,
            bitsPerSample: 8isize,
            samplesPerPixel: 4isize,
            hasAlpha: Bool::YES,
            isPlanar: Bool::NO,
            colorSpaceName: NSCalibratedRGBColorSpace,
            bytesPerRow: bw * 4,
            bitsPerPixel: 32isize
        ];
        if rep.is_null() {
            return;
        }

        let ctx: *mut AnyObject =
            msg_send![class!(NSGraphicsContext), graphicsContextWithBitmapImageRep: rep];
        if !ctx.is_null() {
            let _: () = msg_send![class!(NSGraphicsContext), saveGraphicsState];
            let _: () = msg_send![class!(NSGraphicsContext), setCurrentContext: ctx];
            let draw_rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(bw as f64, bh as f64));
            let _: () = msg_send![&*ns_str, drawInRect: draw_rect, withAttributes: attrs];
            let _: () = msg_send![ctx, flushGraphics];
            let _: () = msg_send![class!(NSGraphicsContext), restoreGraphicsState];
        }
        let _: () = msg_send![rep, release];

        let dst_x0 = x.round() as i32;
        let dst_y0 = y.round() as i32;
        let bw_usize = bw as usize;
        let bh_usize = bh as usize;

        for row in 0..bh_usize {
            let dy = dst_y0 + row as i32;
            if dy < 0 || dy >= dst_h as i32 {
                continue;
            }
            for col in 0..bw_usize {
                let dx = dst_x0 + col as i32;
                if dx < 0 || dx >= dst_w as i32 {
                    continue;
                }
                let s_idx = (row * bw_usize + col) * 4;
                let sa = buf[s_idx + 3];
                if sa == 0 {
                    continue;
                }
                let sr = buf[s_idx] as f32;
                let sg = buf[s_idx + 1] as f32;
                let sb = buf[s_idx + 2] as f32;
                let inv_a = 1.0 - (sa as f32 / 255.0);
                let d_idx = ((dy as u32 * dst_w + dx as u32) * 4) as usize;
                rgba[d_idx] = (sr + rgba[d_idx] as f32 * inv_a).round().clamp(0.0, 255.0) as u8;
                rgba[d_idx + 1] =
                    (sg + rgba[d_idx + 1] as f32 * inv_a).round().clamp(0.0, 255.0) as u8;
                rgba[d_idx + 2] =
                    (sb + rgba[d_idx + 2] as f32 * inv_a).round().clamp(0.0, 255.0) as u8;
                rgba[d_idx + 3] = 255;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_mid_places_window_horizontally_centered_at_upper_18_percent() {
        // 1920x1043 visibleFrame on primary screen (1080p minus 37pt menu bar)
        let (ox, oy) = compute_top_mid_origin_macos(0.0, 0.0, 1920.0, 1043.0, 680.0, 54.0);
        assert_eq!(ox, 620.0);
        // top_offset = round(1043 * 0.18) = 188; top_y = 1043 - 188 = 855; origin_y = 855 - 54 = 801
        assert_eq!(oy, 801.0);

        // Secondary monitor offset at x = 1920
        let (ox2, oy2) = compute_top_mid_origin_macos(1920.0, 0.0, 1920.0, 1055.0, 680.0, 54.0);
        assert_eq!(ox2, 1920.0 + 620.0);
        assert_eq!(oy2, 1055.0 - (1055.0_f64 * 0.18).round() - 54.0);
    }

    #[test]
    fn top_anchored_resize_keeps_top_edge_invariant_when_expanding_and_collapsing() {
        let collapsed_h = 54.0;
        let expanded_h = 386.0;
        let initial_y = 801.0;
        let initial_top = initial_y + collapsed_h;

        let expanded_y = compute_top_anchored_origin_y_macos(initial_y, collapsed_h, expanded_h);
        assert_eq!(expanded_y + expanded_h, initial_top);

        let collapsed_again_y =
            compute_top_anchored_origin_y_macos(expanded_y, expanded_h, collapsed_h);
        assert_eq!(collapsed_again_y, initial_y);
    }

    #[test]
    fn quartz_physical_to_appkit_converts_dual_monitor_fullscreen_and_pin_rects() {
        // 副屏 Display 2 (1920, 0, 1920x1080 @ 2x) -> physical (3840, 0, 3840x2160)
        let (ax, ay, lw, lh) =
            quartz_physical_to_appkit_rect(3840, 0, 3840, 2160, 2.0, 1080.0);
        assert_eq!((ax, ay, lw, lh), (1920.0, 0.0, 1920.0, 1080.0));

        // 副屏内左上偏移 (200, 100) 大小 (300, 200) 的钉图选区
        let (px, py, pw, ph) =
            quartz_physical_to_appkit_rect(3840 + 400, 200, 600, 400, 2.0, 1080.0);
        assert_eq!((px, py, pw, ph), (2120.0, 780.0, 300.0, 200.0));
    }

    #[test]
    fn pin_toolbar_prefers_outside_and_falls_back_inside_only_without_space() {
        // 屏幕可用区 1920x1043，钉图位于中部：放在下方外侧并与右边对齐
        let (x, y, inside) =
            compute_pin_toolbar_origin(600.0, 400.0, 300.0, 200.0, 0.0, 0.0, 1920.0, 1043.0, 150.0, 28.0);
        assert!(!inside);
        assert_eq!(x, 750.0);
        assert_eq!(y, 400.0 - 6.0 - 28.0);

        // 贴屏幕底边：改放上方外侧
        let (_, y2, inside2) =
            compute_pin_toolbar_origin(600.0, 10.0, 300.0, 200.0, 0.0, 0.0, 1920.0, 1043.0, 150.0, 28.0);
        assert!(!inside2);
        assert_eq!(y2, 216.0);

        // 上下都贴边但右侧有空：放右侧外侧
        let (x3, _, inside3) =
            compute_pin_toolbar_origin(0.0, 0.0, 900.0, 1043.0, 0.0, 0.0, 1920.0, 1043.0, 150.0, 28.0);
        assert!(!inside3);
        assert_eq!(x3, 906.0);

        // 铺满整屏：退入图内右下角
        let (x4, y4, inside4) =
            compute_pin_toolbar_origin(0.0, 0.0, 1920.0, 1043.0, 0.0, 0.0, 1920.0, 1043.0, 150.0, 28.0);
        assert!(inside4);
        assert!(x4 + 150.0 <= 1920.0 && y4 >= 0.0);
    }

    #[test]
    fn rasterize_text_macos_renders_chinese_and_english_upright() {
        let w = 220u32;
        let h = 100u32;
        let mut rgba = vec![255u8; (w * h * 4) as usize];
        rasterize_text_macos(&mut rgba, w, h, 8.0, 6.0, "你好 Nookim", [239, 68, 68, 255], 24.0);

        let mut upper_red_pixels = 0usize;
        let mut lower_red_pixels = 0usize;
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                // 红色文字合成到纯白底后 G/B 通道显著降低
                if rgba[idx] > 200 && rgba[idx + 1] < 160 {
                    if y < 50 {
                        upper_red_pixels += 1;
                    } else {
                        lower_red_pixels += 1;
                    }
                }
            }
        }
        assert!(
            upper_red_pixels > 40,
            "expected rendered Chinese/English glyphs in upper region, got {upper_red_pixels}"
        );
        assert_eq!(lower_red_pixels, 0);
    }
}
