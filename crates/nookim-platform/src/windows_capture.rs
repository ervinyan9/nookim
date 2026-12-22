use std::collections::HashMap;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
    DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
    DXGI_MODE_ROTATION_IDENTITY, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIDevice, IDXGIOutput1, IDXGIOutput5,
    IDXGIResource,
};
use windows::core::Interface;
use windows_sys::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SDR_WHITE_LEVEL, DISPLAYCONFIG_SOURCE_DEVICE_NAME, DisplayConfigGetDeviceInfo,
    GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows_sys::Win32::Foundation::{GlobalFree, HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CLOAKED, DWMWA_COLOR_NONE, DWMWA_EXTENDED_FRAME_BOUNDS,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUNDSMALL, DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{
    BI_BITFIELDS, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BITMAPV5HEADER, BitBlt, CAPTUREBLT,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC,
    GetMonitorInfoW, LCS_GM_IMAGES, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromPoint,
    MonitorFromWindow, ReleaseDC, SRCCOPY, SelectObject,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CHILDID_SELF, EVENT_OBJECT_LOCATIONCHANGE, EnumChildWindows, EnumWindows,
    GWL_EXSTYLE, GWLP_HWNDPARENT, GetClassNameW, GetCursorPos, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, HWND_TOPMOST, IsIconic, IsWindow, IsWindowVisible, LWA_ALPHA,
    OBJID_WINDOW, SW_SHOW, SWP_FRAMECHANGED, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetForegroundWindow, SetLayeredWindowAttributes,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WINEVENT_OUTOFCONTEXT, WS_EX_APPWINDOW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

use crate::capture::{
    CapturedScreen, DetectedRect, DetectedWindow, compute_pin_toolbar_origin_top_down,
    encode_rgba_to_png,
};
use crate::windows::{is_clipboard_excluded, to_wide};
use crate::windows_daemon::clipboard_owner_hwnd;
use crate::{ClipboardImageData, PlatformError, PlatformResult};

const CF_DIB: u32 = 8;
const CF_DIBV5: u32 = 17;
const LCS_SRGB: u32 = 0x7352_4742;

/// 捕获鼠标当前所在显示器的完整物理画面（优先 DXGI Desktop Duplication，失败回退 GDI BitBlt）。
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

        let rgba = match try_capture_monitor_dxgi(hmon, &mi.szDevice, width, height) {
            Some(buf) => buf,
            None => capture_monitor_gdi_bitblt(rc, width, height)?,
        };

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

fn try_capture_monitor_dxgi(
    hmon: windows_sys::Win32::Graphics::Gdi::HMONITOR,
    device_name: &[u16; 32],
    expected_width: u32,
    expected_height: u32,
) -> Option<Vec<u8>> {
    unsafe {
        #[cfg(debug_assertions)]
        let start_setup = Instant::now();
        let mut device_opt: Option<ID3D11Device> = None;
        let mut context_opt: Option<ID3D11DeviceContext> = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device_opt),
            None,
            Some(&mut context_opt),
        )
        .ok()?;
        let device = device_opt?;
        let context = context_opt?;

        let dxgi_device: IDXGIDevice = device.cast().ok()?;
        let adapter = dxgi_device.GetAdapter().ok()?;

        let target_hmon = hmon as *mut core::ffi::c_void;
        let mut matched_output = None;
        let mut idx = 0u32;
        while let Ok(output) = adapter.EnumOutputs(idx) {
            if let Ok(desc) = output.GetDesc()
                && desc.Monitor.0 == target_hmon
            {
                if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY {
                    return None;
                }
                matched_output = Some(output);
                break;
            }
            idx += 1;
        }
        let output = matched_output?;
        let supported_formats: [DXGI_FORMAT; 3] = [
            DXGI_FORMAT_B8G8R8A8_UNORM,
            DXGI_FORMAT_R8G8B8A8_UNORM,
            DXGI_FORMAT_R16G16B16A16_FLOAT,
        ];
        // 优先使用 IDXGIOutput5::DuplicateOutput1（Win10 1607+）以原生支持 HDR scRGB FP16，失败回退 DuplicateOutput。
        let dupl = match output.cast::<IDXGIOutput5>() {
            Ok(output5) => output5
                .DuplicateOutput1(&device, 0, &supported_formats)
                .or_else(|_| {
                    let output1: IDXGIOutput1 = output.cast()?;
                    output1.DuplicateOutput(&device)
                })
                .ok()?,
            Err(_) => {
                let output1: IDXGIOutput1 = output.cast().ok()?;
                output1.DuplicateOutput(&device).ok()?
            }
        };
        #[cfg(debug_assertions)]
        let setup_ms = start_setup.elapsed().as_millis();

        let start_acquire = Instant::now();
        let deadline = start_acquire + Duration::from_millis(250);
        let mut acquired_tex: Option<ID3D11Texture2D> = None;
        let mut acquired_format = DXGI_FORMAT_B8G8R8A8_UNORM;

        loop {
            let remaining = deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as u32;
            if remaining == 0 {
                break;
            }
            let timeout_ms = remaining.min(100);
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource_opt: Option<IDXGIResource> = None;
            if let Err(err) = dupl.AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource_opt)
            {
                if err.code() != DXGI_ERROR_WAIT_TIMEOUT || Instant::now() >= deadline {
                    break;
                }
                continue;
            }
            let Some(resource) = resource_opt else {
                let _ = dupl.ReleaseFrame();
                if Instant::now() >= deadline {
                    break;
                }
                continue;
            };

            let Ok(tex) = resource.cast::<ID3D11Texture2D>() else {
                let _ = dupl.ReleaseFrame();
                return None;
            };
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut desc);
            let format_ok = matches!(
                desc.Format,
                DXGI_FORMAT_B8G8R8A8_UNORM
                    | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
                    | DXGI_FORMAT_R8G8B8A8_UNORM
                    | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
                    | DXGI_FORMAT_R16G16B16A16_FLOAT
            );
            if desc.Width != expected_width || desc.Height != expected_height || !format_ok {
                let _ = dupl.ReleaseFrame();
                return None;
            }
            acquired_format = desc.Format;
            acquired_tex = Some(tex);
            break;
        }
        #[cfg(debug_assertions)]
        let acquire_ms = start_acquire.elapsed().as_millis();

        let Some(desktop_tex) = acquired_tex else {
            #[cfg(debug_assertions)]
            eprintln!(
                "[nookim-dxgi] setup={setup_ms}ms acquire={acquire_ms}ms fallback=no_frame"
            );
            return None;
        };

        let is_fp16 = acquired_format == DXGI_FORMAT_R16G16B16A16_FLOAT;
        let is_rgba = matches!(
            acquired_format,
            DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
        );

        #[cfg(debug_assertions)]
        eprintln!(
            "[nookim-dxgi] setup={setup_ms}ms acquire={acquire_ms}ms fmt={:?} ok",
            acquired_format
        );

        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: expected_width,
            Height: expected_height,
            MipLevels: 1,
            ArraySize: 1,
            Format: acquired_format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging_opt: Option<ID3D11Texture2D> = None;
        let create_ok = device
            .CreateTexture2D(&staging_desc, None, Some(&mut staging_opt))
            .is_ok();
        let staging = if create_ok { staging_opt } else { None };
        let Some(staging) = staging else {
            let _ = dupl.ReleaseFrame();
            return None;
        };

        context.CopyResource(&staging, &desktop_tex);
        let _ = dupl.ReleaseFrame();

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .is_err()
            || mapped.pData.is_null()
        {
            return None;
        }

        let w = expected_width as usize;
        let h = expected_height as usize;
        let pitch = mapped.RowPitch as usize;
        let row_bytes = w * 4;
        let src_row_bytes = if is_fp16 { w * 8 } else { row_bytes };
        if pitch < src_row_bytes {
            context.Unmap(&staging, 0);
            return None;
        }

        let mut rgba = vec![0u8; row_bytes * h];
        let src_base = mapped.pData.cast::<u8>();
        if is_fp16 {
            let white_scale = sdr_white_scale_for_device(device_name);
            let inv_white = 1.0 / white_scale;
            for y in 0..h {
                let src_row = std::slice::from_raw_parts(src_base.add(y * pitch), src_row_bytes);
                let dst_row = &mut rgba[y * row_bytes..(y + 1) * row_bytes];
                for (s, d) in src_row
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    let r = f16_to_f32(u16::from_le_bytes([s[0], s[1]])) * inv_white;
                    let g = f16_to_f32(u16::from_le_bytes([s[2], s[3]])) * inv_white;
                    let b = f16_to_f32(u16::from_le_bytes([s[4], s[5]])) * inv_white;
                    d[0] = linear_to_srgb_u8(r);
                    d[1] = linear_to_srgb_u8(g);
                    d[2] = linear_to_srgb_u8(b);
                    d[3] = 255;
                }
            }
        } else {
            for y in 0..h {
                let src_row = std::slice::from_raw_parts(src_base.add(y * pitch), row_bytes);
                let dst_row = &mut rgba[y * row_bytes..(y + 1) * row_bytes];
                for (s, d) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    if is_rgba {
                        d[0] = s[0];
                        d[1] = s[1];
                        d[2] = s[2];
                    } else {
                        d[0] = s[2];
                        d[1] = s[1];
                        d[2] = s[0];
                    }
                    d[3] = 255;
                }
            }
        }
        context.Unmap(&staging, 0);
        Some(rgba)
    }
}

fn sdr_white_scale_for_device(device_name: &[u16; 32]) -> f32 {
    unsafe {
        let mut path_count = 0u32;
        let mut mode_count = 0u32;
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
            != 0
            || path_count == 0
        {
            return 1.0;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut path_count,
            paths.as_mut_ptr(),
            &mut mode_count,
            modes.as_mut_ptr(),
            null_mut(),
        ) != 0
        {
            return 1.0;
        }
        let target_len = device_name
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(device_name.len());
        let target = &device_name[..target_len];

        for path in &paths[..path_count as usize] {
            let mut src_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo(&mut src_name.header) != 0 {
                continue;
            }
            let cur_len = src_name
                .viewGdiDeviceName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(src_name.viewGdiDeviceName.len());
            if &src_name.viewGdiDeviceName[..cur_len] != target {
                continue;
            }

            let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                    size: std::mem::size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                SDRWhiteLevel: 1000,
            };
            if DisplayConfigGetDeviceInfo(&mut white.header) == 0 && white.SDRWhiteLevel >= 1000 {
                return (white.SDRWhiteLevel as f32) / 1000.0;
            }
            break;
        }
    }
    1.0
}

fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = (bits >> 10) & 0x1F;
    let mant = (bits & 0x03FF) as u32;
    let out_bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            let mut m = mant;
            let mut e: i32 = -14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03FF;
            sign | (((e + 127) as u32) << 23) | (m << 13)
        }
    } else if exp == 31 {
        sign | 0x7F80_0000 | (mant << 13)
    } else {
        sign | (((exp as i32 - 15 + 127) as u32) << 23) | (mant << 13)
    };
    f32::from_bits(out_bits)
}

fn linear_to_srgb_u8(v: f32) -> u8 {
    if !v.is_finite() || v <= 0.0 {
        return 0;
    }
    let c = v.min(1.0);
    let srgb = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (srgb * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

unsafe fn capture_monitor_gdi_bitblt(rc: RECT, width: u32, height: u32) -> PlatformResult<Vec<u8>> {
    unsafe {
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
        Ok(rgba)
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

/// 将 RGBA8888 图像同时以 `CF_DIBV5`、`CF_DIB` 与 `PNG` 写入 Windows 剪贴板，
/// 保留 Alpha/sRGB 信息并规避系统 `BI_BITFIELDS`→`CF_DIB` 自动合成偏移问题。
pub fn copy_image_to_clipboard_win32(width: u32, height: u32, rgba: &[u8]) -> PlatformResult<()> {
    let png_bytes = encode_rgba_to_png(width, height, rgba)?;
    let dibv5_bytes = build_cf_dibv5_32(width, height, rgba);
    let dib_bytes = build_cf_dib_32(width, height, rgba);

    unsafe {
        let owner = clipboard_owner_hwnd();
        let mut opened = false;
        for _ in 0..8 {
            if OpenClipboard(owner) != 0 {
                opened = true;
                break;
            }
            thread::sleep(Duration::from_millis(12));
        }
        if !opened {
            return Err(PlatformError::System("剪贴板正被其他应用占用".into()));
        }

        EmptyClipboard();

        let dibv5_ok = write_clipboard_format_bytes(CF_DIBV5, &dibv5_bytes);
        let dib_ok = write_clipboard_format_bytes(CF_DIB, &dib_bytes);

        let png_fmt_name = to_wide("PNG");
        let png_fmt = RegisterClipboardFormatW(png_fmt_name.as_ptr());
        if png_fmt != 0 {
            let _ = write_clipboard_format_bytes(png_fmt, &png_bytes);
        }

        CloseClipboard();

        if !dibv5_ok && !dib_ok {
            return Err(PlatformError::System(
                "写入剪贴板 CF_DIBV5/CF_DIB 图像失败".into(),
            ));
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
            GlobalFree(hmem);
            return false;
        }
        copy_nonoverlapping(data.as_ptr(), dst.cast::<u8>(), data.len());
        GlobalUnlock(hmem);
        if SetClipboardData(format, hmem).is_null() {
            GlobalFree(hmem);
            return false;
        }
        true
    }
}

unsafe fn read_clipboard_format_bytes(format: u32) -> Option<Vec<u8>> {
    unsafe {
        if IsClipboardFormatAvailable(format) == 0 {
            return None;
        }
        let hdata = GetClipboardData(format);
        if hdata.is_null() {
            return None;
        }
        let size = GlobalSize(hdata);
        if size == 0 {
            return None;
        }
        let ptr = GlobalLock(hdata);
        if ptr.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), size).to_vec();
        GlobalUnlock(hdata);
        Some(bytes)
    }
}

pub fn read_clipboard_image_win32() -> PlatformResult<Option<ClipboardImageData>> {
    let raw_payload = unsafe {
        let owner = clipboard_owner_hwnd();
        let mut opened = false;
        for _ in 0..6 {
            if OpenClipboard(owner) != 0 {
                opened = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        if !opened {
            return Err(PlatformError::System(
                "OpenClipboard failed after retries".into(),
            ));
        }
        if is_clipboard_excluded() {
            CloseClipboard();
            return Ok(None);
        }

        let png_fmt_name = to_wide("PNG");
        let png_fmt = RegisterClipboardFormatW(png_fmt_name.as_ptr());
        let found = if png_fmt != 0
            && let Some(bytes) = read_clipboard_format_bytes(png_fmt)
        {
            Some((true, bytes))
        } else if let Some(bytes) = read_clipboard_format_bytes(CF_DIBV5) {
            Some((false, bytes))
        } else {
            read_clipboard_format_bytes(CF_DIB).map(|bytes| (false, bytes))
        };
        CloseClipboard();
        found
    };

    let Some((is_png, bytes)) = raw_payload else {
        return Ok(None);
    };
    if is_png {
        let decoder = png::Decoder::new(std::io::Cursor::new(&bytes));
        if let Ok(reader) = decoder.read_info() {
            let info = reader.info();
            if info.width > 0 && info.height > 0 {
                return Ok(Some(ClipboardImageData {
                    width: info.width,
                    height: info.height,
                    png_bytes: bytes,
                }));
            }
        }
        return Ok(None);
    }

    Ok(decode_dib_to_png(&bytes))
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i32_le(bytes: &[u8], offset: usize) -> Option<i32> {
    read_u32_le(bytes, offset).map(|v| v as i32)
}

fn extract_channel(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max_val = mask >> shift;
    let raw = (pixel & mask) >> shift;
    if max_val == 255 {
        raw as u8
    } else if max_val == 0 {
        0
    } else {
        ((u64::from(raw) * 255 + u64::from(max_val) / 2) / u64::from(max_val)).min(255) as u8
    }
}

fn decode_dib_to_png(dib: &[u8]) -> Option<ClipboardImageData> {
    let bi_size = read_u32_le(dib, 0)? as usize;
    if bi_size < 40 || dib.len() < bi_size {
        return None;
    }
    let raw_w = read_i32_le(dib, 4)?;
    let raw_h = read_i32_le(dib, 8)?;
    let bit_count = read_u16_le(dib, 14)?;
    let compression = read_u32_le(dib, 16)?;
    let clr_used = read_u32_le(dib, 32)? as usize;

    if raw_w <= 0 || raw_h == 0 {
        return None;
    }
    let width = raw_w as u32;
    let height = raw_h.unsigned_abs();
    if width > 16_384 || height > 16_384 {
        return None;
    }
    let top_down = raw_h < 0;

    let mut pixel_offset = bi_size;
    let (r_mask, g_mask, b_mask, a_mask) = if compression == BI_BITFIELDS {
        if bi_size >= 52 {
            let r = read_u32_le(dib, 40)?;
            let g = read_u32_le(dib, 44)?;
            let b = read_u32_le(dib, 48)?;
            let a = if bi_size >= 56 {
                read_u32_le(dib, 52).unwrap_or(0)
            } else {
                0
            };
            (r, g, b, a)
        } else {
            let r = read_u32_le(dib, bi_size)?;
            let g = read_u32_le(dib, bi_size + 4)?;
            let b = read_u32_le(dib, bi_size + 8)?;
            pixel_offset = bi_size.checked_add(12)?;
            (r, g, b, 0)
        }
    } else {
        (0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000)
    };

    if clr_used > 0 {
        pixel_offset = pixel_offset.checked_add(clr_used.checked_mul(4)?)?;
    }

    let w = width as usize;
    let h = height as usize;
    let mut rgba = vec![0u8; w.checked_mul(h)?.checked_mul(4)?];

    match (bit_count, compression) {
        (32, BI_RGB | BI_BITFIELDS) => {
            let stride = w.checked_mul(4)?;
            let required = pixel_offset.checked_add(stride.checked_mul(h)?)?;
            if dib.len() < required {
                return None;
            }
            let mut has_nonzero_alpha = false;
            for y in 0..h {
                let src_y = if top_down { y } else { h - 1 - y };
                let src_row = &dib[pixel_offset + src_y * stride..pixel_offset + (src_y + 1) * stride];
                let dst_row = &mut rgba[y * stride..(y + 1) * stride];
                for (s, d) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    if compression == BI_BITFIELDS {
                        let px = u32::from_le_bytes(*s);
                        d[0] = extract_channel(px, r_mask);
                        d[1] = extract_channel(px, g_mask);
                        d[2] = extract_channel(px, b_mask);
                        d[3] = if a_mask != 0 {
                            extract_channel(px, a_mask)
                        } else {
                            255
                        };
                    } else {
                        d[0] = s[2];
                        d[1] = s[1];
                        d[2] = s[0];
                        d[3] = s[3];
                    }
                    if d[3] != 0 {
                        has_nonzero_alpha = true;
                    }
                }
            }
            if !has_nonzero_alpha {
                for px in rgba.as_chunks_mut::<4>().0.iter_mut() {
                    px[3] = 255;
                }
            }
        }
        (24, BI_RGB) => {
            let stride = w.checked_mul(3)?.checked_add(3)? & !3;
            let required = pixel_offset.checked_add(stride.checked_mul(h)?)?;
            if dib.len() < required {
                return None;
            }
            let dst_stride = w.checked_mul(4)?;
            for y in 0..h {
                let src_y = if top_down { y } else { h - 1 - y };
                let src_row = &dib[pixel_offset + src_y * stride..pixel_offset + src_y * stride + w * 3];
                let dst_row = &mut rgba[y * dst_stride..(y + 1) * dst_stride];
                for (s, d) in src_row
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = 255;
                }
            }
        }
        _ => return None,
    }

    let png_bytes = encode_rgba_to_png(width, height, &rgba).ok()?;
    Some(ClipboardImageData {
        width,
        height,
        png_bytes,
    })
}

fn write_bottom_up_bgra(out: &mut [u8], width: u32, height: u32, rgba: &[u8]) {
    let w = width as usize;
    let h = height as usize;
    let row_bytes = w * 4;
    for y in 0..h {
        let src_row = (h - 1 - y) * row_bytes;
        let dst_row = y * row_bytes;
        let src_slice = &rgba[src_row..src_row + row_bytes];
        let dst_slice = &mut out[dst_row..dst_row + row_bytes];
        for (s, d) in src_slice
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst_slice.as_chunks_mut::<4>().0.iter_mut())
        {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = s[3];
        }
    }
}

fn build_cf_dibv5_32(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let header_size = std::mem::size_of::<BITMAPV5HEADER>();
    let pixel_bytes = (width as usize) * (height as usize) * 4;
    let mut out = vec![0u8; header_size + pixel_bytes];

    let hdr = BITMAPV5HEADER {
        bV5Size: header_size as u32,
        bV5Width: width as i32,
        bV5Height: height as i32,
        bV5Planes: 1,
        bV5BitCount: 32,
        bV5Compression: BI_BITFIELDS,
        bV5SizeImage: pixel_bytes as u32,
        bV5RedMask: 0x00FF_0000,
        bV5GreenMask: 0x0000_FF00,
        bV5BlueMask: 0x0000_00FF,
        bV5AlphaMask: 0xFF00_0000,
        bV5CSType: LCS_SRGB,
        bV5Intent: LCS_GM_IMAGES as u32,
        ..Default::default()
    };

    unsafe {
        copy_nonoverlapping(
            (&hdr as *const BITMAPV5HEADER).cast::<u8>(),
            out.as_mut_ptr(),
            header_size,
        );
    }
    write_bottom_up_bgra(&mut out[header_size..], width, height, rgba);
    out
}

fn build_cf_dib_32(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let header_size = std::mem::size_of::<BITMAPINFOHEADER>();
    let pixel_bytes = (width as usize) * (height as usize) * 4;
    let mut out = vec![0u8; header_size + pixel_bytes];

    let mut hdr: BITMAPINFOHEADER = unsafe { std::mem::zeroed() };
    hdr.biSize = header_size as u32;
    hdr.biWidth = width as i32;
    hdr.biHeight = height as i32;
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
    write_bottom_up_bgra(&mut out[header_size..], width, height, rgba);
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

pub fn set_native_window_opacity_win32(raw_hwnd: isize, alpha: f32) {
    let hwnd = raw_hwnd as HWND;
    if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
        return;
    }
    let clamped = alpha.clamp(0.25, 1.0);
    unsafe {
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let layered_bit = WS_EX_LAYERED as isize;
        if clamped >= 0.999 {
            if (ex_style & layered_bit) != 0 {
                let _ = SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style & !layered_bit);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            return;
        }
        if (ex_style & layered_bit) == 0 {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style | layered_bit);
        }
        let alpha_u8 = (clamped * 255.0).round().clamp(1.0, 255.0) as u8;
        let _ = SetLayeredWindowAttributes(hwnd, 0, alpha_u8, LWA_ALPHA);
    }
}

pub fn nudge_native_window_win32(raw_hwnd: isize, dx: f32, dy_down: f32) {
    let hwnd = raw_hwnd as HWND;
    if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
        return;
    }
    unsafe {
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return;
        }
        let scale = window_dpi_scale(hwnd);
        let pdx = (dx as f64 * scale).round() as i32;
        let pdy = (dy_down as f64 * scale).round() as i32;
        if pdx == 0 && pdy == 0 {
            return;
        }
        SetWindowPos(
            hwnd,
            null_mut(),
            rect.left + pdx,
            rect.top + pdy,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

#[derive(Clone, Copy)]
struct WinPinToolbarEntry {
    toolbar_hwnd: isize,
    logical_w: f32,
    logical_h: f32,
    hook: isize,
}

fn pin_toolbars() -> &'static Mutex<HashMap<isize, WinPinToolbarEntry>> {
    static MAP: OnceLock<Mutex<HashMap<isize, WinPinToolbarEntry>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn window_dpi_scale(hwnd: HWND) -> f64 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        1.0
    } else {
        (dpi as f64 / 96.0).max(1.0)
    }
}

unsafe fn configure_pin_toolbar_style(pin_hwnd: HWND, toolbar_hwnd: HWND) {
    unsafe {
        let ex_style = GetWindowLongPtrW(toolbar_hwnd, GWL_EXSTYLE);
        let desired_ex = (ex_style | WS_EX_TOOLWINDOW as isize | WS_EX_NOACTIVATE as isize)
            & !(WS_EX_APPWINDOW as isize);
        let mut style_changed = false;
        if desired_ex != ex_style {
            SetWindowLongPtrW(toolbar_hwnd, GWL_EXSTYLE, desired_ex);
            style_changed = true;
        }
        let desired_owner = pin_hwnd as isize;
        if GetWindowLongPtrW(toolbar_hwnd, GWLP_HWNDPARENT) != desired_owner {
            SetWindowLongPtrW(toolbar_hwnd, GWLP_HWNDPARENT, desired_owner);
            style_changed = true;
        }
        if style_changed {
            SetWindowPos(
                toolbar_hwnd,
                null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let corner_pref: u32 = DWMWCP_ROUNDSMALL as u32;
            let _ = DwmSetWindowAttribute(
                toolbar_hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&corner_pref as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
            let border_none: u32 = DWMWA_COLOR_NONE;
            let _ = DwmSetWindowAttribute(
                toolbar_hwnd,
                DWMWA_BORDER_COLOR as u32,
                (&border_none as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
}

unsafe fn reposition_pin_toolbar_win32(
    pin_hwnd: HWND,
    toolbar_hwnd: HWND,
    logical_w: f32,
    logical_h: f32,
    show_topmost: bool,
) {
    unsafe {
        let mut pin_rect = RECT::default();
        if GetWindowRect(pin_hwnd, &mut pin_rect) == 0 {
            return;
        }
        let hmon = MonitorFromWindow(pin_hwnd, MONITOR_DEFAULTTONEAREST);
        let vis = if !hmon.is_null() {
            let mut mi: MONITORINFOEXW = std::mem::zeroed();
            mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(hmon, &mut mi.monitorInfo) != 0 {
                mi.monitorInfo.rcWork
            } else {
                pin_rect
            }
        } else {
            pin_rect
        };
        let scale = window_dpi_scale(pin_hwnd);
        let bar_w_px = (logical_w as f64 * scale).round().max(1.0);
        let bar_h_px = (logical_h as f64 * scale).round().max(1.0);
        let gap_px = (6.0 * scale).round();
        let margin_px = (4.0 * scale).round();
        let (ox, oy, _inside) = compute_pin_toolbar_origin_top_down(
            pin_rect.left as f64,
            pin_rect.top as f64,
            (pin_rect.right - pin_rect.left) as f64,
            (pin_rect.bottom - pin_rect.top) as f64,
            vis.left as f64,
            vis.top as f64,
            (vis.right - vis.left) as f64,
            (vis.bottom - vis.top) as f64,
            bar_w_px,
            bar_h_px,
            gap_px,
            margin_px,
        );
        let (insert_after, flags) = if show_topmost {
            (HWND_TOPMOST, SWP_NOACTIVATE | SWP_SHOWWINDOW)
        } else {
            (null_mut(), SWP_NOACTIVATE | SWP_NOZORDER)
        };
        SetWindowPos(
            toolbar_hwnd,
            insert_after,
            ox as i32,
            oy as i32,
            bar_w_px as i32,
            bar_h_px as i32,
            flags,
        );
    }
}

unsafe extern "system" fn pin_location_event_cb(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if event != EVENT_OBJECT_LOCATIONCHANGE
        || id_object != OBJID_WINDOW
        || id_child != CHILDID_SELF as i32
        || hwnd.is_null()
    {
        return;
    }
    let key = hwnd as isize;
    let entry = pin_toolbars()
        .lock()
        .ok()
        .and_then(|map| map.get(&key).copied());
    let Some(entry) = entry else {
        return;
    };
    let toolbar_hwnd = entry.toolbar_hwnd as HWND;
    if unsafe { IsWindow(hwnd) == 0 || IsWindow(toolbar_hwnd) == 0 } {
        hide_pin_toolbar_win32(key, entry.toolbar_hwnd);
        return;
    }
    if unsafe { IsWindowVisible(hwnd) != 0 } {
        unsafe {
            reposition_pin_toolbar_win32(
                hwnd,
                toolbar_hwnd,
                entry.logical_w,
                entry.logical_h,
                false,
            );
        }
    }
}

pub fn show_pin_toolbar_win32(
    pin_hwnd_raw: isize,
    toolbar_hwnd_raw: isize,
    width: f32,
    height: f32,
) {
    let pin_hwnd = pin_hwnd_raw as HWND;
    let toolbar_hwnd = toolbar_hwnd_raw as HWND;
    if pin_hwnd.is_null()
        || toolbar_hwnd.is_null()
        || unsafe { IsWindow(pin_hwnd) == 0 || IsWindow(toolbar_hwnd) == 0 }
    {
        return;
    }
    unsafe {
        configure_pin_toolbar_style(pin_hwnd, toolbar_hwnd);
        reposition_pin_toolbar_win32(pin_hwnd, toolbar_hwnd, width, height, true);
    }

    let mut old_hook_to_drop = 0isize;
    let mut need_hook = true;
    if let Ok(mut map) = pin_toolbars().lock() {
        if let Some(existing) = map.get_mut(&pin_hwnd_raw) {
            if existing.toolbar_hwnd == toolbar_hwnd_raw && existing.hook != 0 {
                existing.logical_w = width;
                existing.logical_h = height;
                need_hook = false;
            } else {
                old_hook_to_drop = existing.hook;
                map.remove(&pin_hwnd_raw);
            }
        }
    }
    if old_hook_to_drop != 0 {
        unsafe {
            let _ = UnhookWinEvent(old_hook_to_drop as HWINEVENTHOOK);
        }
    }
    if !need_hook {
        return;
    }

    let mut pid: u32 = 0;
    let tid = unsafe { GetWindowThreadProcessId(pin_hwnd, &mut pid) };
    let hook = if pid != 0 && tid != 0 {
        unsafe {
            SetWinEventHook(
                EVENT_OBJECT_LOCATIONCHANGE,
                EVENT_OBJECT_LOCATIONCHANGE,
                null_mut(),
                Some(pin_location_event_cb),
                pid,
                tid,
                WINEVENT_OUTOFCONTEXT,
            ) as isize
        }
    } else {
        0
    };

    let mut replaced_hook = 0isize;
    if let Ok(mut map) = pin_toolbars().lock() {
        if let Some(prev) = map.insert(
            pin_hwnd_raw,
            WinPinToolbarEntry {
                toolbar_hwnd: toolbar_hwnd_raw,
                logical_w: width,
                logical_h: height,
                hook,
            },
        ) {
            replaced_hook = prev.hook;
        }
    }
    if replaced_hook != 0 {
        unsafe {
            let _ = UnhookWinEvent(replaced_hook as HWINEVENTHOOK);
        }
    }
}

pub fn hide_pin_toolbar_win32(pin_hwnd_raw: isize, toolbar_hwnd_raw: isize) {
    let removed = pin_toolbars()
        .lock()
        .ok()
        .and_then(|mut map| map.remove(&pin_hwnd_raw));
    if let Some(entry) = removed
        && entry.hook != 0
    {
        unsafe {
            let _ = UnhookWinEvent(entry.hook as HWINEVENTHOOK);
        }
    }
    let toolbar_hwnd = toolbar_hwnd_raw as HWND;
    if !toolbar_hwnd.is_null() && unsafe { IsWindow(toolbar_hwnd) != 0 } {
        unsafe {
            SetWindowPos(
                toolbar_hwnd,
                null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_HIDEWINDOW,
            );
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
