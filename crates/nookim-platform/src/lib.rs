use std::sync::{Mutex, mpsc};

use nookim_sdk::{HotkeySpec, PermissionKind, PermissionReport, TargetPrivilege, TrayState};
use thiserror::Error;

pub mod capture;
pub mod ipc;
pub mod keymap_engine;
pub mod weather;

pub use ipc::{
    IpcRequest, IpcResponse, IpcServerHandle, send_ipc_request, show_system_notification,
    start_ipc_server,
};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod macos_daemon;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
mod windows_capture;
#[cfg(target_os = "windows")]
mod windows_daemon;
#[cfg(target_os = "windows")]
mod windows_icons;
#[cfg(target_os = "windows")]
mod windows_keymap_host;
#[cfg(target_os = "windows")]
mod windows_keymap_worker;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod fallback;

/// 自注入按键标记（"NOOK"），用于让未来 M2 Keymap Worker 与系统钩子识别并放行 Nookim 自身发送的按键。
pub const NOOKIM_INJECT_EXTRA_INFO: usize = 0x4E4F_4F4B;

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("unsupported on this platform: {0}")]
    Unsupported(String),
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("system call failed: {0}")]
    System(String),
}

pub type PlatformResult<T> = Result<T, PlatformError>;

/// 唤出主面板第 0 毫秒快照的前序窗口信息（解耦主窗 IME 焦点与回贴/分屏目标）。
#[derive(Debug, Clone)]
pub struct FrontmostWindowSnapshot {
    pub app_name: String,
    pub pid: Option<u32>,
    pub window_id: Option<u64>,
    pub privilege: TargetPrivilege,
}

impl Default for FrontmostWindowSnapshot {
    fn default() -> Self {
        Self {
            app_name: "Unknown".into(),
            pid: None,
            window_id: None,
            privilege: TargetPrivilege::Unknown,
        }
    }
}

/// 显示器工作区与 DPI 诊断信息（用于多屏混合 DPI 居中与截屏校验）。
#[derive(Debug, Clone)]
pub struct MonitorInfo {
    pub name: String,
    pub is_primary: bool,
    pub work_x: i32,
    pub work_y: i32,
    pub work_width: i32,
    pub work_height: i32,
    pub scale_factor: f32,
}

/// Auto-Paste 执行结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoPasteOutcome {
    Pasted,
    FallbackCopied(String),
}

/// 后台平台守护线程（系统托盘 + 全局热键）投递给 GPUI 主线程的事件。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WindowRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DesktopEdge {
    Left,
    Right,
}

pub(crate) fn compute_edge_drawer_origin(
    work_x: f64,
    work_y: f64,
    work_w: f64,
    work_h: f64,
    drawer_w: f64,
    drawer_h: f64,
    edge: DesktopEdge,
) -> (f64, f64) {
    let margin = 8.0;
    let x = match edge {
        DesktopEdge::Left => work_x,
        DesktopEdge::Right => work_x + (work_w - drawer_w).max(0.0),
    };
    let min_y = work_y + margin;
    let max_y = (work_y + work_h - drawer_h - margin).max(min_y);
    let y = (work_y + (work_h - drawer_h) * 0.45).clamp(min_y, max_y);
    (x.round(), y.round())
}

#[derive(Debug, Clone)]
pub enum PlatformEvent {
    ToggleLauncher { frontmost: FrontmostWindowSnapshot },
    ToggleClipboard { frontmost: FrontmostWindowSnapshot },
    ActionHotkey { action_id: String, frontmost: FrontmostWindowSnapshot },
    StartScreenshot,
    OpenSettings,
    ToggleTheme,
    ToggleKeymapPause,
    EmergencyStopKeymap,
    Quit,
}

/// Windows 独有 Mac 键位层明确运行态（严格对齐 docs/v1-baseline.md 契约 2）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeymapRuntimeState {
    Disabled,
    Active,
    SuspendedApp(String),
    SuspendedElevated,
    Paused,
    EmergencyStopped,
    Faulted(String),
}

impl KeymapRuntimeState {
    pub fn display_label(&self) -> String {
        match self {
            Self::Disabled => "未启用".into(),
            Self::Active => "已启用".into(),
            Self::SuspendedApp(app) => format!("已挂起 · {app}"),
            Self::SuspendedElevated => "已挂起 · 管理员窗口".into(),
            Self::Paused => "已暂停".into(),
            Self::EmergencyStopped => "已急停（已还原原生键盘）".into(),
            Self::Faulted(err) => format!("已停止 · Worker 异常（{err}）"),
        }
    }
}

/// 跨平台 Keymap Worker 托管句柄（仅 Windows 真正托管子进程，macOS/其他系统为零开销空实现）。
pub struct KeymapHostHandle {
    #[cfg(target_os = "windows")]
    inner: windows_keymap_host::WindowsKeymapHost,
}

impl KeymapHostHandle {
    pub fn new(excluded_apps: Vec<String>) -> Self {
        #[cfg(target_os = "windows")]
        {
            Self {
                inner: windows_keymap_host::WindowsKeymapHost::new(excluded_apps),
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = excluded_apps;
            Self {}
        }
    }

    pub fn state(&self) -> KeymapRuntimeState {
        #[cfg(target_os = "windows")]
        {
            self.inner.state()
        }
        #[cfg(not(target_os = "windows"))]
        {
            KeymapRuntimeState::Disabled
        }
    }

    pub fn version(&self) -> u64 {
        #[cfg(target_os = "windows")]
        {
            self.inner.version()
        }
        #[cfg(not(target_os = "windows"))]
        {
            0
        }
    }

    pub fn start(&self) -> Result<(), String> {
        #[cfg(target_os = "windows")]
        {
            self.inner.start()
        }
        #[cfg(not(target_os = "windows"))]
        {
            Err("Mac 键位接管仅在 Windows 平台提供".into())
        }
    }

    pub fn stop(&self) {
        #[cfg(target_os = "windows")]
        self.inner.stop();
    }

    pub fn emergency_stop(&self) {
        #[cfg(target_os = "windows")]
        self.inner.emergency_stop();
    }

    pub fn set_paused(&self, paused: bool) {
        #[cfg(target_os = "windows")]
        self.inner.set_paused(paused);
        #[cfg(not(target_os = "windows"))]
        let _ = paused;
    }

    pub fn update_excluded_apps(&self, apps: Vec<String>) {
        #[cfg(target_os = "windows")]
        self.inner.update_excluded_apps(apps);
        #[cfg(not(target_os = "windows"))]
        let _ = apps;
    }
}

/// 检测本机是否正在运行外部 Kanata（用于平滑迁移提示，防双重改键冲突）。
pub fn is_kanata_running() -> bool {
    #[cfg(target_os = "windows")]
    {
        windows_keymap_host::is_kanata_running()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// 独立子进程入口（`nookim-app --worker keymap`）。
pub fn run_keymap_worker_main(initial_excluded: Vec<String>) {
    #[cfg(target_os = "windows")]
    windows_keymap_worker::run_windows_keymap_worker(initial_excluded);
    #[cfg(not(target_os = "windows"))]
    let _ = initial_excluded;
}

/// 全局热键启动注册结果（支持优雅降级到本机备用热键，不阻塞旧工具共存）。
#[derive(Debug, Clone)]
pub struct HotkeyStartupStatus {
    pub active_hotkey: Option<String>,
    pub used_fallback: bool,
    pub conflict_note: Option<String>,
}

/// 跨平台后台守护句柄（托管系统托盘图标与系统级全局热键）。
pub struct PlatformDaemonHandle {
    rx: Mutex<mpsc::Receiver<PlatformEvent>>,
    hotkey_status: Mutex<HotkeyStartupStatus>,
    screenshot_hotkey_status: Mutex<HotkeyStartupStatus>,
    clipboard_hotkey_status: Mutex<HotkeyStartupStatus>,
    #[cfg(target_os = "windows")]
    inner: windows_daemon::WindowsDaemonController,
    #[cfg(target_os = "macos")]
    inner: macos_daemon::MacDaemonController,
}

impl PlatformDaemonHandle {
    pub fn try_recv(&self) -> Option<PlatformEvent> {
        self.rx.lock().ok()?.try_recv().ok()
    }

    pub fn hotkey_status(&self) -> HotkeyStartupStatus {
        self.hotkey_status
            .lock()
            .map(|s| s.clone())
            .unwrap_or(HotkeyStartupStatus {
                active_hotkey: None,
                used_fallback: false,
                conflict_note: None,
            })
    }

    pub fn screenshot_hotkey_status(&self) -> HotkeyStartupStatus {
        self.screenshot_hotkey_status
            .lock()
            .map(|s| s.clone())
            .unwrap_or(HotkeyStartupStatus {
                active_hotkey: None,
                used_fallback: false,
                conflict_note: None,
            })
    }

    pub fn clipboard_hotkey_status(&self) -> HotkeyStartupStatus {
        self.clipboard_hotkey_status
            .lock()
            .map(|s| s.clone())
            .unwrap_or(HotkeyStartupStatus {
                active_hotkey: None,
                used_fallback: false,
                conflict_note: None,
            })
    }

    /// 运行时热重绑唤出快捷键（无需重启应用），立即返回 OS 级注册回执。
    pub fn rebind_launcher_hotkey(&self, spec: Option<&HotkeySpec>) -> HotkeyStartupStatus {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let status = self.inner.rebind_launcher_hotkey(spec);
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let status = HotkeyStartupStatus {
            active_hotkey: spec.map(|s| s.display(cfg!(target_os = "macos"))),
            used_fallback: false,
            conflict_note: None,
        };

        if let Ok(mut guard) = self.hotkey_status.lock() {
            *guard = status.clone();
        }
        status
    }

    /// 运行时热重绑框选截屏全局热键（默认 F1）。
    pub fn rebind_screenshot_hotkey(&self, spec: Option<&HotkeySpec>) -> HotkeyStartupStatus {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let status = self.inner.rebind_screenshot_hotkey(spec);
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let status = HotkeyStartupStatus {
            active_hotkey: spec.map(|s| s.display(cfg!(target_os = "macos"))),
            used_fallback: false,
            conflict_note: None,
        };

        if let Ok(mut guard) = self.screenshot_hotkey_status.lock() {
            *guard = status.clone();
        }
        status
    }

    /// 运行时热重绑剪贴板直达全局热键（macOS 默认 ⌥V）。
    pub fn rebind_clipboard_hotkey(&self, spec: Option<&HotkeySpec>) -> HotkeyStartupStatus {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let status = self.inner.rebind_clipboard_hotkey(spec);
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let status = HotkeyStartupStatus {
            active_hotkey: spec.map(|s| s.display(cfg!(target_os = "macos"))),
            used_fallback: false,
            conflict_note: None,
        };

        if let Ok(mut guard) = self.clipboard_hotkey_status.lock() {
            *guard = status.clone();
        }
        status
    }

    pub fn rebind_action_hotkey(
        &self,
        action_id: &str,
        spec: Option<&HotkeySpec>,
    ) -> HotkeyStartupStatus {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            self.inner.rebind_action_hotkey(action_id, spec)
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            let _ = action_id;
            HotkeyStartupStatus {
                active_hotkey: spec.map(|s| s.display(cfg!(target_os = "macos"))),
                used_fallback: false,
                conflict_note: None,
            }
        }
    }

    pub fn set_tray_state(&self, state: TrayState, tooltip: &str) {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            self.inner.set_tray_state(state, tooltip);
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            let _ = (state, tooltip);
        }
    }

    pub fn shutdown(&self) {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            self.inner.shutdown();
        }
    }
}

/// 单实例守护 RAII 句柄（进程退出时自动释放系统互斥量）。
pub struct SingleInstanceGuard {
    #[cfg(target_os = "windows")]
    _handle: windows::WinSingleInstanceGuard,
}

/// 尝试获取单实例锁；若已有实例运行，尝试唤醒已有实例并返回 `None`。
pub fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    #[cfg(target_os = "windows")]
    {
        windows::acquire_single_instance().map(|guard| SingleInstanceGuard { _handle: guard })
    }
    #[cfg(not(target_os = "windows"))]
    {
        Some(SingleInstanceGuard {})
    }
}

/// 启动后台系统托盘与全局热键监听守护。
pub fn start_platform_daemon(
    primary_hotkey: Option<&HotkeySpec>,
    fallback_hotkey: Option<&HotkeySpec>,
    screenshot_hotkey: Option<&HotkeySpec>,
    clipboard_hotkey: Option<&HotkeySpec>,
) -> PlatformDaemonHandle {
    #[cfg(target_os = "windows")]
    {
        let (rx, hotkey_status, screenshot_hotkey_status, clipboard_hotkey_status, inner) =
            windows_daemon::start_windows_daemon(
                primary_hotkey,
                fallback_hotkey,
                screenshot_hotkey,
                clipboard_hotkey,
            );
        PlatformDaemonHandle {
            rx: Mutex::new(rx),
            hotkey_status: Mutex::new(hotkey_status),
            screenshot_hotkey_status: Mutex::new(screenshot_hotkey_status),
            clipboard_hotkey_status: Mutex::new(clipboard_hotkey_status),
            inner,
        }
    }
    #[cfg(target_os = "macos")]
    {
        let (rx, hotkey_status, screenshot_hotkey_status, clipboard_hotkey_status, inner) =
            macos_daemon::start_macos_daemon(
                primary_hotkey,
                fallback_hotkey,
                screenshot_hotkey,
                clipboard_hotkey,
            );
        PlatformDaemonHandle {
            rx: Mutex::new(rx),
            hotkey_status: Mutex::new(hotkey_status),
            screenshot_hotkey_status: Mutex::new(screenshot_hotkey_status),
            clipboard_hotkey_status: Mutex::new(clipboard_hotkey_status),
            inner,
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (
            primary_hotkey,
            fallback_hotkey,
            screenshot_hotkey,
            clipboard_hotkey,
        );
        let (_tx, rx) = mpsc::channel();
        PlatformDaemonHandle {
            rx: Mutex::new(rx),
            hotkey_status: Mutex::new(HotkeyStartupStatus {
                active_hotkey: None,
                used_fallback: false,
                conflict_note: Some("当前平台托盘/热键守护将在对应系统阶段补齐".into()),
            }),
            screenshot_hotkey_status: Mutex::new(HotkeyStartupStatus {
                active_hotkey: None,
                used_fallback: false,
                conflict_note: None,
            }),
            clipboard_hotkey_status: Mutex::new(HotkeyStartupStatus {
                active_hotkey: None,
                used_fallback: false,
                conflict_note: None,
            }),
        }
    }
}

#[cfg(target_os = "macos")]
type ActivePlatform = macos::MacPlatformHal;
#[cfg(target_os = "windows")]
type ActivePlatform = windows::WindowsPlatformHal;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
type ActivePlatform = fallback::FallbackPlatformHal;

pub(crate) trait PlatformParity {
    fn capture_active_monitor() -> PlatformResult<capture::CapturedScreen>;
    fn copy_image_to_clipboard(width: u32, height: u32, rgba: &[u8]) -> PlatformResult<()>;
    fn read_clipboard_image() -> PlatformResult<Option<ClipboardImageData>>;
    fn copy_png_bytes_to_clipboard(png_bytes: &[u8]) -> PlatformResult<()>;
    fn auto_paste_png_file(
        path: &std::path::Path,
        target: Option<&FrontmostWindowSnapshot>,
    ) -> PlatformResult<AutoPasteOutcome>;
    fn position_native_window_exact(
        raw_window_id: isize,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        activate: bool,
    );
    fn set_native_window_opacity(raw_window_id: isize, alpha: f32);
    fn show_pin_toolbar(pin_window_id: isize, toolbar_window_id: isize, width: f32, height: f32);
    fn hide_pin_toolbar(pin_window_id: isize, toolbar_window_id: isize);
    fn nudge_native_window(raw_window_id: isize, dx: f32, dy_down: f32);
    fn extract_app_icons_batch(jobs: &[(String, std::path::PathBuf)], size_px: u32) -> usize;
    fn local_clock_label() -> String;
    fn fetch_local_temp_short() -> Option<String>;
    fn clipboard_sequence_number() -> u32;
    fn is_autostart_enabled() -> bool;
    fn set_autostart_enabled(enabled: bool) -> PlatformResult<()>;
    fn configure_floating_window(raw_window_id: isize);
    fn configure_edge_drawer_window(
        raw_window_id: isize,
        edge: DesktopEdge,
        width: f32,
        height: f32,
        visible: bool,
    );
    fn show_and_focus_native_window(raw_window_id: isize, recenter: bool);
    fn hide_native_window(raw_window_id: isize, restore_target: Option<u64>);
    fn list_work_monitors() -> Vec<MonitorInfo>;
    fn get_window_rect(target: &FrontmostWindowSnapshot) -> PlatformResult<WindowRect>;
    fn set_window_rect(target: &FrontmostWindowSnapshot, rect: WindowRect) -> PlatformResult<()>;
    fn start_native_file_drag(
        raw_window_id: isize,
        paths: &[std::path::PathBuf],
    ) -> PlatformResult<()>;
    fn save_secret(account: &str, secret: &[u8]) -> PlatformResult<()>;
    fn load_secret(account: &str) -> PlatformResult<Option<Vec<u8>>>;
    fn delete_secret(account: &str) -> PlatformResult<()>;
}

/// 捕获鼠标当前所在显示器的完整物理画面（用于 M4 截屏冻结底图）。
pub fn capture_active_monitor() -> PlatformResult<capture::CapturedScreen> {
    ActivePlatform::capture_active_monitor()
}

/// 从系统剪贴板读取到的标准化 PNG 图像数据。
#[derive(Debug, Clone)]
pub struct ClipboardImageData {
    pub width: u32,
    pub height: u32,
    pub png_bytes: Vec<u8>,
}

/// 将 RGBA8888 图像写入系统剪贴板（Windows 同步写入 CF_DIBV5 + CF_DIB + PNG；macOS 直写 public.png）。
pub fn copy_image_to_clipboard(width: u32, height: u32, rgba: &[u8]) -> PlatformResult<()> {
    ActivePlatform::copy_image_to_clipboard(width, height, rgba)
}

/// 无子进程读取当前系统剪贴板中的图像（若当前剪贴板无图像则返回 `Ok(None)`）。
pub fn read_clipboard_image() -> PlatformResult<Option<ClipboardImageData>> {
    ActivePlatform::read_clipboard_image()
}

/// 将指定本地 PNG 文件写入系统剪贴板。
pub fn copy_png_file_to_clipboard(path: &std::path::Path) -> PlatformResult<()> {
    let png_bytes = std::fs::read(path)
        .map_err(|e| PlatformError::System(format!("读取 PNG 文件失败: {e}")))?;
    ActivePlatform::copy_png_bytes_to_clipboard(&png_bytes)
}

/// 将指定本地 PNG 文件写入系统剪贴板，并在已授权辅助功能 / 目标为普通权限窗口时自动触发粘贴按键。
pub fn auto_paste_png_file(
    path: &std::path::Path,
    target: Option<&FrontmostWindowSnapshot>,
) -> PlatformResult<AutoPasteOutcome> {
    ActivePlatform::auto_paste_png_file(path, target)
}

/// 将原生浮窗精确定位到指定物理像素矩形并置顶（支持多屏混合 DPI）。
pub fn position_native_window_exact(
    raw_window_id: isize,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    activate: bool,
) {
    ActivePlatform::position_native_window_exact(raw_window_id, x, y, width, height, activate);
}

/// 动态调整原生浮窗透明度（`0.25..=1.0`，供钉图叠图像素对比使用）。
pub fn set_native_window_opacity(raw_window_id: isize, alpha: f32) {
    ActivePlatform::set_native_window_opacity(raw_window_id, alpha);
}

/// 将钉图操作栏窗口挂到钉图窗口外侧（下/上/右/左优先，无空间才退入图内），并随钉图拖动。
pub fn show_pin_toolbar(pin_window_id: isize, toolbar_window_id: isize, width: f32, height: f32) {
    ActivePlatform::show_pin_toolbar(pin_window_id, toolbar_window_id, width, height);
}

/// 隐藏并卸下钉图操作栏窗口。
pub fn hide_pin_toolbar(pin_window_id: isize, toolbar_window_id: isize) {
    ActivePlatform::hide_pin_toolbar(pin_window_id, toolbar_window_id);
}

/// 按逻辑像素增量微移原生浮窗位置（`dy_down > 0` 表示向下移动，供方向键 1px/10px 对齐比对）。
pub fn nudge_native_window(raw_window_id: isize, dx: f32, dy_down: f32) {
    ActivePlatform::nudge_native_window(raw_window_id, dx, dy_down);
}

/// 系统级应用发现记录（Windows `shell:AppsFolder` UWP/MSIX 等）。
#[derive(Debug, Clone)]
pub struct DiscoveredPlatformApp {
    pub name: String,
    pub launch_target: String,
    pub icon_source: String,
    pub source_label: String,
}

/// 枚举当前系统的 UWP / 商店 / 系统级应用（Windows 走 `shell:AppsFolder`）。
pub fn discover_platform_apps() -> Vec<DiscoveredPlatformApp> {
    #[cfg(target_os = "windows")]
    {
        windows_icons::discover_apps_folder()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}

/// 批量提取应用原版彩色图标到指定本地 PNG 缓存路径（返回成功或已命中的数量）。
pub fn extract_app_icons_batch(jobs: &[(String, std::path::PathBuf)], size_px: u32) -> usize {
    ActivePlatform::extract_app_icons_batch(jobs, size_px)
}

/// 查询应用包的本地化显示名称（macOS 支持读取 `zh-Hans.lproj` / `NSFileManager` 中文名，如 `WeChat.app` -> `微信`）。
pub fn localized_app_display_name(app_path: &std::path::Path) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        macos::localized_app_display_name(app_path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app_path;
        None
    }
}

/// 返回简洁的本地星期与时间文案（如 `周六 19:03`，供顶栏右侧静默环境条使用）。
pub fn local_clock_label() -> String {
    ActivePlatform::local_clock_label()
}

/// 静默拉取本地简短气温（如 `10°C`；离线或超时直接返回 None，绝不报错打扰）。
pub fn fetch_local_temp_short() -> Option<String> {
    ActivePlatform::fetch_local_temp_short()
}

/// 无锁只读查询系统剪贴板变更序号（Windows `GetClipboardSequenceNumber` / macOS `NSPasteboard.changeCount`）。
pub fn clipboard_sequence_number() -> u32 {
    ActivePlatform::clipboard_sequence_number()
}

/// 查询当前剪贴板来源应用名称（Windows 优先经 `GetClipboardOwner` 解析，空或自身时回退前台窗口）。
pub fn clipboard_owner_app_name() -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        windows::clipboard_owner_app_name_win32()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// 查询当前用户开机自启是否已启用（Windows: HKCU Run；macOS: LaunchAgent；无需管理员权限）。
pub fn is_autostart_enabled() -> bool {
    ActivePlatform::is_autostart_enabled()
}

/// 切换当前用户开机自启状态（严格运行在普通用户权限）。
pub fn set_autostart_enabled(enabled: bool) -> PlatformResult<()> {
    ActivePlatform::set_autostart_enabled(enabled)
}

/// 配置原生浮窗属性（Windows 下设为工具窗口，不占据底部任务栏与 Alt+Tab 列表；macOS 下配置面板阴影与层级）。
pub fn configure_floating_window(raw_window_id: isize) {
    ActivePlatform::configure_floating_window(raw_window_id);
}

/// 将无边框非激活浮窗贴合到主显示器工作区的左/右边缘并保持置顶。
pub fn configure_edge_drawer_window(
    raw_window_id: isize,
    edge: DesktopEdge,
    width: f32,
    height: f32,
    visible: bool,
) {
    ActivePlatform::configure_edge_drawer_window(raw_window_id, edge, width, height, visible);
}

/// 将原生浮窗定位并置顶获取焦点（recenter=true 时居中定位到鼠标所在屏幕上方黄金位）。
pub fn show_and_focus_native_window(raw_window_id: isize, recenter: bool) {
    ActivePlatform::show_and_focus_native_window(raw_window_id, recenter);
}

/// 顶边锚定调整浮窗尺寸（macOS AppKit 左下原点坐标系下保持窗口上沿不动、向下展开或收拢）。
pub fn resize_floating_window(raw_window_id: isize, width: f32, height: f32) {
    #[cfg(target_os = "macos")]
    macos::resize_floating_window(raw_window_id, width, height);
    #[cfg(not(target_os = "macos"))]
    let _ = (raw_window_id, width, height);
}

/// 立即隐藏原生浮窗，并尽量把系统焦点归还给唤出前的前台窗口。
pub fn hide_native_window(raw_window_id: isize, restore_target: Option<u64>) {
    ActivePlatform::hide_native_window(raw_window_id, restore_target);
}

pub fn list_work_monitors() -> Vec<MonitorInfo> {
    ActivePlatform::list_work_monitors()
}

pub fn get_window_rect(target: &FrontmostWindowSnapshot) -> PlatformResult<WindowRect> {
    ActivePlatform::get_window_rect(target)
}

pub fn set_window_rect(target: &FrontmostWindowSnapshot, rect: WindowRect) -> PlatformResult<()> {
    ActivePlatform::set_window_rect(target, rect)
}

pub fn start_native_file_drag(
    raw_window_id: isize,
    paths: &[std::path::PathBuf],
) -> PlatformResult<()> {
    ActivePlatform::start_native_file_drag(raw_window_id, paths)
}

pub fn save_secret(account: &str, secret: &[u8]) -> PlatformResult<()> {
    ActivePlatform::save_secret(account, secret)
}

pub fn load_secret(account: &str) -> PlatformResult<Option<Vec<u8>>> {
    ActivePlatform::load_secret(account)
}

pub fn delete_secret(account: &str) -> PlatformResult<()> {
    ActivePlatform::delete_secret(account)
}

/// 跨平台系统底层抽象（macOS / Windows 条件编译实现）。
pub trait PlatformHal: Send + Sync + 'static {
    fn os_name(&self) -> &'static str;

    /// 零弹窗静态权限体检（严禁在模块未开启前主动弹出系统授权框）。
    fn inspect_permissions(&self) -> PermissionReport;

    /// 仅在用户显式点击“前往授权”时，打开系统对应权限设置页。
    fn open_permission_settings(&self, kind: PermissionKind) -> PlatformResult<()>;

    /// 热键唤出前同步快照前序前台窗口与特权级别（防 Windows UIPI 静默丢键）。
    fn snapshot_frontmost_window(&self) -> FrontmostWindowSnapshot;

    /// 查询所有已连接显示器的工作区与缩放比例（用于多屏混合 DPI 验证）。
    fn list_monitors(&self) -> Vec<MonitorInfo>;

    /// 打开外部 URL 或本地应用/目录。
    fn open_external(&self, target: &str) -> PlatformResult<()>;

    /// 分离式启动外部程序并传参（如 `code <dir>`、`wt -d <dir>`）。
    fn spawn_detached(&self, program: &str, args: &[String]) -> PlatformResult<()>;

    /// 写入纯文本到系统剪贴板。
    fn copy_text(&self, text: &str) -> PlatformResult<()>;

    /// 读取系统剪贴板中的纯文本（若当前非文本则返回 Ok(None)）。
    fn read_clipboard_text(&self) -> PlatformResult<Option<String>>;

    /// 自动回贴到前序窗口（遇高权限窗口自动降级为仅复制到剪贴板）。
    fn auto_paste_text(
        &self,
        text: &str,
        target: Option<&FrontmostWindowSnapshot>,
    ) -> PlatformResult<AutoPasteOutcome>;

    /// 受控执行单条用户显式确认的终端命令，返回退出码与截断输出。
    fn run_shell_command(&self, command: &str) -> PlatformResult<(i32, String)>;
}

pub fn create_platform_hal() -> Box<dyn PlatformHal> {
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::MacPlatformHal)
    }
    #[cfg(target_os = "windows")]
    {
        Box::new(windows::WindowsPlatformHal)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Box::new(fallback::FallbackPlatformHal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_edge_drawer_origin_anchors_left_and_right_edges() {
        let (rx, ry) = compute_edge_drawer_origin(0.0, 25.0, 1440.0, 875.0, 26.0, 108.0, DesktopEdge::Right);
        assert_eq!(rx, 1414.0);
        assert!((ry - (25.0_f64 + (875.0_f64 - 108.0_f64) * 0.45).round()).abs() < 0.01);

        let (lx, ly) = compute_edge_drawer_origin(100.0, 0.0, 1920.0, 1040.0, 304.0, 440.0, DesktopEdge::Left);
        assert_eq!(lx, 100.0);
        assert!((ly - ((1040.0_f64 - 440.0_f64) * 0.45).round()).abs() < 0.01);

        let (_cx, cy) = compute_edge_drawer_origin(0.0, 20.0, 800.0, 200.0, 300.0, 440.0, DesktopEdge::Right);
        assert_eq!(cy, 28.0);
    }
}
