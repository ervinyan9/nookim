use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HBITMAP, ReleaseDC,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellItemImageFactory,
    KF_FLAG_DEFAULT, SHCreateItemFromParsingName, SHGetKnownFolderItem, SIGDN_NORMALDISPLAY,
    SIGDN_PARENTRELATIVEPARSING, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY, SIIGBF_RESIZETOFIT,
};
use windows::core::{HSTRING, PWSTR};

use crate::DiscoveredPlatformApp;

/// 通过 Windows 原生 `shell:AppsFolder` 枚举所有已安装应用（含微软商店 UWP / MSIX / 系统应用）。
/// 方案与 Microsoft PowerToys Run / Flow Launcher 一致，不依赖第三方过时库。
pub fn discover_apps_folder() -> Vec<DiscoveredPlatformApp> {
    let mut out = Vec::new();
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();

        if let Ok(apps_folder) =
            SHGetKnownFolderItem::<IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)
            && let Ok(enumerator) = apps_folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems)
        {
            let mut batch: [Option<IShellItem>; 1] = [None];
            let mut fetched = 0u32;
            while enumerator.Next(&mut batch, Some(&mut fetched)).is_ok() && fetched == 1 {
                if let Some(item) = batch[0].take()
                    && let Some(app) = shell_item_to_app(&item)
                {
                    out.push(app);
                }
            }
        }

        if com_ok {
            CoUninitialize();
        }
    }
    out
}

unsafe fn shell_item_to_app(item: &IShellItem) -> Option<DiscoveredPlatformApp> {
    let name_pw = unsafe { item.GetDisplayName(SIGDN_NORMALDISPLAY) }.ok()?;
    let name = unsafe { pwstr_to_string_and_free(name_pw) };
    let clean_name = name.trim();
    if clean_name.is_empty() || should_skip_app(clean_name) {
        return None;
    }

    let aumid_pw = unsafe { item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING) }.ok()?;
    let aumid = unsafe { pwstr_to_string_and_free(aumid_pw) };
    let aumid = aumid.trim();
    if aumid.is_empty() {
        return None;
    }

    let shell_uri = format!(r"shell:AppsFolder\{aumid}");
    Some(DiscoveredPlatformApp {
        name: clean_name.to_string(),
        launch_target: shell_uri.clone(),
        icon_source: shell_uri,
        source_label: "应用".into(),
    })
}

unsafe fn pwstr_to_string_and_free(pw: PWSTR) -> String {
    let s = unsafe { pw.to_string().unwrap_or_default() };
    unsafe {
        CoTaskMemFree(Some(pw.0.cast()));
    }
    s
}

fn should_skip_app(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let skip_tokens = [
        "uninstall",
        "卸载",
        "readme",
        "read me",
        "license",
        "manual",
        "documentation",
        "release notes",
        "changelog",
        "website",
        "visit ",
        "help",
        "帮助",
    ];
    skip_tokens.iter().any(|tok| lower.contains(tok))
}

/// 批量提取 Windows 应用原版彩色图标并编码为本地透明 PNG（单次 COM 初始化，后台线程调用不卡主线程）。
/// 同时兼容 `.lnk` / `.exe` 路径与 `shell:AppsFolder\<AUMID>` UWP 商店应用，不带快捷方式小箭头。
pub fn extract_icons_batch(jobs: &[(String, PathBuf)], size_px: u32) -> usize {
    if jobs.is_empty() {
        return 0;
    }
    let mut extracted = 0usize;
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let req_size = SIZE {
            cx: size_px as i32,
            cy: size_px as i32,
        };

        for (source, out_path) in jobs {
            if out_path.exists() {
                extracted += 1;
                continue;
            }
            if let Some(parent) = out_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if extract_single_icon_png(source, out_path, req_size) {
                extracted += 1;
            }
        }

        if com_ok {
            CoUninitialize();
        }
    }
    extracted
}

unsafe fn extract_single_icon_png(source: &str, out_path: &Path, req_size: SIZE) -> bool {
    let wide = HSTRING::from(source);
    let factory: IShellItemImageFactory =
        match unsafe { SHCreateItemFromParsingName(&wide, None) } {
            Ok(f) => f,
            Err(_) => {
                // 对 AppsFolder 项做一次兜底：如果传进来的不含 shell: 前缀则跳过
                return false;
            }
        };

    // 优先请求纯图标（无快捷方式角标、透明背景）；UWP 磁贴图标若需要缩放则回落 RESIZETOFIT
    let hbmp = unsafe {
        factory
            .GetImage(req_size, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK)
            .or_else(|_| factory.GetImage(req_size, SIIGBF_RESIZETOFIT))
    };
    let Ok(hbmp) = hbmp else {
        return false;
    };

    let ok = unsafe { save_hbitmap_to_png(hbmp, out_path) };
    unsafe {
        let _ = DeleteObject(hbmp.into());
    }
    ok
}

unsafe fn save_hbitmap_to_png(hbmp: HBITMAP, out_path: &Path) -> bool {
    let mut bmp = BITMAP::default();
    let got = unsafe {
        GetObjectW(
            hbmp.into(),
            std::mem::size_of::<BITMAP>() as i32,
            Some((&mut bmp as *mut BITMAP).cast()),
        )
    };
    if got == 0 || bmp.bmWidth <= 0 || bmp.bmHeight <= 0 {
        return false;
    }

    let width = bmp.bmWidth as u32;
    let height = bmp.bmHeight as u32;

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: bmp.bmWidth,
            biHeight: -bmp.bmHeight, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bgra = vec![0u8; (width * height * 4) as usize];
    let hdc = unsafe { GetDC(None) };
    let scanlines = unsafe {
        GetDIBits(
            hdc,
            hbmp,
            0,
            height,
            Some(bgra.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    unsafe {
        ReleaseDC(None, hdc);
    }
    if scanlines == 0 {
        return false;
    }

    let rgba = bgra_icon_to_straight_rgba(&bgra);

    let tmp = out_path.with_extension("png.tmp");
    let Ok(file) = File::create(&tmp) else {
        return false;
    };
    let writer = BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);

    let write_ok = match encoder.write_header() {
        Ok(mut png_writer) => png_writer.write_image_data(&rgba).is_ok(),
        Err(_) => false,
    };
    if !write_ok {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    if out_path.exists() {
        let _ = fs::remove_file(out_path);
    }
    fs::rename(&tmp, out_path).is_ok()
}

fn bgra_icon_to_straight_rgba(bgra: &[u8]) -> Vec<u8> {
    let (bgra_chunks, _) = bgra.as_chunks::<4>();
    let any_alpha = bgra_chunks.iter().any(|px| px[3] != 0);
    let is_premultiplied = any_alpha
        && bgra_chunks
            .iter()
            .all(|px| px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3]);

    let mut rgba = vec![0u8; bgra.len()];
    let (rgba_chunks, _) = rgba.as_chunks_mut::<4>();
    for (src, dst) in bgra_chunks.iter().zip(rgba_chunks.iter_mut()) {
        let a = if any_alpha {
            src[3]
        } else if src[0] != 0 || src[1] != 0 || src[2] != 0 {
            255
        } else {
            0
        };

        let (r, g, b) = if is_premultiplied && a > 0 && a < 255 {
            let unpremul =
                |c: u8| ((u16::from(c) * 255 + u16::from(a) / 2) / u16::from(a)).min(255) as u8;
            (unpremul(src[2]), unpremul(src[1]), unpremul(src[0]))
        } else if is_premultiplied && a == 0 {
            (0, 0, 0)
        } else {
            (src[2], src[1], src[0])
        };

        dst[0] = r;
        dst[1] = g;
        dst[2] = b;
        dst[3] = a;
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpremultiplies_pargb_icon_edges_without_dark_fringe() {
        let bgra = [0, 64, 128, 128, 255, 255, 255, 255, 0, 0, 0, 0];
        let rgba = bgra_icon_to_straight_rgba(&bgra);
        assert_eq!(rgba, vec![255, 128, 0, 128, 255, 255, 255, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn preserves_straight_alpha_when_channel_exceeds_alpha() {
        let bgra = [0, 128, 255, 128, 0, 0, 0, 0];
        let rgba = bgra_icon_to_straight_rgba(&bgra);
        assert_eq!(rgba, vec![255, 128, 0, 128, 0, 0, 0, 0]);
    }

    #[test]
    fn treats_all_zero_alpha_bitmap_as_legacy_opaque_rgb() {
        let bgra = [10, 20, 30, 0, 0, 0, 0, 0];
        let rgba = bgra_icon_to_straight_rgba(&bgra);
        assert_eq!(rgba, vec![30, 20, 10, 255, 0, 0, 0, 0]);
    }
}
