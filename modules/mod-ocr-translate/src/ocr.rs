use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Instant,
};

use image::{DynamicImage, GenericImageView, RgbImage, imageops};
use mod_model_hub::{ModelAssetId, ModelHubHandle};
use ort::{
    ep,
    environment::Environment,
    session::{Session, builder::GraphOptimizationLevel},
    value::Tensor,
};
use serde::{Deserialize, Serialize};

const DET_MAX_SIDE: u32 = 960;
const DET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const DET_STD: [f32; 3] = [0.229, 0.224, 0.225];
const DET_THRESHOLD: f32 = 0.3;
const DET_MIN_BOX_PX: usize = 4;
const DET_MAX_BOXES: usize = 200;

const REC_HEIGHT: u32 = 48;
const REC_MIN_WIDTH: u32 = 32;
const REC_MAX_WIDTH: u32 = 1280;

const CLS_WIDTH: u32 = 192;
const CLS_HEIGHT: u32 = 48;
const CLS_ASPECT_THRESHOLD: f32 = 1.5;
const CLS_ROTATE_CONFIDENCE: f32 = 0.9;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OcrBox {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrLine {
    pub text: String,
    pub confidence: f32,
    pub bbox: OcrBox,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrOutput {
    pub full_text: String,
    pub lines: Vec<OcrLine>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelBox {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
}

pub struct DetInput {
    pub data: Vec<f32>,
    pub width: usize,
    pub height: usize,
    pub src_width: u32,
    pub src_height: u32,
}

pub struct RecInput {
    pub data: Vec<f32>,
    pub width: usize,
    pub height: usize,
}

pub fn merge_ocr_lines(boxes: Vec<OcrLine>) -> Vec<OcrLine> {
    let mut items: Vec<OcrLine> = boxes
        .into_iter()
        .filter(|line| !line.text.trim().is_empty())
        .collect();
    if items.is_empty() {
        return Vec::new();
    }

    items.sort_by(|a, b| {
        a.bbox
            .y
            .total_cmp(&b.bbox.y)
            .then_with(|| a.bbox.x.total_cmp(&b.bbox.x))
    });

    let mut rows: Vec<(f32, f32, Vec<OcrLine>)> = Vec::new();
    for item in items {
        let mut target_row = None;
        for (idx, (row_y, row_h, _)) in rows.iter().enumerate() {
            if vertical_overlap_ratio(*row_y, *row_h, item.bbox.y, item.bbox.h) >= 0.5 {
                target_row = Some(idx);
                break;
            }
        }
        if let Some(idx) = target_row {
            let (row_y, row_h, row_items) = &mut rows[idx];
            let y1 = (*row_y + *row_h).max(item.bbox.y + item.bbox.h);
            let y0 = (*row_y).min(item.bbox.y);
            *row_y = y0;
            *row_h = (y1 - y0).max(0.0);
            row_items.push(item);
        } else {
            rows.push((item.bbox.y, item.bbox.h, vec![item]));
        }
    }

    let mut merged = Vec::with_capacity(rows.len());
    for (_, _, mut row) in rows {
        row.sort_by(|a, b| a.bbox.x.total_cmp(&b.bbox.x));

        let mut text = String::new();
        let mut conf_sum = 0.0f32;
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;

        for (i, frag) in row.iter().enumerate() {
            if i > 0 && needs_space_between(&row[i - 1], frag) {
                text.push(' ');
            }
            text.push_str(frag.text.trim());
            conf_sum += frag.confidence;
            min_x = min_x.min(frag.bbox.x);
            min_y = min_y.min(frag.bbox.y);
            max_x = max_x.max(frag.bbox.x + frag.bbox.w);
            max_y = max_y.max(frag.bbox.y + frag.bbox.h);
        }

        let x = min_x.clamp(0.0, 1.0);
        let y = min_y.clamp(0.0, 1.0);
        let w = (max_x.clamp(0.0, 1.0) - x).max(0.0);
        let h = (max_y.clamp(0.0, 1.0) - y).max(0.0);
        let count = row.len().max(1) as f32;

        merged.push(OcrLine {
            text,
            confidence: conf_sum / count,
            bbox: OcrBox { x, y, w, h },
        });
    }

    merged.sort_by(|a, b| {
        a.bbox
            .y
            .total_cmp(&b.bbox.y)
            .then_with(|| a.bbox.x.total_cmp(&b.bbox.x))
    });
    merged
}

fn vertical_overlap_ratio(y1: f32, h1: f32, y2: f32, h2: f32) -> f32 {
    let min_h = h1.min(h2);
    if min_h <= 0.0 {
        return 0.0;
    }
    let overlap = (y1 + h1).min(y2 + h2) - y1.max(y2);
    if overlap <= 0.0 {
        0.0
    } else {
        overlap / min_h
    }
}

fn needs_space_between(prev: &OcrLine, next: &OcrLine) -> bool {
    let Some(last) = prev.text.trim_end().chars().last() else {
        return false;
    };
    let Some(first) = next.text.trim_start().chars().next() else {
        return false;
    };
    if !last.is_ascii_alphanumeric() || !first.is_ascii_alphanumeric() {
        return false;
    }
    let gap = next.bbox.x - (prev.bbox.x + prev.bbox.w);
    let threshold = prev.bbox.h.min(next.bbox.h).max(0.001) * 0.12;
    gap >= threshold
}

pub fn parse_charset_metadata(raw: &str) -> Vec<String> {
    raw.lines().map(ToOwned::to_owned).collect()
}

pub fn ctc_greedy_decode(
    logits: &[f32],
    seq_len: usize,
    num_classes: usize,
    dict: &[String],
) -> (String, f32) {
    if seq_len == 0 || num_classes == 0 || logits.len() < seq_len * num_classes {
        return (String::new(), 0.0);
    }

    let mut text = String::new();
    let mut conf_sum = 0.0f32;
    let mut conf_count = 0usize;
    let mut prev_idx = 0usize;

    for t in 0..seq_len {
        let row = &logits[t * num_classes..(t + 1) * num_classes];
        let (best_idx, best_val) = argmax(row);
        if best_idx == 0 {
            prev_idx = 0;
            continue;
        }
        if best_idx == prev_idx {
            continue;
        }
        prev_idx = best_idx;

        if best_idx <= dict.len() {
            let token = &dict[best_idx - 1];
            if token == "space" {
                text.push(' ');
            } else {
                text.push_str(token);
            }
            conf_sum += row_probability(row, best_val);
            conf_count += 1;
        } else if best_idx == dict.len() + 1 && num_classes == dict.len() + 2 {
            text.push(' ');
            conf_sum += row_probability(row, best_val);
            conf_count += 1;
        }
    }

    let confidence = if conf_count == 0 {
        0.0
    } else {
        (conf_sum / conf_count as f32).clamp(0.0, 1.0)
    };
    (text, confidence)
}

fn argmax(values: &[f32]) -> (usize, f32) {
    let mut best_idx = 0usize;
    let mut best_val = f32::NEG_INFINITY;
    for (idx, &val) in values.iter().enumerate() {
        if val > best_val {
            best_val = val;
            best_idx = idx;
        }
    }
    (best_idx, best_val)
}

fn row_probability(row: &[f32], max_val: f32) -> f32 {
    if (0.0..=1.0001).contains(&max_val) && row.iter().all(|&v| (-0.0001..=1.0001).contains(&v)) {
        return max_val.clamp(0.0, 1.0);
    }
    let denom: f32 = row.iter().map(|&v| (v - max_val).exp()).sum();
    if denom > 0.0 && denom.is_finite() {
        (1.0 / denom).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn round_to_multiple_of_32(v: u32) -> u32 {
    ((v + 16) / 32).max(1) * 32
}

pub fn preprocess_det(img: &DynamicImage) -> DetInput {
    let (src_width, src_height) = img.dimensions();
    let max_side = src_width.max(src_height).max(1);
    let scale = if max_side > DET_MAX_SIDE {
        DET_MAX_SIDE as f32 / max_side as f32
    } else {
        1.0
    };
    let dst_w = round_to_multiple_of_32((src_width as f32 * scale).round() as u32);
    let dst_h = round_to_multiple_of_32((src_height as f32 * scale).round() as u32);
    let resized = img
        .resize_exact(dst_w, dst_h, imageops::FilterType::Triangle)
        .to_rgb8();

    let w = dst_w as usize;
    let h = dst_h as usize;
    let plane = w * h;
    let mut data = vec![0.0f32; 3 * plane];
    for y in 0..h {
        for x in 0..w {
            let p = resized.get_pixel(x as u32, y as u32);
            let idx = y * w + x;
            for c in 0..3 {
                data[c * plane + idx] = (p[c] as f32 / 255.0 - DET_MEAN[c]) / DET_STD[c];
            }
        }
    }

    DetInput {
        data,
        width: w,
        height: h,
        src_width,
        src_height,
    }
}

pub fn extract_det_boxes(
    prob_map: &[f32],
    width: usize,
    height: usize,
    threshold: f32,
    min_size_px: usize,
    max_boxes: usize,
) -> Vec<PixelBox> {
    let total = width.saturating_mul(height);
    if total == 0 || prob_map.len() < total || max_boxes == 0 {
        return Vec::new();
    }

    let mut visited = vec![false; total];
    let mut queue = VecDeque::new();
    let mut boxes = Vec::new();

    for sy in 0..height {
        for sx in 0..width {
            let start = sy * width + sx;
            if visited[start] || prob_map[start] < threshold {
                continue;
            }
            visited[start] = true;
            queue.push_back((sx, sy));

            let mut min_x = sx;
            let mut max_x = sx;
            let mut min_y = sy;
            let mut max_y = sy;

            while let Some((x, y)) = queue.pop_front() {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);

                let neighbors = [
                    (x.wrapping_sub(1), y),
                    (x + 1, y),
                    (x, y.wrapping_sub(1)),
                    (x, y + 1),
                ];
                for (nx, ny) in neighbors {
                    if nx >= width || ny >= height {
                        continue;
                    }
                    let nidx = ny * width + nx;
                    if !visited[nidx] && prob_map[nidx] >= threshold {
                        visited[nidx] = true;
                        queue.push_back((nx, ny));
                    }
                }
            }

            let bw = max_x - min_x + 1;
            let bh = max_y - min_y + 1;
            if bw < min_size_px || bh < min_size_px {
                continue;
            }

            let pad = ((bw.min(bh) as f32) * 0.2).round().clamp(1.0, 12.0) as usize;
            let x0 = min_x.saturating_sub(pad);
            let y0 = min_y.saturating_sub(pad);
            let x1 = (max_x + 1 + pad).min(width);
            let y1 = (max_y + 1 + pad).min(height);
            boxes.push(PixelBox { x0, y0, x1, y1 });
        }
    }

    if boxes.len() > max_boxes {
        boxes.sort_by_key(|b| std::cmp::Reverse((b.x1 - b.x0) * (b.y1 - b.y0)));
        boxes.truncate(max_boxes);
    }
    boxes.sort_by_key(|b| (b.y0, b.x0));
    boxes
}

pub fn preprocess_rec(crop: &RgbImage) -> RecInput {
    let cw = crop.width().max(1);
    let ch = crop.height().max(1);
    let raw_w = ((cw as f32 * REC_HEIGHT as f32 / ch as f32).ceil() as u32).max(1);
    let resize_w = raw_w.min(REC_MAX_WIDTH);
    let padded_w = resize_w.max(REC_MIN_WIDTH);

    let resized = imageops::resize(crop, resize_w, REC_HEIGHT, imageops::FilterType::Triangle);
    let w = padded_w as usize;
    let h = REC_HEIGHT as usize;
    let plane = w * h;
    let mut data = vec![0.0f32; 3 * plane];

    for y in 0..h {
        for x in 0..(resize_w as usize) {
            let p = resized.get_pixel(x as u32, y as u32);
            let idx = y * w + x;
            data[idx] = (p[2] as f32 / 255.0 - 0.5) / 0.5;
            data[plane + idx] = (p[1] as f32 / 255.0 - 0.5) / 0.5;
            data[2 * plane + idx] = (p[0] as f32 / 255.0 - 0.5) / 0.5;
        }
    }

    RecInput {
        data,
        width: w,
        height: h,
    }
}

fn preprocess_cls(crop: &RgbImage) -> Vec<f32> {
    let cw = crop.width().max(1);
    let ch = crop.height().max(1);
    let resize_w = ((cw as f32 * CLS_HEIGHT as f32 / ch as f32).ceil() as u32).clamp(1, CLS_WIDTH);
    let resized = imageops::resize(crop, resize_w, CLS_HEIGHT, imageops::FilterType::Triangle);

    let w = CLS_WIDTH as usize;
    let h = CLS_HEIGHT as usize;
    let plane = w * h;
    let mut data = vec![0.0f32; 3 * plane];

    for y in 0..h {
        for x in 0..(resize_w as usize) {
            let p = resized.get_pixel(x as u32, y as u32);
            let idx = y * w + x;
            data[idx] = (p[2] as f32 / 255.0 - 0.5) / 0.5;
            data[plane + idx] = (p[1] as f32 / 255.0 - 0.5) / 0.5;
            data[2 * plane + idx] = (p[0] as f32 / 255.0 - 0.5) / 0.5;
        }
    }

    data
}

struct LoadedOcrSessions {
    det: Session,
    rec: Session,
    cls: Option<Session>,
    dict: Vec<String>,
    det_path: PathBuf,
    rec_path: PathBuf,
}

#[derive(Default)]
struct OcrEngineState {
    env: Option<Environment>,
    sessions: Option<LoadedOcrSessions>,
}

pub struct OcrEngine {
    state: Mutex<OcrEngineState>,
}

impl Default for OcrEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl OcrEngine {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(OcrEngineState::default()),
        }
    }

    pub fn recognize_image_bytes(
        &self,
        hub: &ModelHubHandle,
        bytes: &[u8],
    ) -> Result<OcrOutput, String> {
        let start = Instant::now();
        let img = image::load_from_memory(bytes)
            .map_err(|e| format!("无法解码图片数据：{e}"))?;

        let Some(paths) = hub.ocr_model_paths() else {
            hub.start_download_async(ModelAssetId::PpOcrV5Mobile);
            return Err(format!(
                "{}尚未下载，已在后台自动开始下载（{}），请稍候重试",
                ModelAssetId::PpOcrV5Mobile.display_name(),
                ModelAssetId::PpOcrV5Mobile.size_label()
            ));
        };

        let Some(dylib_path) = hub.find_onnxruntime_dylib() else {
            return Err(
                "未找到 ONNX Runtime 动态库（libonnxruntime），请在模型中心完成运行时准备后重试"
                    .into(),
            );
        };

        let mut guard = self
            .state
            .lock()
            .map_err(|_| "OCR 引擎锁已损坏".to_string())?;

        if guard.env.is_none() {
            let env = ort::init_from(&dylib_path)
                .map_err(|e| format!("加载 ONNX Runtime 动态库失败（{}）：{e}", dylib_path.display()))?
                .with_name("nookim-ocr")
                .build()
                .map_err(|e| format!("初始化 ONNX Runtime 环境失败：{e}"))?;
            guard.env = Some(env);
        }

        let need_reload = guard.sessions.as_ref().is_none_or(|s| {
            s.det_path != paths.det || s.rec_path != paths.rec
        });

        if need_reload {
            let env = guard
                .env
                .as_ref()
                .ok_or_else(|| "ONNX Runtime 环境未就绪".to_string())?;
            let det = build_session(env, &paths.det)?;
            let rec = build_session(env, &paths.rec)?;
            let cls = if paths.cls.is_file() {
                build_session(env, &paths.cls).ok()
            } else {
                None
            };
            let dict = load_charset(&rec, &paths.rec)?;
            guard.sessions = Some(LoadedOcrSessions {
                det,
                rec,
                cls,
                dict,
                det_path: paths.det,
                rec_path: paths.rec,
            });
        }

        let sessions = guard
            .sessions
            .as_mut()
            .ok_or_else(|| "OCR 模型会话未就绪".to_string())?;

        let det_input = preprocess_det(&img);
        let det_tensor = Tensor::from_array((
            [1usize, 3, det_input.height, det_input.width],
            det_input.data,
        ))
        .map_err(|e| format!("构造检测输入张量失败：{e}"))?;

        let det_outputs = sessions
            .det
            .run(ort::inputs![det_tensor])
            .map_err(|e| format!("文字检测推理失败：{e}"))?;
        let (det_shape, det_data) = det_outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| format!("读取检测输出失败：{e}"))?;

        let (prob_h, prob_w) = match det_shape.len() {
            4 => (det_shape[2] as usize, det_shape[3] as usize),
            3 => (det_shape[1] as usize, det_shape[2] as usize),
            2 => (det_shape[0] as usize, det_shape[1] as usize),
            _ => (det_input.height, det_input.width),
        };

        let pixel_boxes = extract_det_boxes(
            det_data,
            prob_w,
            prob_h,
            DET_THRESHOLD,
            DET_MIN_BOX_PX,
            DET_MAX_BOXES,
        );
        let rgb = img.to_rgb8();
        let src_w = det_input.src_width.max(1) as f32;
        let src_h = det_input.src_height.max(1) as f32;
        let scale_x = src_w / prob_w.max(1) as f32;
        let scale_y = src_h / prob_h.max(1) as f32;

        let mut raw_lines = Vec::with_capacity(pixel_boxes.len());
        for pb in pixel_boxes {
            let cx0 = ((pb.x0 as f32 * scale_x).floor() as u32).min(det_input.src_width.saturating_sub(1));
            let cy0 = ((pb.y0 as f32 * scale_y).floor() as u32).min(det_input.src_height.saturating_sub(1));
            let cx1 = ((pb.x1 as f32 * scale_x).ceil() as u32).clamp(cx0 + 1, det_input.src_width);
            let cy1 = ((pb.y1 as f32 * scale_y).ceil() as u32).clamp(cy0 + 1, det_input.src_height);
            let cw = cx1 - cx0;
            let ch = cy1 - cy0;
            if cw < 2 || ch < 2 {
                continue;
            }

            let mut crop = imageops::crop_imm(&rgb, cx0, cy0, cw, ch).to_image();

            if let Some(cls_session) = sessions.cls.as_mut()
                && (cw as f32 / ch as f32) > CLS_ASPECT_THRESHOLD
            {
                let cls_data = preprocess_cls(&crop);
                if let Ok(cls_tensor) = Tensor::from_array((
                    [1usize, 3, CLS_HEIGHT as usize, CLS_WIDTH as usize],
                    cls_data,
                )) && let Ok(cls_out) = cls_session.run(ort::inputs![cls_tensor])
                    && let Ok((_, probs)) = cls_out[0].try_extract_tensor::<f32>()
                    && probs.len() >= 2
                    && probs[1] > probs[0]
                    && probs[1] > CLS_ROTATE_CONFIDENCE
                {
                    crop = imageops::rotate180(&crop);
                }
            }

            let rec_input = preprocess_rec(&crop);
            let rec_tensor = Tensor::from_array((
                [1usize, 3, rec_input.height, rec_input.width],
                rec_input.data,
            ))
            .map_err(|e| format!("构造识别输入张量失败：{e}"))?;

            let rec_outputs = sessions
                .rec
                .run(ort::inputs![rec_tensor])
                .map_err(|e| format!("文字识别推理失败：{e}"))?;
            let (rec_shape, rec_data) = rec_outputs[0]
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("读取识别输出失败：{e}"))?;

            let (seq_len, num_classes) = match rec_shape.len() {
                3 => (rec_shape[1] as usize, rec_shape[2] as usize),
                2 => (rec_shape[0] as usize, rec_shape[1] as usize),
                _ => continue,
            };

            let (text, confidence) = ctc_greedy_decode(rec_data, seq_len, num_classes, &sessions.dict);
            if text.trim().is_empty() {
                continue;
            }

            raw_lines.push(OcrLine {
                text,
                confidence,
                bbox: OcrBox {
                    x: (cx0 as f32 / src_w).clamp(0.0, 1.0),
                    y: (cy0 as f32 / src_h).clamp(0.0, 1.0),
                    w: (cw as f32 / src_w).clamp(0.0, 1.0),
                    h: (ch as f32 / src_h).clamp(0.0, 1.0),
                },
            });
        }

        let lines = merge_ocr_lines(raw_lines);
        let full_text = lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");

        Ok(OcrOutput {
            full_text,
            lines,
            elapsed_ms: start.elapsed().as_millis() as u64,
        })
    }

    pub fn recognize_image_file(
        &self,
        hub: &ModelHubHandle,
        path: &Path,
    ) -> Result<OcrOutput, String> {
        let bytes = std::fs::read(path)
            .map_err(|e| format!("读取图片文件失败（{}）：{e}", path.display()))?;
        self.recognize_image_bytes(hub, &bytes)
    }
}

fn build_session(env: &Environment, model_path: &Path) -> Result<Session, String> {
    Session::builder(env)
        .map_err(|e| format!("创建 ONNX 会话构建器失败：{e}"))?
        .with_execution_providers([ep::CPU::default().with_arena_allocator(false).build()])
        .map_err(|e| format!("配置 CPU 执行器失败：{e}"))?
        .with_memory_pattern(false)
        .map_err(|e| format!("关闭内存模式优化失败：{e}"))?
        .with_intra_threads(4)
        .map_err(|e| format!("配置推理线程数失败：{e}"))?
        .with_inter_threads(1)
        .map_err(|e| format!("配置并行线程数失败：{e}"))?
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|e| format!("配置图优化级别失败：{e}"))?
        .commit_from_file(model_path)
        .map_err(|e| format!("加载 ONNX 模型失败（{}）：{e}", model_path.display()))
}

fn load_charset(rec_session: &Session, rec_path: &Path) -> Result<Vec<String>, String> {
    if let Ok(meta) = rec_session.metadata()
        && let Some(raw) = meta.custom("character")
    {
        let dict = parse_charset_metadata(&raw);
        if !dict.is_empty() {
            return Ok(dict);
        }
    }

    if let Some(dir) = rec_path.parent() {
        for name in ["ppocrv5_dict.txt", "ppocr_keys_v1.txt", "dict.txt"] {
            let candidate = dir.join(name);
            if candidate.is_file()
                && let Ok(raw) = std::fs::read_to_string(&candidate)
            {
                let dict = parse_charset_metadata(&raw);
                if !dict.is_empty() {
                    return Ok(dict);
                }
            }
        }
    }

    Err("识别模型缺少 character 字符集元数据，且同目录下未找到字典文件".into())
}
