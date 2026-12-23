use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{
    App, AppContext, Bounds, ClipboardItem, Context, CursorStyle, ElementInputHandler,
    EntityInputHandler, FocusHandle, Focusable, FontWeight, ImageSource, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ObjectFit, ParentElement, PathBuilder, Pixels, Point, Render, RenderImage,
    StatefulInteractiveElement, Styled, StyledImage, UTF16Selection, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, canvas, div, fill, img,
    point, prelude::FluentBuilder, px, rgba, size, svg,
};
use image::{Frame, RgbaImage};
use nookim_platform::capture::{AnnotationShape, AnnotationTool, CapturedScreen, CroppedCapture};
use nookim_platform::{copy_image_to_clipboard, position_native_window_exact};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use smallvec::smallvec;

use crate::pin_window::open_pin_window;

static CAPTURE_OVERLAY_OPEN: AtomicBool = AtomicBool::new(false);

/// 高饱和电光蓝选区主色（深浅背景通吃，边缘锐利醒目）。
const SELECTION_BLUE_HEX: u32 = 0x0066_ffff;
const SELECTION_BLUE_HOVER_HEX: u32 = 0x0052_ccff;
const SELECTION_BLUE_RING_HEX: u32 = 0x0066_ffe6;
const HANDLE_HIT_RADIUS: f32 = 10.0;
const MIN_SELECTION_PX: f32 = 12.0;

const MAIN_TOOLBAR_W: f32 = 472.0;
const MAIN_TOOLBAR_H: f32 = 34.0;
const SUBBAR_COLOR_W: f32 = 272.0;
const SUBBAR_ARROW_W: f32 = 438.0;
const SUBBAR_MOSAIC_W: f32 = 198.0;
const SUBBAR_PICKER_W: f32 = 186.0;
const SUBBAR_H: f32 = 28.0;
const SNAP_TOLERANCE_PX: f32 = 6.0;
const TOAST_DURATION: std::time::Duration = std::time::Duration::from_millis(1400);
const OUT_GAP: f32 = 6.0;
const ROW_GAP: f32 = 4.0;
const EDGE_PAD: f32 = 6.0;

/// 对标 Snipaste 的高饱和鲜亮 8 色标注色板（纯正高对比，不发灰发粉）。
const ANNOTATION_PALETTE: [([u8; 4], u32, &str); 8] = [
    ([0xFF, 0x1A, 0x1A, 0xFF], 0xff1a_1aff, "鲜红"),
    ([0xFF, 0x62, 0x00, 0xFF], 0xff62_00ff, "鲜橙"),
    ([0xFF, 0xCC, 0x00, 0xFF], 0xffcc_00ff, "明黄"),
    ([0x00, 0xB8, 0x2A, 0xFF], 0x00b8_2aff, "鲜绿"),
    ([0x00, 0x66, 0xFF, 0xFF], 0x0066_ffff, "鲜蓝"),
    ([0x8F, 0x00, 0xFF, 0xFF], 0x8f00_ffff, "鲜紫"),
    ([0x11, 0x11, 0x11, 0xFF], 0x1111_11ff, "纯黑"),
    ([0xFF, 0xFF, 0xFF, 0xFF], 0xffff_ffff, "纯白"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SizePreset {
    Small,
    Medium,
    Large,
}

impl SizePreset {
    fn stroke_logical(self, tool: AnnotationTool) -> f32 {
        match tool {
            AnnotationTool::Highlighter => match self {
                Self::Small => 12.0,
                Self::Medium => 18.0,
                Self::Large => 26.0,
            },
            _ => match self {
                Self::Small => 2.5,
                Self::Medium => 4.0,
                Self::Large => 6.5,
            },
        }
    }

    fn font_logical(self) -> f32 {
        match self {
            Self::Small => 16.0,
            Self::Medium => 22.0,
            Self::Large => 30.0,
        }
    }

    fn mosaic_logical(self) -> f32 {
        match self {
            Self::Small => 7.0,
            Self::Medium => 12.0,
            Self::Large => 20.0,
        }
    }

    fn blur_radius_logical(self) -> f32 {
        match self {
            Self::Small => 5.0,
            Self::Medium => 9.0,
            Self::Large => 14.0,
        }
    }

    fn step_radius_logical(self) -> f32 {
        match self {
            Self::Small => 11.0,
            Self::Medium => 13.5,
            Self::Large => 16.5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct LogicalRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl LogicalRect {
    fn from_points(a: (f32, f32), b: (f32, f32)) -> Self {
        let min_x = a.0.min(b.0);
        let max_x = a.0.max(b.0);
        let min_y = a.1.min(b.1);
        let max_y = a.1.max(b.1);
        Self {
            x: min_x,
            y: min_y,
            w: (max_x - min_x).max(0.0),
            h: (max_y - min_y).max(0.0),
        }
    }

    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }

    fn intersects(&self, other: Self) -> bool {
        self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }

    fn right(&self) -> f32 {
        self.x + self.w
    }

    fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

/// 外部优先五级防遮挡、零跳动操作栏布局计算结果。
#[derive(Debug, Clone, Copy)]
struct ToolbarLayout {
    main_x: f32,
    main_y: f32,
    sub_x: f32,
    sub_y: f32,
    is_inside_selection: bool,
}

/// 计算主操作栏与二级属性条坐标：
/// 1. 严格遵循「下外 -> 上外 -> 右外 -> 左外 -> 图内右下（仅四面外部均放不下时）」五级外部优先；
/// 2. 主操作栏 `(main_x, main_y)` 仅由 `sel` 与 `MAIN_TOOLBAR_H` 决定，不随 `sub_w` / `has_subbar` 改变，
///    彻底杜绝点击工具展开二级属性条时操作栏跳进截图区域内；
/// 3. 所有坐标严格 clamp 在屏幕安全边界 `[EDGE_PAD .. vw/vh - EDGE_PAD]` 内，绝不越界被裁切。
fn compute_toolbar_layout(
    sel: LogicalRect,
    vw: f32,
    vh: f32,
    has_subbar: bool,
    sub_w: f32,
) -> ToolbarLayout {
    let clamp_x = |x: f32, w: f32| x.clamp(EDGE_PAD, (vw - w - EDGE_PAD).max(EDGE_PAD));
    let clamp_y = |y: f32, h: f32| y.clamp(EDGE_PAD, (vh - h - EDGE_PAD).max(EDGE_PAD));

    let space_below = vh - sel.bottom();
    let space_above = sel.y;
    let space_right = vw - sel.right();
    let space_left = sel.x;
    let need_vert_main = MAIN_TOOLBAR_H + OUT_GAP + EDGE_PAD;
    let need_horiz_main = MAIN_TOOLBAR_W + OUT_GAP + EDGE_PAD;

    // 1) 优先放在选区正下方外部
    if space_below >= need_vert_main {
        let main_x = clamp_x(sel.right() - MAIN_TOOLBAR_W, MAIN_TOOLBAR_W);
        let main_y = clamp_y(sel.bottom() + OUT_GAP, MAIN_TOOLBAR_H);
        let (sub_x, sub_y) = if !has_subbar {
            (main_x, main_y)
        } else if main_y + MAIN_TOOLBAR_H + ROW_GAP + SUBBAR_H + EDGE_PAD <= vh {
            // 下方垂直空间充裕：直接叠在主栏下方
            (clamp_x(main_x, sub_w), main_y + MAIN_TOOLBAR_H + ROW_GAP)
        } else if main_x - ROW_GAP - sub_w >= EDGE_PAD {
            // 下方够放主栏但不够叠两层：横向并排在主栏左侧，依然 100% 留在截图外部！
            (
                main_x - ROW_GAP - sub_w,
                clamp_y(main_y + (MAIN_TOOLBAR_H - SUBBAR_H) * 0.5, SUBBAR_H),
            )
        } else if main_x + MAIN_TOOLBAR_W + ROW_GAP + sub_w <= vw - EDGE_PAD {
            (
                main_x + MAIN_TOOLBAR_W + ROW_GAP,
                clamp_y(main_y + (MAIN_TOOLBAR_H - SUBBAR_H) * 0.5, SUBBAR_H),
            )
        } else if space_above >= SUBBAR_H + OUT_GAP + EDGE_PAD {
            (clamp_x(main_x, sub_w), sel.y - OUT_GAP - SUBBAR_H)
        } else {
            (
                clamp_x(main_x, sub_w),
                clamp_y(main_y - ROW_GAP - SUBBAR_H, SUBBAR_H),
            )
        };
        return ToolbarLayout {
            main_x,
            main_y,
            sub_x,
            sub_y,
            is_inside_selection: false,
        };
    }

    // 2) 其次放在选区正上方外部
    if space_above >= need_vert_main {
        let main_x = clamp_x(sel.right() - MAIN_TOOLBAR_W, MAIN_TOOLBAR_W);
        let main_y = clamp_y(sel.y - OUT_GAP - MAIN_TOOLBAR_H, MAIN_TOOLBAR_H);
        let (sub_x, sub_y) = if !has_subbar {
            (main_x, main_y)
        } else if main_y - ROW_GAP - SUBBAR_H >= EDGE_PAD {
            (clamp_x(main_x, sub_w), main_y - ROW_GAP - SUBBAR_H)
        } else if main_x - ROW_GAP - sub_w >= EDGE_PAD {
            (
                main_x - ROW_GAP - sub_w,
                clamp_y(main_y + (MAIN_TOOLBAR_H - SUBBAR_H) * 0.5, SUBBAR_H),
            )
        } else if main_x + MAIN_TOOLBAR_W + ROW_GAP + sub_w <= vw - EDGE_PAD {
            (
                main_x + MAIN_TOOLBAR_W + ROW_GAP,
                clamp_y(main_y + (MAIN_TOOLBAR_H - SUBBAR_H) * 0.5, SUBBAR_H),
            )
        } else {
            (
                clamp_x(main_x, sub_w),
                clamp_y(main_y + MAIN_TOOLBAR_H + ROW_GAP, SUBBAR_H),
            )
        };
        return ToolbarLayout {
            main_x,
            main_y,
            sub_x,
            sub_y,
            is_inside_selection: false,
        };
    }

    // 3) 上下均贴边时，检查选区右侧外部空间
    if space_right >= need_horiz_main {
        let main_x = clamp_x(sel.right() + OUT_GAP, MAIN_TOOLBAR_W);
        let min_main_y = EDGE_PAD + SUBBAR_H + ROW_GAP;
        let main_y = (sel.bottom() - MAIN_TOOLBAR_H)
            .clamp(min_main_y, (vh - MAIN_TOOLBAR_H - EDGE_PAD).max(min_main_y));
        let sub_x = clamp_x(main_x, sub_w);
        let sub_y = clamp_y(main_y - ROW_GAP - SUBBAR_H, SUBBAR_H);
        return ToolbarLayout {
            main_x,
            main_y,
            sub_x,
            sub_y,
            is_inside_selection: false,
        };
    }

    // 4) 检查选区左侧外部空间
    if space_left >= need_horiz_main {
        let main_x = clamp_x(sel.x - OUT_GAP - MAIN_TOOLBAR_W, MAIN_TOOLBAR_W);
        let min_main_y = EDGE_PAD + SUBBAR_H + ROW_GAP;
        let main_y = (sel.bottom() - MAIN_TOOLBAR_H)
            .clamp(min_main_y, (vh - MAIN_TOOLBAR_H - EDGE_PAD).max(min_main_y));
        let sub_x = clamp_x(sel.x - OUT_GAP - sub_w, sub_w);
        let sub_y = clamp_y(main_y - ROW_GAP - SUBBAR_H, SUBBAR_H);
        return ToolbarLayout {
            main_x,
            main_y,
            sub_x,
            sub_y,
            is_inside_selection: false,
        };
    }

    // 5) 四面外部均无足够空间（如接近全屏选区）：退入选区内部右下角，且主栏 Y 锚定不变，二级条向内上方展开
    let main_x = clamp_x(sel.right() - MAIN_TOOLBAR_W - 10.0, MAIN_TOOLBAR_W);
    let main_y = clamp_y(sel.bottom() - MAIN_TOOLBAR_H - 10.0, MAIN_TOOLBAR_H);
    let sub_x = clamp_x(main_x, sub_w);
    let sub_y = clamp_y(main_y - ROW_GAP - SUBBAR_H, SUBBAR_H);
    ToolbarLayout {
        main_x,
        main_y,
        sub_x,
        sub_y,
        is_inside_selection: true,
    }
}

fn compute_tooltip_position(
    layout: ToolbarLayout,
    has_subbar: bool,
    rel_center_x: f32,
    tip_w_est: f32,
    vw: f32,
    vh: f32,
) -> (f32, f32) {
    let tip_x = (layout.main_x + rel_center_x - tip_w_est * 0.5)
        .clamp(EDGE_PAD, (vw - tip_w_est - EDGE_PAD).max(EDGE_PAD));
    let tip_h = 24.0f32;
    let sub_rect = LogicalRect {
        x: layout.sub_x,
        y: layout.sub_y,
        w: SUBBAR_COLOR_W,
        h: SUBBAR_H,
    };

    // 候选 1：主栏紧下方（若与二级条重叠则顺延到二级条下方）
    let mut cand_below_y = layout.main_y + MAIN_TOOLBAR_H + 5.0;
    let cand_below_rect = LogicalRect {
        x: tip_x,
        y: cand_below_y,
        w: tip_w_est,
        h: tip_h,
    };
    if has_subbar && cand_below_rect.intersects(sub_rect) {
        cand_below_y = layout.sub_y + SUBBAR_H + 5.0;
    }
    if cand_below_y + tip_h + EDGE_PAD <= vh {
        return (tip_x, cand_below_y);
    }

    // 候选 2：主栏紧上方（若与二级条重叠则顺延到二级条上方）
    let mut cand_above_y = layout.main_y - tip_h - 5.0;
    let cand_above_rect = LogicalRect {
        x: tip_x,
        y: cand_above_y,
        w: tip_w_est,
        h: tip_h,
    };
    if has_subbar && cand_above_rect.intersects(sub_rect) {
        cand_above_y = layout.sub_y - tip_h - 5.0;
    }
    (
        tip_x,
        cand_above_y.clamp(EDGE_PAD, (vh - tip_h - EDGE_PAD).max(EDGE_PAD)),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResizeHandle {
    NorthWest,
    North,
    NorthEast,
    East,
    SouthEast,
    South,
    SouthWest,
    West,
}

impl ResizeHandle {
    fn cursor(self) -> CursorStyle {
        match self {
            Self::NorthWest | Self::SouthEast => CursorStyle::ResizeUpLeftDownRight,
            Self::NorthEast | Self::SouthWest => CursorStyle::ResizeUpRightDownLeft,
            Self::North | Self::South => CursorStyle::ResizeUpDown,
            Self::East | Self::West => CursorStyle::ResizeLeftRight,
        }
    }
}

#[derive(Debug, Clone)]
enum LogicalAnnotation {
    Rect {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: [u8; 4],
        stroke: f32,
    },
    Ellipse {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: [u8; 4],
        stroke: f32,
    },
    Arrow {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: [u8; 4],
        stroke: f32,
        head: bool,
        dashed: bool,
    },
    Pen {
        points: Vec<(f32, f32)>,
        color: [u8; 4],
        stroke: f32,
    },
    Text {
        x: f32,
        y: f32,
        text: String,
        color: [u8; 4],
        font_size: f32,
    },
    Mosaic {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        cell: f32,
    },
    Blur {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        radius: f32,
    },
    Step {
        x: f32,
        y: f32,
        number: u32,
        color: [u8; 4],
        radius: f32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum SnapGuide {
    Vertical(f32),
    Horizontal(f32),
}

impl LogicalAnnotation {
    fn translated(&self, dx: f32, dy: f32) -> Self {
        match *self {
            Self::Rect {
                x0,
                y0,
                x1,
                y1,
                color,
                stroke,
            } => Self::Rect {
                x0: x0 + dx,
                y0: y0 + dy,
                x1: x1 + dx,
                y1: y1 + dy,
                color,
                stroke,
            },
            Self::Ellipse {
                x0,
                y0,
                x1,
                y1,
                color,
                stroke,
            } => Self::Ellipse {
                x0: x0 + dx,
                y0: y0 + dy,
                x1: x1 + dx,
                y1: y1 + dy,
                color,
                stroke,
            },
            Self::Arrow {
                x0,
                y0,
                x1,
                y1,
                color,
                stroke,
                head,
                dashed,
            } => Self::Arrow {
                x0: x0 + dx,
                y0: y0 + dy,
                x1: x1 + dx,
                y1: y1 + dy,
                color,
                stroke,
                head,
                dashed,
            },
            Self::Pen {
                ref points,
                color,
                stroke,
            } => Self::Pen {
                points: points.iter().map(|&(px, py)| (px + dx, py + dy)).collect(),
                color,
                stroke,
            },
            Self::Text {
                x,
                y,
                ref text,
                color,
                font_size,
            } => Self::Text {
                x: x + dx,
                y: y + dy,
                text: text.clone(),
                color,
                font_size,
            },
            Self::Mosaic {
                x0,
                y0,
                x1,
                y1,
                cell,
            } => Self::Mosaic {
                x0: x0 + dx,
                y0: y0 + dy,
                x1: x1 + dx,
                y1: y1 + dy,
                cell,
            },
            Self::Blur {
                x0,
                y0,
                x1,
                y1,
                radius,
            } => Self::Blur {
                x0: x0 + dx,
                y0: y0 + dy,
                x1: x1 + dx,
                y1: y1 + dy,
                radius,
            },
            Self::Step {
                x,
                y,
                number,
                color,
                radius,
            } => Self::Step {
                x: x + dx,
                y: y + dy,
                number,
                color,
                radius,
            },
        }
    }
}

#[derive(Debug, Clone)]
struct ActiveTextEdit {
    x: f32,
    y: f32,
    text: String,
    marked_range: Option<Range<usize>>,
    color: [u8; 4],
    font_size: f32,
}

#[derive(Debug, Clone)]
enum DragMode {
    None,
    PendingSelect {
        start: (f32, f32),
        candidate_window: Option<LogicalRect>,
    },
    Selecting {
        start: (f32, f32),
    },
    Moving {
        start: (f32, f32),
        origin_rect: LogicalRect,
        origin_annotations: Vec<LogicalAnnotation>,
    },
    Resizing {
        handle: ResizeHandle,
        origin_rect: LogicalRect,
    },
    AnnotatingShape {
        tool: AnnotationTool,
        start: (f32, f32),
        current: (f32, f32),
    },
    AnnotatingFreehand {
        tool: AnnotationTool,
        points: Vec<(f32, f32)>,
    },
}

pub struct CaptureOverlayWindow {
    focus_handle: FocusHandle,
    screen: Arc<CapturedScreen>,
    backdrop_image: Arc<RenderImage>,
    natural_width: f32,
    natural_height: f32,
    cursor_pos: Option<(f32, f32)>,
    hover_detected: Option<LogicalRect>,
    selection: Option<LogicalRect>,
    tool: AnnotationTool,
    color_idx: usize,
    size_preset: SizePreset,
    line_has_head: bool,
    line_dashed: bool,
    mosaic_frosted: bool,
    picker_rgb_mode: bool,
    drag: DragMode,
    annotations: Vec<LogicalAnnotation>,
    active_guides: Vec<SnapGuide>,
    editing_text: Option<ActiveTextEdit>,
    text_ime_bounds: Bounds<Pixels>,
    hovered_tip: Option<(&'static str, f32)>,
    toast: Option<(String, u64)>,
    toast_gen: u64,
}

impl Drop for CaptureOverlayWindow {
    fn drop(&mut self) {
        CAPTURE_OVERLAY_OPEN.store(false, Ordering::SeqCst);
    }
}

impl CaptureOverlayWindow {
    fn new(
        focus_handle: FocusHandle,
        screen: CapturedScreen,
        backdrop_image: Arc<RenderImage>,
    ) -> Self {
        let scale = screen.scale_factor.max(1.0);
        let natural_width = (screen.width as f32 / scale).max(1.0);
        let natural_height = (screen.height as f32 / scale).max(1.0);
        let init_cursor = (
            (screen.cursor_x as f32 / scale).clamp(0.0, natural_width),
            (screen.cursor_y as f32 / scale).clamp(0.0, natural_height),
        );
        let init_detected = detect_non_fullscreen_window(
            &screen,
            natural_width,
            natural_height,
            init_cursor.0,
            init_cursor.1,
        );
        Self {
            focus_handle,
            screen: Arc::new(screen),
            backdrop_image,
            natural_width,
            natural_height,
            cursor_pos: Some(init_cursor),
            hover_detected: init_detected,
            selection: None,
            tool: AnnotationTool::Select,
            color_idx: 0,
            size_preset: SizePreset::Medium,
            line_has_head: true,
            line_dashed: false,
            mosaic_frosted: false,
            picker_rgb_mode: false,
            drag: DragMode::None,
            annotations: Vec::new(),
            active_guides: Vec::new(),
            editing_text: None,
            text_ime_bounds: Bounds::default(),
            hovered_tip: None,
            toast: None,
            toast_gen: 0,
        }
    }

    fn flash_toast(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.toast_gen = self.toast_gen.wrapping_add(1);
        let token = self.toast_gen;
        self.toast = Some((msg.into(), token));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOAST_DURATION).await;
            let _ = this.update(cx, |this, cx| {
                if this.toast.as_ref().is_some_and(|(_, t)| *t == token) {
                    this.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn next_step_number(&self) -> u32 {
        self.annotations
            .iter()
            .filter_map(|a| match *a {
                LogicalAnnotation::Step { number, .. } => Some(number),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            + 1
    }

    fn copy_color_at(&mut self, lx: f32, ly: f32, cx: &mut Context<Self>) {
        let (rgb, _, _) =
            sample_pixel_rgb(&self.screen, self.natural_width, self.natural_height, lx, ly);
        let formatted = format_picked_color(rgb, self.picker_rgb_mode);
        cx.write_to_clipboard(ClipboardItem::new_string(formatted.clone()));
        self.flash_toast(format!("已复制 {formatted}"), cx);
    }

    fn current_color_rgba(&self, tool: AnnotationTool) -> [u8; 4] {
        let mut c = ANNOTATION_PALETTE[self.color_idx.min(ANNOTATION_PALETTE.len() - 1)].0;
        if tool == AnnotationTool::Highlighter {
            c[3] = 0x80;
        }
        c
    }

    fn commit_active_text(&mut self) -> bool {
        let Some(edit) = self.editing_text.take() else {
            return false;
        };
        if edit.text.trim().is_empty() {
            return false;
        }
        self.annotations.push(LogicalAnnotation::Text {
            x: edit.x,
            y: edit.y,
            text: edit.text,
            color: edit.color,
            font_size: edit.font_size,
        });
        true
    }

    fn hit_test_committed_text(&self, px_x: f32, px_y: f32) -> Option<usize> {
        for (idx, ann) in self.annotations.iter().enumerate().rev() {
            if let LogicalAnnotation::Text {
                x,
                y,
                ref text,
                font_size,
                ..
            } = *ann
            {
                let lines: Vec<&str> = text.lines().collect();
                let line_count = lines.len().max(1) as f32;
                let max_chars = lines
                    .iter()
                    .map(|l| {
                        l.chars()
                            .map(|c| if c.is_ascii() { 0.65 } else { 1.08 })
                            .sum::<f32>()
                    })
                    .fold(1.5f32, f32::max);
                let box_w = (max_chars * font_size + 14.0).max(32.0);
                let box_h = (line_count * font_size * 1.32 + 10.0).max(26.0);
                if px_x >= x - 4.0 && px_x <= x + box_w && px_y >= y - 4.0 && px_y <= y + box_h {
                    return Some(idx);
                }
            }
        }
        None
    }

    fn close_and_release(&mut self, window: &mut Window) {
        let _ = window.drop_image(self.backdrop_image.clone());
        window.remove_window();
    }

    fn detect_window_at(&self, logical_x: f32, logical_y: f32) -> Option<LogicalRect> {
        detect_non_fullscreen_window(
            &self.screen,
            self.natural_width,
            self.natural_height,
            logical_x,
            logical_y,
        )
    }

    fn hit_test_resize_handle(sel: LogicalRect, x: f32, y: f32) -> Option<ResizeHandle> {
        let r = HANDLE_HIT_RADIUS;
        let left = sel.x;
        let right = sel.right();
        let top = sel.y;
        let bottom = sel.bottom();
        let mid_x = left + sel.w * 0.5;
        let mid_y = top + sel.h * 0.5;

        let near = |ax: f32, ay: f32| (x - ax).abs() <= r && (y - ay).abs() <= r;

        if near(left, top) {
            return Some(ResizeHandle::NorthWest);
        }
        if near(right, top) {
            return Some(ResizeHandle::NorthEast);
        }
        if near(right, bottom) {
            return Some(ResizeHandle::SouthEast);
        }
        if near(left, bottom) {
            return Some(ResizeHandle::SouthWest);
        }
        if near(mid_x, top) || ((y - top).abs() <= 6.0 && x >= left + r && x <= right - r) {
            return Some(ResizeHandle::North);
        }
        if near(mid_x, bottom) || ((y - bottom).abs() <= 6.0 && x >= left + r && x <= right - r) {
            return Some(ResizeHandle::South);
        }
        if near(left, mid_y) || ((x - left).abs() <= 6.0 && y >= top + r && y <= bottom - r) {
            return Some(ResizeHandle::West);
        }
        if near(right, mid_y) || ((x - right).abs() <= 6.0 && y >= top + r && y <= bottom - r) {
            return Some(ResizeHandle::East);
        }
        None
    }

    fn current_cursor_style(&self) -> CursorStyle {
        match self.drag {
            DragMode::Moving { .. } => return CursorStyle::ClosedHand,
            DragMode::Resizing { handle, .. } => return handle.cursor(),
            DragMode::Selecting { .. }
            | DragMode::AnnotatingShape { .. }
            | DragMode::AnnotatingFreehand { .. } => {
                return CursorStyle::Crosshair;
            }
            DragMode::None | DragMode::PendingSelect { .. } => {}
        }

        if let (Some(sel), Some((cx, cy))) = (self.selection, self.cursor_pos) {
            if let Some(handle) = Self::hit_test_resize_handle(sel, cx, cy) {
                return handle.cursor();
            }
            if sel.contains(cx, cy) {
                return match self.tool {
                    AnnotationTool::Select => CursorStyle::OpenHand,
                    AnnotationTool::Text => CursorStyle::IBeam,
                    _ => CursorStyle::Crosshair,
                };
            }
        }
        CursorStyle::Crosshair
    }

    fn effective_selection(&self) -> LogicalRect {
        if let Some(sel) = self.selection
            && sel.w >= 4.0
            && sel.h >= 4.0
        {
            return sel;
        }
        if let Some(det) = self.hover_detected
            && det.w >= 4.0
            && det.h >= 4.0
        {
            return det;
        }
        LogicalRect {
            x: 0.0,
            y: 0.0,
            w: self.natural_width,
            h: self.natural_height,
        }
    }

    fn physical_crop_and_annotations(&self) -> (u32, u32, u32, u32, Vec<AnnotationShape>) {
        let sel = self.effective_selection();
        let sx = self.screen.width as f32 / self.natural_width.max(1.0);
        let sy = self.screen.height as f32 / self.natural_height.max(1.0);

        let crop_x = (sel.x * sx).round().max(0.0) as u32;
        let crop_y = (sel.y * sy).round().max(0.0) as u32;
        let crop_w = (sel.w * sx).round().max(1.0) as u32;
        let crop_h = (sel.h * sy).round().max(1.0) as u32;

        let shapes = self
            .annotations
            .iter()
            .map(|ann| match *ann {
                LogicalAnnotation::Rect {
                    x0,
                    y0,
                    x1,
                    y1,
                    color,
                    stroke,
                } => AnnotationShape::Rect {
                    x0: x0 * sx,
                    y0: y0 * sy,
                    x1: x1 * sx,
                    y1: y1 * sy,
                    color,
                    stroke_px: (stroke * sx).max(2.0),
                },
                LogicalAnnotation::Ellipse {
                    x0,
                    y0,
                    x1,
                    y1,
                    color,
                    stroke,
                } => AnnotationShape::Ellipse {
                    x0: x0 * sx,
                    y0: y0 * sy,
                    x1: x1 * sx,
                    y1: y1 * sy,
                    color,
                    stroke_px: (stroke * sx).max(2.0),
                },
                LogicalAnnotation::Arrow {
                    x0,
                    y0,
                    x1,
                    y1,
                    color,
                    stroke,
                    head,
                    dashed,
                } => AnnotationShape::Arrow {
                    x0: x0 * sx,
                    y0: y0 * sy,
                    x1: x1 * sx,
                    y1: y1 * sy,
                    color,
                    stroke_px: (stroke * sx).max(2.0),
                    head,
                    dashed,
                },
                LogicalAnnotation::Pen {
                    ref points,
                    color,
                    stroke,
                } => AnnotationShape::Pen {
                    points: points.iter().map(|&(px, py)| (px * sx, py * sy)).collect(),
                    color,
                    stroke_px: (stroke * sx).max(2.0),
                },
                LogicalAnnotation::Text {
                    x,
                    y,
                    ref text,
                    color,
                    font_size,
                } => AnnotationShape::Text {
                    x: x * sx,
                    y: y * sy,
                    text: text.clone(),
                    color,
                    font_size_px: (font_size * sx).max(14.0),
                },
                LogicalAnnotation::Mosaic {
                    x0,
                    y0,
                    x1,
                    y1,
                    cell,
                } => AnnotationShape::Mosaic {
                    x0: x0 * sx,
                    y0: y0 * sy,
                    x1: x1 * sx,
                    y1: y1 * sy,
                    block_px: (cell * sx).round().max(6.0) as u32,
                },
                LogicalAnnotation::Blur {
                    x0,
                    y0,
                    x1,
                    y1,
                    radius,
                } => AnnotationShape::Blur {
                    x0: x0 * sx,
                    y0: y0 * sy,
                    x1: x1 * sx,
                    y1: y1 * sy,
                    radius_px: (radius * sx).round().clamp(3.0, 40.0) as u32,
                },
                LogicalAnnotation::Step {
                    x,
                    y,
                    number,
                    color,
                    radius,
                } => AnnotationShape::Step {
                    x: x * sx,
                    y: y * sy,
                    number,
                    color,
                    radius_px: (radius * sx).max(10.0),
                },
            })
            .collect();

        (crop_x, crop_y, crop_w, crop_h, shapes)
    }

    fn build_cropped(&self) -> (CroppedCapture, i32, i32) {
        let (cx_px, cy_px, cw_px, ch_px, shapes) = self.physical_crop_and_annotations();
        let cropped = self
            .screen
            .crop_and_composite(cx_px, cy_px, cw_px, ch_px, &shapes);
        let abs_x = self.screen.monitor_x + cx_px as i32;
        let abs_y = self.screen.monitor_y + cy_px as i32;
        (cropped, abs_x, abs_y)
    }

    fn finish_copy(&mut self, window: &mut Window) {
        self.commit_active_text();
        let (cropped, _, _) = self.build_cropped();
        self.close_and_release(window);
        std::thread::spawn(move || {
            let _ = copy_image_to_clipboard(cropped.width, cropped.height, &cropped.rgba);
        });
    }

    fn finish_save(&mut self, window: &mut Window) {
        self.commit_active_text();
        let (cropped, _, _) = self.build_cropped();
        self.close_and_release(window);
        std::thread::spawn(move || {
            let _ = cropped.save_png_to_default_dir();
            let _ = copy_image_to_clipboard(cropped.width, cropped.height, &cropped.rgba);
        });
    }

    fn finish_ocr_or_translate(&mut self, auto_translate: bool, window: &mut Window) {
        self.commit_active_text();
        let (cropped, _, _) = self.build_cropped();
        self.close_and_release(window);
        if let Ok(png) = nookim_platform::capture::encode_rgba_to_png(
            cropped.width,
            cropped.height,
            &cropped.rgba,
        ) {
            crate::ocr_translate_view::push_shell_image_request(png, auto_translate);
        }
    }

    fn finish_pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_active_text();
        let (cropped, abs_x, abs_y) = self.build_cropped();
        let scale = self.screen.scale_factor;
        self.close_and_release(window);
        let _ = open_pin_window(cropped, abs_x, abs_y, scale, cx);
    }

    fn set_tool(&mut self, next: AnnotationTool, cx: &mut Context<Self>) {
        self.commit_active_text();
        let next_tool = if self.tool == next {
            AnnotationTool::Select
        } else {
            next
        };
        // 首次切到荧光笔且当前仍是默认红色时，自动优选醒目明黄色荧光笔体验（用户选过其他颜色则保留）
        if next_tool == AnnotationTool::Highlighter && self.color_idx == 0 {
            self.color_idx = 2;
        }
        self.tool = next_tool;
        self.active_guides.clear();
        cx.notify();
    }

    fn set_color(&mut self, idx: usize, cx: &mut Context<Self>) {
        let clamped = idx.min(ANNOTATION_PALETTE.len() - 1);
        self.color_idx = clamped;
        if let Some(ref mut edit) = self.editing_text {
            edit.color = ANNOTATION_PALETTE[clamped].0;
        }
        cx.notify();
    }

    fn set_size_preset(&mut self, preset: SizePreset, cx: &mut Context<Self>) {
        self.size_preset = preset;
        if let Some(ref mut edit) = self.editing_text {
            edit.font_size = preset.font_logical();
        }
        cx.notify();
    }

    fn undo_annotation(&mut self, cx: &mut Context<Self>) {
        if self.editing_text.take().is_some() {
            cx.notify();
            return;
        }
        self.annotations.pop();
        cx.notify();
    }

    fn nudge_selection(&mut self, dx: f32, dy: f32, cx: &mut Context<Self>) {
        let Some(mut sel) = self.selection else {
            return;
        };
        let next_x = (sel.x + dx).clamp(0.0, (self.natural_width - sel.w).max(0.0));
        let next_y = (sel.y + dy).clamp(0.0, (self.natural_height - sel.h).max(0.0));
        let real_dx = next_x - sel.x;
        let real_dy = next_y - sel.y;
        sel.x = next_x;
        sel.y = next_y;
        self.selection = Some(sel);
        for ann in &mut self.annotations {
            *ann = ann.translated(real_dx, real_dy);
        }
        if let Some(ref mut edit) = self.editing_text {
            edit.x += real_dx;
            edit.y += real_dy;
        }
        cx.notify();
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Right {
            if self.editing_text.is_some() {
                self.commit_active_text();
                cx.notify();
                return;
            }
            if self.selection.is_some() {
                self.selection = None;
                self.annotations.clear();
                self.tool = AnnotationTool::Select;
                self.drag = DragMode::None;
                if let Some((x, y)) = self.cursor_pos {
                    self.hover_detected = self.detect_window_at(x, y);
                }
                cx.notify();
            } else {
                self.close_and_release(window);
            }
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }

        let px_x = f32::from(event.position.x).clamp(0.0, self.natural_width);
        let px_y = f32::from(event.position.y).clamp(0.0, self.natural_height);
        self.cursor_pos = Some((px_x, px_y));

        if self.tool == AnnotationTool::Picker {
            self.copy_color_at(px_x, px_y, cx);
            return;
        }

        if let Some(sel) = self.selection {
            let had_active_text = self.editing_text.is_some();
            if had_active_text {
                self.commit_active_text();
            }

            if let Some(handle) = Self::hit_test_resize_handle(sel, px_x, px_y) {
                self.drag = DragMode::Resizing {
                    handle,
                    origin_rect: sel,
                };
                cx.notify();
                return;
            }

            if sel.contains(px_x, px_y) {
                match self.tool {
                    AnnotationTool::Select => {
                        if event.click_count >= 2 {
                            self.finish_copy(window);
                            return;
                        }
                        self.drag = DragMode::Moving {
                            start: (px_x, px_y),
                            origin_rect: sel,
                            origin_annotations: self.annotations.clone(),
                        };
                        cx.notify();
                        return;
                    }
                    AnnotationTool::Text => {
                        if let Some(hit_idx) = self.hit_test_committed_text(px_x, px_y) {
                            if let LogicalAnnotation::Text {
                                x,
                                y,
                                text,
                                color,
                                font_size,
                            } = self.annotations.remove(hit_idx)
                            {
                                self.editing_text = Some(ActiveTextEdit {
                                    x,
                                    y,
                                    text,
                                    marked_range: None,
                                    color,
                                    font_size,
                                });
                            }
                        } else if !had_active_text {
                            let font_size = self.size_preset.font_logical();
                            let tx = px_x.clamp(sel.x + 2.0, (sel.right() - 28.0).max(sel.x));
                            let ty = (px_y - font_size * 0.55)
                                .clamp(sel.y + 2.0, (sel.bottom() - font_size).max(sel.y));
                            self.editing_text = Some(ActiveTextEdit {
                                x: tx,
                                y: ty,
                                text: String::new(),
                                marked_range: None,
                                color: self.current_color_rgba(AnnotationTool::Text),
                                font_size,
                            });
                        }
                        window.focus(&self.focus_handle, cx);
                        cx.notify();
                        return;
                    }
                    AnnotationTool::Pen | AnnotationTool::Highlighter => {
                        self.drag = DragMode::AnnotatingFreehand {
                            tool: self.tool,
                            points: vec![(px_x, px_y)],
                        };
                        cx.notify();
                        return;
                    }
                    AnnotationTool::Step => {
                        let (anchors_x, anchors_y) = collect_snap_anchors(sel, &self.annotations);
                        let (snapped, guides) =
                            snap_point_to_guides((px_x, px_y), &anchors_x, &anchors_y, SNAP_TOLERANCE_PX);
                        let number = self.next_step_number();
                        let radius = self.size_preset.step_radius_logical();
                        self.annotations.push(LogicalAnnotation::Step {
                            x: snapped.0.clamp(sel.x + radius, (sel.right() - radius).max(sel.x)),
                            y: snapped.1.clamp(sel.y + radius, (sel.bottom() - radius).max(sel.y)),
                            number,
                            color: self.current_color_rgba(AnnotationTool::Step),
                            radius,
                        });
                        self.active_guides = guides;
                        cx.notify();
                        return;
                    }
                    AnnotationTool::Picker => {
                        self.copy_color_at(px_x, px_y, cx);
                        return;
                    }
                    AnnotationTool::Rect
                    | AnnotationTool::Ellipse
                    | AnnotationTool::Arrow
                    | AnnotationTool::Mosaic => {
                        let (anchors_x, anchors_y) = collect_snap_anchors(sel, &self.annotations);
                        let (snapped_start, guides) =
                            snap_point_to_guides((px_x, px_y), &anchors_x, &anchors_y, SNAP_TOLERANCE_PX);
                        self.active_guides = guides;
                        self.drag = DragMode::AnnotatingShape {
                            tool: self.tool,
                            start: snapped_start,
                            current: snapped_start,
                        };
                        cx.notify();
                        return;
                    }
                }
            }

            self.drag = DragMode::PendingSelect {
                start: (px_x, px_y),
                candidate_window: None,
            };
            return;
        }

        let candidate = self
            .hover_detected
            .or_else(|| self.detect_window_at(px_x, px_y));
        self.drag = DragMode::PendingSelect {
            start: (px_x, px_y),
            candidate_window: candidate,
        };
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let px_x = f32::from(event.position.x).clamp(0.0, self.natural_width);
        let px_y = f32::from(event.position.y).clamp(0.0, self.natural_height);
        let prev_cursor = self.current_cursor_style();
        self.cursor_pos = Some((px_x, px_y));

        match self.drag.clone() {
            DragMode::None => {
                if self.tool == AnnotationTool::Picker {
                    self.active_guides.clear();
                    cx.notify();
                } else if self.tool == AnnotationTool::Step
                    && let Some(sel) = self.selection
                    && sel.contains(px_x, px_y)
                {
                    let (anchors_x, anchors_y) = collect_snap_anchors(sel, &self.annotations);
                    let (_pt, guides) =
                        snap_point_to_guides((px_x, px_y), &anchors_x, &anchors_y, SNAP_TOLERANCE_PX);
                    self.active_guides = guides;
                    cx.notify();
                } else if self.selection.is_none() {
                    let next_det = self.detect_window_at(px_x, px_y);
                    if next_det != self.hover_detected {
                        self.hover_detected = next_det;
                        cx.notify();
                    }
                } else {
                    let had_guides = !self.active_guides.is_empty();
                    self.active_guides.clear();
                    if had_guides || self.current_cursor_style() != prev_cursor {
                        cx.notify();
                    }
                }
            }
            DragMode::PendingSelect { start, .. } => {
                let dist = ((px_x - start.0).powi(2) + (px_y - start.1).powi(2)).sqrt();
                if dist >= 4.0 {
                    self.tool = AnnotationTool::Select;
                    self.annotations.clear();
                    self.editing_text = None;
                    self.hover_detected = None;
                    self.selection = Some(LogicalRect::from_points(start, (px_x, px_y)));
                    self.drag = DragMode::Selecting { start };
                    cx.notify();
                }
            }
            DragMode::Selecting { start } => {
                self.selection = Some(LogicalRect::from_points(start, (px_x, px_y)));
                cx.notify();
            }
            DragMode::Moving {
                start,
                origin_rect,
                origin_annotations,
            } => {
                let raw_dx = px_x - start.0;
                let raw_dy = px_y - start.1;
                let next_x = (origin_rect.x + raw_dx)
                    .clamp(0.0, (self.natural_width - origin_rect.w).max(0.0));
                let next_y = (origin_rect.y + raw_dy)
                    .clamp(0.0, (self.natural_height - origin_rect.h).max(0.0));
                let dx = next_x - origin_rect.x;
                let dy = next_y - origin_rect.y;
                self.selection = Some(LogicalRect {
                    x: next_x,
                    y: next_y,
                    w: origin_rect.w,
                    h: origin_rect.h,
                });
                self.annotations = origin_annotations
                    .iter()
                    .map(|a| a.translated(dx, dy))
                    .collect();
                cx.notify();
            }
            DragMode::Resizing {
                handle,
                origin_rect,
            } => {
                let mut left = origin_rect.x;
                let mut right = origin_rect.right();
                let mut top = origin_rect.y;
                let mut bottom = origin_rect.bottom();

                match handle {
                    ResizeHandle::NorthWest => {
                        left = px_x;
                        top = px_y;
                    }
                    ResizeHandle::North => {
                        top = px_y;
                    }
                    ResizeHandle::NorthEast => {
                        right = px_x;
                        top = px_y;
                    }
                    ResizeHandle::East => {
                        right = px_x;
                    }
                    ResizeHandle::SouthEast => {
                        right = px_x;
                        bottom = px_y;
                    }
                    ResizeHandle::South => {
                        bottom = px_y;
                    }
                    ResizeHandle::SouthWest => {
                        left = px_x;
                        bottom = px_y;
                    }
                    ResizeHandle::West => {
                        left = px_x;
                    }
                }

                let min_x = left.min(right).clamp(0.0, self.natural_width);
                let max_x = left.max(right).clamp(0.0, self.natural_width);
                let min_y = top.min(bottom).clamp(0.0, self.natural_height);
                let max_y = top.max(bottom).clamp(0.0, self.natural_height);
                self.selection = Some(LogicalRect {
                    x: min_x,
                    y: min_y,
                    w: (max_x - min_x).max(MIN_SELECTION_PX),
                    h: (max_y - min_y).max(MIN_SELECTION_PX),
                });
                cx.notify();
            }
            DragMode::AnnotatingShape { tool, start, .. } => {
                let raw = if let Some(sel) = self.selection {
                    (
                        px_x.clamp(sel.x, sel.right()),
                        px_y.clamp(sel.y, sel.bottom()),
                    )
                } else {
                    (px_x, px_y)
                };
                let shift = event.modifiers.shift;
                let (next_pt, guides) = if let Some(sel) = self.selection {
                    match tool {
                        AnnotationTool::Arrow if shift => {
                            let snapped = snap_arrow_endpoint(start, raw);
                            (
                                (
                                    snapped.0.clamp(sel.x, sel.right()),
                                    snapped.1.clamp(sel.y, sel.bottom()),
                                ),
                                vec![],
                            )
                        }
                        AnnotationTool::Rect | AnnotationTool::Ellipse if shift => {
                            let snapped = snap_square_corner(start, raw);
                            (
                                (
                                    snapped.0.clamp(sel.x, sel.right()),
                                    snapped.1.clamp(sel.y, sel.bottom()),
                                ),
                                vec![],
                            )
                        }
                        AnnotationTool::Arrow
                        | AnnotationTool::Rect
                        | AnnotationTool::Ellipse => {
                            let (anchors_x, anchors_y) =
                                collect_snap_anchors(sel, &self.annotations);
                            let (mut pt, mut g) = snap_point_to_guides(
                                raw,
                                &anchors_x,
                                &anchors_y,
                                SNAP_TOLERANCE_PX,
                            );
                            if tool == AnnotationTool::Arrow {
                                if (pt.0 - start.0).abs() <= SNAP_TOLERANCE_PX {
                                    pt.0 = start.0;
                                    g.push(SnapGuide::Vertical(start.0));
                                }
                                if (pt.1 - start.1).abs() <= SNAP_TOLERANCE_PX {
                                    pt.1 = start.1;
                                    g.push(SnapGuide::Horizontal(start.1));
                                }
                            }
                            (pt, g)
                        }
                        _ => (raw, vec![]),
                    }
                } else {
                    (raw, vec![])
                };
                self.active_guides = guides;
                self.drag = DragMode::AnnotatingShape {
                    tool,
                    start,
                    current: next_pt,
                };
                cx.notify();
            }
            DragMode::AnnotatingFreehand { tool, mut points } => {
                let (cx_clamped, cy_clamped) = if let Some(sel) = self.selection {
                    (
                        px_x.clamp(sel.x, sel.right()),
                        px_y.clamp(sel.y, sel.bottom()),
                    )
                } else {
                    (px_x, px_y)
                };
                let should_push = points.last().is_none_or(|&(lx, ly)| {
                    ((cx_clamped - lx).powi(2) + (cy_clamped - ly).powi(2)) >= 2.25
                });
                if should_push {
                    points.push((cx_clamped, cy_clamped));
                    self.drag = DragMode::AnnotatingFreehand { tool, points };
                    cx.notify();
                }
            }
        }
    }

    fn on_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left {
            return;
        }
        let px_x = f32::from(event.position.x).clamp(0.0, self.natural_width);
        let px_y = f32::from(event.position.y).clamp(0.0, self.natural_height);

        match self.drag.clone() {
            DragMode::None => {}
            DragMode::PendingSelect {
                candidate_window, ..
            } => {
                let mut changed = false;
                if self.selection.is_none()
                    && let Some(win_rect) = candidate_window
                {
                    self.selection = Some(win_rect);
                    self.hover_detected = None;
                    self.tool = AnnotationTool::Select;
                    changed = true;
                }
                self.drag = DragMode::None;
                if changed {
                    cx.notify();
                }
            }
            DragMode::Selecting { start } => {
                let rect = LogicalRect::from_points(start, (px_x, px_y));
                if rect.w < MIN_SELECTION_PX || rect.h < MIN_SELECTION_PX {
                    self.selection = None;
                } else {
                    self.selection = Some(rect);
                    self.tool = AnnotationTool::Select;
                }
                self.drag = DragMode::None;
                cx.notify();
            }
            DragMode::Moving { .. } | DragMode::Resizing { .. } => {
                self.drag = DragMode::None;
                cx.notify();
            }
            DragMode::AnnotatingShape {
                tool,
                start,
                current,
            } => {
                let dist = ((current.0 - start.0).powi(2) + (current.1 - start.1).powi(2)).sqrt();
                if dist >= 3.0 {
                    let color = self.current_color_rgba(tool);
                    let stroke = self.size_preset.stroke_logical(tool);
                    let ann = match tool {
                        AnnotationTool::Rect => LogicalAnnotation::Rect {
                            x0: start.0,
                            y0: start.1,
                            x1: current.0,
                            y1: current.1,
                            color,
                            stroke,
                        },
                        AnnotationTool::Ellipse => LogicalAnnotation::Ellipse {
                            x0: start.0,
                            y0: start.1,
                            x1: current.0,
                            y1: current.1,
                            color,
                            stroke,
                        },
                        AnnotationTool::Arrow => LogicalAnnotation::Arrow {
                            x0: start.0,
                            y0: start.1,
                            x1: current.0,
                            y1: current.1,
                            color,
                            stroke,
                            head: self.line_has_head,
                            dashed: self.line_dashed,
                        },
                        AnnotationTool::Mosaic if self.mosaic_frosted => LogicalAnnotation::Blur {
                            x0: start.0,
                            y0: start.1,
                            x1: current.0,
                            y1: current.1,
                            radius: self.size_preset.blur_radius_logical(),
                        },
                        AnnotationTool::Mosaic => LogicalAnnotation::Mosaic {
                            x0: start.0,
                            y0: start.1,
                            x1: current.0,
                            y1: current.1,
                            cell: self.size_preset.mosaic_logical(),
                        },
                        _ => unreachable!(),
                    };
                    self.annotations.push(ann);
                }
                self.active_guides.clear();
                self.drag = DragMode::None;
                cx.notify();
            }
            DragMode::AnnotatingFreehand { tool, points } => {
                if points.len() >= 2 {
                    self.annotations.push(LogicalAnnotation::Pen {
                        points,
                        color: self.current_color_rgba(tool),
                        stroke: self.size_preset.stroke_logical(tool),
                    });
                }
                self.drag = DragMode::None;
                cx.notify();
            }
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let ctrl = event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
        let shift = event.keystroke.modifiers.shift;

        if let Some(ref mut edit) = self.editing_text {
            let has_marked = edit.marked_range.is_some();
            match key {
                "escape" => {
                    self.editing_text = None;
                    cx.notify();
                    return;
                }
                "enter" if !has_marked => {
                    if shift {
                        edit.text.push('\n');
                    } else {
                        self.commit_active_text();
                    }
                    cx.notify();
                    return;
                }
                "backspace" if !has_marked => {
                    edit.text.pop();
                    cx.notify();
                    return;
                }
                "v" if ctrl => {
                    if let Some(clip) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        edit.text.push_str(&clip);
                        cx.notify();
                    }
                    return;
                }
                _ => return,
            }
        }

        let step = if shift { 10.0 } else { 1.0 };
        match key {
            "escape" => {
                if self.tool == AnnotationTool::Picker && self.selection.is_some() {
                    self.tool = AnnotationTool::Select;
                    self.active_guides.clear();
                    cx.notify();
                } else {
                    self.close_and_release(window);
                }
            }
            "enter" => {
                self.finish_copy(window);
            }
            "c" if ctrl => {
                self.finish_copy(window);
            }
            "c" => {
                if let Some((lx, ly)) = self.cursor_pos {
                    self.copy_color_at(lx, ly, cx);
                }
            }
            "shift" if self.tool == AnnotationTool::Picker => {
                self.picker_rgb_mode = !self.picker_rgb_mode;
                cx.notify();
            }
            "s" if ctrl => {
                self.finish_save(window);
            }
            "z" if ctrl => {
                self.undo_annotation(cx);
            }
            "p" => {
                self.finish_pin(window, cx);
            }
            "v" => {
                self.tool = AnnotationTool::Select;
                self.active_guides.clear();
                cx.notify();
            }
            "1" => self.set_tool(AnnotationTool::Rect, cx),
            "2" => self.set_tool(AnnotationTool::Ellipse, cx),
            "3" => self.set_tool(AnnotationTool::Arrow, cx),
            "4" => self.set_tool(AnnotationTool::Highlighter, cx),
            "5" => self.set_tool(AnnotationTool::Pen, cx),
            "t" | "6" => self.set_tool(AnnotationTool::Text, cx),
            "m" | "7" => self.set_tool(AnnotationTool::Mosaic, cx),
            "n" | "8" => self.set_tool(AnnotationTool::Step, cx),
            "i" | "9" => self.set_tool(AnnotationTool::Picker, cx),
            "up" => self.nudge_selection(0.0, -step, cx),
            "down" => self.nudge_selection(0.0, step, cx),
            "left" => self.nudge_selection(-step, 0.0, cx),
            "right" => self.nudge_selection(step, 0.0, cx),
            _ => {}
        }
    }

    fn collect_render_annotations(&self) -> Vec<LogicalAnnotation> {
        let mut all = self.annotations.clone();
        match self.drag {
            DragMode::AnnotatingShape {
                tool,
                start,
                current,
            } => {
                // 过滤按下首帧 < 2px 的退化零长度闭合路径，避免 lyon 描边尖刺闪烁
                let dist_sq = (current.0 - start.0).powi(2) + (current.1 - start.1).powi(2);
                if dist_sq >= 4.0 {
                    let color = self.current_color_rgba(tool);
                    let stroke = self.size_preset.stroke_logical(tool);
                    match tool {
                        AnnotationTool::Rect => all.push(LogicalAnnotation::Rect {
                            x0: start.0,
                            y0: start.1,
                            x1: current.0,
                            y1: current.1,
                            color,
                            stroke,
                        }),
                        AnnotationTool::Ellipse => all.push(LogicalAnnotation::Ellipse {
                            x0: start.0,
                            y0: start.1,
                            x1: current.0,
                            y1: current.1,
                            color,
                            stroke,
                        }),
                        AnnotationTool::Arrow => all.push(LogicalAnnotation::Arrow {
                            x0: start.0,
                            y0: start.1,
                            x1: current.0,
                            y1: current.1,
                            color,
                            stroke,
                            head: self.line_has_head,
                            dashed: self.line_dashed,
                        }),
                        AnnotationTool::Mosaic if self.mosaic_frosted => {
                            all.push(LogicalAnnotation::Blur {
                                x0: start.0,
                                y0: start.1,
                                x1: current.0,
                                y1: current.1,
                                radius: self.size_preset.blur_radius_logical(),
                            })
                        }
                        AnnotationTool::Mosaic => all.push(LogicalAnnotation::Mosaic {
                            x0: start.0,
                            y0: start.1,
                            x1: current.0,
                            y1: current.1,
                            cell: self.size_preset.mosaic_logical(),
                        }),
                        _ => {}
                    }
                }
            }
            DragMode::AnnotatingFreehand {
                tool,
                ref points,
            } => {
                if points.len() >= 2 {
                    all.push(LogicalAnnotation::Pen {
                        points: points.clone(),
                        color: self.current_color_rgba(tool),
                        stroke: self.size_preset.stroke_logical(tool),
                    });
                }
            }
            _ => {}
        }
        all
    }
}

impl EntityInputHandler for CaptureOverlayWindow {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let edit = self.editing_text.as_ref()?;
        let start = utf16_to_utf8(&edit.text, range_utf16.start);
        let end = utf16_to_utf8(&edit.text, range_utf16.end);
        let lo = start.min(end);
        let hi = start.max(end);
        *adjusted_range = Some(utf8_to_utf16(&edit.text, lo)..utf8_to_utf16(&edit.text, hi));
        Some(edit.text[lo..hi].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let edit = self.editing_text.as_ref()?;
        let end = utf8_to_utf16(&edit.text, edit.text.len());
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let edit = self.editing_text.as_ref()?;
        edit.marked_range.as_ref().map(|r| {
            let s = utf8_to_utf16(&edit.text, r.start.min(edit.text.len()));
            let e = utf8_to_utf16(&edit.text, r.end.min(edit.text.len()));
            s..e
        })
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ref mut edit) = self.editing_text {
            edit.marked_range = None;
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ref mut edit) = self.editing_text else {
            return;
        };
        let target_utf8 = match range_utf16 {
            Some(r) => {
                let s = utf16_to_utf8(&edit.text, r.start);
                let e = utf16_to_utf8(&edit.text, r.end);
                s.min(e)..s.max(e)
            }
            None => edit
                .marked_range
                .clone()
                .unwrap_or(edit.text.len()..edit.text.len()),
        };
        let lo = target_utf8.start.min(edit.text.len());
        let hi = target_utf8.end.min(edit.text.len());
        edit.text.replace_range(lo..hi, text);
        edit.marked_range = None;
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ref mut edit) = self.editing_text else {
            return;
        };
        let target_utf8 = match range_utf16 {
            Some(r) => {
                let s = utf16_to_utf8(&edit.text, r.start);
                let e = utf16_to_utf8(&edit.text, r.end);
                s.min(e)..s.max(e)
            }
            None => edit
                .marked_range
                .clone()
                .unwrap_or(edit.text.len()..edit.text.len()),
        };
        let lo = target_utf8.start.min(edit.text.len());
        let hi = target_utf8.end.min(edit.text.len());
        edit.text.replace_range(lo..hi, new_text);
        if new_text.is_empty() {
            edit.marked_range = None;
        } else {
            edit.marked_range = Some(lo..(lo + new_text.len()));
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let base = if self.text_ime_bounds.size.width > px(0.0) {
            self.text_ime_bounds
        } else {
            element_bounds
        };
        Some(Bounds {
            origin: Point::new(base.origin.x + px(4.0), base.origin.y + base.size.height),
            size: size(px(120.0), px(24.0)),
        })
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let edit = self.editing_text.as_ref()?;
        Some(utf8_to_utf16(&edit.text, edit.text.len()))
    }
}

impl Focusable for CaptureOverlayWindow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CaptureOverlayWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let vw = self.natural_width;
        let vh = self.natural_height;
        let font_family = if cfg!(target_os = "macos") {
            ".SystemUIFont"
        } else {
            "Microsoft YaHei UI"
        };

        let locked_sel = self.selection.filter(|s| s.w >= 4.0 && s.h >= 4.0);
        let is_locked = locked_sel.is_some();
        let highlight_rect = locked_sel.or(self.hover_detected).map(|r| {
            let x0 = r.x.round().clamp(0.0, vw);
            let y0 = r.y.round().clamp(0.0, vh);
            let x1 = r.right().round().clamp(x0, vw);
            let y1 = r.bottom().round().clamp(y0, vh);
            LogicalRect {
                x: x0,
                y: y0,
                w: (x1 - x0).max(0.0),
                h: (y1 - y0).max(0.0),
            }
        });

        // 仅在调整选区框架本身（初框选 / 整体搬移 / 拖角缩放）时暂隐操作栏；
        // 使用标注工具落笔绘制期间操作栏与二级条保持常驻稳定，彻底消除每画一笔工具栏闪烁消失又弹出的问题！
        let is_adjusting_frame = matches!(
            self.drag,
            DragMode::Selecting { .. } | DragMode::Moving { .. } | DragMode::Resizing { .. }
        );
        let show_toolbar = is_locked && !is_adjusting_frame;
        let show_handles =
            is_locked && !matches!(self.drag, DragMode::Selecting { .. } | DragMode::Moving { .. });
        let all_annotations = self.collect_render_annotations();
        let dim_color = rgba(0x090b1076);
        let cursor_style = self.current_cursor_style();

        let mut root = div()
            .id("nookim-capture-overlay")
            .track_focus(&self.focus_handle)
            .font_family(font_family)
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgba(0x000000ff))
            .cursor(cursor_style)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            // 1) 1:1 自然逻辑尺寸冻结底图
            .child(
                img(ImageSource::Render(self.backdrop_image.clone()))
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .w(px(vw))
                    .h(px(vh))
                    .object_fit(ObjectFit::Fill),
            );

        // 2) 四周半透明暗化遮罩（单 canvas 共享精确顶点，零白线漏缝）
        let mask_hole = highlight_rect;
        root = root.child(
            div().absolute().inset_0().child(
                canvas(
                    move |_bounds, _window, _cx| {},
                    move |bounds, _, window, _cx| {
                        let ox = f32::from(bounds.origin.x);
                        let oy = f32::from(bounds.origin.y);
                        let bw = f32::from(bounds.size.width).max(0.0);
                        let bh = f32::from(bounds.size.height).max(0.0);
                        if let Some(sel) = mask_hole {
                            let x0 = sel.x.clamp(0.0, bw);
                            let y0 = sel.y.clamp(0.0, bh);
                            let x1 = sel.right().clamp(x0, bw);
                            let y1 = sel.bottom().clamp(y0, bh);

                            if y0 > 0.0 {
                                window.paint_quad(fill(
                                    Bounds::new(point(px(ox), px(oy)), size(px(bw), px(y0))),
                                    dim_color,
                                ));
                            }
                            if y1 < bh {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(px(ox), px(oy + y1)),
                                        size(px(bw), px(bh - y1)),
                                    ),
                                    dim_color,
                                ));
                            }
                            let mid_h = y1 - y0;
                            if mid_h > 0.0 {
                                if x0 > 0.0 {
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(px(ox), px(oy + y0)),
                                            size(px(x0), px(mid_h)),
                                        ),
                                        dim_color,
                                    ));
                                }
                                if x1 < bw {
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(px(ox + x1), px(oy + y0)),
                                            size(px(bw - x1), px(mid_h)),
                                        ),
                                        dim_color,
                                    ));
                                }
                            }
                        } else {
                            window.paint_quad(fill(bounds, dim_color));
                        }
                    },
                )
                .size_full(),
            ),
        );

        // 3) 常驻矢量标注画布层（始终保持挂载以固定节点树层级，马赛克直接采样真实像素色彩零灰格闪烁）
        let shapes_for_canvas = all_annotations.clone();
        let screen_for_mosaic = self.screen.clone();
        let guides_for_canvas = self.active_guides.clone();
        let sel_for_guides = self.selection;
        root = root.child(
            div().id("capture-vector-layer").absolute().inset_0().child(
                canvas(
                    move |_bounds, _window, _cx| {},
                    move |bounds, _, window, _cx| {
                        if !shapes_for_canvas.is_empty() {
                            paint_annotations_preview(
                                bounds,
                                &shapes_for_canvas,
                                &screen_for_mosaic,
                                vw,
                                vh,
                                window,
                            );
                        }
                        if !guides_for_canvas.is_empty()
                            && let Some(sel) = sel_for_guides
                        {
                            let ox = f32::from(bounds.origin.x);
                            let oy = f32::from(bounds.origin.y);
                            for g in &guides_for_canvas {
                                match *g {
                                    SnapGuide::Vertical(gx) => {
                                        window.paint_quad(fill(
                                            Bounds::new(
                                                point(px(ox + gx - 0.5), px(oy + sel.y)),
                                                size(px(1.0), px(sel.h)),
                                            ),
                                            rgba(0x06b6d4cc),
                                        ));
                                    }
                                    SnapGuide::Horizontal(gy) => {
                                        window.paint_quad(fill(
                                            Bounds::new(
                                                point(px(ox + sel.x), px(oy + gy - 0.5)),
                                                size(px(sel.w), px(1.0)),
                                            ),
                                            rgba(0x06b6d4cc),
                                        ));
                                    }
                                }
                            }
                        }
                    },
                )
                .size_full(),
            ),
        );

        let mut text_layer = div().id("capture-text-layer").absolute().inset_0();
        for ann in &all_annotations {
            match *ann {
                LogicalAnnotation::Text {
                    x,
                    y,
                    ref text,
                    color,
                    font_size,
                } => {
                    let hex = rgba_array_to_hex(color);
                    let mut text_col = div()
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .flex()
                        .flex_col()
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(font_size))
                        .line_height(px(font_size * 1.28))
                        .text_color(rgba(hex));
                    for line in text.split('\n') {
                        text_col = text_col.child(
                            div()
                                .whitespace_nowrap()
                                .child(if line.is_empty() {
                                    " ".to_string()
                                } else {
                                    line.to_string()
                                }),
                        );
                    }
                    text_layer = text_layer.child(text_col);
                }
                LogicalAnnotation::Step {
                    x,
                    y,
                    number,
                    color,
                    radius,
                } => {
                    let d = radius * 2.0;
                    let hex = rgba_array_to_hex(color);
                    let is_light = color[0] > 235 && color[1] > 235 && color[2] > 235;
                    let fg = if is_light { 0x1118_27ff } else { 0xffff_ffff };
                    text_layer = text_layer.child(
                        div()
                            .absolute()
                            .left(px(x - radius))
                            .top(px(y - radius))
                            .w(px(d))
                            .h(px(d))
                            .rounded(px(radius))
                            .bg(rgba(hex))
                            .border_2()
                            .border_color(rgba(0xffff_ffff))
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_weight(FontWeight::BOLD)
                            .text_size(px((radius * 1.05).max(11.0)))
                            .text_color(rgba(fg))
                            .child(number.to_string()),
                    );
                }
                _ => {}
            }
        }
        root = root.child(text_layer);

        // 3b) 正在原位输入的活动文字框（去除了灰雾遮罩，直接以 100% 纯正鲜亮色彩与加粗字重实时呈现）
        if let Some(ref edit) = self.editing_text {
            let hex = rgba_array_to_hex(edit.color);
            let font_size = edit.font_size;
            let focus_handle = self.focus_handle.clone();
            let view_entity_layout = cx.entity().clone();
            let view_entity_paint = cx.entity().clone();

            let ime_canvas = canvas(
                move |bounds, _window, cx| {
                    view_entity_layout.update(cx, |this, _| {
                        this.text_ime_bounds = bounds;
                    });
                    bounds
                },
                move |bounds, _, window, cx| {
                    window.handle_input(
                        &focus_handle,
                        ElementInputHandler::new(bounds, view_entity_paint),
                        cx,
                    );
                },
            )
            .absolute()
            .inset_0();

            let display_lines: Vec<String> = if edit.text.is_empty() {
                vec![String::new()]
            } else {
                edit.text.split('\n').map(ToString::to_string).collect()
            };
            let last_idx = display_lines.len().saturating_sub(1);

            let mut editor_box = div()
                .id("capture-active-text-editor")
                .absolute()
                .left(px(edit.x - 5.0))
                .top(px(edit.y - 3.0))
                .min_w(px(56.0))
                .px(px(5.0))
                .py(px(2.0))
                .rounded(px(4.0))
                .border_2()
                .border_color(rgba(SELECTION_BLUE_RING_HEX))
                .flex()
                .flex_col()
                .font_weight(FontWeight::BOLD)
                .text_size(px(font_size))
                .line_height(px(font_size * 1.28))
                .text_color(rgba(hex))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_this, _ev, _w, cx| {
                        cx.stop_propagation();
                    }),
                )
                .child(ime_canvas);

            for (idx, line) in display_lines.iter().enumerate() {
                let is_last = idx == last_idx;
                editor_box = editor_box.child(
                    div()
                        .flex()
                        .items_center()
                        .whitespace_nowrap()
                        .child(if line.is_empty() && edit.text.is_empty() {
                            div()
                                .text_color(rgba(hex & 0xffffffb8))
                                .child("输入文字…")
                                .into_any_element()
                        } else {
                            div().child(line.clone()).into_any_element()
                        })
                        .when(is_last, |el| {
                            el.child(
                                div()
                                    .ml(px(1.5))
                                    .w(px(2.0))
                                    .h(px(font_size * 1.05))
                                    .bg(rgba(SELECTION_BLUE_HEX)),
                            )
                        }),
                );
            }
            root = root.child(editor_box);
        }

        // 4) 选区/窗口高饱和电光蓝边框、边界防遮挡尺寸标、8 向控制点与外部优先紧凑工具栏
        if let Some(sel) = highlight_rect {
            root = root.child(
                div()
                    .id("capture-selection-border")
                    .absolute()
                    .left(px(sel.x))
                    .top(px(sel.y))
                    .w(px(sel.w))
                    .h(px(sel.h))
                    .border_2()
                    .border_color(rgba(SELECTION_BLUE_HEX)),
            );

            let has_subbar = self.tool != AnnotationTool::Select;
            let sub_w = match self.tool {
                AnnotationTool::Arrow => SUBBAR_ARROW_W,
                AnnotationTool::Mosaic => SUBBAR_MOSAIC_W,
                AnnotationTool::Picker => SUBBAR_PICKER_W,
                _ => SUBBAR_COLOR_W,
            };
            let layout = compute_toolbar_layout(sel, vw, vh, has_subbar, sub_w);

            if is_locked {
                let phys_w = (sel.w * self.screen.width as f32 / vw).round() as u32;
                let phys_h = (sel.h * self.screen.height as f32 / vh).round() as u32;
                let badge_w_est = 94.0f32;
                let badge_h_est = 22.0f32;
                let badge_x = sel.x.clamp(EDGE_PAD, (vw - badge_w_est - EDGE_PAD).max(EDGE_PAD));
                // 尺寸标同样优先放选区外侧上方；顶边贴边时尝试下外侧（避开工具栏），最后才落入图内左上角
                let badge_y = if sel.y >= badge_h_est + OUT_GAP + EDGE_PAD {
                    sel.y - badge_h_est - 4.0
                } else if vh - sel.bottom() >= badge_h_est + OUT_GAP + EDGE_PAD
                    && badge_x + badge_w_est + 8.0 < layout.main_x
                {
                    sel.bottom() + 4.0
                } else {
                    (sel.y + 6.0).clamp(EDGE_PAD, (vh - badge_h_est - EDGE_PAD).max(EDGE_PAD))
                };

                root = root.child(
                    div()
                        .id("capture-size-badge")
                        .absolute()
                        .left(px(badge_x))
                        .top(px(badge_y))
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded(px(5.0))
                        .bg(rgba(0x0f1218f0))
                        .border_1()
                        .border_color(rgba(0xe2e8f028))
                        .text_size(px(11.0))
                        .text_color(rgba(0xf8fafcff))
                        .child(format!("{phys_w} × {phys_h}")),
                );
            }

            if show_handles {
                let mid_x = sel.x + sel.w * 0.5;
                let mid_y = sel.y + sel.h * 0.5;
                let handle_pts = [
                    (sel.x, sel.y),
                    (mid_x, sel.y),
                    (sel.right(), sel.y),
                    (sel.right(), mid_y),
                    (sel.right(), sel.bottom()),
                    (mid_x, sel.bottom()),
                    (sel.x, sel.bottom()),
                    (sel.x, mid_y),
                ];
                for (h_idx, (hx, hy)) in handle_pts.into_iter().enumerate() {
                    root = root.child(
                        div()
                            .id(("capture-handle", h_idx))
                            .absolute()
                            .left(px(hx - 4.5))
                            .top(px(hy - 4.5))
                            .w(px(9.0))
                            .h(px(9.0))
                            .rounded(px(2.5))
                            .bg(rgba(0xffffffff))
                            .border_2()
                            .border_color(rgba(SELECTION_BLUE_HEX)),
                    );
                }
            }

            if show_toolbar {
                let is_annotating_now = matches!(
                    self.drag,
                    DragMode::AnnotatingShape { .. } | DragMode::AnnotatingFreehand { .. }
                );
                let fade_inside_bar = layout.is_inside_selection && is_annotating_now;
                let active_tool = self.tool;
                let has_undo = !self.annotations.is_empty() || self.editing_text.is_some();
                let undo_tip: &'static str = if cfg!(target_os = "macos") {
                    "撤销 (⌘Z)"
                } else {
                    "撤销 (Ctrl+Z)"
                };
                let save_tip: &'static str = if cfg!(target_os = "macos") {
                    "保存图片 (⌘S)"
                } else {
                    "保存图片 (Ctrl+S)"
                };

                let btn_center = |slot_idx: usize, extra_dividers: usize| -> f32 {
                    6.0 + (slot_idx as f32) * 28.0 + (extra_dividers as f32) * 9.0 + 13.0
                };

                let bar = div()
                    .id("capture-floating-toolbar")
                    .absolute()
                    .left(px(layout.main_x))
                    .top(px(layout.main_y))
                    .h(px(MAIN_TOOLBAR_H))
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .px(px(5.0))
                    .rounded(px(9.0))
                    .bg(rgba(0x10141cf5))
                    .border_1()
                    .border_color(rgba(0xe2e8f02e))
                    .when(fade_inside_bar, |el| el.opacity(0.35))
                    .cursor_default()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_this, _ev, _w, cx| {
                            cx.stop_propagation();
                        }),
                    )
                    .child(self.icon_btn(
                        "tool-rect",
                        "icons/rect.svg",
                        "矩形 (1)",
                        btn_center(0, 0),
                        IconBtnKind::Tool(active_tool == AnnotationTool::Rect),
                        cx.listener(|this, _ev, _w, cx| {
                            cx.stop_propagation();
                            this.set_tool(AnnotationTool::Rect, cx);
                        }),
                        cx,
                    ))
                    .child(self.icon_btn(
                        "tool-ellipse",
                        "icons/ellipse.svg",
                        "椭圆 (2)",
                        btn_center(1, 0),
                        IconBtnKind::Tool(active_tool == AnnotationTool::Ellipse),
                        cx.listener(|this, _ev, _w, cx| {
                            cx.stop_propagation();
                            this.set_tool(AnnotationTool::Ellipse, cx);
                        }),
                        cx,
                    ))
                    .child(self.icon_btn(
                        "tool-arrow",
                        "icons/arrow.svg",
                        "箭头 (3)",
                        btn_center(2, 0),
                        IconBtnKind::Tool(active_tool == AnnotationTool::Arrow),
                        cx.listener(|this, _ev, _w, cx| {
                            cx.stop_propagation();
                            this.set_tool(AnnotationTool::Arrow, cx);
                        }),
                        cx,
                    ))
                    .child(self.icon_btn(
                        "tool-highlighter",
                        "icons/highlighter.svg",
                        "荧光笔 (4)",
                        btn_center(3, 0),
                        IconBtnKind::Tool(active_tool == AnnotationTool::Highlighter),
                        cx.listener(|this, _ev, _w, cx| {
                            cx.stop_propagation();
                            this.set_tool(AnnotationTool::Highlighter, cx);
                        }),
                        cx,
                    ))
                    .child(self.icon_btn(
                        "tool-pen",
                        "icons/pen.svg",
                        "画笔 (5)",
                        btn_center(4, 0),
                        IconBtnKind::Tool(active_tool == AnnotationTool::Pen),
                        cx.listener(|this, _ev, _w, cx| {
                            cx.stop_propagation();
                            this.set_tool(AnnotationTool::Pen, cx);
                        }),
                        cx,
                    ))
                    .child(self.icon_btn(
                        "tool-text",
                        "icons/text.svg",
                        "文字 (T)",
                        btn_center(5, 0),
                        IconBtnKind::Tool(active_tool == AnnotationTool::Text),
                        cx.listener(|this, _ev, _w, cx| {
                            cx.stop_propagation();
                            this.set_tool(AnnotationTool::Text, cx);
                        }),
                        cx,
                    ))
                    .child(self.icon_btn(
                        "tool-mosaic",
                        "icons/mosaic.svg",
                        "马赛克 / 毛玻璃 (M)",
                        btn_center(6, 0),
                        IconBtnKind::Tool(active_tool == AnnotationTool::Mosaic),
                        cx.listener(|this, _ev, _w, cx| {
                            cx.stop_propagation();
                            this.set_tool(AnnotationTool::Mosaic, cx);
                        }),
                        cx,
                    ))
                    .child(self.icon_btn(
                        "tool-step",
                        "icons/step.svg",
                        "序号标记 (8)",
                        btn_center(7, 0),
                        IconBtnKind::Tool(active_tool == AnnotationTool::Step),
                        cx.listener(|this, _ev, _w, cx| {
                            cx.stop_propagation();
                            this.set_tool(AnnotationTool::Step, cx);
                        }),
                        cx,
                    ))
                    .child(self.icon_btn(
                        "tool-picker",
                        "icons/pipette.svg",
                        "取色器 (I · C复制)",
                        btn_center(8, 0),
                        IconBtnKind::Tool(active_tool == AnnotationTool::Picker),
                        cx.listener(|this, _ev, _w, cx| {
                            cx.stop_propagation();
                            this.set_tool(AnnotationTool::Picker, cx);
                        }),
                        cx,
                    ))
                    .child(toolbar_divider())
                    .child(self.icon_btn(
                        "tool-undo",
                        "icons/undo.svg",
                        undo_tip,
                        btn_center(9, 1),
                        if has_undo {
                            IconBtnKind::Normal
                        } else {
                            IconBtnKind::Disabled
                        },
                        cx.listener(|this, _ev, _w, cx| {
                            cx.stop_propagation();
                            this.undo_annotation(cx);
                        }),
                        cx,
                    ))
                    .child(toolbar_divider())
                    .child(
                        div()
                            .id("act-ocr")
                            .px(px(5.0))
                            .h(px(24.0))
                            .rounded(px(5.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.0))
                            .text_color(rgba(0xe2e8f0ff))
                            .hover(|s| s.bg(rgba(0xffffff1f)))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _ev, window, _cx| {
                                    this.finish_ocr_or_translate(false, window);
                                }),
                            )
                            .child("识字"),
                    )
                    .child(
                        div()
                            .id("act-translate")
                            .px(px(5.0))
                            .h(px(24.0))
                            .rounded(px(5.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.0))
                            .text_color(rgba(0x93c5fdff))
                            .hover(|s| s.bg(rgba(0xffffff1f)))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _ev, window, _cx| {
                                    this.finish_ocr_or_translate(true, window);
                                }),
                            )
                            .child("译"),
                    )
                    .child(toolbar_divider())
                    .child(self.icon_btn(
                        "act-pin",
                        "icons/pin.svg",
                        "钉图到桌面 (P)",
                        btn_center(10, 2),
                        IconBtnKind::Normal,
                        cx.listener(|this, _ev, window, cx| {
                            cx.stop_propagation();
                            this.finish_pin(window, cx);
                        }),
                        cx,
                    ))
                    .child(self.icon_btn(
                        "act-save",
                        "icons/save.svg",
                        save_tip,
                        btn_center(11, 2),
                        IconBtnKind::Normal,
                        cx.listener(|this, _ev, window, cx| {
                            cx.stop_propagation();
                            this.finish_save(window);
                        }),
                        cx,
                    ))
                    .child(self.icon_btn(
                        "act-cancel",
                        "icons/x.svg",
                        "取消截屏 (Esc)",
                        btn_center(12, 2),
                        IconBtnKind::Normal,
                        cx.listener(|this, _ev, window, cx| {
                            cx.stop_propagation();
                            this.close_and_release(window);
                        }),
                        cx,
                    ))
                    .child(self.icon_btn(
                        "act-copy",
                        "icons/check.svg",
                        "完成并复制 (Enter)",
                        btn_center(13, 2),
                        IconBtnKind::Primary,
                        cx.listener(|this, _ev, window, cx| {
                            cx.stop_propagation();
                            this.finish_copy(window);
                        }),
                        cx,
                    ));

                root = root.child(bar);

                if has_subbar {
                    let mut sub = div()
                        .id("capture-style-subbar")
                        .absolute()
                        .left(px(layout.sub_x))
                        .top(px(layout.sub_y))
                        .h(px(SUBBAR_H))
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .px(px(7.0))
                        .rounded(px(8.0))
                        .bg(rgba(0x10141cf4))
                        .border_1()
                        .border_color(rgba(0xe2e8f028))
                        .when(fade_inside_bar, |el| el.opacity(0.35))
                        .cursor_default()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_this, _ev, _w, cx| {
                                cx.stop_propagation();
                            }),
                        );

                    if active_tool == AnnotationTool::Arrow {
                        let has_head = self.line_has_head;
                        let is_dashed = self.line_dashed;
                        sub = sub
                            .child(subbar_mode_pill(
                                "mode-arrow",
                                "箭头",
                                has_head,
                                cx.listener(|this, _ev, _w, cx| {
                                    cx.stop_propagation();
                                    this.line_has_head = true;
                                    cx.notify();
                                }),
                            ))
                            .child(subbar_mode_pill(
                                "mode-line",
                                "直线",
                                !has_head,
                                cx.listener(|this, _ev, _w, cx| {
                                    cx.stop_propagation();
                                    this.line_has_head = false;
                                    cx.notify();
                                }),
                            ))
                            .child(toolbar_divider())
                            .child(subbar_mode_pill(
                                "mode-solid",
                                "实线",
                                !is_dashed,
                                cx.listener(|this, _ev, _w, cx| {
                                    cx.stop_propagation();
                                    this.line_dashed = false;
                                    cx.notify();
                                }),
                            ))
                            .child(subbar_mode_pill(
                                "mode-dashed",
                                "虚线",
                                is_dashed,
                                cx.listener(|this, _ev, _w, cx| {
                                    cx.stop_propagation();
                                    this.line_dashed = true;
                                    cx.notify();
                                }),
                            ))
                            .child(toolbar_divider());
                    } else if active_tool == AnnotationTool::Mosaic {
                        let frosted = self.mosaic_frosted;
                        sub = sub
                            .child(subbar_mode_pill(
                                "mode-mosaic-grid",
                                "马赛克",
                                !frosted,
                                cx.listener(|this, _ev, _w, cx| {
                                    cx.stop_propagation();
                                    this.mosaic_frosted = false;
                                    cx.notify();
                                }),
                            ))
                            .child(subbar_mode_pill(
                                "mode-mosaic-blur",
                                "毛玻璃",
                                frosted,
                                cx.listener(|this, _ev, _w, cx| {
                                    cx.stop_propagation();
                                    this.mosaic_frosted = true;
                                    cx.notify();
                                }),
                            ))
                            .child(toolbar_divider());
                    } else if active_tool == AnnotationTool::Picker {
                        let rgb_mode = self.picker_rgb_mode;
                        let (rgb, _, _) = self
                            .cursor_pos
                            .map(|(lx, ly)| sample_pixel_rgb(&self.screen, vw, vh, lx, ly))
                            .unwrap_or(([0, 0, 0], 0, 0));
                        let hex_bg = rgba_array_to_hex([rgb[0], rgb[1], rgb[2], 0xFF]);
                        let label = format_picked_color(rgb, rgb_mode);
                        sub = sub
                            .child(subbar_mode_pill(
                                "mode-pick-hex",
                                "HEX",
                                !rgb_mode,
                                cx.listener(|this, _ev, _w, cx| {
                                    cx.stop_propagation();
                                    this.picker_rgb_mode = false;
                                    cx.notify();
                                }),
                            ))
                            .child(subbar_mode_pill(
                                "mode-pick-rgb",
                                "RGB",
                                rgb_mode,
                                cx.listener(|this, _ev, _w, cx| {
                                    cx.stop_propagation();
                                    this.picker_rgb_mode = true;
                                    cx.notify();
                                }),
                            ))
                            .child(toolbar_divider())
                            .child(
                                div()
                                    .w(px(12.0))
                                    .h(px(12.0))
                                    .rounded(px(3.0))
                                    .bg(rgba(hex_bg))
                                    .border_1()
                                    .border_color(rgba(0xffffff60)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(rgba(0xf8fafcff))
                                    .whitespace_nowrap()
                                    .child(label),
                            );
                    }

                    if active_tool != AnnotationTool::Picker {
                        let sizes = [
                            ("size-s", SizePreset::Small, 5.5f32),
                            ("size-m", SizePreset::Medium, 8.5f32),
                            ("size-l", SizePreset::Large, 11.5f32),
                        ];
                        for (sid, preset, dot_px) in sizes {
                            let selected = self.size_preset == preset;
                            sub = sub.child(
                                div()
                                    .id(sid)
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .rounded(px(5.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .bg(if selected {
                                        rgba(0x0066ff38)
                                    } else {
                                        rgba(0x00000000)
                                    })
                                    .hover(|s| s.bg(rgba(0xffffff18)))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _ev, _w, cx| {
                                            cx.stop_propagation();
                                            this.set_size_preset(preset, cx);
                                        }),
                                    )
                                    .child(
                                        div()
                                            .w(px(dot_px))
                                            .h(px(dot_px))
                                            .rounded(px(dot_px))
                                            .bg(if selected {
                                                rgba(0x38bdf8ff)
                                            } else {
                                                rgba(0xe2e8f0ff)
                                            }),
                                    ),
                            );
                        }

                        if active_tool != AnnotationTool::Mosaic {
                            sub = sub.child(toolbar_divider());
                            for (c_idx, &(_, hex, _)) in ANNOTATION_PALETTE.iter().enumerate() {
                                let is_cur = self.color_idx == c_idx;
                                sub = sub.child(
                                    div()
                                        .id(("swatch", c_idx))
                                        .w(px(18.0))
                                        .h(px(18.0))
                                        .rounded(px(9.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .border_2()
                                        .border_color(if is_cur {
                                            rgba(0xffffffff)
                                        } else {
                                            rgba(0x00000000)
                                        })
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _ev, _w, cx| {
                                                cx.stop_propagation();
                                                this.set_color(c_idx, cx);
                                            }),
                                        )
                                        .child(
                                            div()
                                                .w(px(12.5))
                                                .h(px(12.5))
                                                .rounded(px(6.25))
                                                .bg(rgba(hex))
                                                .border_1()
                                                .border_color(rgba(0xffffff40)),
                                        ),
                                );
                            }
                        }
                    }

                    root = root.child(sub);
                }

                if !is_annotating_now
                    && let Some((tip_text, rel_center_x)) = self.hovered_tip
                {
                    let tip_w_est = (tip_text.chars().count() as f32 * 8.5 + 16.0).max(56.0);
                    let (tip_x, tip_y) = compute_tooltip_position(
                        layout,
                        has_subbar,
                        rel_center_x,
                        tip_w_est,
                        vw,
                        vh,
                    );

                    root = root.child(
                        div()
                            .id("capture-toolbar-tooltip")
                            .absolute()
                            .left(px(tip_x))
                            .top(px(tip_y))
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .bg(rgba(0x0b0e14f7))
                            .border_1()
                            .border_color(rgba(0xe2e8f030))
                            .text_size(px(11.0))
                            .text_color(rgba(0xf8fafcff))
                            .whitespace_nowrap()
                            .child(tip_text),
                    );
                }
            }
        }

        if self.tool == AnnotationTool::Picker
            && let Some((cx_l, cy_l)) = self.cursor_pos
        {
            let loupe_w = 132.0f32;
            let loupe_h = 152.0f32;
            let lx = if cx_l + 18.0 + loupe_w <= vw - EDGE_PAD {
                cx_l + 18.0
            } else {
                (cx_l - 18.0 - loupe_w).max(EDGE_PAD)
            };
            let ly = if cy_l + 18.0 + loupe_h <= vh - EDGE_PAD {
                cy_l + 18.0
            } else {
                (cy_l - 18.0 - loupe_h).max(EDGE_PAD)
            };
            let (rgb, phys_x, phys_y) = sample_pixel_rgb(&self.screen, vw, vh, cx_l, cy_l);
            let hex_bg = rgba_array_to_hex([rgb[0], rgb[1], rgb[2], 0xFF]);
            let label = format_picked_color(rgb, self.picker_rgb_mode);
            let screen_for_loupe = self.screen.clone();
            let grid_px = 11i32;
            let cell_sz = 10.0f32;
            let grid_total = grid_px as f32 * cell_sz;

            root = root.child(
                div()
                    .id("capture-color-loupe")
                    .absolute()
                    .left(px(lx))
                    .top(px(ly))
                    .w(px(loupe_w))
                    .p(px(8.0))
                    .rounded(px(9.0))
                    .bg(rgba(0x0f1218f5))
                    .border_1()
                    .border_color(rgba(0xe2e8f030))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div().w(px(grid_total)).h(px(grid_total)).rounded(px(5.0)).overflow_hidden().border_1().border_color(rgba(0xe2e8f040)).child(
                            canvas(
                                move |_b, _w, _c| {},
                                move |bounds, _, window, _cx| {
                                    let ox = f32::from(bounds.origin.x);
                                    let oy = f32::from(bounds.origin.y);
                                    let half = grid_px / 2;
                                    for gy in 0..grid_px {
                                        for gx in 0..grid_px {
                                            let sx = (phys_x as i32 + (gx - half))
                                                .clamp(0, screen_for_loupe.width.saturating_sub(1) as i32)
                                                as usize;
                                            let sy = (phys_y as i32 + (gy - half))
                                                .clamp(0, screen_for_loupe.height.saturating_sub(1) as i32)
                                                as usize;
                                            let idx = (sy * screen_for_loupe.width as usize + sx) * 4;
                                            let col = if idx + 2 < screen_for_loupe.rgba.len() {
                                                rgba_array_to_hex([
                                                    screen_for_loupe.rgba[idx],
                                                    screen_for_loupe.rgba[idx + 1],
                                                    screen_for_loupe.rgba[idx + 2],
                                                    0xFF,
                                                ])
                                            } else {
                                                0x0000_00ff
                                            };
                                            window.paint_quad(fill(
                                                Bounds::new(
                                                    point(px(ox + gx as f32 * cell_sz), px(oy + gy as f32 * cell_sz)),
                                                    size(px(cell_sz + 0.2), px(cell_sz + 0.2)),
                                                ),
                                                rgba(col),
                                            ));
                                        }
                                    }
                                    let cx0 = ox + half as f32 * cell_sz;
                                    let cy0 = oy + half as f32 * cell_sz;
                                    let mut ring = PathBuilder::stroke(px(1.5));
                                    ring.move_to(point(px(cx0), px(cy0)));
                                    ring.line_to(point(px(cx0 + cell_sz), px(cy0)));
                                    ring.line_to(point(px(cx0 + cell_sz), px(cy0 + cell_sz)));
                                    ring.line_to(point(px(cx0), px(cy0 + cell_sz)));
                                    ring.close();
                                    if let Ok(path) = ring.build() {
                                        window.paint_path(path, rgba(0x38bdf8ff));
                                    }
                                },
                            )
                            .size_full(),
                        ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .w(px(12.0))
                                    .h(px(12.0))
                                    .rounded(px(3.0))
                                    .bg(rgba(hex_bg))
                                    .border_1()
                                    .border_color(rgba(0xffffff60)),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgba(0xf8fafcff))
                                    .whitespace_nowrap()
                                    .child(label),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .text_color(rgba(0x94a3b8ff))
                            .whitespace_nowrap()
                            .child(format!("({phys_x}, {phys_y}) · C 复制")),
                    ),
            );
        }

        if let Some((ref msg, _)) = self.toast {
            root = root.child(
                div()
                    .id("capture-toast")
                    .absolute()
                    .left(px((vw * 0.5 - 80.0).max(EDGE_PAD)))
                    .top(px(28.0))
                    .px(px(12.0))
                    .py(px(5.0))
                    .rounded(px(7.0))
                    .bg(rgba(0x0f1218f5))
                    .border_1()
                    .border_color(rgba(0x38bdf880))
                    .text_size(px(11.5))
                    .text_color(rgba(0xf8fafcff))
                    .whitespace_nowrap()
                    .child(msg.clone()),
            );
        }

        root
    }
}

#[derive(Clone, Copy)]
enum IconBtnKind {
    Tool(bool),
    Normal,
    Primary,
    Disabled,
}

impl CaptureOverlayWindow {
    #[allow(clippy::too_many_arguments)]
    fn icon_btn(
        &self,
        id: &'static str,
        icon_path: &'static str,
        tooltip: &'static str,
        rel_center_x: f32,
        kind: IconBtnKind,
        on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (bg_color, border_color, icon_color, interactive) = match kind {
            IconBtnKind::Tool(true) => (
                rgba(0x0066ff45),
                rgba(0x38bdf8cc),
                rgba(0x7dd3fcff),
                true,
            ),
            IconBtnKind::Tool(false) | IconBtnKind::Normal => (
                rgba(0x00000000),
                rgba(0x00000000),
                rgba(0xf1f5f9ff),
                true,
            ),
            IconBtnKind::Primary => (
                rgba(SELECTION_BLUE_HEX),
                rgba(SELECTION_BLUE_HEX),
                rgba(0xffffffff),
                true,
            ),
            IconBtnKind::Disabled => (
                rgba(0x00000000),
                rgba(0x00000000),
                rgba(0x64748b70),
                false,
            ),
        };

        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .w(px(26.0))
            .h(px(26.0))
            .rounded(px(6.0))
            .bg(bg_color)
            .border_1()
            .border_color(border_color)
            .when(interactive, |el| {
                el.cursor_pointer().hover(move |s| match kind {
                    IconBtnKind::Primary => s.bg(rgba(SELECTION_BLUE_HOVER_HEX)),
                    IconBtnKind::Tool(true) => s.bg(rgba(0x0066ff60)),
                    _ => s.bg(rgba(0xffffff1a)),
                })
            })
            .on_hover(cx.listener(move |this, &hovered, _w, cx| {
                if hovered {
                    if this.hovered_tip != Some((tooltip, rel_center_x)) {
                        this.hovered_tip = Some((tooltip, rel_center_x));
                        cx.notify();
                    }
                } else if this.hovered_tip.is_some_and(|(t, _)| t == tooltip) {
                    this.hovered_tip = None;
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, on_click)
            .child(
                svg()
                    .path(icon_path)
                    .w(px(14.5))
                    .h(px(14.5))
                    .text_color(icon_color),
            )
    }
}

fn subbar_mode_pill(
    id: &'static str,
    label: &'static str,
    active: bool,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .h(px(20.0))
        .px(px(7.0))
        .rounded(px(5.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_size(px(10.5))
        .whitespace_nowrap()
        .bg(if active {
            rgba(0x0066ff38)
        } else {
            rgba(0x00000000)
        })
        .text_color(if active {
            rgba(0x7dd3fcff)
        } else {
            rgba(0xcbd5e1ff)
        })
        .hover(|s| s.bg(rgba(0xffffff18)))
        .on_mouse_down(MouseButton::Left, on_click)
        .child(label)
}

fn snap_arrow_endpoint(start: (f32, f32), raw: (f32, f32)) -> (f32, f32) {
    let dx = raw.0 - start.0;
    let dy = raw.1 - start.1;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1.0 {
        return raw;
    }
    let angle = dy.atan2(dx);
    let step = std::f32::consts::FRAC_PI_4;
    let snapped = (angle / step).round() * step;
    (start.0 + len * snapped.cos(), start.1 + len * snapped.sin())
}

fn snap_square_corner(start: (f32, f32), raw: (f32, f32)) -> (f32, f32) {
    let dx = raw.0 - start.0;
    let dy = raw.1 - start.1;
    let side = dx.abs().max(dy.abs());
    (
        start.0 + if dx >= 0.0 { side } else { -side },
        start.1 + if dy >= 0.0 { side } else { -side },
    )
}

fn collect_snap_anchors(sel: LogicalRect, annotations: &[LogicalAnnotation]) -> (Vec<f32>, Vec<f32>) {
    let mut xs = vec![sel.x + sel.w * 0.5];
    let mut ys = vec![sel.y + sel.h * 0.5];
    for ann in annotations {
        match *ann {
            LogicalAnnotation::Rect { x0, y0, x1, y1, .. }
            | LogicalAnnotation::Ellipse { x0, y0, x1, y1, .. } => {
                xs.extend([x0, x1, (x0 + x1) * 0.5]);
                ys.extend([y0, y1, (y0 + y1) * 0.5]);
            }
            LogicalAnnotation::Arrow { x0, y0, x1, y1, .. } => {
                xs.extend([x0, x1]);
                ys.extend([y0, y1]);
            }
            LogicalAnnotation::Step { x, y, .. } => {
                xs.push(x);
                ys.push(y);
            }
            _ => {}
        }
    }
    (xs, ys)
}

fn snap_point_to_guides(
    pt: (f32, f32),
    anchors_x: &[f32],
    anchors_y: &[f32],
    tol: f32,
) -> ((f32, f32), Vec<SnapGuide>) {
    let mut sx = pt.0;
    let mut sy = pt.1;
    let mut guides = Vec::new();
    let mut best_dx = tol + 0.01;
    let mut snapped_x = None;
    for &ax in anchors_x {
        let d = (pt.0 - ax).abs();
        if d <= tol && d < best_dx {
            best_dx = d;
            snapped_x = Some(ax);
        }
    }
    if let Some(ax) = snapped_x {
        sx = ax;
        guides.push(SnapGuide::Vertical(ax));
    }
    let mut best_dy = tol + 0.01;
    let mut snapped_y = None;
    for &ay in anchors_y {
        let d = (pt.1 - ay).abs();
        if d <= tol && d < best_dy {
            best_dy = d;
            snapped_y = Some(ay);
        }
    }
    if let Some(ay) = snapped_y {
        sy = ay;
        guides.push(SnapGuide::Horizontal(ay));
    }
    ((sx, sy), guides)
}

fn sample_pixel_rgb(
    screen: &CapturedScreen,
    vw: f32,
    vh: f32,
    lx: f32,
    ly: f32,
) -> ([u8; 3], u32, u32) {
    if screen.width == 0 || screen.height == 0 || screen.rgba.len() < 4 {
        return ([0, 0, 0], 0, 0);
    }
    let px_x = (lx * screen.width as f32 / vw.max(1.0))
        .round()
        .clamp(0.0, (screen.width - 1) as f32) as u32;
    let px_y = (ly * screen.height as f32 / vh.max(1.0))
        .round()
        .clamp(0.0, (screen.height - 1) as f32) as u32;
    let idx = ((px_y * screen.width + px_x) * 4) as usize;
    if idx + 2 < screen.rgba.len() {
        (
            [screen.rgba[idx], screen.rgba[idx + 1], screen.rgba[idx + 2]],
            px_x,
            px_y,
        )
    } else {
        ([0, 0, 0], px_x, px_y)
    }
}

fn format_picked_color(rgb: [u8; 3], rgb_mode: bool) -> String {
    if rgb_mode {
        format!("rgb({}, {}, {})", rgb[0], rgb[1], rgb[2])
    } else {
        format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
    }
}

fn sample_blurred_block_hex(
    screen: &CapturedScreen,
    vw: f32,
    vh: f32,
    lx0: f32,
    ly0: f32,
    lx1: f32,
    ly1: f32,
    radius: f32,
) -> u32 {
    if screen.width == 0 || screen.height == 0 || screen.rgba.len() < 4 {
        return 0x3341_55ff;
    }
    let sx = screen.width as f32 / vw.max(1.0);
    let sy = screen.height as f32 / vh.max(1.0);
    let cx = ((lx0 + lx1) * 0.5) * sx;
    let cy = ((ly0 + ly1) * 0.5) * sy;
    let rad = (radius * sx).max(4.0);
    let mut sr = 0u32;
    let mut sg = 0u32;
    let mut sb = 0u32;
    let mut count = 0u32;
    for oy in [-1.0f32, 0.0, 1.0] {
        for ox in [-1.0f32, 0.0, 1.0] {
            let px = (cx + ox * rad)
                .round()
                .clamp(0.0, (screen.width - 1) as f32) as u32;
            let py = (cy + oy * rad)
                .round()
                .clamp(0.0, (screen.height - 1) as f32) as u32;
            let idx = ((py * screen.width + px) * 4) as usize;
            if idx + 2 < screen.rgba.len() {
                sr += screen.rgba[idx] as u32;
                sg += screen.rgba[idx + 1] as u32;
                sb += screen.rgba[idx + 2] as u32;
                count += 1;
            }
        }
    }
    if count == 0 {
        return 0x3341_55ff;
    }
    rgba_array_to_hex([
        (sr / count) as u8,
        (sg / count) as u8,
        (sb / count) as u8,
        0xFF,
    ])
}

fn toolbar_divider() -> impl IntoElement {
    div()
        .w(px(1.0))
        .h(px(16.0))
        .mx(px(3.0))
        .bg(rgba(0xe2e8f024))
}

fn rgba_array_to_hex(c: [u8; 4]) -> u32 {
    ((c[0] as u32) << 24) | ((c[1] as u32) << 16) | ((c[2] as u32) << 8) | (c[3] as u32)
}

fn sample_screen_block_hex(
    screen: &CapturedScreen,
    vw: f32,
    vh: f32,
    lx0: f32,
    ly0: f32,
    lx1: f32,
    ly1: f32,
) -> u32 {
    if screen.width == 0 || screen.height == 0 || screen.rgba.len() < 4 {
        return 0x3341_55ff;
    }
    let sx = screen.width as f32 / vw.max(1.0);
    let sy = screen.height as f32 / vh.max(1.0);
    let cx = (((lx0 + lx1) * 0.5) * sx)
        .round()
        .clamp(0.0, (screen.width - 1) as f32) as u32;
    let cy = (((ly0 + ly1) * 0.5) * sy)
        .round()
        .clamp(0.0, (screen.height - 1) as f32) as u32;
    let idx = ((cy * screen.width + cx) * 4) as usize;
    if idx + 2 < screen.rgba.len() {
        rgba_array_to_hex([
            screen.rgba[idx],
            screen.rgba[idx + 1],
            screen.rgba[idx + 2],
            0xFF,
        ])
    } else {
        0x3341_55ff
    }
}

fn paint_annotations_preview(
    bounds: Bounds<Pixels>,
    annotations: &[LogicalAnnotation],
    screen: &CapturedScreen,
    vw: f32,
    vh: f32,
    window: &mut Window,
) {
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);

    for ann in annotations {
        match *ann {
            LogicalAnnotation::Rect {
                x0,
                y0,
                x1,
                y1,
                color,
                stroke,
            } => {
                let min_x = ox + x0.min(x1);
                let max_x = ox + x0.max(x1);
                let min_y = oy + y0.min(y1);
                let max_y = oy + y0.max(y1);
                if (max_x - min_x) < 1.0 && (max_y - min_y) < 1.0 {
                    continue;
                }
                let mut builder = PathBuilder::stroke(px(stroke));
                builder.move_to(point(px(min_x), px(min_y)));
                builder.line_to(point(px(max_x), px(min_y)));
                builder.line_to(point(px(max_x), px(max_y)));
                builder.line_to(point(px(min_x), px(max_y)));
                builder.close();
                if let Ok(path) = builder.build() {
                    window.paint_path(path, rgba(rgba_array_to_hex(color)));
                }
            }
            LogicalAnnotation::Ellipse {
                x0,
                y0,
                x1,
                y1,
                color,
                stroke,
            } => {
                let min_x = ox + x0.min(x1);
                let max_x = ox + x0.max(x1);
                let min_y = oy + y0.min(y1);
                let max_y = oy + y0.max(y1);
                let rx = ((max_x - min_x) * 0.5).max(1.0);
                let ry = ((max_y - min_y) * 0.5).max(1.0);
                let cx = min_x + rx;
                let cy = min_y + ry;
                let segments = 48usize;
                let mut builder = PathBuilder::stroke(px(stroke));
                for i in 0..segments {
                    let theta = (i as f32 / segments as f32) * std::f32::consts::TAU;
                    let px_pt = point(px(cx + rx * theta.cos()), px(cy + ry * theta.sin()));
                    if i == 0 {
                        builder.move_to(px_pt);
                    } else {
                        builder.line_to(px_pt);
                    }
                }
                builder.close();
                if let Ok(path) = builder.build() {
                    window.paint_path(path, rgba(rgba_array_to_hex(color)));
                }
            }
            LogicalAnnotation::Arrow {
                x0,
                y0,
                x1,
                y1,
                color,
                stroke,
                head,
                dashed,
            } => {
                let sx = ox + x0;
                let sy = oy + y0;
                let ex = ox + x1;
                let ey = oy + y1;
                let dx = ex - sx;
                let dy = ey - sy;
                let len = (dx * dx + dy * dy).sqrt();
                if len < 2.0 {
                    continue;
                }
                let ux = dx / len;
                let uy = dy / len;
                let nx = -uy;
                let ny = ux;
                let hex = rgba_array_to_hex(color);

                let (shaft_ex, shaft_ey, head_dims) = if head {
                    let head_len = (stroke * 4.6).clamp(15.0, 34.0).min(len * 0.62);
                    let head_hw = head_len * 0.38;
                    let notch_d = head_len * 0.24;
                    (
                        ex - ux * (head_len - notch_d),
                        ey - uy * (head_len - notch_d),
                        Some((head_len, head_hw, notch_d)),
                    )
                } else {
                    (ex, ey, None)
                };

                let shaft_len = ((shaft_ex - sx).powi(2) + (shaft_ey - sy).powi(2)).sqrt();
                if shaft_len > 1.0 {
                    if dashed {
                        let dash = (stroke * 3.2).max(9.0);
                        let gap = (stroke * 2.2).max(6.5);
                        let step = dash + gap;
                        let mut dist = 0.0f32;
                        while dist < shaft_len {
                            let seg_end = (dist + dash).min(shaft_len);
                            let mut seg = PathBuilder::stroke(px(stroke));
                            seg.move_to(point(px(sx + ux * dist), px(sy + uy * dist)));
                            seg.line_to(point(px(sx + ux * seg_end), px(sy + uy * seg_end)));
                            if let Ok(path) = seg.build() {
                                window.paint_path(path, rgba(hex));
                            }
                            dist += step;
                        }
                    } else {
                        let mut shaft = PathBuilder::stroke(px(stroke));
                        shaft.move_to(point(px(sx), px(sy)));
                        shaft.line_to(point(px(shaft_ex), px(shaft_ey)));
                        if let Ok(path) = shaft.build() {
                            window.paint_path(path, rgba(hex));
                        }
                    }
                }

                if let Some((head_len, head_hw, notch_d)) = head_dims {
                    let bx = ex - ux * head_len;
                    let by = ey - uy * head_len;
                    let notch_x = ex - ux * (head_len - notch_d);
                    let notch_y = ey - uy * (head_len - notch_d);
                    let pts: [Point<Pixels>; 4] = [
                        point(px(ex), px(ey)),
                        point(px(bx + nx * head_hw), px(by + ny * head_hw)),
                        point(px(notch_x), px(notch_y)),
                        point(px(bx - nx * head_hw), px(by - ny * head_hw)),
                    ];
                    let mut dart = PathBuilder::fill();
                    dart.add_polygon(&pts, true);
                    if let Ok(path) = dart.build() {
                        window.paint_path(path, rgba(hex));
                    }
                }
            }
            LogicalAnnotation::Pen {
                ref points,
                color,
                stroke,
            } => {
                if points.len() < 2 {
                    continue;
                }
                let mut builder = PathBuilder::stroke(px(stroke));
                for (i, &(px_x, px_y)) in points.iter().enumerate() {
                    let pt = point(px(ox + px_x), px(oy + px_y));
                    if i == 0 {
                        builder.move_to(pt);
                    } else {
                        builder.line_to(pt);
                    }
                }
                if let Ok(path) = builder.build() {
                    window.paint_path(path, rgba(rgba_array_to_hex(color)));
                }
            }
            LogicalAnnotation::Text { .. } | LogicalAnnotation::Step { .. } => {}
            LogicalAnnotation::Blur {
                x0,
                y0,
                x1,
                y1,
                radius,
            } => {
                let raw_min_x = x0.min(x1);
                let raw_max_x = x0.max(x1);
                let raw_min_y = y0.min(y1);
                let raw_max_y = y0.max(y1);
                let step = (radius * 0.45).clamp(3.0, 5.5);
                let mut ly = raw_min_y;
                while ly < raw_max_y {
                    let ly2 = (ly + step).min(raw_max_y);
                    let mut lx = raw_min_x;
                    while lx < raw_max_x {
                        let lx2 = (lx + step).min(raw_max_x);
                        let shade_hex = sample_blurred_block_hex(
                            screen, vw, vh, lx, ly, lx2, ly2, radius,
                        );
                        window.paint_quad(fill(
                            Bounds::new(
                                point(px(ox + lx), px(oy + ly)),
                                size(px(lx2 - lx + 0.35), px(ly2 - ly + 0.35)),
                            ),
                            rgba(shade_hex),
                        ));
                        lx = lx2;
                    }
                    ly = ly2;
                }
            }
            LogicalAnnotation::Mosaic {
                x0,
                y0,
                x1,
                y1,
                cell,
            } => {
                let raw_min_x = x0.min(x1);
                let raw_max_x = x0.max(x1);
                let raw_min_y = y0.min(y1);
                let raw_max_y = y0.max(y1);
                let step = cell.max(5.0);
                let mut ly = raw_min_y;
                while ly < raw_max_y {
                    let ly2 = (ly + step).min(raw_max_y);
                    let mut lx = raw_min_x;
                    while lx < raw_max_x {
                        let lx2 = (lx + step).min(raw_max_x);
                        let shade_hex =
                            sample_screen_block_hex(screen, vw, vh, lx, ly, lx2, ly2);
                        window.paint_quad(fill(
                            Bounds::new(
                                point(px(ox + lx), px(oy + ly)),
                                size(px(lx2 - lx), px(ly2 - ly)),
                            ),
                            rgba(shade_hex),
                        ));
                        lx = lx2;
                    }
                    ly = ly2;
                }
            }
        }
    }
}

pub fn open_capture_overlay(screen: CapturedScreen, cx: &mut App) -> Result<(), String> {
    if CAPTURE_OVERLAY_OPEN
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Ok(());
    }

    let bgra = screen.to_bgra_pixels();
    let Some(buf) = RgbaImage::from_raw(screen.width, screen.height, bgra) else {
        CAPTURE_OVERLAY_OPEN.store(false, Ordering::SeqCst);
        return Err("构建截屏帧缓冲失败".into());
    };
    let backdrop_image = Arc::new(RenderImage::new(smallvec![Frame::new(buf)]));

    let scale = screen.scale_factor.max(1.0);
    let phys_x = screen.monitor_x;
    let phys_y = screen.monitor_y;
    let phys_w = screen.width as i32;
    let phys_h = screen.height as i32;
    let logical_w = (screen.width as f32 / scale).round().max(320.0);
    let logical_h = (screen.height as f32 / scale).round().max(240.0);

    let bounds = Bounds::new(
        point(px(phys_x as f32 / scale), px(phys_y as f32 / scale)),
        size(px(logical_w), px(logical_h)),
    );

    let options = WindowOptions {
        kind: WindowKind::PopUp,
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        window_background: WindowBackgroundAppearance::Opaque,
        focus: true,
        show: !cfg!(target_os = "macos"),
        is_movable: false,
        is_resizable: false,
        ..Default::default()
    };

    let open_task = cx.open_window(options, move |window, cx| {
        if let Ok(handle) = <Window as HasWindowHandle>::window_handle(window) {
            let raw_id = match handle.as_raw() {
                RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
                RawWindowHandle::AppKit(appkit) => Some(appkit.ns_view.as_ptr() as isize),
                _ => None,
            };
            if let Some(raw_id) = raw_id {
                position_native_window_exact(raw_id, phys_x, phys_y, phys_w, phys_h, true);
            }
        }
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        if !cfg!(target_os = "macos") {
            window.activate_window();
        }
        cx.new(|_| CaptureOverlayWindow::new(focus_handle, screen, backdrop_image))
    });

    cx.spawn(async move |_cx| {
        if open_task.await.is_err() {
            CAPTURE_OVERLAY_OPEN.store(false, Ordering::SeqCst);
        }
    })
    .detach();
    Ok(())
}

fn detect_non_fullscreen_window(
    screen: &CapturedScreen,
    logical_width: f32,
    logical_height: f32,
    logical_x: f32,
    logical_y: f32,
) -> Option<LogicalRect> {
    if screen.windows.is_empty() {
        return None;
    }
    let sx = screen.width as f32 / logical_width.max(1.0);
    let sy = screen.height as f32 / logical_height.max(1.0);
    let px_x = (logical_x * sx).round() as i32;
    let px_y = (logical_y * sy).round() as i32;
    let hit = screen.hit_test_window(px_x, px_y);
    if hit.x == 0 && hit.y == 0 && hit.width >= screen.width && hit.height >= screen.height {
        return None;
    }
    Some(LogicalRect {
        x: (hit.x as f32 / sx).clamp(0.0, logical_width),
        y: (hit.y as f32 / sy).clamp(0.0, logical_height),
        w: (hit.width as f32 / sx).clamp(MIN_SELECTION_PX, logical_width),
        h: (hit.height as f32 / sy).clamp(MIN_SELECTION_PX, logical_height),
    })
}

fn utf16_to_utf8(text: &str, utf16_offset: usize) -> usize {
    let mut u16_count = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if u16_count >= utf16_offset {
            return byte_idx;
        }
        u16_count += ch.len_utf16();
    }
    text.len()
}

fn utf8_to_utf16(text: &str, utf8_offset: usize) -> usize {
    let clamped = utf8_offset.min(text.len());
    text[..clamped].encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolbar_stays_outside_and_never_jumps_into_selection_when_toggling_tool() {
        let vw = 1920.0;
        let vh = 1080.0;
        // 典型靠近屏幕底部但仅留 54px 空隙的大窗口选区（足够放 34px 主栏，不够叠两行 66px）
        let sel = LogicalRect {
            x: 120.0,
            y: 30.0,
            w: 1600.0,
            h: 996.0, // bottom = 1026, space_below = 54px, space_above = 30px
        };

        let before_tool = compute_toolbar_layout(sel, vw, vh, false, SUBBAR_COLOR_W);
        let after_tool = compute_toolbar_layout(sel, vw, vh, true, SUBBAR_COLOR_W);

        assert!(!before_tool.is_inside_selection);
        assert!(!after_tool.is_inside_selection);
        // 主栏坐标完全恒定，绝不因点选工具而跳进截图区
        assert_eq!(before_tool.main_x, after_tool.main_x);
        assert_eq!(before_tool.main_y, after_tool.main_y);
        assert!(after_tool.main_y >= sel.bottom());
        // 二级条横向并排在主栏左侧，同样完全在选区外部且在屏幕边界内
        assert!(after_tool.sub_y >= sel.bottom());
        assert!(after_tool.sub_x >= EDGE_PAD);
        assert!(after_tool.sub_y + SUBBAR_H <= vh - EDGE_PAD);
    }

    #[test]
    fn toolbar_uses_outside_side_or_inside_fallback_respecting_screen_edges() {
        let vw = 1920.0;
        let vh = 1080.0;

        // 上下均贴边但右侧有空余的分屏窗口：应放到右侧外部，绝不钻进截图里
        let left_split = LogicalRect {
            x: 0.0,
            y: 25.0,
            w: 960.0,
            h: 1050.0,
        };
        let side_layout = compute_toolbar_layout(left_split, vw, vh, true, SUBBAR_COLOR_W);
        assert!(!side_layout.is_inside_selection);
        assert!(side_layout.main_x >= left_split.right() + OUT_GAP);
        assert!(side_layout.main_x + MAIN_TOOLBAR_W <= vw - EDGE_PAD);

        // 全屏选区（四面外部均无空间）：退入图内右下角且切换工具时主栏坐标不跳动、不越界
        let fullscreen = LogicalRect {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        let fs_no_tool = compute_toolbar_layout(fullscreen, vw, vh, false, SUBBAR_COLOR_W);
        let fs_with_tool = compute_toolbar_layout(fullscreen, vw, vh, true, SUBBAR_COLOR_W);
        assert!(fs_with_tool.is_inside_selection);
        assert_eq!(fs_no_tool.main_y, fs_with_tool.main_y);
        assert!(fs_with_tool.main_x >= EDGE_PAD);
        assert!(fs_with_tool.main_x + MAIN_TOOLBAR_W <= vw - EDGE_PAD);
        assert!(fs_with_tool.main_y + MAIN_TOOLBAR_H <= vh - EDGE_PAD);
        assert!(fs_with_tool.sub_y >= EDGE_PAD);
    }
}
