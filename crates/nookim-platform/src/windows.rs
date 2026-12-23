use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::ptr::{copy_nonoverlapping, null, null_mut};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use nookim_sdk::{
    PermissionItem, PermissionKind, PermissionReport, PermissionState, TargetPrivilege,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, GlobalFree, HANDLE,
    HWND, LPARAM, POINT, RECT, SYSTEMTIME,
};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_EXTENDED_FRAME_BOUNDS,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTOPRIMARY,
    MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromPoint, MonitorFromWindow,
};
use windows_sys::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_ELEVATION,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenElevation, TokenIntegrityLevel,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardOwner,
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_BINARY, REG_SZ, RegCloseKey,
    RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, CreateMutexW, GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId,
    OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput, VK_CONTROL, VK_LWIN, VK_MENU,
    VK_RWIN, VK_SHIFT, VK_V,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, FindWindowW, GWL_EXSTYLE, GetCursorPos,
    GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId,
    HWND_TOPMOST, IsHungAppWindow, IsWindow, IsZoomed, PostMessageW, SW_HIDE, SW_RESTORE, SW_SHOW,
    SW_SHOWNORMAL, SWP_FRAMECHANGED, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

use crate::windows_daemon::{DAEMON_WINDOW_CLASS, clipboard_owner_hwnd, wake_message_id};
use crate::{
    AutoPasteOutcome, FrontmostWindowSnapshot, MonitorInfo, NOOKIM_INJECT_EXTRA_INFO,
    PlatformError, PlatformHal, PlatformResult, WindowRect,
};

const CF_UNICODETEXT: u32 = 13;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub struct WindowsPlatformHal;

pub struct WinSingleInstanceGuard {
    handle: HANDLE,
}

impl Drop for WinSingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

pub fn acquire_single_instance() -> Option<WinSingleInstanceGuard> {
    let name = to_wide("Local\\NookimDesktopSingleInstanceMutex");
    unsafe {
        let handle = CreateMutexW(null(), 0, name.as_ptr());
        if handle.is_null() {
            return Some(WinSingleInstanceGuard { handle });
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(handle);
            // 唤醒已运行的桌角实例
            let class_w = to_wide(DAEMON_WINDOW_CLASS);
            let existing = FindWindowW(class_w.as_ptr(), null());
            if !existing.is_null() {
                let mut target_pid: u32 = 0;
                GetWindowThreadProcessId(existing, &mut target_pid);
                if target_pid != 0 {
                    let _ = AllowSetForegroundWindow(target_pid);
                }
                let wake_msg = wake_message_id();
                if wake_msg != 0 {
                    PostMessageW(existing, wake_msg, 0, 0);
                }
            }
            return None;
        }
        Some(WinSingleInstanceGuard { handle })
    }
}

pub fn configure_floating_window(raw_hwnd: isize) {
    let hwnd = raw_hwnd as HWND;
    if hwnd.is_null() {
        return;
    }
    unsafe {
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let next_style = (ex_style | WS_EX_TOOLWINDOW as isize) & !(WS_EX_APPWINDOW as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_style);
        SetWindowPos(
            hwnd,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );

        // 关闭 DWM 默认圆角裁剪与系统白边，完全交由 GPUI DirectComposition 按 12px 抗锯齿圆角精确合成
        let corner_pref: u32 = DWMWCP_DONOTROUND as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&corner_pref as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
        let border_none: u32 = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR as u32,
            (&border_none as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
        let dark_mode: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&dark_mode as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        );

        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

pub fn configure_edge_drawer_window_win32(
    raw_hwnd: isize,
    edge: crate::DesktopEdge,
    width: f32,
    height: f32,
    visible: bool,
) {
    let hwnd = raw_hwnd as HWND;
    if hwnd.is_null() {
        return;
    }
    unsafe {
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let next_style = (ex_style | WS_EX_TOOLWINDOW as isize | WS_EX_NOACTIVATE as isize)
            & !(WS_EX_APPWINDOW as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_style);

        let corner_pref: u32 = DWMWCP_DONOTROUND as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&corner_pref as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
        let border_none: u32 = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR as u32,
            (&border_none as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );

        if !visible {
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_HIDEWINDOW | SWP_NOACTIVATE,
            );
            return;
        }

        let mut hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        if hmon.is_null() {
            hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        }
        let mut mi: MONITORINFOEXW = std::mem::zeroed();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        let (work_x, work_y, work_w, work_h) =
            if !hmon.is_null() && GetMonitorInfoW(hmon, &mut mi.monitorInfo) != 0 {
                let rc = mi.monitorInfo.rcWork;
                (
                    rc.left as f64,
                    rc.top as f64,
                    (rc.right - rc.left).max(1) as f64,
                    (rc.bottom - rc.top).max(1) as f64,
                )
            } else {
                (0.0, 0.0, 1920.0, 1080.0)
            };

        let mut dpi_x: u32 = 96;
        let mut dpi_y: u32 = 96;
        let scale = if !hmon.is_null()
            && GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) == 0
        {
            (dpi_x as f64 / 96.0).max(1.0)
        } else {
            let win_dpi = GetDpiForWindow(hwnd);
            if win_dpi > 0 {
                (win_dpi as f64 / 96.0).max(1.0)
            } else {
                1.0
            }
        };

        let phys_w = (width.max(4.0) as f64 * scale).round();
        let phys_h = (height.max(32.0) as f64 * scale)
            .round()
            .min((work_h - 16.0 * scale).max(64.0));
        let (ox, oy) = crate::compute_edge_drawer_origin(
            work_x, work_y, work_w, work_h, phys_w, phys_h, edge,
        );
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            ox as i32,
            oy as i32,
            phys_w as i32,
            phys_h as i32,
            SWP_FRAMECHANGED | SWP_SHOWWINDOW | SWP_NOACTIVATE,
        );
    }
}

pub fn show_and_focus_native_window(raw_hwnd: isize, recenter: bool) {
    let hwnd = raw_hwnd as HWND;
    if hwnd.is_null() {
        return;
    }
    unsafe {
        if recenter {
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 680,
                bottom: 54,
            };
            let _ = GetWindowRect(hwnd, &mut rect);
            let phys_w = (rect.right - rect.left).max(1);
            let phys_h = (rect.bottom - rect.top).max(1);
            let src_dpi = match GetDpiForWindow(hwnd) {
                0 => 96u32,
                d => d,
            };
            let src_scale = src_dpi as f32 / 96.0;
            let logical_w = phys_w as f32 / src_scale;
            let logical_h = phys_h as f32 / src_scale;

            let mut cursor = POINT { x: 0, y: 0 };
            let _ = GetCursorPos(&mut cursor);
            let hmon = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);

            let mut mon_info: MONITORINFOEXW = std::mem::zeroed();
            mon_info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(hmon, &mut mon_info.monitorInfo) != 0 {
                let mut dpi_x: u32 = src_dpi;
                let mut dpi_y: u32 = src_dpi;
                if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) != 0
                    || dpi_x == 0
                {
                    dpi_x = src_dpi;
                }
                let target_scale = dpi_x as f32 / 96.0;
                let target_w = (logical_w * target_scale).round().max(400.0) as i32;
                let target_h = (logical_h * target_scale).round().max(40.0) as i32;

                let work = mon_info.monitorInfo.rcWork;
                let work_w = work.right - work.left;
                let work_h = work.bottom - work.top;
                let x = work.left + (work_w - target_w) / 2;
                // 顶部约 18% 处（收起与向下展开时顶栏锚点稳定不跳动）
                let y = work.top + (work_h as f32 * 0.18) as i32;
                let clamped_y = y.max(work.top + 48);
                SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    x,
                    clamped_y,
                    target_w,
                    target_h,
                    SWP_SHOWWINDOW,
                );
            } else {
                ShowWindow(hwnd, SW_SHOW);
            }
        } else {
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
        }

        force_foreground_window(hwnd);
    }
}

pub fn hide_native_window(raw_hwnd: isize, restore_target: Option<u64>) {
    let hwnd = raw_hwnd as HWND;
    if !hwnd.is_null() {
        unsafe {
            ShowWindow(hwnd, SW_HIDE);
        }
    }
    if let Some(target_id) = restore_target {
        let target_hwnd = target_id as usize as HWND;
        unsafe {
            if !target_hwnd.is_null() && target_hwnd != hwnd && IsWindow(target_hwnd) != 0 {
                let _ = SetForegroundWindow(target_hwnd);
            }
        }
    }
}

unsafe fn force_foreground_window(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = BringWindowToTop(hwnd);
        if SetForegroundWindow(hwnd) != 0 && GetForegroundWindow() == hwnd {
            return;
        }
        let fg = GetForegroundWindow();
        if fg.is_null() || IsHungAppWindow(fg) != 0 {
            return;
        }
        let cur_tid = GetCurrentThreadId();
        let fg_tid = GetWindowThreadProcessId(fg, null_mut());
        let attached = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(fg_tid, cur_tid, 1) != 0;
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(fg_tid, cur_tid, 0);
        }
    }
}

unsafe fn query_process_image_name(proc_handle: HANDLE) -> Option<String> {
    let mut name_buf = vec![0u16; 512];
    let mut size = name_buf.len() as u32;
    if unsafe { QueryFullProcessImageNameW(proc_handle, 0, name_buf.as_mut_ptr(), &mut size) } != 0
    {
        let full = String::from_utf16_lossy(&name_buf[..size as usize]);
        Some(
            Path::new(&full)
                .file_name()
                .and_then(|s| s.to_str())
                .map(ToString::to_string)
                .unwrap_or(full),
        )
    } else {
        None
    }
}

pub fn clipboard_owner_app_name_win32() -> Option<String> {
    unsafe {
        let owner = GetClipboardOwner();
        if !owner.is_null() {
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(owner, &mut pid);
            if pid != 0 && pid != GetCurrentProcessId() {
                let proc_handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if !proc_handle.is_null() {
                    let name = query_process_image_name(proc_handle);
                    CloseHandle(proc_handle);
                    if let Some(app) = name {
                        return Some(app);
                    }
                }
            }
        }
    }
    let front = snapshot_frontmost_win32();
    if front.pid.is_some() && !front.app_name.is_empty() && front.app_name != "Unknown" {
        Some(front.app_name)
    } else {
        None
    }
}

pub fn snapshot_frontmost_win32() -> FrontmostWindowSnapshot {
    let hwnd = unsafe { GetForegroundWindow() };
    snapshot_window_by_hwnd_win32(hwnd)
}

pub(crate) fn snapshot_window_by_hwnd_win32(hwnd: HWND) -> FrontmostWindowSnapshot {
    unsafe {
        if hwnd.is_null() {
            return FrontmostWindowSnapshot::default();
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return FrontmostWindowSnapshot {
                app_name: "Unknown".into(),
                pid: None,
                window_id: Some(hwnd as usize as u64),
                privilege: TargetPrivilege::Unknown,
            };
        }

        let (app_name, privilege) = inspect_pid_win32(pid);
        FrontmostWindowSnapshot {
            app_name,
            pid: Some(pid),
            window_id: Some(hwnd as usize as u64),
            privilege,
        }
    }
}

pub(crate) fn inspect_pid_win32(pid: u32) -> (String, TargetPrivilege) {
    unsafe {
        let proc_handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if proc_handle.is_null() {
            let err = GetLastError();
            let privilege = if err == ERROR_ACCESS_DENIED {
                // asInvoker 进程访问管理员进程返回 ACCESS_DENIED，属于典型 UIPI 边界
                TargetPrivilege::Elevated
            } else {
                TargetPrivilege::Unknown
            };
            let app_name = if privilege == TargetPrivilege::Elevated {
                format!("Elevated(PID:{pid})")
            } else {
                format!("PID:{pid}")
            };
            return (app_name, privilege);
        }

        let app_name =
            query_process_image_name(proc_handle).unwrap_or_else(|| format!("PID:{pid}"));

        let mut privilege = TargetPrivilege::Standard;
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(proc_handle, TOKEN_QUERY, &mut token) != 0 {
            match (
                query_token_integrity_level(token),
                current_process_integrity_level(),
            ) {
                (Some(target_il), Some(self_il)) => {
                    if target_il > self_il {
                        privilege = TargetPrivilege::Elevated;
                    }
                }
                _ => {
                    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
                    let mut out_len: u32 = 0;
                    if GetTokenInformation(
                        token,
                        TokenElevation,
                        (&mut elevation as *mut TOKEN_ELEVATION).cast(),
                        std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                        &mut out_len,
                    ) != 0
                        && elevation.TokenIsElevated != 0
                    {
                        privilege = TargetPrivilege::Elevated;
                    }
                }
            }
            CloseHandle(token);
        } else if GetLastError() == ERROR_ACCESS_DENIED {
            privilege = TargetPrivilege::Elevated;
        }

        CloseHandle(proc_handle);
        (app_name, privilege)
    }
}

unsafe fn query_token_integrity_level(token: HANDLE) -> Option<u32> {
    let mut needed: u32 = 0;
    unsafe {
        GetTokenInformation(token, TokenIntegrityLevel, null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        return None;
    }
    let words = (needed as usize).div_ceil(std::mem::size_of::<usize>());
    let mut buf = vec![0usize; words];
    let buf_len = (buf.len() * std::mem::size_of::<usize>()) as u32;
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            buf.as_mut_ptr().cast(),
            buf_len,
            &mut needed,
        )
    };
    if ok == 0 {
        return None;
    }
    unsafe {
        let tml = &*(buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>());
        if tml.Label.Sid.is_null() {
            return None;
        }
        let count_ptr = GetSidSubAuthorityCount(tml.Label.Sid);
        if count_ptr.is_null() {
            return None;
        }
        let count = *count_ptr as u32;
        if count == 0 {
            return None;
        }
        let rid_ptr = GetSidSubAuthority(tml.Label.Sid, count - 1);
        if rid_ptr.is_null() {
            return None;
        }
        Some(*rid_ptr)
    }
}

fn current_process_integrity_level() -> Option<u32> {
    static SELF_IL: OnceLock<Option<u32>> = OnceLock::new();
    *SELF_IL.get_or_init(|| unsafe {
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let il = query_token_integrity_level(token);
        CloseHandle(token);
        il
    })
}

pub fn local_clock_label() -> String {
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe {
        GetLocalTime(&mut st);
    }
    let weekday = match st.wDayOfWeek {
        0 => "周日",
        1 => "周一",
        2 => "周二",
        3 => "周三",
        4 => "周四",
        5 => "周五",
        6 => "周六",
        _ => "",
    };
    format!("{weekday} {:02}:{:02}", st.wHour, st.wMinute)
}

pub fn fetch_local_temp_short() -> Option<String> {
    crate::weather::fetch_local_temp_short_http()
}

fn list_work_monitors_win32() -> Vec<MonitorInfo> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    let ptr = (&mut monitors as *mut Vec<MonitorInfo>) as LPARAM;
    // SAFETY: enum_monitor_cb 在当前调用内同步执行，monitors 指针全程有效。
    unsafe {
        EnumDisplayMonitors(null_mut(), null(), Some(enum_monitor_cb), ptr);
    }
    monitors.sort_by_key(|m| !m.is_primary);
    monitors
}

fn resolve_target_hwnd_win32(target: &FrontmostWindowSnapshot) -> Option<HWND> {
    if let Some(id) = target.window_id
        && id != 0
    {
        let hwnd = id as usize as HWND;
        if unsafe { IsWindow(hwnd) } != 0 {
            return Some(hwnd);
        }
    }
    let fg = unsafe { GetForegroundWindow() };
    if !fg.is_null() && unsafe { IsWindow(fg) } != 0 {
        Some(fg)
    } else {
        None
    }
}

unsafe fn query_extended_frame_rect(hwnd: HWND) -> PlatformResult<RECT> {
    let mut ext: RECT = unsafe { std::mem::zeroed() };
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&mut ext as *mut RECT).cast(),
            std::mem::size_of::<RECT>() as u32,
        )
    };
    if hr == 0 && ext.right > ext.left && ext.bottom > ext.top {
        return Ok(ext);
    }
    let mut raw: RECT = unsafe { std::mem::zeroed() };
    if unsafe { GetWindowRect(hwnd, &mut raw) } != 0 {
        Ok(raw)
    } else {
        Err(PlatformError::System("读取窗口矩形失败".into()))
    }
}

fn get_window_rect_win32(target: &FrontmostWindowSnapshot) -> PlatformResult<WindowRect> {
    let hwnd = resolve_target_hwnd_win32(target)
        .ok_or_else(|| PlatformError::System("未找到可操作的目标窗口".into()))?;
    let r = unsafe { query_extended_frame_rect(hwnd)? };
    Ok(WindowRect {
        x: r.left,
        y: r.top,
        width: r.right - r.left,
        height: r.bottom - r.top,
    })
}

fn set_window_rect_win32(target: &FrontmostWindowSnapshot, rect: WindowRect) -> PlatformResult<()> {
    let hwnd = resolve_target_hwnd_win32(target)
        .ok_or_else(|| PlatformError::System("未找到可操作的目标窗口".into()))?;

    let mut pid: u32 = 0;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid != 0 {
        let (_, privilege) = inspect_pid_win32(pid);
        if privilege == TargetPrivilege::Elevated {
            return Err(PlatformError::PermissionDenied(
                "目标窗口权限高于桌角，无法调整位置".into(),
            ));
        }
    }

    unsafe {
        if IsZoomed(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        let mut raw: RECT = std::mem::zeroed();
        let mut ext: RECT = std::mem::zeroed();
        let has_raw = GetWindowRect(hwnd, &mut raw) != 0;
        let hr = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&mut ext as *mut RECT).cast(),
            std::mem::size_of::<RECT>() as u32,
        );
        let (pad_l, pad_t, pad_r, pad_b) = if has_raw && hr == 0 {
            (
                ext.left - raw.left,
                ext.top - raw.top,
                raw.right - ext.right,
                raw.bottom - ext.bottom,
            )
        } else {
            (0, 0, 0, 0)
        };
        let adj_x = rect.x - pad_l;
        let adj_y = rect.y - pad_t;
        let adj_w = rect.width.max(100) + pad_l + pad_r;
        let adj_h = rect.height.max(80) + pad_t + pad_b;
        let ok = SetWindowPos(
            hwnd,
            null_mut(),
            adj_x,
            adj_y,
            adj_w,
            adj_h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        if ok == 0 {
            return Err(PlatformError::System("SetWindowPos 调用失败".into()));
        }
    }
    Ok(())
}

#[windows_core::implement(windows::Win32::System::Ole::IDropSource)]
struct NookimDropSource;

impl windows::Win32::System::Ole::IDropSource_Impl for NookimDropSource_Impl {
    fn QueryContinueDrag(
        &self,
        fescapepressed: windows::core::BOOL,
        grfkeystate: windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS,
    ) -> windows::core::HRESULT {
        use windows::Win32::Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, S_OK};
        use windows::Win32::System::SystemServices::MK_LBUTTON;
        if fescapepressed.as_bool() {
            DRAGDROP_S_CANCEL
        } else if !grfkeystate.contains(MK_LBUTTON) {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    fn GiveFeedback(
        &self,
        _dweffect: windows::Win32::System::Ole::DROPEFFECT,
    ) -> windows::core::HRESULT {
        windows::Win32::Foundation::DRAGDROP_S_USEDEFAULTCURSORS
    }
}

fn start_native_file_drag_win32(
    _raw_window_id: isize,
    paths: &[std::path::PathBuf],
) -> PlatformResult<()> {
    use windows::Win32::System::Com::{CoTaskMemFree, IDataObject};
    use windows::Win32::System::Ole::{
        DROPEFFECT, DROPEFFECT_COPY, DoDragDrop, IDropSource, OleInitialize, OleUninitialize,
    };
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        BHID_DataObject, SHCreateShellItemArrayFromIDLists, SHParseDisplayName,
    };
    use windows::core::PCWSTR;

    if paths.is_empty() {
        return Err(PlatformError::System("没有可拖出的文件".into()));
    }
    let valid: Vec<&std::path::PathBuf> = paths.iter().filter(|p| p.exists()).collect();
    if valid.is_empty() {
        return Err(PlatformError::System("文件不存在，无法拖出".into()));
    }

    unsafe {
        let ole_ok = OleInitialize(None).is_ok();
        let mut pidls: Vec<*mut ITEMIDLIST> = Vec::with_capacity(valid.len());
        for p in valid {
            let wide = to_wide(&p.to_string_lossy());
            let mut pidl: *mut ITEMIDLIST = null_mut();
            if SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut pidl, 0, None).is_ok()
                && !pidl.is_null()
            {
                pidls.push(pidl);
            }
        }
        let result = if pidls.is_empty() {
            Err(PlatformError::System("构建 Shell 文件对象失败".into()))
        } else {
            let const_pidls: Vec<*const ITEMIDLIST> =
                pidls.iter().map(|&p| p as *const ITEMIDLIST).collect();
            let res = SHCreateShellItemArrayFromIDLists(&const_pidls)
                .and_then(|arr| arr.BindToHandler::<_, IDataObject>(None, &BHID_DataObject));
            match res {
                Ok(data_obj) => {
                    let drop_source: IDropSource = NookimDropSource.into();
                    let mut effect = DROPEFFECT(0);
                    let hr = DoDragDrop(&data_obj, &drop_source, DROPEFFECT_COPY, &mut effect);
                    if hr.is_ok() {
                        Ok(())
                    } else {
                        Err(PlatformError::System(format!("DoDragDrop 失败: {hr:?}")))
                    }
                }
                Err(e) => Err(PlatformError::System(format!("创建拖拽数据失败: {e}"))),
            }
        };
        for pidl in pidls {
            CoTaskMemFree(Some(pidl.cast()));
        }
        if ole_ok {
            OleUninitialize();
        }
        result
    }
}

pub fn clipboard_sequence_number() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

fn open_clipboard_with_retry() -> PlatformResult<()> {
    let owner = clipboard_owner_hwnd();
    for _ in 0..6 {
        if unsafe { OpenClipboard(owner) } != 0 {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(10));
    }
    Err(PlatformError::System(
        "OpenClipboard failed after retries".into(),
    ))
}

pub(crate) unsafe fn is_clipboard_excluded() -> bool {
    unsafe {
        for name in [
            "ExcludeClipboardContentFromMonitorProcessing",
            "Clipboard Viewer Ignore",
        ] {
            let wide = to_wide(name);
            let fmt = RegisterClipboardFormatW(wide.as_ptr());
            if fmt != 0 && IsClipboardFormatAvailable(fmt) != 0 {
                return true;
            }
        }
        let history_wide = to_wide("CanIncludeInClipboardHistory");
        let history_fmt = RegisterClipboardFormatW(history_wide.as_ptr());
        if history_fmt != 0 && IsClipboardFormatAvailable(history_fmt) != 0 {
            let hdata = GetClipboardData(history_fmt);
            if !hdata.is_null() && GlobalSize(hdata) >= std::mem::size_of::<u32>() {
                let ptr = GlobalLock(hdata);
                if !ptr.is_null() {
                    let allow = std::ptr::read_unaligned(ptr.cast::<u32>());
                    GlobalUnlock(hdata);
                    if allow == 0 {
                        return true;
                    }
                }
            }
        }
        false
    }
}

fn write_clipboard_utf16(text: &str) -> PlatformResult<()> {
    let wide = to_wide(text);
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    open_clipboard_with_retry()?;
    unsafe {
        if EmptyClipboard() == 0 {
            CloseClipboard();
            return Err(PlatformError::System("EmptyClipboard failed".into()));
        }
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem.is_null() {
            CloseClipboard();
            return Err(PlatformError::System("GlobalAlloc failed".into()));
        }
        let ptr = GlobalLock(hmem).cast::<u16>();
        if ptr.is_null() {
            GlobalFree(hmem);
            CloseClipboard();
            return Err(PlatformError::System("GlobalLock failed".into()));
        }
        copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        GlobalUnlock(hmem);

        if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
            GlobalFree(hmem);
            CloseClipboard();
            return Err(PlatformError::System("SetClipboardData failed".into()));
        }
        CloseClipboard();
    }
    Ok(())
}

fn read_clipboard_utf16() -> PlatformResult<Option<String>> {
    open_clipboard_with_retry()?;
    unsafe {
        if is_clipboard_excluded() {
            CloseClipboard();
            return Ok(None);
        }
        let hdata = GetClipboardData(CF_UNICODETEXT);
        if hdata.is_null() {
            CloseClipboard();
            return Ok(None);
        }
        let ptr = GlobalLock(hdata).cast::<u16>();
        if ptr.is_null() {
            CloseClipboard();
            return Ok(None);
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 && len < 1_048_576 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        let text = String::from_utf16_lossy(slice);
        GlobalUnlock(hdata);
        CloseClipboard();
        Ok(Some(text))
    }
}

fn send_ctrl_v_injected() -> PlatformResult<()> {
    fn key_input(vk: u16, key_up: bool) -> INPUT {
        let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
        let mut flags = 0u32;
        if key_up {
            flags |= KEYEVENTF_KEYUP;
        }
        if vk == VK_LWIN || vk == VK_RWIN {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: NOOKIM_INJECT_EXTRA_INFO,
                },
            },
        }
    }

    let mut inputs = Vec::with_capacity(8);
    for vk in [VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN] {
        let down = (unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000) != 0;
        if down {
            inputs.push(key_input(vk, true));
        }
    }
    inputs.push(key_input(VK_CONTROL, false));
    inputs.push(key_input(VK_V, false));
    inputs.push(key_input(VK_V, true));
    inputs.push(key_input(VK_CONTROL, true));

    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        )
    };
    if sent == inputs.len() as u32 {
        Ok(())
    } else {
        Err(PlatformError::System(format!(
            "SendInput sent {sent}/{} events",
            inputs.len()
        )))
    }
}

pub(crate) fn focus_and_send_ctrl_v(target: Option<&FrontmostWindowSnapshot>) -> AutoPasteOutcome {
    const FALLBACK_MSG: &str = "已复制到剪贴板，可按 Ctrl+V 粘贴";
    let snap = match target {
        Some(s) => s.clone(),
        None => snapshot_frontmost_win32(),
    };

    if snap.privilege == TargetPrivilege::Elevated {
        return AutoPasteOutcome::FallbackCopied(
            "目标为高权限窗口：已复制，请手动 Ctrl+V 粘贴".into(),
        );
    }

    let Some(target_id) = snap.window_id else {
        return AutoPasteOutcome::FallbackCopied(FALLBACK_MSG.into());
    };
    let target_hwnd = target_id as usize as HWND;
    if target_hwnd.is_null() || unsafe { IsWindow(target_hwnd) } == 0 {
        return AutoPasteOutcome::FallbackCopied(FALLBACK_MSG.into());
    }

    let mut focused = unsafe { GetForegroundWindow() == target_hwnd };
    if !focused {
        unsafe {
            let _ = SetForegroundWindow(target_hwnd);
        }
        let deadline = Instant::now() + Duration::from_millis(200);
        loop {
            if unsafe { GetForegroundWindow() == target_hwnd } {
                focused = true;
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
    }
    if !focused {
        return AutoPasteOutcome::FallbackCopied(FALLBACK_MSG.into());
    }

    thread::sleep(Duration::from_millis(15));
    match send_ctrl_v_injected() {
        Ok(()) => AutoPasteOutcome::Pasted,
        Err(_) => AutoPasteOutcome::FallbackCopied(FALLBACK_MSG.into()),
    }
}

unsafe extern "system" fn enum_monitor_cb(
    hmon: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> i32 {
    unsafe {
        let out = &mut *(lparam as *mut Vec<MonitorInfo>);
        let mut info: MONITORINFOEXW = std::mem::zeroed();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmon, &mut info.monitorInfo) != 0 {
            let mut dpi_x: u32 = 96;
            let mut dpi_y: u32 = 96;
            let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
            let nul_pos = info
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.szDevice.len());
            let name = String::from_utf16_lossy(&info.szDevice[..nul_pos]);
            let work = info.monitorInfo.rcWork;
            out.push(MonitorInfo {
                name,
                is_primary: (info.monitorInfo.dwFlags & 1) != 0,
                work_x: work.left,
                work_y: work.top,
                work_width: work.right - work.left,
                work_height: work.bottom - work.top,
                scale_factor: (dpi_x as f32) / 96.0,
            });
        }
        1
    }
}

const AUTOSTART_RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const AUTOSTART_APPROVED_SUBKEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const AUTOSTART_VALUE_NAME: &str = "Nookim";

pub fn is_autostart_enabled() -> bool {
    let subkey = to_wide(AUTOSTART_RUN_SUBKEY);
    let value_name = to_wide(AUTOSTART_VALUE_NAME);
    let mut hkey: HKEY = null_mut();
    let exists = unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        ) != 0
        {
            return false;
        }
        let mut data_len: u32 = 0;
        let ok = RegQueryValueExW(
            hkey,
            value_name.as_ptr(),
            null(),
            null_mut(),
            null_mut(),
            &mut data_len,
        ) == 0;
        RegCloseKey(hkey);
        ok
    };
    if !exists {
        return false;
    }

    let approved_subkey = to_wide(AUTOSTART_APPROVED_SUBKEY);
    let mut approved_key: HKEY = null_mut();
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            approved_subkey.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut approved_key,
        ) == 0
        {
            let mut value_type: u32 = 0;
            let mut buf = [0u8; 16];
            let mut buf_len = buf.len() as u32;
            let ok = RegQueryValueExW(
                approved_key,
                value_name.as_ptr(),
                null(),
                &mut value_type,
                buf.as_mut_ptr(),
                &mut buf_len,
            ) == 0;
            RegCloseKey(approved_key);
            if ok && value_type == REG_BINARY && buf_len >= 1 && (buf[0] & 1) == 1 {
                return false;
            }
        }
    }
    true
}

fn restore_autostart_approved_if_present() {
    let approved_subkey = to_wide(AUTOSTART_APPROVED_SUBKEY);
    let value_name = to_wide(AUTOSTART_VALUE_NAME);
    let mut approved_key: HKEY = null_mut();
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            approved_subkey.as_ptr(),
            0,
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            &mut approved_key,
        ) != 0
        {
            return;
        }
        let mut data_len: u32 = 0;
        if RegQueryValueExW(
            approved_key,
            value_name.as_ptr(),
            null(),
            null_mut(),
            null_mut(),
            &mut data_len,
        ) == 0
        {
            let enabled_bytes: [u8; 12] = [0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            let _ = RegSetValueExW(
                approved_key,
                value_name.as_ptr(),
                0,
                REG_BINARY,
                enabled_bytes.as_ptr(),
                enabled_bytes.len() as u32,
            );
        }
        RegCloseKey(approved_key);
    }
}

pub fn set_autostart_enabled(enabled: bool) -> PlatformResult<()> {
    let subkey = to_wide(AUTOSTART_RUN_SUBKEY);
    let value_name = to_wide(AUTOSTART_VALUE_NAME);
    let mut hkey: HKEY = null_mut();
    unsafe {
        let open_res = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if open_res != 0 {
            return Err(PlatformError::System(format!(
                "RegOpenKeyExW failed with code {open_res}"
            )));
        }

        let op_res = if enabled {
            let exe = std::env::current_exe()
                .map_err(|e| PlatformError::System(e.to_string()))?;
            let cmd_val = to_wide(&format!("\"{}\"", exe.display()));
            let byte_len = (cmd_val.len() * std::mem::size_of::<u16>()) as u32;
            RegSetValueExW(
                hkey,
                value_name.as_ptr(),
                0,
                REG_SZ,
                cmd_val.as_ptr().cast(),
                byte_len,
            )
        } else {
            let del = RegDeleteValueW(hkey, value_name.as_ptr());
            // ERROR_FILE_NOT_FOUND (2) 视为已关闭成功
            if del == 2 { 0 } else { del }
        };
        RegCloseKey(hkey);

        if op_res == 0 {
            if enabled {
                restore_autostart_approved_if_present();
            }
            Ok(())
        } else {
            Err(PlatformError::System(format!(
                "autostart registry update failed with code {op_res}"
            )))
        }
    }
}

pub fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

impl PlatformHal for WindowsPlatformHal {
    fn os_name(&self) -> &'static str {
        "Windows"
    }

    fn inspect_permissions(&self) -> PermissionReport {
        let front = snapshot_frontmost_win32();
        PermissionReport {
            items: vec![
                PermissionItem {
                    kind: PermissionKind::Accessibility,
                    state: PermissionState::NotRequired,
                    settings_uri: None,
                },
                PermissionItem {
                    kind: PermissionKind::ScreenRecording,
                    state: PermissionState::NotRequired,
                    settings_uri: None,
                },
                PermissionItem {
                    kind: PermissionKind::LocalNetwork,
                    state: PermissionState::Unknown,
                    settings_uri: Some("ms-settings:network".into()),
                },
            ],
            secure_input_active: false,
            secure_input_pid: None,
            frontmost_privilege: front.privilege,
        }
    }

    fn open_permission_settings(&self, _kind: PermissionKind) -> PlatformResult<()> {
        self.open_external("ms-settings:privacy")
    }

    fn snapshot_frontmost_window(&self) -> FrontmostWindowSnapshot {
        snapshot_frontmost_win32()
    }

    fn list_monitors(&self) -> Vec<MonitorInfo> {
        let mut monitors = Vec::new();
        unsafe {
            let ptr = (&mut monitors as *mut Vec<MonitorInfo>) as LPARAM;
            EnumDisplayMonitors(null_mut(), null(), Some(enum_monitor_cb), ptr);
        }
        monitors
    }

    fn open_external(&self, target: &str) -> PlatformResult<()> {
        let op = to_wide("open");
        if target.starts_with("shell:") {
            let file = to_wide(target);
            unsafe {
                let com_ok = CoInitializeEx(
                    None,
                    COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
                )
                .is_ok();
                let mut sei = SHELLEXECUTEINFOW {
                    cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
                    fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
                    lpVerb: op.as_ptr(),
                    lpFile: file.as_ptr(),
                    nShow: SW_SHOWNORMAL,
                    ..Default::default()
                };
                let ok = ShellExecuteExW(&mut sei) != 0;
                let last_err = if ok { 0 } else { GetLastError() };
                if com_ok {
                    CoUninitialize();
                }
                return if ok {
                    Ok(())
                } else {
                    Err(PlatformError::System(format!(
                        "ShellExecuteExW failed for '{target}' (err {last_err}, hInstApp {})",
                        sei.hInstApp as isize
                    )))
                };
            }
        }
        let file = to_wide(target);
        let res = unsafe {
            ShellExecuteW(
                null_mut(),
                op.as_ptr(),
                file.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        if (res as isize) > 32 {
            Ok(())
        } else {
            Err(PlatformError::System(format!(
                "ShellExecuteW failed for '{target}' (code {})",
                res as isize
            )))
        }
    }

    fn spawn_detached(&self, program: &str, args: &[String]) -> PlatformResult<()> {
        Command::new(program)
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map(|_| ())
            .map_err(|e| PlatformError::System(format!("failed to spawn {program}: {e}")))
    }

    fn copy_text(&self, text: &str) -> PlatformResult<()> {
        write_clipboard_utf16(text)
    }

    fn read_clipboard_text(&self) -> PlatformResult<Option<String>> {
        read_clipboard_utf16()
    }

    fn auto_paste_text(
        &self,
        text: &str,
        target: Option<&FrontmostWindowSnapshot>,
    ) -> PlatformResult<AutoPasteOutcome> {
        write_clipboard_utf16(text)?;
        Ok(focus_and_send_ctrl_v(target))
    }

    fn run_shell_command(&self, command: &str) -> PlatformResult<(i32, String)> {
        let output = Command::new("powershell")
            .args(["-NoProfile", "-Command", command])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| PlatformError::System(e.to_string()))?;
        let code = output.status.code().unwrap_or(-1);
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok((code, combined.trim().to_string()))
    }
}

impl crate::PlatformParity for WindowsPlatformHal {
    fn capture_active_monitor() -> PlatformResult<crate::capture::CapturedScreen> {
        crate::windows_capture::capture_active_monitor_win32()
    }

    fn copy_image_to_clipboard(width: u32, height: u32, rgba: &[u8]) -> PlatformResult<()> {
        crate::windows_capture::copy_image_to_clipboard_win32(width, height, rgba)
    }

    fn read_clipboard_image() -> PlatformResult<Option<crate::ClipboardImageData>> {
        crate::windows_capture::read_clipboard_image_win32()
    }

    fn copy_png_bytes_to_clipboard(png_bytes: &[u8]) -> PlatformResult<()> {
        let cropped = crate::capture::decode_png_to_cropped(png_bytes)?;
        crate::windows_capture::copy_image_to_clipboard_win32(
            cropped.width,
            cropped.height,
            &cropped.rgba,
        )
    }

    fn auto_paste_png_file(
        path: &std::path::Path,
        target: Option<&FrontmostWindowSnapshot>,
    ) -> PlatformResult<AutoPasteOutcome> {
        crate::copy_png_file_to_clipboard(path)?;
        Ok(focus_and_send_ctrl_v(target))
    }

    fn position_native_window_exact(
        raw_window_id: isize,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        activate: bool,
    ) {
        crate::windows_capture::position_native_window_exact_win32(
            raw_window_id,
            x,
            y,
            width,
            height,
            activate,
        );
    }

    fn set_native_window_opacity(raw_window_id: isize, alpha: f32) {
        crate::windows_capture::set_native_window_opacity_win32(raw_window_id, alpha);
    }

    fn show_pin_toolbar(pin_window_id: isize, toolbar_window_id: isize, width: f32, height: f32) {
        crate::windows_capture::show_pin_toolbar_win32(
            pin_window_id,
            toolbar_window_id,
            width,
            height,
        );
    }

    fn hide_pin_toolbar(pin_window_id: isize, toolbar_window_id: isize) {
        crate::windows_capture::hide_pin_toolbar_win32(pin_window_id, toolbar_window_id);
    }

    fn nudge_native_window(raw_window_id: isize, dx: f32, dy_down: f32) {
        crate::windows_capture::nudge_native_window_win32(raw_window_id, dx, dy_down);
    }

    fn extract_app_icons_batch(jobs: &[(String, std::path::PathBuf)], size_px: u32) -> usize {
        crate::windows_icons::extract_icons_batch(jobs, size_px)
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
        configure_edge_drawer_window_win32(raw_window_id, edge, width, height, visible);
    }

    fn show_and_focus_native_window(raw_window_id: isize, recenter: bool) {
        show_and_focus_native_window(raw_window_id, recenter);
    }

    fn hide_native_window(raw_window_id: isize, restore_target: Option<u64>) {
        hide_native_window(raw_window_id, restore_target);
    }

    fn list_work_monitors() -> Vec<MonitorInfo> {
        list_work_monitors_win32()
    }

    fn get_window_rect(target: &FrontmostWindowSnapshot) -> PlatformResult<WindowRect> {
        get_window_rect_win32(target)
    }

    fn set_window_rect(target: &FrontmostWindowSnapshot, rect: WindowRect) -> PlatformResult<()> {
        set_window_rect_win32(target, rect)
    }

    fn start_native_file_drag(
        raw_window_id: isize,
        paths: &[std::path::PathBuf],
    ) -> PlatformResult<()> {
        start_native_file_drag_win32(raw_window_id, paths)
    }

    fn save_secret(account: &str, secret: &[u8]) -> PlatformResult<()> {
        save_secret_dpapi(account, secret)
    }

    fn load_secret(account: &str) -> PlatformResult<Option<Vec<u8>>> {
        load_secret_dpapi(account)
    }

    fn delete_secret(account: &str) -> PlatformResult<()> {
        delete_secret_dpapi(account)
    }
}

fn secret_dpapi_path(account: &str) -> PlatformResult<std::path::PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(std::path::PathBuf::from))
        .ok_or_else(|| PlatformError::System("无法定位本机密钥存储目录".into()))?;
    let safe: String = account
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if safe.is_empty() {
        return Err(PlatformError::System("密钥账户名不能为空".into()));
    }
    Ok(base.join("Nookim").join("secrets").join(format!("{safe}.dpapi")))
}

fn save_secret_dpapi(account: &str, secret: &[u8]) -> PlatformResult<()> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptProtectData};

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;
    let path = secret_dpapi_path(account)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| PlatformError::System(format!("创建密钥目录失败: {e}")))?;
    }
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: secret.len() as u32,
        pbData: secret.as_ptr().cast_mut(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            null(),
            null(),
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 || out_blob.pbData.is_null() {
        return Err(PlatformError::System("DPAPI 加密写入失败".into()));
    }
    let encrypted = unsafe {
        std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec()
    };
    unsafe {
        LocalFree(out_blob.pbData.cast());
    }
    let tmp = path.with_extension("dpapi.tmp");
    std::fs::write(&tmp, &encrypted)
        .map_err(|e| PlatformError::System(format!("写入密钥临时文件失败: {e}")))?;
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
    std::fs::rename(&tmp, &path)
        .map_err(|e| PlatformError::System(format!("提交密钥文件失败: {e}")))
}

fn load_secret_dpapi(account: &str) -> PlatformResult<Option<Vec<u8>>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptUnprotectData};

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;
    let path = secret_dpapi_path(account)?;
    if !path.exists() {
        return Ok(None);
    }
    let encrypted = std::fs::read(&path)
        .map_err(|e| PlatformError::System(format!("读取密钥文件失败: {e}")))?;
    if encrypted.is_empty() {
        return Ok(None);
    }
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: encrypted.len() as u32,
        pbData: encrypted.as_ptr().cast_mut(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            null_mut(),
            null(),
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 || out_blob.pbData.is_null() {
        return Err(PlatformError::System("DPAPI 解密读取失败".into()));
    }
    let plain = unsafe {
        std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec()
    };
    unsafe {
        LocalFree(out_blob.pbData.cast());
    }
    Ok(Some(plain))
}

fn delete_secret_dpapi(account: &str) -> PlatformResult<()> {
    let path = secret_dpapi_path(account)?;
    if path.exists() {
        std::fs::remove_file(&path)
            .map_err(|e| PlatformError::System(format!("删除密钥文件失败: {e}")))?;
    }
    Ok(())
}
