use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{PlatformError, PlatformResult};

/// 捕获时刻快照到的可见桌面窗口（含 Z-order 遮挡顺序与可选子组件区域，用于类似 Snipaste 的悬停智能识别）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetectedRect {
    /// 相对于所捕获显示器左上角的物理 X 偏移。
    pub x: i32,
    /// 相对于所捕获显示器左上角的物理 Y 偏移。
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl DetectedRect {
    pub fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x
            && py >= self.y
            && px < self.x.saturating_add(self.width as i32)
            && py < self.y.saturating_add(self.height as i32)
    }

    pub fn area(&self) -> u64 {
        (self.width as u64).saturating_mul(self.height as u64)
    }
}

/// 单个顶层窗口及其可见子组件矩形（按 Z-order 从前到后排列）。
#[derive(Debug, Clone)]
pub struct DetectedWindow {
    pub rect: DetectedRect,
    pub children: Vec<DetectedRect>,
}

/// 屏幕捕获帧（统一存储为顶部向下的 32-bit RGBA 像素，以及来源显示器的物理像素坐标与 DPI 缩放）。
#[derive(Debug, Clone)]
pub struct CapturedScreen {
    /// 目标显示器在虚拟桌面中的物理 X 起点（支持多屏负坐标）。
    pub monitor_x: i32,
    /// 目标显示器在虚拟桌面中的物理 Y 起点。
    pub monitor_y: i32,
    /// 物理宽度（像素）。
    pub width: u32,
    /// 物理高度（像素）。
    pub height: u32,
    /// 该显示器的有效 DPI 缩放系数（如 1.0 / 1.5 / 2.0）。
    pub scale_factor: f32,
    /// 顶部向下的 RGBA8888 像素流（长度 = width * height * 4）。
    pub rgba: Vec<u8>,
    /// 捕获时刻光标相对于该显示器左上角的物理坐标。
    pub cursor_x: i32,
    pub cursor_y: i32,
    /// 捕获时刻按 Z-order 从前到后快照的可见窗口与子组件矩形（供鼠标悬停实时识别）。
    pub windows: Vec<DetectedWindow>,
}

/// 截屏标注工具种类（对标 Snipaste 社区版高频精简集）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotationTool {
    Select,
    Rect,
    Ellipse,
    Arrow,
    Highlighter,
    Pen,
    Text,
    Mosaic,
    Step,
    Picker,
}

/// 单条标注图元（坐标以截取帧的物理像素为准）。
#[derive(Debug, Clone, PartialEq)]
pub enum AnnotationShape {
    Rect {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: [u8; 4],
        stroke_px: f32,
    },
    Ellipse {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: [u8; 4],
        stroke_px: f32,
    },
    Arrow {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: [u8; 4],
        stroke_px: f32,
        head: bool,
        dashed: bool,
    },
    Pen {
        points: Vec<(f32, f32)>,
        color: [u8; 4],
        stroke_px: f32,
    },
    Text {
        x: f32,
        y: f32,
        text: String,
        color: [u8; 4],
        font_size_px: f32,
    },
    Mosaic {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        block_px: u32,
    },
    Blur {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        radius_px: u32,
    },
    Step {
        x: f32,
        y: f32,
        number: u32,
        color: [u8; 4],
        radius_px: f32,
    },
}

/// 裁剪并合成所有标注后的图像缓冲区（RGBA8888）。
#[derive(Debug, Clone)]
pub struct CroppedCapture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl CapturedScreen {
    /// 生成 GPUI 原生 `RenderImage` 所需的顶向下 BGRA8888 缓冲区（零编解码，首帧即画）。
    pub fn to_bgra_pixels(&self) -> Vec<u8> {
        let mut bgra = vec![0u8; self.rgba.len()];
        for (s, d) in self
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(bgra.as_chunks_mut::<4>().0.iter_mut())
        {
            d[0] = s[2]; // B
            d[1] = s[1]; // G
            d[2] = s[0]; // R
            d[3] = 255; // A
        }
        bgra
    }

    /// 按 Z-order 遮挡关系命中光标下的最前端窗口或精细子组件矩形（类似 Snipaste 悬停识别）。
    pub fn hit_test_window(&self, rel_px_x: i32, rel_px_y: i32) -> DetectedRect {
        for win in &self.windows {
            if win.rect.contains(rel_px_x, rel_px_y) {
                // 在当前最前窗口内，优先匹配包含光标且面积最小的可见子组件区域
                if let Some(child) = win
                    .children
                    .iter()
                    .filter(|c| c.contains(rel_px_x, rel_px_y))
                    .min_by_key(|c| c.area())
                {
                    return *child;
                }
                return win.rect;
            }
        }
        DetectedRect {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        }
    }

    /// 编码为 24-bit 无压缩 BMP，用于快速位图导出或兼容加载。
    pub fn encode_fast_bmp_24(&self) -> Vec<u8> {
        encode_rgba_to_bmp_24(self.width, self.height, &self.rgba)
    }

    /// 裁剪物理区域 `[x..x+w, y..y+h]` 并按顺序光栅化叠加全部标注。
    pub fn crop_and_composite(
        &self,
        crop_x: u32,
        crop_y: u32,
        crop_w: u32,
        crop_h: u32,
        annotations: &[AnnotationShape],
    ) -> CroppedCapture {
        let clamped_x = crop_x.min(self.width.saturating_sub(1));
        let clamped_y = crop_y.min(self.height.saturating_sub(1));
        let out_w = crop_w.max(1).min(self.width.saturating_sub(clamped_x));
        let out_h = crop_h.max(1).min(self.height.saturating_sub(clamped_y));

        let mut out = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
        let src_stride = (self.width as usize) * 4;
        let dst_stride = (out_w as usize) * 4;

        for row in 0..out_h as usize {
            let src_start = (clamped_y as usize + row) * src_stride + (clamped_x as usize) * 4;
            let dst_start = row * dst_stride;
            out[dst_start..dst_start + dst_stride]
                .copy_from_slice(&self.rgba[src_start..src_start + dst_stride]);
        }

        let ox = clamped_x as f32;
        let oy = clamped_y as f32;
        for shape in annotations {
            match *shape {
                AnnotationShape::Mosaic {
                    x0,
                    y0,
                    x1,
                    y1,
                    block_px,
                } => {
                    apply_mosaic(
                        &mut out,
                        out_w,
                        out_h,
                        x0 - ox,
                        y0 - oy,
                        x1 - ox,
                        y1 - oy,
                        block_px.max(6),
                    );
                }
                AnnotationShape::Blur {
                    x0,
                    y0,
                    x1,
                    y1,
                    radius_px,
                } => {
                    apply_frosted_blur(
                        &mut out,
                        out_w,
                        out_h,
                        x0 - ox,
                        y0 - oy,
                        x1 - ox,
                        y1 - oy,
                        radius_px.clamp(3, 40),
                    );
                }
                AnnotationShape::Rect {
                    x0,
                    y0,
                    x1,
                    y1,
                    color,
                    stroke_px,
                } => {
                    draw_rect_outline(
                        &mut out,
                        out_w,
                        out_h,
                        x0 - ox,
                        y0 - oy,
                        x1 - ox,
                        y1 - oy,
                        color,
                        stroke_px.max(1.0),
                    );
                }
                AnnotationShape::Ellipse {
                    x0,
                    y0,
                    x1,
                    y1,
                    color,
                    stroke_px,
                } => {
                    draw_ellipse_outline(
                        &mut out,
                        out_w,
                        out_h,
                        x0 - ox,
                        y0 - oy,
                        x1 - ox,
                        y1 - oy,
                        color,
                        stroke_px.max(1.0),
                    );
                }
                AnnotationShape::Arrow {
                    x0,
                    y0,
                    x1,
                    y1,
                    color,
                    stroke_px,
                    head,
                    dashed,
                } => {
                    draw_arrow(
                        &mut out,
                        out_w,
                        out_h,
                        x0 - ox,
                        y0 - oy,
                        x1 - ox,
                        y1 - oy,
                        color,
                        stroke_px.max(1.5),
                        head,
                        dashed,
                    );
                }
                AnnotationShape::Pen {
                    ref points,
                    color,
                    stroke_px,
                } => {
                    draw_polyline(&mut out, out_w, out_h, points, ox, oy, color, stroke_px);
                }
                AnnotationShape::Text {
                    x,
                    y,
                    ref text,
                    color,
                    font_size_px,
                } => {
                    draw_text_annotation(
                        &mut out,
                        out_w,
                        out_h,
                        x - ox,
                        y - oy,
                        text,
                        color,
                        font_size_px.max(10.0),
                    );
                }
                AnnotationShape::Step {
                    x,
                    y,
                    number,
                    color,
                    radius_px,
                } => {
                    draw_step_badge(
                        &mut out,
                        out_w,
                        out_h,
                        x - ox,
                        y - oy,
                        number,
                        color,
                        radius_px.max(8.0),
                    );
                }
            }
        }

        CroppedCapture {
            width: out_w,
            height: out_h,
            rgba: out,
        }
    }
}

impl CroppedCapture {
    /// 生成 GPUI 原生 `RenderImage` 所需的顶向下 BGRA8888 缓冲区（零编解码，首帧即画）。
    pub fn to_bgra_pixels(&self) -> Vec<u8> {
        let mut bgra = vec![0u8; self.rgba.len()];
        for (s, d) in self
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(bgra.as_chunks_mut::<4>().0.iter_mut())
        {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = 255;
        }
        bgra
    }

    pub fn encode_png(&self) -> PlatformResult<Vec<u8>> {
        encode_rgba_to_png(self.width, self.height, &self.rgba)
    }

    pub fn save_png_to_default_dir(&self) -> PlatformResult<PathBuf> {
        let dir = default_screenshot_dir();
        self.save_png_to_dir(&dir)
    }

    pub fn save_png_to_dir(&self, dir: &Path) -> PlatformResult<PathBuf> {
        fs::create_dir_all(dir)
            .map_err(|e| PlatformError::System(format!("创建截屏目录失败: {e}")))?;
        let png_bytes = self.encode_png()?;
        let filename = screenshot_filename_now();
        let path = dir.join(filename);
        fs::write(&path, png_bytes)
            .map_err(|e| PlatformError::System(format!("保存截屏 PNG 失败: {e}")))?;
        Ok(path)
    }
}

/// 快速解析 PNG 图像头部宽高（零整帧解码开销）。
pub fn read_png_dimensions(png_bytes: &[u8]) -> Option<(u32, u32)> {
    let decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    let reader = decoder.read_info().ok()?;
    let info = reader.info();
    if info.width == 0 || info.height == 0 {
        return None;
    }
    Some((info.width, info.height))
}

/// 将 PNG 字节流解码为 RGBA8888 `CroppedCapture`（限制最大 256MB 解码内存，防畸形文件）。
pub fn decode_png_to_cropped(png_bytes: &[u8]) -> PlatformResult<CroppedCapture> {
    let limits = png::Limits {
        bytes: 256 * 1024 * 1024,
    };
    let mut decoder = png::Decoder::new_with_limits(std::io::Cursor::new(png_bytes), limits);
    decoder.set_transformations(
        png::Transformations::EXPAND
            | png::Transformations::STRIP_16
            | png::Transformations::ALPHA,
    );
    let mut reader = decoder
        .read_info()
        .map_err(|e| PlatformError::System(format!("解析 PNG 头部失败: {e}")))?;
    let buf_size = reader
        .output_buffer_size()
        .ok_or_else(|| PlatformError::System("PNG 尺寸超出解码内存限制".into()))?;
    let mut raw = vec![0u8; buf_size];
    let info = reader
        .next_frame(&mut raw)
        .map_err(|e| PlatformError::System(format!("解码 PNG 像素失败: {e}")))?;

    let width = info.width;
    let height = info.height;
    let expected_len = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    let bytes = &raw[..info.buffer_size().min(raw.len())];

    let mut rgba = match info.color_type {
        png::ColorType::Rgba => bytes.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(expected_len);
            for rgb in bytes.as_chunks::<3>().0 {
                out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(expected_len);
            for ga in bytes.as_chunks::<2>().0 {
                out.extend_from_slice(&[ga[0], ga[0], ga[0], ga[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(expected_len);
            for &g in bytes {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        png::ColorType::Indexed => {
            return Err(PlatformError::System("PNG 解码后仍为未展开索引色".into()));
        }
    };
    rgba.resize(expected_len, 255);
    Ok(CroppedCapture {
        width,
        height,
        rgba,
    })
}

/// 默认截图保存目录：`%USERPROFILE%\Pictures\Nookim`（跨平台退回到 `$HOME/Pictures/Nookim`）。
pub fn default_screenshot_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(profile) = std::env::var("USERPROFILE") {
            return PathBuf::from(profile).join("Pictures").join("Nookim");
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join("Pictures").join("Nookim");
        }
    }
    PathBuf::from("NookimScreenshots")
}

fn screenshot_filename_now() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    // 转换为可读的本地近似 UTC+8 时间戳（Windows 下与常见截图工具习惯一致）
    let secs = (ms / 1000) as i64 + 8 * 3600;
    let sub_ms = (ms % 1000) as u32;
    let days = secs.div_euclid(86_400);
    let sec_of_day = secs.rem_euclid(86_400);
    let hour = sec_of_day / 3600;
    let minute = (sec_of_day % 3600) / 60;
    let second = sec_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    format!(
        "Nookim_{year:04}{month:02}{day:02}_{hour:02}{minute:02}{second:02}_{sub_ms:03}.png"
    )
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m as u32, d as u32)
}

/// 将 RGBA8888 像素流编码为标准 PNG（使用快速压缩，兼顾体积与毫秒级延迟）。
pub fn encode_rgba_to_png(width: u32, height: u32, rgba: &[u8]) -> PlatformResult<Vec<u8>> {
    let mut out = Vec::with_capacity((width as usize * height as usize) / 2 + 1024);
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder
            .write_header()
            .map_err(|e| PlatformError::System(format!("PNG header 写入失败: {e}")))?;
        writer
            .write_image_data(rgba)
            .map_err(|e| PlatformError::System(format!("PNG 像素编码失败: {e}")))?;
    }
    Ok(out)
}

/// 将不透明 RGBA8888 像素流编码为标准底部向上 24-bit BMP（通用兼容所有解码器，且极速零压缩）。
pub fn encode_rgba_to_bmp_24(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let row_raw = (width as usize) * 3;
    let row_stride = (row_raw + 3) & !3;
    let pixel_bytes = row_stride * (height as usize);
    let file_size = 54 + pixel_bytes;

    let mut buf = vec![0u8; file_size];
    // BITMAPFILEHEADER (14 bytes)
    buf[0] = b'B';
    buf[1] = b'M';
    buf[2..6].copy_from_slice(&(file_size as u32).to_le_bytes());
    buf[10..14].copy_from_slice(&54u32.to_le_bytes());

    // BITMAPINFOHEADER (40 bytes)
    buf[14..18].copy_from_slice(&40u32.to_le_bytes());
    buf[18..22].copy_from_slice(&(width as i32).to_le_bytes());
    buf[22..26].copy_from_slice(&(height as i32).to_le_bytes()); // bottom-up
    buf[26..28].copy_from_slice(&1u16.to_le_bytes());
    buf[28..30].copy_from_slice(&24u16.to_le_bytes());
    buf[30..34].copy_from_slice(&0u32.to_le_bytes()); // BI_RGB
    buf[34..38].copy_from_slice(&(pixel_bytes as u32).to_le_bytes());

    let w = width as usize;
    let h = height as usize;
    for y in 0..h {
        let src_row = (h - 1 - y) * w * 4;
        let dst_row = 54 + y * row_stride;
        for x in 0..w {
            let s = src_row + x * 4;
            let d = dst_row + x * 3;
            buf[d] = rgba[s + 2]; // B
            buf[d + 1] = rgba[s + 1]; // G
            buf[d + 2] = rgba[s]; // R
        }
    }
    buf
}

#[allow(clippy::too_many_arguments)]
fn apply_mosaic(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    block: u32,
) {
    let min_x = x0.min(x1).max(0.0).floor() as u32;
    let max_x = x0.max(x1).min(w as f32).ceil() as u32;
    let min_y = y0.min(y1).max(0.0).floor() as u32;
    let max_y = y0.max(y1).min(h as f32).ceil() as u32;
    if min_x >= max_x || min_y >= max_y {
        return;
    }

    let mut by = min_y;
    while by < max_y {
        let by_end = (by + block).min(max_y);
        let mut bx = min_x;
        while bx < max_x {
            let bx_end = (bx + block).min(max_x);
            let mut sum_r = 0u64;
            let mut sum_g = 0u64;
            let mut sum_b = 0u64;
            let mut count = 0u64;
            for py in by..by_end {
                for px in bx..bx_end {
                    let idx = ((py * w + px) * 4) as usize;
                    sum_r += rgba[idx] as u64;
                    sum_g += rgba[idx + 1] as u64;
                    sum_b += rgba[idx + 2] as u64;
                    count += 1;
                }
            }
            if let (Some(r), Some(g), Some(b)) = (
                sum_r.checked_div(count),
                sum_g.checked_div(count),
                sum_b.checked_div(count),
            ) {
                let (r, g, b) = (r as u8, g as u8, b as u8);
                for py in by..by_end {
                    for px in bx..bx_end {
                        let idx = ((py * w + px) * 4) as usize;
                        rgba[idx] = r;
                        rgba[idx + 1] = g;
                        rgba[idx + 2] = b;
                        rgba[idx + 3] = 255;
                    }
                }
            }
            bx = bx_end;
        }
        by = by_end;
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_frosted_blur(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radius: u32,
) {
    let min_x = x0.min(x1).max(0.0).floor() as usize;
    let max_x = x0.max(x1).min(w as f32).ceil() as usize;
    let min_y = y0.min(y1).max(0.0).floor() as usize;
    let max_y = y0.max(y1).min(h as f32).ceil() as usize;
    if min_x >= max_x || min_y >= max_y {
        return;
    }
    let rw = max_x - min_x;
    let rh = max_y - min_y;
    let r = radius.max(1) as usize;
    let win = (r * 2 + 1) as u32;
    let stride = w as usize;

    let mut cur = vec![0u8; rw * rh * 3];
    let mut tmp = vec![0u8; rw * rh * 3];
    for ry in 0..rh {
        let src_row = (min_y + ry) * stride + min_x;
        let dst_row = ry * rw;
        for rx in 0..rw {
            let si = (src_row + rx) * 4;
            let di = (dst_row + rx) * 3;
            cur[di] = rgba[si];
            cur[di + 1] = rgba[si + 1];
            cur[di + 2] = rgba[si + 2];
        }
    }

    for _pass in 0..2 {
        for ry in 0..rh {
            let row_off = ry * rw * 3;
            let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
            for dx in -(r as isize)..=(r as isize) {
                let cx = dx.clamp(0, (rw - 1) as isize) as usize;
                let i = row_off + cx * 3;
                sr += cur[i] as u32;
                sg += cur[i + 1] as u32;
                sb += cur[i + 2] as u32;
            }
            for rx in 0..rw {
                let oi = row_off + rx * 3;
                tmp[oi] = (sr / win) as u8;
                tmp[oi + 1] = (sg / win) as u8;
                tmp[oi + 2] = (sb / win) as u8;
                let rem_x = (rx as isize - r as isize).clamp(0, (rw - 1) as isize) as usize;
                let add_x = (rx as isize + r as isize + 1).clamp(0, (rw - 1) as isize) as usize;
                let ri = row_off + rem_x * 3;
                let ai = row_off + add_x * 3;
                sr = sr + cur[ai] as u32 - cur[ri] as u32;
                sg = sg + cur[ai + 1] as u32 - cur[ri + 1] as u32;
                sb = sb + cur[ai + 2] as u32 - cur[ri + 2] as u32;
            }
        }
        for rx in 0..rw {
            let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
            for dy in -(r as isize)..=(r as isize) {
                let cy = dy.clamp(0, (rh - 1) as isize) as usize;
                let i = (cy * rw + rx) * 3;
                sr += tmp[i] as u32;
                sg += tmp[i + 1] as u32;
                sb += tmp[i + 2] as u32;
            }
            for ry in 0..rh {
                let oi = (ry * rw + rx) * 3;
                cur[oi] = (sr / win) as u8;
                cur[oi + 1] = (sg / win) as u8;
                cur[oi + 2] = (sb / win) as u8;
                let rem_y = (ry as isize - r as isize).clamp(0, (rh - 1) as isize) as usize;
                let add_y = (ry as isize + r as isize + 1).clamp(0, (rh - 1) as isize) as usize;
                let ri = (rem_y * rw + rx) * 3;
                let ai = (add_y * rw + rx) * 3;
                sr = sr + tmp[ai] as u32 - tmp[ri] as u32;
                sg = sg + tmp[ai + 1] as u32 - tmp[ri + 1] as u32;
                sb = sb + tmp[ai + 2] as u32 - tmp[ri + 2] as u32;
            }
        }
    }

    for ry in 0..rh {
        let dst_row = (min_y + ry) * stride + min_x;
        let src_row = ry * rw;
        for rx in 0..rw {
            let si = (src_row + rx) * 3;
            let di = (dst_row + rx) * 4;
            rgba[di] = cur[si];
            rgba[di + 1] = cur[si + 1];
            rgba[di + 2] = cur[si + 2];
            rgba[di + 3] = 255;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_rect_outline(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    color: [u8; 4],
    stroke: f32,
) {
    let min_x = x0.min(x1).floor() as i32;
    let max_x = x0.max(x1).ceil() as i32;
    let min_y = y0.min(y1).floor() as i32;
    let max_y = y0.max(y1).ceil() as i32;
    let t = stroke.round().max(1.0) as i32;

    fill_rect(rgba, w, h, min_x, min_y, max_x, min_y + t, color);
    fill_rect(rgba, w, h, min_x, max_y - t, max_x, max_y, color);
    fill_rect(rgba, w, h, min_x, min_y, min_x + t, max_y, color);
    fill_rect(rgba, w, h, max_x - t, min_y, max_x, max_y, color);
}

#[allow(clippy::too_many_arguments)]
fn draw_ellipse_outline(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    color: [u8; 4],
    stroke: f32,
) {
    let min_x = x0.min(x1);
    let max_x = x0.max(x1);
    let min_y = y0.min(y1);
    let max_y = y0.max(y1);
    let rx = ((max_x - min_x) * 0.5).max(1.0);
    let ry = ((max_y - min_y) * 0.5).max(1.0);
    let cx = min_x + rx;
    let cy = min_y + ry;
    let half_stroke = (stroke * 0.5).max(0.75);
    let pad = half_stroke.ceil() as i32 + 2;

    let px_min = ((min_x.floor() as i32) - pad).max(0);
    let px_max = ((max_x.ceil() as i32) + pad).min(w as i32 - 1);
    let py_min = ((min_y.floor() as i32) - pad).max(0);
    let py_max = ((max_y.ceil() as i32) + pad).min(h as i32 - 1);

    for py in py_min..=py_max {
        for px in px_min..=px_max {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let nx = (fx - cx) / rx;
            let ny = (fy - cy) / ry;
            let val = nx * nx + ny * ny - 1.0;
            let grad = 2.0 * ((nx / rx).powi(2) + (ny / ry).powi(2)).sqrt().max(1e-4);
            let dist = val.abs() / grad;
            if dist <= half_stroke + 0.7 {
                let cov = (half_stroke + 0.7 - dist).clamp(0.0, 1.0);
                blend_pixel(rgba, w, px as u32, py as u32, color, cov);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_polyline(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    points: &[(f32, f32)],
    ox: f32,
    oy: f32,
    color: [u8; 4],
    stroke: f32,
) {
    if points.is_empty() {
        return;
    }
    let radius = (stroke * 0.5).max(0.85);
    let pad = radius.ceil() as i32 + 2;

    let mut min_fx = f32::INFINITY;
    let mut max_fx = f32::NEG_INFINITY;
    let mut min_fy = f32::INFINITY;
    let mut max_fy = f32::NEG_INFINITY;
    for &(px, py) in points {
        let lx = px - ox;
        let ly = py - oy;
        min_fx = min_fx.min(lx);
        max_fx = max_fx.max(lx);
        min_fy = min_fy.min(ly);
        max_fy = max_fy.max(ly);
    }

    let px_min = ((min_fx.floor() as i32) - pad).max(0);
    let px_max = ((max_fx.ceil() as i32) + pad).min(w as i32 - 1);
    let py_min = ((min_fy.floor() as i32) - pad).max(0);
    let py_max = ((max_fy.ceil() as i32) + pad).min(h as i32 - 1);
    if px_min > px_max || py_min > py_max {
        return;
    }

    // 逐像素求到整条折线的最小距离并只混合一次，使半透明荧光笔折点绝不出现深色重叠斑块
    for py in py_min..=py_max {
        let fy = py as f32 + 0.5;
        for px in px_min..=px_max {
            let fx = px as f32 + 0.5;
            let mut min_dist_sq = f32::INFINITY;
            if points.len() == 1 {
                let dx = fx - (points[0].0 - ox);
                let dy = fy - (points[0].1 - oy);
                min_dist_sq = dx * dx + dy * dy;
            } else {
                for seg in points.windows(2) {
                    let ax = seg[0].0 - ox;
                    let ay = seg[0].1 - oy;
                    let bx = seg[1].0 - ox;
                    let by = seg[1].1 - oy;
                    let dx = bx - ax;
                    let dy = by - ay;
                    let len_sq = dx * dx + dy * dy;
                    let t = if len_sq > 1e-6 {
                        (((fx - ax) * dx + (fy - ay) * dy) / len_sq).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let qx = ax + t * dx;
                    let qy = ay + t * dy;
                    let d_sq = (fx - qx).powi(2) + (fy - qy).powi(2);
                    if d_sq < min_dist_sq {
                        min_dist_sq = d_sq;
                    }
                }
            }
            let dist = min_dist_sq.sqrt();
            if dist <= radius + 0.7 {
                let cov = (radius + 0.7 - dist).clamp(0.0, 1.0);
                blend_pixel(rgba, w, px as u32, py as u32, color, cov);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text_annotation(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    x: f32,
    y: f32,
    text: &str,
    color: [u8; 4],
    font_size_px: f32,
) {
    if text.trim().is_empty() {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        crate::macos::rasterize_text_macos(rgba, w, h, x, y, text, color, font_size_px);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let line_h = font_size_px.round().max(12.0) as i32;
        let char_w = (font_size_px * 0.6).round().max(8.0) as i32;
        for (line_idx, line) in text.lines().enumerate() {
            let ly = y.round() as i32 + (line_idx as i32) * (line_h + 4);
            let lw = (line.chars().count() as i32) * char_w;
            fill_rect(
                rgba,
                w,
                h,
                x.round() as i32,
                ly,
                x.round() as i32 + lw,
                ly + (line_h / 5).max(2),
                color,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_arrow(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    color: [u8; 4],
    stroke: f32,
    head: bool,
    dashed: bool,
) {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 2.0 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let px_n = -uy;
    let py_n = ux;

    let (shaft_end_x, shaft_end_y, head_dims) = if head {
        let head_len = (stroke * 4.6).clamp(15.0, 34.0).min(len * 0.62);
        let head_half_w = head_len * 0.38;
        let notch_depth = head_len * 0.24;
        let end_x = x1 - ux * (head_len - notch_depth);
        let end_y = y1 - uy * (head_len - notch_depth);
        (end_x, end_y, Some((head_len, head_half_w, notch_depth)))
    } else {
        (x1, y1, None)
    };

    if dashed {
        let dash = (stroke * 3.2).max(9.0);
        let gap = (stroke * 2.2).max(6.5);
        draw_dashed_segment(
            rgba,
            w,
            h,
            x0,
            y0,
            shaft_end_x,
            shaft_end_y,
            stroke,
            dash,
            gap,
            color,
        );
    } else {
        draw_thick_segment(rgba, w, h, x0, y0, shaft_end_x, shaft_end_y, stroke, color);
    }

    if let Some((head_len, head_half_w, notch_depth)) = head_dims {
        let base_x = x1 - ux * head_len;
        let base_y = y1 - uy * head_len;
        let left_x = base_x + px_n * head_half_w;
        let left_y = base_y + py_n * head_half_w;
        let right_x = base_x - px_n * head_half_w;
        let right_y = base_y - py_n * head_half_w;
        let notch_x = x1 - ux * (head_len - notch_depth);
        let notch_y = y1 - uy * (head_len - notch_depth);

        fill_triangle(
            rgba,
            w,
            h,
            (x1, y1),
            (left_x, left_y),
            (notch_x, notch_y),
            color,
        );
        fill_triangle(
            rgba,
            w,
            h,
            (x1, y1),
            (notch_x, notch_y),
            (right_x, right_y),
            color,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_dashed_segment(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    stroke: f32,
    dash: f32,
    gap: f32,
    color: [u8; 4],
) {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1.0 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let step = (dash + gap).max(1.0);
    let mut dist = 0.0f32;
    while dist < len {
        let seg_end = (dist + dash).min(len);
        draw_thick_segment(
            rgba,
            w,
            h,
            x0 + ux * dist,
            y0 + uy * dist,
            x0 + ux * seg_end,
            y0 + uy * seg_end,
            stroke,
            color,
        );
        dist += step;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_step_badge(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    cx: f32,
    cy: f32,
    number: u32,
    color: [u8; 4],
    radius: f32,
) {
    let border_w = (radius * 0.14).clamp(1.5, 3.0);
    let pad = (radius + border_w + 3.0).ceil() as i32;
    let min_x = ((cx.floor() as i32) - pad).max(0);
    let max_x = ((cx.ceil() as i32) + pad).min(w as i32 - 1);
    let min_y = ((cy.floor() as i32) - pad).max(0);
    let max_y = ((cy.ceil() as i32) + pad).min(h as i32 - 1);
    if min_x > max_x || min_y > max_y {
        return;
    }

    let inner_r = radius - border_w;
    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let sdist = ((fx - cx).powi(2) + (fy - (cy + 1.5)).powi(2)).sqrt();
            if sdist <= radius + border_w + 2.0 {
                let scov = ((radius + border_w + 2.0 - sdist) / 2.2).clamp(0.0, 1.0);
                blend_pixel(rgba, w, px as u32, py as u32, [0, 0, 0, 90], scov);
            }
            let dist = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            if dist <= radius + 0.7 {
                let outer_cov = (radius + 0.7 - dist).clamp(0.0, 1.0);
                blend_pixel(rgba, w, px as u32, py as u32, [255, 255, 255, 255], outer_cov);
            }
            if dist <= inner_r + 0.7 {
                let inner_cov = (inner_r + 0.7 - dist).clamp(0.0, 1.0);
                blend_pixel(rgba, w, px as u32, py as u32, color, inner_cov);
            }
        }
    }

    let text = number.to_string();
    let digit_count = text.len() as f32;
    let digit_h = (inner_r * 1.15).max(8.0);
    let digit_w = digit_h * (if digit_count > 1.0 { 0.48 } else { 0.58 });
    let gap = digit_w * 0.28;
    let total_w = digit_count * digit_w + (digit_count - 1.0).max(0.0) * gap;
    let start_x = cx - total_w * 0.5;
    let top_y = cy - digit_h * 0.5;
    let stroke = (digit_h * 0.19).clamp(1.6, 3.6);
    let fg = if color[0] > 235 && color[1] > 235 && color[2] > 235 {
        [17, 24, 39, 255]
    } else {
        [255, 255, 255, 255]
    };

    for (idx, ch) in text.chars().enumerate() {
        let dx = start_x + idx as f32 * (digit_w + gap);
        draw_vector_digit(rgba, w, h, ch, dx, top_y, digit_w, digit_h, stroke, fg);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_vector_digit(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    ch: char,
    x: f32,
    y: f32,
    dw: f32,
    dh: f32,
    stroke: f32,
    color: [u8; 4],
) {
    let segs: &[((f32, f32), (f32, f32))] = match ch {
        '0' => &[
            ((0.15, 0.05), (0.85, 0.05)),
            ((0.85, 0.05), (0.85, 0.95)),
            ((0.85, 0.95), (0.15, 0.95)),
            ((0.15, 0.95), (0.15, 0.05)),
        ],
        '1' => &[
            ((0.25, 0.24), (0.56, 0.05)),
            ((0.56, 0.05), (0.56, 0.95)),
            ((0.25, 0.95), (0.85, 0.95)),
        ],
        '2' => &[
            ((0.15, 0.16), (0.5, 0.05)),
            ((0.5, 0.05), (0.85, 0.22)),
            ((0.85, 0.22), (0.85, 0.38)),
            ((0.85, 0.38), (0.15, 0.95)),
            ((0.15, 0.95), (0.88, 0.95)),
        ],
        '3' => &[
            ((0.15, 0.08), (0.82, 0.08)),
            ((0.82, 0.08), (0.82, 0.48)),
            ((0.30, 0.48), (0.82, 0.48)),
            ((0.82, 0.48), (0.82, 0.92)),
            ((0.82, 0.92), (0.15, 0.92)),
        ],
        '4' => &[
            ((0.72, 0.95), (0.72, 0.05)),
            ((0.72, 0.05), (0.12, 0.65)),
            ((0.12, 0.65), (0.90, 0.65)),
        ],
        '5' => &[
            ((0.84, 0.06), (0.18, 0.06)),
            ((0.18, 0.06), (0.18, 0.47)),
            ((0.18, 0.47), (0.82, 0.47)),
            ((0.82, 0.47), (0.82, 0.92)),
            ((0.82, 0.92), (0.15, 0.92)),
        ],
        '6' => &[
            ((0.80, 0.06), (0.20, 0.06)),
            ((0.20, 0.06), (0.16, 0.92)),
            ((0.16, 0.92), (0.84, 0.92)),
            ((0.84, 0.92), (0.84, 0.50)),
            ((0.84, 0.50), (0.18, 0.50)),
        ],
        '7' => &[((0.12, 0.06), (0.88, 0.06)), ((0.88, 0.06), (0.36, 0.95))],
        '8' => &[
            ((0.18, 0.06), (0.82, 0.06)),
            ((0.82, 0.06), (0.82, 0.94)),
            ((0.82, 0.94), (0.18, 0.94)),
            ((0.18, 0.94), (0.18, 0.06)),
            ((0.18, 0.50), (0.82, 0.50)),
        ],
        '9' => &[
            ((0.20, 0.94), (0.80, 0.94)),
            ((0.80, 0.94), (0.84, 0.08)),
            ((0.84, 0.08), (0.16, 0.08)),
            ((0.16, 0.08), (0.16, 0.50)),
            ((0.16, 0.50), (0.82, 0.50)),
        ],
        _ => &[],
    };
    for &((ax, ay), (bx, by)) in segs {
        draw_thick_segment(
            rgba,
            w,
            h,
            x + ax * dw,
            y + ay * dh,
            x + bx * dw,
            y + by * dh,
            stroke,
            color,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_thick_segment(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    stroke: f32,
    color: [u8; 4],
) {
    let radius = (stroke * 0.5).max(0.75);
    let pad = radius.ceil() as i32 + 1;
    let min_x = (x0.min(x1).floor() as i32 - pad).max(0);
    let max_x = (x0.max(x1).ceil() as i32 + pad).min(w as i32 - 1);
    let min_y = (y0.min(y1).floor() as i32 - pad).max(0);
    let max_y = (y0.max(y1).ceil() as i32 + pad).min(h as i32 - 1);

    let dx = x1 - x0;
    let dy = y1 - y0;
    let len_sq = (dx * dx + dy * dy).max(1e-6);

    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let t = (((fx - x0) * dx + (fy - y0) * dy) / len_sq).clamp(0.0, 1.0);
            let proj_x = x0 + t * dx;
            let proj_y = y0 + t * dy;
            let dist = ((fx - proj_x).powi(2) + (fy - proj_y).powi(2)).sqrt();
            if dist <= radius + 0.7 {
                let cov = (radius + 0.7 - dist).clamp(0.0, 1.0);
                blend_pixel(rgba, w, px as u32, py as u32, color, cov);
            }
        }
    }
}

fn fill_triangle(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    color: [u8; 4],
) {
    let min_x = (p0.0.min(p1.0).min(p2.0).floor() as i32).max(0);
    let max_x = (p0.0.max(p1.0).max(p2.0).ceil() as i32).min(w as i32 - 1);
    let min_y = (p0.1.min(p1.1).min(p2.1).floor() as i32).max(0);
    let max_y = (p0.1.max(p1.1).max(p2.1).ceil() as i32).min(h as i32 - 1);

    let edge = |a: (f32, f32), b: (f32, f32), c: (f32, f32)| -> f32 {
        (c.0 - a.0) * (b.1 - a.1) - (c.1 - a.1) * (b.0 - a.0)
    };
    let area = edge(p0, p1, p2);
    if area.abs() < 1e-4 {
        return;
    }

    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let p = (px as f32 + 0.5, py as f32 + 0.5);
            let w0 = edge(p1, p2, p);
            let w1 = edge(p2, p0, p);
            let w2 = edge(p0, p1, p);
            let inside = if area > 0.0 {
                w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0
            } else {
                w0 <= 0.0 && w1 <= 0.0 && w2 <= 0.0
            };
            if inside {
                blend_pixel(rgba, w, px as u32, py as u32, color, 1.0);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rect(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    color: [u8; 4],
) {
    let min_x = x0.max(0).min(w as i32);
    let max_x = x1.max(0).min(w as i32);
    let min_y = y0.max(0).min(h as i32);
    let max_y = y1.max(0).min(h as i32);
    for py in min_y..max_y {
        for px in min_x..max_x {
            blend_pixel(rgba, w, px as u32, py as u32, color, 1.0);
        }
    }
}

fn blend_pixel(rgba: &mut [u8], w: u32, x: u32, y: u32, color: [u8; 4], coverage: f32) {
    let idx = ((y * w + x) * 4) as usize;
    let alpha = (color[3] as f32 / 255.0) * coverage;
    let inv = 1.0 - alpha;
    rgba[idx] = (color[0] as f32 * alpha + rgba[idx] as f32 * inv).round() as u8;
    rgba[idx + 1] = (color[1] as f32 * alpha + rgba[idx + 1] as f32 * inv).round() as u8;
    rgba[idx + 2] = (color[2] as f32 * alpha + rgba[idx + 2] as f32 * inv).round() as u8;
    rgba[idx + 3] = 255;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_and_annotations_produce_valid_png_and_bmp() {
        let mut rgba = vec![0u8; 64 * 64 * 4];
        for y in 0..64u32 {
            for x in 0..64u32 {
                let idx = ((y * 64 + x) * 4) as usize;
                rgba[idx] = (x * 4) as u8;
                rgba[idx + 1] = (y * 4) as u8;
                rgba[idx + 2] = 120;
                rgba[idx + 3] = 255;
            }
        }
        let screen = CapturedScreen {
            monitor_x: 0,
            monitor_y: 0,
            width: 64,
            height: 64,
            scale_factor: 1.0,
            rgba,
            cursor_x: 10,
            cursor_y: 10,
            windows: Vec::new(),
        };

        let bmp = screen.encode_fast_bmp_24();
        assert_eq!(&bmp[0..2], b"BM");

        let cropped = screen.crop_and_composite(
            10,
            10,
            40,
            40,
            &[
                AnnotationShape::Mosaic {
                    x0: 12.0,
                    y0: 12.0,
                    x1: 28.0,
                    y1: 28.0,
                    block_px: 8,
                },
                AnnotationShape::Rect {
                    x0: 15.0,
                    y0: 15.0,
                    x1: 45.0,
                    y1: 45.0,
                    color: [239, 68, 68, 255],
                    stroke_px: 2.0,
                },
                AnnotationShape::Arrow {
                    x0: 16.0,
                    y0: 40.0,
                    x1: 44.0,
                    y1: 18.0,
                    color: [239, 68, 68, 255],
                    stroke_px: 3.0,
                    head: true,
                    dashed: false,
                },
                AnnotationShape::Arrow {
                    x0: 20.0,
                    y0: 22.0,
                    x1: 42.0,
                    y1: 22.0,
                    color: [0, 102, 255, 255],
                    stroke_px: 2.5,
                    head: false,
                    dashed: true,
                },
                AnnotationShape::Blur {
                    x0: 28.0,
                    y0: 28.0,
                    x1: 46.0,
                    y1: 46.0,
                    radius_px: 6,
                },
                AnnotationShape::Step {
                    x: 24.0,
                    y: 36.0,
                    number: 1,
                    color: [255, 26, 26, 255],
                    radius_px: 10.0,
                },
                AnnotationShape::Ellipse {
                    x0: 18.0,
                    y0: 18.0,
                    x1: 38.0,
                    y1: 36.0,
                    color: [29, 155, 240, 255],
                    stroke_px: 2.0,
                },
                AnnotationShape::Pen {
                    points: vec![(18.0, 22.0), (26.0, 28.0), (34.0, 24.0)],
                    color: [245, 158, 11, 98],
                    stroke_px: 6.0,
                },
                AnnotationShape::Text {
                    x: 20.0,
                    y: 26.0,
                    text: "标注".into(),
                    color: [34, 197, 94, 255],
                    font_size_px: 12.0,
                },
            ],
        );
        assert_eq!(cropped.width, 40);
        assert_eq!(cropped.height, 40);
        // 矩形左上角 (5, 5) 处应当已被绘上红色标注
        let red_idx = ((5 * 40 + 5) * 4) as usize;
        assert_eq!(cropped.rgba[red_idx], 239);

        let png = cropped.encode_png().expect("png encode");
        assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn pin_toolbar_origin_top_down_prefers_outside_and_falls_back_inside() {
        let (x, y, inside) = compute_pin_toolbar_origin_top_down(
            600.0, 400.0, 300.0, 200.0, 0.0, 0.0, 1920.0, 1043.0, 150.0, 28.0, 6.0, 4.0,
        );
        assert!(!inside);
        assert_eq!((x, y), (750.0, 606.0));

        let (x2, y2, inside2) = compute_pin_toolbar_origin_top_down(
            600.0, 833.0, 300.0, 200.0, 0.0, 0.0, 1920.0, 1043.0, 150.0, 28.0, 6.0, 4.0,
        );
        assert!(!inside2);
        assert_eq!((x2, y2), (750.0, 799.0));

        let (x3, y3, inside3) = compute_pin_toolbar_origin_top_down(
            0.0, 0.0, 900.0, 1043.0, 0.0, 0.0, 1920.0, 1043.0, 150.0, 28.0, 6.0, 4.0,
        );
        assert!(!inside3);
        assert_eq!((x3, y3), (906.0, 1011.0));

        let (x4, y4, inside4) = compute_pin_toolbar_origin_top_down(
            0.0, 0.0, 1920.0, 1043.0, 0.0, 0.0, 1920.0, 1043.0, 150.0, 28.0, 6.0, 4.0,
        );
        assert!(inside4);
        assert!(x4 + 150.0 <= 1920.0 && y4 + 28.0 <= 1043.0);

        let (x5, y5, inside5) = compute_pin_toolbar_origin_top_down(
            -1600.0, 200.0, 300.0, 200.0, -1920.0, 0.0, 1920.0, 1080.0, 225.0, 42.0, 9.0, 6.0,
        );
        assert!(!inside5);
        assert_eq!((x5, y5), (-1525.0, 409.0));
    }
}

#[allow(clippy::too_many_arguments)]
pub fn compute_pin_toolbar_origin_top_down(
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
    gap: f64,
    margin: f64,
) -> (f64, f64, bool) {
    let vis_max_x = vis_x + vis_w;
    let vis_max_y = vis_y + vis_h;
    let clamp_x =
        |x: f64| x.clamp(vis_x + margin, (vis_max_x - bar_w - margin).max(vis_x + margin));
    let clamp_y =
        |y: f64| y.clamp(vis_y + margin, (vis_max_y - bar_h - margin).max(vis_y + margin));

    let below_y = pin_y + pin_h + gap;
    if below_y + bar_h <= vis_max_y - margin {
        return (clamp_x(pin_x + pin_w - bar_w).round(), below_y.round(), false);
    }
    let above_y = pin_y - gap - bar_h;
    if above_y >= vis_y + margin {
        return (clamp_x(pin_x + pin_w - bar_w).round(), above_y.round(), false);
    }
    let right_x = pin_x + pin_w + gap;
    if right_x + bar_w <= vis_max_x - margin {
        return (
            right_x.round(),
            clamp_y(pin_y + pin_h - bar_h).round(),
            false,
        );
    }
    let left_x = pin_x - gap - bar_w;
    if left_x >= vis_x + margin {
        return (
            left_x.round(),
            clamp_y(pin_y + pin_h - bar_h).round(),
            false,
        );
    }
    (
        clamp_x(pin_x + pin_w - bar_w - gap).round(),
        clamp_y(pin_y + pin_h - bar_h - gap).round(),
        true,
    )
}
