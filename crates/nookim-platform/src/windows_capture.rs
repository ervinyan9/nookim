use std::ptr::{copy_nonoverlapping, null_mut};
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW,
    MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromPoint, ReleaseDC, SRCCOPY, SelectObject,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumChildWindows, EnumWindows, GetClassNameW, GetCursorPos, GetWindowRect,
    GetWindowThreadProcessId, HWND_TOPMOST, IsIconic, IsWindowVisible, SW_SHOW, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SetForegroundWindow, SetWindowPos, ShowWindow,
};

use crate::capture::{
    CapturedScreen, DetectedRect, DetectedWindow, encode_rgba_to_png,
};
use crate::windows::to_wide;
use crate::{PlatformError, PlatformResult};

const CF_DIB: u32 = 8;

/// 捕获鼠标当前所在显示器的完整物理画面（支持多屏混合 DPI 精确 1:1 像素对齐）。
pub fn capture_active_monitor_win32() -> PlatformResult<CapturedScreen> {
    unsafe {
        let mut cursor = POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&mut cursor);

        let hmon = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        if hmon.is_null() {
            return Err(PlatformError::System("无法定位当前光标所在显示器".into()));
        }

        let mut mi: MONITORINFOEXW = std::mem::zeroed();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmon, &mut mi.monitorInfo) == 0 {
            return Err(PlatformError::System("读取显示器几何信息失败".into()));
        }

        let rc = mi.monitorInfo.rcMonitor;
        let width = (rc.right - rc.left).max(1) as u32;
        let height = (rc.bottom - rc.top).max(1) as u32;

        let mut dpi_x: u32 = 96;
        let mut dpi_y: u32 = 96;
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale_factor = (dpi_x as f32 / 96.0).max(1.0);

        let screen_dc = GetDC(null_mut());
        if screen_dc.is_null() {
            return Err(PlatformError::System("获取屏幕 DC 失败".into()));
        }

        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_null() {
            ReleaseDC(null_mut(), screen_dc);
            return Err(PlatformError::System("创建内存 DC 失败".into()));
        }

        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = width as i32;
        bmi.bmiHeader.biHeight = -(height as i32); // top-down DIB
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bits_ptr: *mut core::ffi::c_void = null_mut();
        let hbmp = CreateDIBSection(
            screen_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            null_mut(),
            0,
        );
        if hbmp.is_null() || bits_ptr.is_null() {
            DeleteDC(mem_dc);
            ReleaseDC(null_mut(), screen_dc);
            return Err(PlatformError::System("创建截屏 DIB 位图失败".into()));
        }

        let old_obj = SelectObject(mem_dc, hbmp);
        let blt_ok = BitBlt(
            mem_dc,
            0,
            0,
            width as i32,
            height as i32,
            screen_dc,
            rc.left,
            rc.top,
            SRCCOPY | CAPTUREBLT,
        );

        let byte_len = (width as usize) * (height as usize) * 4;
        let mut rgba = vec![0u8; byte_len];
        if blt_ok != 0 {
            let src = std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len);
            for (s, d) in src.as_chunks::<4>().0.iter().zip(rgba.as_chunks_mut::<4>().0.iter_mut()) {
                d[0] = s[2]; // R
                d[1] = s[1]; // G
                d[2] = s[0]; // B
                d[3] = 255; // Opaque screen pixel
            }
        }

        SelectObject(mem_dc, old_obj);
        DeleteObject(hbmp);
        DeleteDC(mem_dc);
        ReleaseDC(null_mut(), screen_dc);

        if blt_ok == 0 {
            return Err(PlatformError::System("BitBlt 屏幕拷贝失败".into()));
        }

        let windows = snapshot_visible_windows(rc, width, height);

        Ok(CapturedScreen {
            monitor_x: rc.left,
            monitor_y: rc.top,
            width,
            height,
            scale_factor,
            rgba,
            cursor_x: cursor.x - rc.left,
            cursor_y: cursor.y - rc.top,
            windows,
        })
    }
}

struct EnumWindowsState {
    mon_rc: RECT,
    mon_w: u32,
    mon_h: u32,
    self_pid: u32,
    results: Vec<DetectedWindow>,
}

struct EnumChildrenState {
    mon_rc: RECT,
    parent_rc: DetectedRect,
    children: Vec<DetectedRect>,
}

/// 快照当前显示器内所有可见桌面窗口及子组件矩形（严格按 Z-order 从前到后，跳过隐藏/Cloaked/自身窗口）。
unsafe fn snapshot_visible_windows(mon_rc: RECT, mon_w: u32, mon_h: u32) -> Vec<DetectedWindow> {
    let mut state = EnumWindowsState {
        mon_rc,
        mon_w,
        mon_h,
        self_pid: unsafe { GetCurrentProcessId() },
        results: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_top_window_cb),
            (&mut state as *mut EnumWindowsState) as LPARAM,
        );
    }
    state.results
}

fn clip_rect_to_monitor(rc: RECT, mon_rc: RECT) -> Option<DetectedRect> {
    let left = rc.left.max(mon_rc.left);
    let top = rc.top.max(mon_rc.top);
    let right = rc.right.min(mon_rc.right);
    let bottom = rc.bottom.min(mon_rc.bottom);
    if right <= left || bottom <= top {
        return None;
    }
    let w = (right - left) as u32;
    let h = (bottom - top) as u32;
    if w < 24 || h < 24 {
        return None;
    }
    Some(DetectedRect {
        x: left - mon_rc.left,
        y: top - mon_rc.top,
        width: w,
        height: h,
    })
}

unsafe extern "system" fn enum_top_window_cb(hwnd: HWND, lparam: LPARAM) -> i32 {
    let state = unsafe { &mut *(lparam as *mut EnumWindowsState) };
    if state.results.len() >= 24 {
        return 0;
    }
    unsafe {
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return 1;
        }
        // 跳过 Nookim 自身进程窗口
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == state.self_pid {
            return 1;
        }
        // 跳过 UWP 虚拟桌面/后台 Cloaked 幽灵窗口
        let mut cloaked: u32 = 0;
        let hr = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            (&mut cloaked as *mut u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
        if hr == 0 && cloaked != 0 {
            return 1;
        }
        // 跳过桌面壁纸宿主（Progman / WorkerW）与输入法幽灵窗
        let mut class_buf = [0u16; 64];
        let class_len = GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32);
        if class_len > 0 {
            let class_name = String::from_utf16_lossy(&class_buf[..class_len as usize]);
            if matches!(
                class_name.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Windows.UI.Core.CoreWindow"
                    | "EdgeUiInputTopWndClass"
                    | "DummyDWMListenerWindow"
            ) {
                return 1;
            }
        }

        let mut frame = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let got_ext = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&mut frame as *mut RECT).cast(),
            std::mem::size_of::<RECT>() as u32,
        ) == 0;
        if !got_ext && GetWindowRect(hwnd, &mut frame) == 0 {
            return 1;
        }

        let Some(clipped) = clip_rect_to_monitor(frame, state.mon_rc) else {
            return 1;
        };
        // 跳过完全盖满全屏的透明覆盖壳（避免阻断下方所有真实窗口），真实最大化窗口保留
        if clipped.width >= state.mon_w && clipped.height >= state.mon_h && state.results.is_empty()
        {
            // 允许保留但继续找子组件
        }

        // 仅对最靠前的 12 个顶层窗口枚举可见子组件矩形，确保毫秒级速度
        let mut children = Vec::new();
        if state.results.len() < 12 {
            let mut child_state = EnumChildrenState {
                mon_rc: state.mon_rc,
                parent_rc: clipped,
                children: Vec::new(),
            };
            let _ = EnumChildWindows(
                hwnd,
                Some(enum_child_window_cb),
                (&mut child_state as *mut EnumChildrenState) as LPARAM,
            );
            children = child_state.children;
        }

        state.results.push(DetectedWindow {
            rect: clipped,
            children,
        });
    }
    1
}

unsafe extern "system" fn enum_child_window_cb(hwnd: HWND, lparam: LPARAM) -> i32 {
    let state = unsafe { &mut *(lparam as *mut EnumChildrenState) };
    if state.children.len() >= 32 {
        return 0;
    }
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetWindowRect(hwnd, &mut rc) == 0 {
            return 1;
        }
        let Some(clipped) = clip_rect_to_monitor(rc, state.mon_rc) else {
            return 1;
        };
        // 必须落在父窗内且明显小于父窗（避免与父窗重复）
        let parent = state.parent_rc;
        if clipped.width >= parent.width.saturating_sub(6)
            && clipped.height >= parent.height.saturating_sub(6)
        {
            return 1;
        }
        if clipped.width < 28 || clipped.height < 24 {
            return 1;
        }
        state.children.push(clipped);
    }
    1
}

/// 将 RGBA8888 图像同时以 `CF_DIB` 与 `PNG` 两种格式写入 Windows 剪贴板，确保微信/飞书/VS Code/浏览器全兼容。
pub fn copy_image_to_clipboard_win32(width: u32, height: u32, rgba: &[u8]) -> PlatformResult<()> {
    let png_bytes = encode_rgba_to_png(width, height, rgba)?;
    let dib_bytes = build_cf_dib_32(width, height, rgba);

    unsafe {
        let mut opened = false;
        for _ in 0..8 {
            if OpenClipboard(null_mut()) != 0 {
                opened = true;
                break;
            }
            thread::sleep(Duration::from_millis(12));
        }
        if !opened {
            return Err(PlatformError::System("剪贴板正被其他应用占用".into()));
        }

        EmptyClipboard();

        // 1) 写入标准 CF_DIB（所有原生 Win32 应用、画图、微信、QQ 首选）
        let dib_ok = write_clipboard_format_bytes(CF_DIB, &dib_bytes);

        // 2) 额外写入 PNG 格式（飞书、Notion、Chrome、VS Code 无损透明首选）
        let png_fmt_name = to_wide("PNG");
        let png_fmt = RegisterClipboardFormatW(png_fmt_name.as_ptr());
        if png_fmt != 0 {
            let _ = write_clipboard_format_bytes(png_fmt, &png_bytes);
        }

        CloseClipboard();

        if !dib_ok {
            return Err(PlatformError::System("写入剪贴板 CF_DIB 图像失败".into()));
        }
        Ok(())
    }
}

unsafe fn write_clipboard_format_bytes(format: u32, data: &[u8]) -> bool {
    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE, data.len());
        if hmem.is_null() {
            return false;
        }
        let dst = GlobalLock(hmem);
        if dst.is_null() {
            return false;
        }
        copy_nonoverlapping(data.as_ptr(), dst.cast::<u8>(), data.len());
        GlobalUnlock(hmem);
        !SetClipboardData(format, hmem).is_null()
    }
}

fn build_cf_dib_32(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let header_size = std::mem::size_of::<BITMAPINFOHEADER>();
    let pixel_bytes = (width as usize) * (height as usize) * 4;
    let mut out = vec![0u8; header_size + pixel_bytes];

    let mut hdr: BITMAPINFOHEADER = unsafe { std::mem::zeroed() };
    hdr.biSize = header_size as u32;
    hdr.biWidth = width as i32;
    hdr.biHeight = height as i32; // bottom-up standard CF_DIB
    hdr.biPlanes = 1;
    hdr.biBitCount = 32;
    hdr.biCompression = BI_RGB;
    hdr.biSizeImage = pixel_bytes as u32;

    unsafe {
        copy_nonoverlapping(
            (&hdr as *const BITMAPINFOHEADER).cast::<u8>(),
            out.as_mut_ptr(),
            header_size,
        );
    }

    let w = width as usize;
    let h = height as usize;
    let row_bytes = w * 4;
    for y in 0..h {
        let src_row = (h - 1 - y) * row_bytes;
        let dst_row = header_size + y * row_bytes;
        let src_slice = &rgba[src_row..src_row + row_bytes];
        let dst_slice = &mut out[dst_row..dst_row + row_bytes];
        for (s, d) in src_slice
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst_slice.as_chunks_mut::<4>().0.iter_mut())
        {
            d[0] = s[2]; // B
            d[1] = s[1]; // G
            d[2] = s[0]; // R
            d[3] = s[3]; // A
        }
    }
    out
}

/// 将无边框原生窗口精确放置到指定的物理像素矩形并置顶（用于全屏冻结截屏层与原地桌面钉图）。
pub fn position_native_window_exact_win32(
    raw_hwnd: isize,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    activate: bool,
) {
    let hwnd = raw_hwnd as HWND;
    if hwnd.is_null() {
        return;
    }
    unsafe {
        let flags = if activate {
            SWP_SHOWWINDOW
        } else {
            SWP_SHOWWINDOW | SWP_NOACTIVATE
        };
        SetWindowPos(hwnd, HWND_TOPMOST, x, y, width.max(32), height.max(32), flags);
        if activate {
            ShowWindow(hwnd, SW_SHOW);
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_capture_returns_non_empty_pixels_and_detected_windows() {
        let screen = capture_active_monitor_win32().expect("capture active monitor");
        assert!(screen.width > 0 && screen.height > 0);
        assert_eq!(
            screen.rgba.len(),
            (screen.width as usize) * (screen.height as usize) * 4
        );
        // 抽样检查捕获画面非全白/全黑
        let mut distinct = std::collections::HashSet::new();
        for chunk in screen.rgba.as_chunks::<4>().0.iter().step_by(997) {
            distinct.insert((chunk[0], chunk[1], chunk[2]));
            if distinct.len() >= 10 {
                break;
            }
        }
        println!(
            "CAPTURE_OK: {}x{} scale={:.2}x windows={} sampled_colors={}",
            screen.width,
            screen.height,
            screen.scale_factor,
            screen.windows.len(),
            distinct.len()
        );
        assert!(distinct.len() >= 2, "captured desktop should contain real colors");
    }
}
