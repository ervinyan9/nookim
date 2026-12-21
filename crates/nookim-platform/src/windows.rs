use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::process::Command;
use std::ptr::{copy_nonoverlapping, null, null_mut};
use std::thread;
use std::time::Duration;

use nookim_sdk::{
    PermissionItem, PermissionKind, PermissionReport, PermissionState, TargetPrivilege,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM,
    POINT, RECT, SYSTEMTIME,
};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
    MONITORINFOEXW, MonitorFromPoint,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, CreateMutexW, GetCurrentThreadId, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_CONTROL, VK_MENU,
    VK_SHIFT, VK_V,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, FindWindowW, GWL_EXSTYLE, GetCursorPos,
    GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId,
    HWND_TOPMOST, IsWindow, PostMessageW, SW_HIDE, SW_SHOW, SW_SHOWNORMAL, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};

use crate::windows_daemon::{DAEMON_WINDOW_CLASS, WM_NOOKIM_WAKE};
use crate::{
    AutoPasteOutcome, FrontmostWindowSnapshot, MonitorInfo, NOOKIM_INJECT_EXTRA_INFO,
    PlatformError, PlatformHal, PlatformResult,
};

const CF_UNICODETEXT: u32 = 13;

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
                PostMessageW(existing, WM_NOOKIM_WAKE, 0, 0);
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
            let win_w = (rect.right - rect.left).max(400);

            let mut cursor = POINT { x: 0, y: 0 };
            let _ = GetCursorPos(&mut cursor);
            let hmon = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);

            let mut mon_info: MONITORINFOEXW = std::mem::zeroed();
            mon_info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(hmon, &mut mon_info.monitorInfo) != 0 {
                let work = mon_info.monitorInfo.rcWork;
                let work_w = work.right - work.left;
                let work_h = work.bottom - work.top;
                let x = work.left + (work_w - win_w) / 2;
                // 顶部约 18% 处（收起与向下展开时顶栏锚点稳定不跳动）
                let y = work.top + (work_h as f32 * 0.18) as i32;
                let clamped_y = y.max(work.top + 48);
                SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    x,
                    clamped_y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_SHOWWINDOW,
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
        let fg = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let fg_tid = if fg.is_null() {
            0
        } else {
            GetWindowThreadProcessId(fg, null_mut())
        };

        let attached = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(fg_tid, cur_tid, 1) != 0;
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(fg_tid, cur_tid, 0);
        }
    }
}

pub fn snapshot_frontmost_win32() -> FrontmostWindowSnapshot {
    unsafe {
        let hwnd = GetForegroundWindow();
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

        let proc_handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if proc_handle.is_null() {
            let err = GetLastError();
            let privilege = if err == ERROR_ACCESS_DENIED {
                // asInvoker 进程访问管理员进程返回 ACCESS_DENIED，属于典型 UIPI 边界
                TargetPrivilege::Elevated
            } else {
                TargetPrivilege::Unknown
            };
            return FrontmostWindowSnapshot {
                app_name: if privilege == TargetPrivilege::Elevated {
                    format!("Elevated(PID:{pid})")
                } else {
                    format!("PID:{pid}")
                },
                pid: Some(pid),
                window_id: Some(hwnd as usize as u64),
                privilege,
            };
        }

        let mut name_buf = vec![0u16; 512];
        let mut size = name_buf.len() as u32;
        let app_name =
            if QueryFullProcessImageNameW(proc_handle, 0, name_buf.as_mut_ptr(), &mut size) != 0 {
                let full = String::from_utf16_lossy(&name_buf[..size as usize]);
                Path::new(&full)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(ToString::to_string)
                    .unwrap_or(full)
            } else {
                format!("PID:{pid}")
            };

        let mut privilege = TargetPrivilege::Standard;
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(proc_handle, TOKEN_QUERY, &mut token) != 0 {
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
            CloseHandle(token);
        } else if GetLastError() == ERROR_ACCESS_DENIED {
            privilege = TargetPrivilege::Elevated;
        }

        CloseHandle(proc_handle);

        FrontmostWindowSnapshot {
            app_name,
            pid: Some(pid),
            window_id: Some(hwnd as usize as u64),
            privilege,
        }
    }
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
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = Command::new("curl.exe")
        .args(["-s", "--max-time", "4", "https://wttr.in/?format=%t"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let cleaned = raw.trim_start_matches('+').to_string();
    if cleaned.is_empty() || cleaned.len() > 10 || !cleaned.contains('°') {
        return None;
    }
    Some(cleaned)
}

pub fn clipboard_sequence_number() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

fn open_clipboard_with_retry() -> PlatformResult<()> {
    for _ in 0..6 {
        if unsafe { OpenClipboard(null_mut()) } != 0 {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(10));
    }
    Err(PlatformError::System(
        "OpenClipboard failed after retries".into(),
    ))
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
            CloseClipboard();
            return Err(PlatformError::System("GlobalLock failed".into()));
        }
        copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        GlobalUnlock(hmem);

        if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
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
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: if key_up { KEYEVENTF_KEYUP } else { 0 },
                    time: 0,
                    dwExtraInfo: NOOKIM_INJECT_EXTRA_INFO,
                },
            },
        }
    }

    // 先安全释放可能残留的修饰键，避免误触 Alt+Ctrl+V 或 Shift+Ctrl+V
    let inputs = [
        key_input(VK_MENU, true),
        key_input(VK_SHIFT, true),
        key_input(VK_CONTROL, false),
        key_input(VK_V, false),
        key_input(VK_V, true),
        key_input(VK_CONTROL, true),
    ];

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
const AUTOSTART_VALUE_NAME: &str = "Nookim";

pub fn is_autostart_enabled() -> bool {
    let subkey = to_wide(AUTOSTART_RUN_SUBKEY);
    let value_name = to_wide(AUTOSTART_VALUE_NAME);
    let mut hkey: HKEY = null_mut();
    unsafe {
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
        let exists = RegQueryValueExW(
            hkey,
            value_name.as_ptr(),
            null(),
            null_mut(),
            null_mut(),
            &mut data_len,
        ) == 0;
        RegCloseKey(hkey);
        exists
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
        let res = if target.starts_with("shell:") {
            // Windows UWP / MSIX 应用通过 explorer.exe shell:AppsFolder\<AUMID> 官方通路拉起
            let explorer = to_wide("explorer.exe");
            let arg = to_wide(target);
            unsafe {
                ShellExecuteW(
                    null_mut(),
                    op.as_ptr(),
                    explorer.as_ptr(),
                    arg.as_ptr(),
                    null(),
                    SW_SHOWNORMAL,
                )
            }
        } else {
            let file = to_wide(target);
            unsafe {
                ShellExecuteW(
                    null_mut(),
                    op.as_ptr(),
                    file.as_ptr(),
                    null(),
                    null(),
                    SW_SHOWNORMAL,
                )
            }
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
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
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

        let snap = match target {
            Some(s) => s.clone(),
            None => snapshot_frontmost_win32(),
        };

        if snap.privilege == TargetPrivilege::Elevated {
            return Ok(AutoPasteOutcome::FallbackCopied(
                "目标为高权限窗口：已复制，请手动 Ctrl+V 粘贴".into(),
            ));
        }

        if let Some(target_id) = snap.window_id {
            let hwnd = target_id as usize as HWND;
            unsafe {
                if !hwnd.is_null() && IsWindow(hwnd) != 0 {
                    let _ = SetForegroundWindow(hwnd);
                }
            }
        }

        thread::sleep(Duration::from_millis(45));
        match send_ctrl_v_injected() {
            Ok(()) => Ok(AutoPasteOutcome::Pasted),
            Err(_) => Ok(AutoPasteOutcome::FallbackCopied(
                "已复制，请手动粘贴".into(),
            )),
        }
    }

    fn run_shell_command(&self, command: &str) -> PlatformResult<(i32, String)> {
        let output = Command::new("powershell")
            .args(["-NoProfile", "-Command", command])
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
