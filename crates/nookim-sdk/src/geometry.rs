use serde::{Deserialize, Serialize};

/// 跨平台统一坐标契约：相对于图像或目标显示器左上角原点的 [0.0, 1.0] 归一化矩形。
/// 由 nookim-platform 负责将 macOS Vision（左下原点）与 Windows OCR（左上像素）统一转换至此格式。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormalizedRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl NormalizedRect {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x: x.clamp(0.0, 1.0),
            y: y.clamp(0.0, 1.0),
            width: width.clamp(0.0, 1.0),
            height: height.clamp(0.0, 1.0),
        }
    }

    /// 将 macOS Vision 的左下角原点归一化坐标转换为统一左上角原点坐标。
    pub fn from_bottom_left(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self::new(x, 1.0 - y - height, width, height)
    }

    /// 将基于物理像素的左上角坐标（如 Windows Media OCR）转换为统一归一化坐标。
    pub fn from_pixels(x: f32, y: f32, width: f32, height: f32, img_w: f32, img_h: f32) -> Self {
        if img_w <= 0.0 || img_h <= 0.0 {
            return Self::new(0.0, 0.0, 0.0, 0.0);
        }
        Self::new(x / img_w, y / img_h, width / img_w, height / img_h)
    }
}
