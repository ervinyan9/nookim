use nookim_platform::{MonitorInfo, WindowRect};

pub const ACTION_WINDOW_LEFT_HALF: &str = "window.left_half";
pub const ACTION_WINDOW_RIGHT_HALF: &str = "window.right_half";
pub const ACTION_WINDOW_TOP_HALF: &str = "window.top_half";
pub const ACTION_WINDOW_BOTTOM_HALF: &str = "window.bottom_half";
pub const ACTION_WINDOW_FIRST_THIRD: &str = "window.first_third";
pub const ACTION_WINDOW_CENTER_THIRD: &str = "window.center_third";
pub const ACTION_WINDOW_LAST_THIRD: &str = "window.last_third";
pub const ACTION_WINDOW_TOP_LEFT: &str = "window.top_left";
pub const ACTION_WINDOW_TOP_RIGHT: &str = "window.top_right";
pub const ACTION_WINDOW_BOTTOM_LEFT: &str = "window.bottom_left";
pub const ACTION_WINDOW_BOTTOM_RIGHT: &str = "window.bottom_right";
pub const ACTION_WINDOW_MAXIMIZE: &str = "window.maximize";
pub const ACTION_WINDOW_CENTER: &str = "window.center";
pub const ACTION_WINDOW_NEXT_DISPLAY: &str = "window.next_display";
pub const ACTION_WINDOW_PREV_DISPLAY: &str = "window.prev_display";
pub const ACTION_WINDOW_RESTORE: &str = "window.restore";

const MIN_WINDOW_WIDTH: i64 = 100;
const MIN_WINDOW_HEIGHT: i64 = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowSnapAction {
    LeftHalf,
    RightHalf,
    TopHalf,
    BottomHalf,
    FirstThird,
    CenterThird,
    LastThird,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Maximize,
    Center,
    NextDisplay,
    PrevDisplay,
    Restore,
}

impl WindowSnapAction {
    pub const ALL: [Self; 16] = [
        Self::LeftHalf,
        Self::RightHalf,
        Self::TopHalf,
        Self::BottomHalf,
        Self::FirstThird,
        Self::CenterThird,
        Self::LastThird,
        Self::TopLeft,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomRight,
        Self::Maximize,
        Self::Center,
        Self::NextDisplay,
        Self::PrevDisplay,
        Self::Restore,
    ];

    pub fn from_action_id(id: &str) -> Option<Self> {
        match id {
            ACTION_WINDOW_LEFT_HALF => Some(Self::LeftHalf),
            ACTION_WINDOW_RIGHT_HALF => Some(Self::RightHalf),
            ACTION_WINDOW_TOP_HALF => Some(Self::TopHalf),
            ACTION_WINDOW_BOTTOM_HALF => Some(Self::BottomHalf),
            ACTION_WINDOW_FIRST_THIRD => Some(Self::FirstThird),
            ACTION_WINDOW_CENTER_THIRD => Some(Self::CenterThird),
            ACTION_WINDOW_LAST_THIRD => Some(Self::LastThird),
            ACTION_WINDOW_TOP_LEFT => Some(Self::TopLeft),
            ACTION_WINDOW_TOP_RIGHT => Some(Self::TopRight),
            ACTION_WINDOW_BOTTOM_LEFT => Some(Self::BottomLeft),
            ACTION_WINDOW_BOTTOM_RIGHT => Some(Self::BottomRight),
            ACTION_WINDOW_MAXIMIZE => Some(Self::Maximize),
            ACTION_WINDOW_CENTER => Some(Self::Center),
            ACTION_WINDOW_NEXT_DISPLAY => Some(Self::NextDisplay),
            ACTION_WINDOW_PREV_DISPLAY => Some(Self::PrevDisplay),
            ACTION_WINDOW_RESTORE => Some(Self::Restore),
            _ => None,
        }
    }

    pub fn action_id(self) -> &'static str {
        match self {
            Self::LeftHalf => ACTION_WINDOW_LEFT_HALF,
            Self::RightHalf => ACTION_WINDOW_RIGHT_HALF,
            Self::TopHalf => ACTION_WINDOW_TOP_HALF,
            Self::BottomHalf => ACTION_WINDOW_BOTTOM_HALF,
            Self::FirstThird => ACTION_WINDOW_FIRST_THIRD,
            Self::CenterThird => ACTION_WINDOW_CENTER_THIRD,
            Self::LastThird => ACTION_WINDOW_LAST_THIRD,
            Self::TopLeft => ACTION_WINDOW_TOP_LEFT,
            Self::TopRight => ACTION_WINDOW_TOP_RIGHT,
            Self::BottomLeft => ACTION_WINDOW_BOTTOM_LEFT,
            Self::BottomRight => ACTION_WINDOW_BOTTOM_RIGHT,
            Self::Maximize => ACTION_WINDOW_MAXIMIZE,
            Self::Center => ACTION_WINDOW_CENTER,
            Self::NextDisplay => ACTION_WINDOW_NEXT_DISPLAY,
            Self::PrevDisplay => ACTION_WINDOW_PREV_DISPLAY,
            Self::Restore => ACTION_WINDOW_RESTORE,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::LeftHalf => "窗口左半屏",
            Self::RightHalf => "窗口右半屏",
            Self::TopHalf => "窗口上半屏",
            Self::BottomHalf => "窗口下半屏",
            Self::FirstThird => "窗口左三分之一",
            Self::CenterThird => "窗口中三分之一",
            Self::LastThird => "窗口右三分之一",
            Self::TopLeft => "窗口左上四分之一",
            Self::TopRight => "窗口右上四分之一",
            Self::BottomLeft => "窗口左下四分之一",
            Self::BottomRight => "窗口右下四分之一",
            Self::Maximize => "窗口最大化",
            Self::Center => "窗口居中",
            Self::NextDisplay => "移到下一显示器",
            Self::PrevDisplay => "移到上一显示器",
            Self::Restore => "还原窗口原位置",
        }
    }

    pub fn default_shortcut(self) -> &'static str {
        match self {
            Self::LeftHalf => "Ctrl+Alt+Left",
            Self::RightHalf => "Ctrl+Alt+Right",
            Self::TopHalf => "Ctrl+Alt+Up",
            Self::BottomHalf => "Ctrl+Alt+Down",
            Self::FirstThird => "Ctrl+Alt+D",
            Self::CenterThird => "Ctrl+Alt+F",
            Self::LastThird => "Ctrl+Alt+G",
            Self::TopLeft => "Ctrl+Alt+U",
            Self::TopRight => "Ctrl+Alt+I",
            Self::BottomLeft => "Ctrl+Alt+J",
            Self::BottomRight => "Ctrl+Alt+K",
            Self::Maximize => "Ctrl+Alt+Enter",
            Self::Center => "Ctrl+Alt+C",
            Self::NextDisplay => "Ctrl+Alt+Meta+Right",
            Self::PrevDisplay => "Ctrl+Alt+Meta+Left",
            Self::Restore => "Ctrl+Alt+Backspace",
        }
    }

    pub fn keywords(self) -> &'static [&'static str] {
        match self {
            Self::LeftHalf => &["左半屏", "左半", "left", "left half", "half", "zuo"],
            Self::RightHalf => &["右半屏", "右半", "right", "right half", "half", "you"],
            Self::TopHalf => &["上半屏", "上半", "top", "top half", "half", "shang"],
            Self::BottomHalf => &["下半屏", "下半", "bottom", "bottom half", "half", "xia"],
            Self::FirstThird => &["左三分", "三分之一", "三分", "third", "first third", "left third"],
            Self::CenterThird => &["中三分", "三分之一", "三分", "third", "center third", "middle third"],
            Self::LastThird => &["右三分", "三分之一", "三分", "third", "last third", "right third"],
            Self::TopLeft => &["左上", "左上角", "四分之一", "quarter", "top left"],
            Self::TopRight => &["右上", "右上角", "四分之一", "quarter", "top right"],
            Self::BottomLeft => &["左下", "左下角", "四分之一", "quarter", "bottom left"],
            Self::BottomRight => &["右下", "右下角", "四分之一", "quarter", "bottom right"],
            Self::Maximize => &["最大化", "全屏", "max", "maximize", "full"],
            Self::Center => &["居中", "中心", "center", "middle"],
            Self::NextDisplay => &["下一显示器", "下个屏幕", "下一屏", "next", "next display", "display"],
            Self::PrevDisplay => &["上一显示器", "上个屏幕", "上一屏", "prev", "previous", "prev display", "display"],
            Self::Restore => &["还原", "恢复", "撤销", "restore", "undo", "reset"],
        }
    }
}

pub fn find_monitor_index_for_rect(rect: &WindowRect, monitors: &[MonitorInfo]) -> Option<usize> {
    if monitors.is_empty() {
        return None;
    }

    let cx = rect.x as i64 + (rect.width as i64) / 2;
    let cy = rect.y as i64 + (rect.height as i64) / 2;

    if let Some(idx) = monitors.iter().position(|m| {
        let left = m.work_x as i64;
        let top = m.work_y as i64;
        let right = left + m.work_width as i64;
        let bottom = top + m.work_height as i64;
        cx >= left && cx < right && cy >= top && cy < bottom
    }) {
        return Some(idx);
    }

    monitors.iter().position(|m| m.is_primary).or(Some(0))
}

fn split_two(origin: i64, span: i64, gap: i64) -> ((i64, i64), (i64, i64)) {
    let usable = span.saturating_sub(3 * gap).max(2);
    let first_w = usable / 2;
    let second_w = usable - first_w;
    let first_pos = origin + gap;
    let second_pos = first_pos + first_w + gap;
    ((first_pos, first_w), (second_pos, second_w))
}

fn split_three(origin: i64, span: i64, gap: i64) -> [(i64, i64); 3] {
    let usable = span.saturating_sub(4 * gap).max(3);
    let w0 = usable / 3;
    let w1 = (usable - w0) / 2;
    let w2 = usable - w0 - w1;
    let p0 = origin + gap;
    let p1 = p0 + w0 + gap;
    let p2 = p1 + w1 + gap;
    [(p0, w0), (p1, w1), (p2, w2)]
}

fn make_rect(x: i64, y: i64, w: i64, h: i64) -> WindowRect {
    WindowRect {
        x: x.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
        y: y.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
        width: w.max(MIN_WINDOW_WIDTH).min(i32::MAX as i64) as i32,
        height: h.max(MIN_WINDOW_HEIGHT).min(i32::MAX as i64) as i32,
    }
}

fn scale_to_monitor(current: WindowRect, src: &MonitorInfo, dst: &MonitorInfo) -> Option<WindowRect> {
    if src.work_width <= 0 || src.work_height <= 0 || dst.work_width <= 0 || dst.work_height <= 0 {
        return None;
    }

    let src_w = src.work_width as f64;
    let src_h = src.work_height as f64;
    let dst_x = dst.work_x as i64;
    let dst_y = dst.work_y as i64;
    let dst_w = dst.work_width as i64;
    let dst_h = dst.work_height as i64;

    let rel_x = (current.x - src.work_x) as f64 / src_w;
    let rel_y = (current.y - src.work_y) as f64 / src_h;
    let rel_w = current.width.max(1) as f64 / src_w;
    let rel_h = current.height.max(1) as f64 / src_h;

    let max_w = dst_w.max(MIN_WINDOW_WIDTH);
    let max_h = dst_h.max(MIN_WINDOW_HEIGHT);
    let w = (rel_w * dst_w as f64).round().clamp(MIN_WINDOW_WIDTH as f64, max_w as f64) as i64;
    let h = (rel_h * dst_h as f64).round().clamp(MIN_WINDOW_HEIGHT as f64, max_h as f64) as i64;

    let raw_x = dst_x + (rel_x * dst_w as f64).round() as i64;
    let raw_y = dst_y + (rel_y * dst_h as f64).round() as i64;
    let max_x = dst_x + (dst_w - w).max(0);
    let max_y = dst_y + (dst_h - h).max(0);

    Some(make_rect(
        raw_x.clamp(dst_x, max_x),
        raw_y.clamp(dst_y, max_y),
        w,
        h,
    ))
}

pub fn compute_target_rect(
    action: WindowSnapAction,
    current: WindowRect,
    monitors: &[MonitorInfo],
    gap_px: u32,
) -> Option<WindowRect> {
    if action == WindowSnapAction::Restore {
        return None;
    }

    let src_idx = find_monitor_index_for_rect(&current, monitors)?;
    let mon = &monitors[src_idx];
    let g = gap_px as i64;
    let mx = mon.work_x as i64;
    let my = mon.work_y as i64;
    let mw = mon.work_width as i64;
    let mh = mon.work_height as i64;

    let full_x = mx + g;
    let full_y = my + g;
    let full_w = mw.saturating_sub(2 * g);
    let full_h = mh.saturating_sub(2 * g);

    match action {
        WindowSnapAction::LeftHalf => {
            let ((x, w), _) = split_two(mx, mw, g);
            Some(make_rect(x, full_y, w, full_h))
        }
        WindowSnapAction::RightHalf => {
            let (_, (x, w)) = split_two(mx, mw, g);
            Some(make_rect(x, full_y, w, full_h))
        }
        WindowSnapAction::TopHalf => {
            let ((y, h), _) = split_two(my, mh, g);
            Some(make_rect(full_x, y, full_w, h))
        }
        WindowSnapAction::BottomHalf => {
            let (_, (y, h)) = split_two(my, mh, g);
            Some(make_rect(full_x, y, full_w, h))
        }
        WindowSnapAction::FirstThird => {
            let [(x, w), _, _] = split_three(mx, mw, g);
            Some(make_rect(x, full_y, w, full_h))
        }
        WindowSnapAction::CenterThird => {
            let [_, (x, w), _] = split_three(mx, mw, g);
            Some(make_rect(x, full_y, w, full_h))
        }
        WindowSnapAction::LastThird => {
            let [_, _, (x, w)] = split_three(mx, mw, g);
            Some(make_rect(x, full_y, w, full_h))
        }
        WindowSnapAction::TopLeft => {
            let ((x, w), _) = split_two(mx, mw, g);
            let ((y, h), _) = split_two(my, mh, g);
            Some(make_rect(x, y, w, h))
        }
        WindowSnapAction::TopRight => {
            let (_, (x, w)) = split_two(mx, mw, g);
            let ((y, h), _) = split_two(my, mh, g);
            Some(make_rect(x, y, w, h))
        }
        WindowSnapAction::BottomLeft => {
            let ((x, w), _) = split_two(mx, mw, g);
            let (_, (y, h)) = split_two(my, mh, g);
            Some(make_rect(x, y, w, h))
        }
        WindowSnapAction::BottomRight => {
            let (_, (x, w)) = split_two(mx, mw, g);
            let (_, (y, h)) = split_two(my, mh, g);
            Some(make_rect(x, y, w, h))
        }
        WindowSnapAction::Maximize => Some(make_rect(full_x, full_y, full_w, full_h)),
        WindowSnapAction::Center => {
            let max_w = full_w.max(MIN_WINDOW_WIDTH);
            let max_h = full_h.max(MIN_WINDOW_HEIGHT);
            let w = (current.width as i64).clamp(MIN_WINDOW_WIDTH, max_w);
            let h = (current.height as i64).clamp(MIN_WINDOW_HEIGHT, max_h);
            let x = mx + (mw - w) / 2;
            let y = my + (mh - h) / 2;
            Some(make_rect(x, y, w, h))
        }
        WindowSnapAction::NextDisplay => {
            if monitors.len() <= 1 {
                return None;
            }
            let dst_idx = (src_idx + 1) % monitors.len();
            scale_to_monitor(current, mon, &monitors[dst_idx])
        }
        WindowSnapAction::PrevDisplay => {
            if monitors.len() <= 1 {
                return None;
            }
            let dst_idx = (src_idx + monitors.len() - 1) % monitors.len();
            scale_to_monitor(current, mon, &monitors[dst_idx])
        }
        WindowSnapAction::Restore => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(name: &str, primary: bool, x: i32, y: i32, w: i32, h: i32) -> MonitorInfo {
        MonitorInfo {
            name: name.into(),
            is_primary: primary,
            work_x: x,
            work_y: y,
            work_width: w,
            work_height: h,
            scale_factor: 1.0,
        }
    }

    fn rect(x: i32, y: i32, w: i32, h: i32) -> WindowRect {
        WindowRect {
            x,
            y,
            width: w,
            height: h,
        }
    }

    #[test]
    fn action_id_round_trip_for_all_16() {
        assert_eq!(WindowSnapAction::ALL.len(), 16);
        for action in WindowSnapAction::ALL {
            let id = action.action_id();
            assert_eq!(WindowSnapAction::from_action_id(id), Some(action));
            assert!(!action.title().is_empty());
            assert!(!action.keywords().is_empty());
        }
        assert_eq!(WindowSnapAction::from_action_id("window.unknown"), None);
    }

    #[test]
    fn halves_and_quarters_zero_gap() {
        let monitors = vec![mon("Primary", true, 0, 25, 1920, 1000)];
        let cur = rect(200, 100, 800, 600);

        let left = compute_target_rect(WindowSnapAction::LeftHalf, cur, &monitors, 0).unwrap();
        let right = compute_target_rect(WindowSnapAction::RightHalf, cur, &monitors, 0).unwrap();
        assert_eq!(left, rect(0, 25, 960, 1000));
        assert_eq!(right, rect(960, 25, 960, 1000));

        let top = compute_target_rect(WindowSnapAction::TopHalf, cur, &monitors, 0).unwrap();
        let bottom = compute_target_rect(WindowSnapAction::BottomHalf, cur, &monitors, 0).unwrap();
        assert_eq!(top, rect(0, 25, 1920, 500));
        assert_eq!(bottom, rect(0, 525, 1920, 500));

        let tl = compute_target_rect(WindowSnapAction::TopLeft, cur, &monitors, 0).unwrap();
        let tr = compute_target_rect(WindowSnapAction::TopRight, cur, &monitors, 0).unwrap();
        let bl = compute_target_rect(WindowSnapAction::BottomLeft, cur, &monitors, 0).unwrap();
        let br = compute_target_rect(WindowSnapAction::BottomRight, cur, &monitors, 0).unwrap();
        assert_eq!(tl, rect(0, 25, 960, 500));
        assert_eq!(tr, rect(960, 25, 960, 500));
        assert_eq!(bl, rect(0, 525, 960, 500));
        assert_eq!(br, rect(960, 525, 960, 500));
    }

    #[test]
    fn halves_thirds_quarters_and_maximize_6px_gap_symmetry() {
        let m = mon("Main", true, 100, 40, 1920, 1080);
        let monitors = vec![m.clone()];
        let cur = rect(300, 200, 800, 600);
        let g = 6;

        let left = compute_target_rect(WindowSnapAction::LeftHalf, cur, &monitors, g).unwrap();
        let right = compute_target_rect(WindowSnapAction::RightHalf, cur, &monitors, g).unwrap();
        assert_eq!(left.x - m.work_x, g as i32);
        assert_eq!(right.x - (left.x + left.width), g as i32);
        assert_eq!((m.work_x + m.work_width) - (right.x + right.width), g as i32);
        assert_eq!(left.y - m.work_y, g as i32);
        assert_eq!((m.work_y + m.work_height) - (left.y + left.height), g as i32);
        assert_eq!(left.width, right.width);

        let top = compute_target_rect(WindowSnapAction::TopHalf, cur, &monitors, g).unwrap();
        let bottom = compute_target_rect(WindowSnapAction::BottomHalf, cur, &monitors, g).unwrap();
        assert_eq!(top.y - m.work_y, g as i32);
        assert_eq!(bottom.y - (top.y + top.height), g as i32);
        assert_eq!((m.work_y + m.work_height) - (bottom.y + bottom.height), g as i32);
        assert_eq!(top.height, bottom.height);

        let t1 = compute_target_rect(WindowSnapAction::FirstThird, cur, &monitors, g).unwrap();
        let t2 = compute_target_rect(WindowSnapAction::CenterThird, cur, &monitors, g).unwrap();
        let t3 = compute_target_rect(WindowSnapAction::LastThird, cur, &monitors, g).unwrap();
        assert_eq!(t1.x - m.work_x, g as i32);
        assert_eq!(t2.x - (t1.x + t1.width), g as i32);
        assert_eq!(t3.x - (t2.x + t2.width), g as i32);
        assert_eq!((m.work_x + m.work_width) - (t3.x + t3.width), g as i32);
        assert_eq!(t1.width, t2.width);
        assert_eq!(t2.width, t3.width);

        let tl = compute_target_rect(WindowSnapAction::TopLeft, cur, &monitors, g).unwrap();
        let br = compute_target_rect(WindowSnapAction::BottomRight, cur, &monitors, g).unwrap();
        assert_eq!(tl.x - m.work_x, g as i32);
        assert_eq!(tl.y - m.work_y, g as i32);
        assert_eq!(br.x - (tl.x + tl.width), g as i32);
        assert_eq!(br.y - (tl.y + tl.height), g as i32);
        assert_eq!((m.work_x + m.work_width) - (br.x + br.width), g as i32);
        assert_eq!((m.work_y + m.work_height) - (br.y + br.height), g as i32);

        let max = compute_target_rect(WindowSnapAction::Maximize, cur, &monitors, g).unwrap();
        assert_eq!(max, rect(106, 46, 1908, 1068));
    }

    #[test]
    fn thirds_zero_gap_cover_full_span() {
        let monitors = vec![mon("Main", true, 0, 0, 1440, 900)];
        let cur = rect(100, 100, 600, 400);
        let t1 = compute_target_rect(WindowSnapAction::FirstThird, cur, &monitors, 0).unwrap();
        let t2 = compute_target_rect(WindowSnapAction::CenterThird, cur, &monitors, 0).unwrap();
        let t3 = compute_target_rect(WindowSnapAction::LastThird, cur, &monitors, 0).unwrap();
        assert_eq!(t1.x, 0);
        assert_eq!(t1.x + t1.width, t2.x);
        assert_eq!(t2.x + t2.width, t3.x);
        assert_eq!(t3.x + t3.width, 1440);
        assert_eq!(t1.width, 480);
        assert_eq!(t2.width, 480);
        assert_eq!(t3.width, 480);
    }

    #[test]
    fn center_keeps_or_clamps_size() {
        let monitors = vec![mon("Main", true, 0, 20, 1280, 720)];

        let normal = rect(10, 50, 600, 400);
        let centered = compute_target_rect(WindowSnapAction::Center, normal, &monitors, 6).unwrap();
        assert_eq!(centered, rect(340, 180, 600, 400));

        let oversized = rect(0, 0, 2000, 1500);
        let clamped = compute_target_rect(WindowSnapAction::Center, oversized, &monitors, 6).unwrap();
        assert_eq!(clamped, rect(6, 26, 1268, 708));

        let tiny = rect(100, 100, 40, 30);
        let min_clamped = compute_target_rect(WindowSnapAction::Center, tiny, &monitors, 0).unwrap();
        assert_eq!(min_clamped.width, 100);
        assert_eq!(min_clamped.height, 80);
    }

    #[test]
    fn cross_monitor_scaling_and_cycling() {
        let monitors = vec![
            mon("Left-1080p", false, -1920, 0, 1920, 1080),
            mon("Primary-4K", true, 0, 0, 2560, 1440),
            mon("Top-Compact", false, 2560, -100, 1280, 720),
        ];

        let on_primary = rect(640, 360, 1280, 720);
        let next = compute_target_rect(WindowSnapAction::NextDisplay, on_primary, &monitors, 0).unwrap();
        assert_eq!(next, rect(2880, 80, 640, 360));

        let prev = compute_target_rect(WindowSnapAction::PrevDisplay, on_primary, &monitors, 0).unwrap();
        assert_eq!(prev, rect(-1440, 270, 960, 540));

        let on_last = rect(2560, -100, 1280, 720);
        let wrapped = compute_target_rect(WindowSnapAction::NextDisplay, on_last, &monitors, 0).unwrap();
        assert_eq!(wrapped, rect(-1920, 0, 1920, 1080));

        let on_first = rect(-1920, 0, 1920, 1080);
        let wrapped_prev = compute_target_rect(WindowSnapAction::PrevDisplay, on_first, &monitors, 0).unwrap();
        assert_eq!(wrapped_prev, rect(2560, -100, 1280, 720));

        let single = vec![mon("Only", true, 0, 0, 1920, 1080)];
        assert_eq!(compute_target_rect(WindowSnapAction::NextDisplay, on_primary, &single, 0), None);
        assert_eq!(compute_target_rect(WindowSnapAction::PrevDisplay, on_primary, &single, 0), None);
    }

    #[test]
    fn restore_returns_none_from_layout() {
        let monitors = vec![mon("Only", true, 0, 0, 1920, 1080)];
        let cur = rect(100, 100, 800, 600);
        assert_eq!(compute_target_rect(WindowSnapAction::Restore, cur, &monitors, 0), None);
    }

    #[test]
    fn monitor_lookup_fallbacks_and_min_dimensions() {
        assert_eq!(find_monitor_index_for_rect(&rect(0, 0, 400, 300), &[]), None);

        let no_primary = vec![
            mon("A", false, 0, 0, 1000, 800),
            mon("B", false, 1000, 0, 1000, 800),
        ];
        assert_eq!(find_monitor_index_for_rect(&rect(5000, 5000, 400, 300), &no_primary), Some(0));

        let with_primary = vec![
            mon("A", false, 0, 0, 1000, 800),
            mon("B", true, 1000, 0, 1000, 800),
        ];
        assert_eq!(find_monitor_index_for_rect(&rect(5000, 5000, 400, 300), &with_primary), Some(1));
        assert_eq!(find_monitor_index_for_rect(&rect(100, 100, 400, 300), &with_primary), Some(0));

        let tiny_mon = vec![mon("Tiny", true, 0, 0, 150, 120)];
        let snapped = compute_target_rect(WindowSnapAction::TopLeft, rect(0, 0, 50, 50), &tiny_mon, 6).unwrap();
        assert!(snapped.width >= 100);
        assert!(snapped.height >= 80);
    }
}
