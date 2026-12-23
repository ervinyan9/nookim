use std::time::{Duration, Instant};

use gpui::{
    AnimationExt, AnyElement, BoxShadow, InteractiveElement, IntoElement, ParentElement, Rgba,
    Styled, div, px, rgba, svg,
};

use crate::motion::NookimMotion;
use crate::theme::{NookimTheme, ThemeMode};

pub const TOAST_DURATION: Duration = Duration::from_millis(1500);
pub const TOAST_MAX_CHARS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Success,
    Info,
    Warn,
}

impl ToastKind {
    pub fn icon_path(self) -> &'static str {
        match self {
            Self::Success => "icons/check.svg",
            Self::Info => "icons/sparkles.svg",
            Self::Warn => "icons/alert-triangle.svg",
        }
    }

    pub fn icon_color(self, theme: NookimTheme) -> Rgba {
        match self {
            Self::Success => theme.signal_ok,
            Self::Info => theme.accent_metallic,
            Self::Warn => theme.signal_err,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastMessage {
    pub kind: ToastKind,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct ToastState {
    current: Option<(ToastMessage, Instant)>,
    epoch: u64,
}

impl ToastState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn show(&mut self, kind: ToastKind, text: impl Into<String>) {
        let clean = compact_toast_text(&text.into(), TOAST_MAX_CHARS);
        if clean.is_empty() {
            return;
        }
        self.epoch = self.epoch.wrapping_add(1);
        self.current = Some((ToastMessage { kind, text: clean }, Instant::now()));
    }

    pub fn success(&mut self, text: impl Into<String>) {
        self.show(ToastKind::Success, text);
    }

    pub fn info(&mut self, text: impl Into<String>) {
        self.show(ToastKind::Info, text);
    }

    pub fn warn(&mut self, text: impl Into<String>) {
        self.show(ToastKind::Warn, text);
    }

    pub fn clear(&mut self) {
        self.current = None;
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        if let Some((_, shown_at)) = &self.current
            && now.duration_since(*shown_at) >= TOAST_DURATION
        {
            self.current = None;
            return true;
        }
        false
    }

    pub fn active(&self) -> Option<(&ToastMessage, u64)> {
        self.current.as_ref().map(|(msg, _)| (msg, self.epoch))
    }
}

pub fn compact_toast_text(raw: &str, max_chars: usize) -> String {
    let single = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= max_chars {
        return single;
    }
    let head: String = single.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{head}…")
}

pub fn render_toast_capsule(
    id: &'static str,
    epoch: u64,
    icon_path: &'static str,
    icon_color: Rgba,
    text: String,
    bg: Rgba,
    border: Rgba,
    text_color: Rgba,
    top_px: f32,
) -> AnyElement {
    let is_light = bg.r > 0.7 && bg.g > 0.7 && bg.b > 0.7;
    div()
        .absolute()
        .top(px(top_px))
        .left(px(16.0))
        .right(px(16.0))
        .flex()
        .justify_center()
        .child(
            div()
                .id((id, epoch as usize))
                .h(px(30.0))
                .max_w(px(320.0))
                .pl(px(9.5))
                .pr(px(12.5))
                .rounded_full()
                .bg(bg)
                .border_1()
                .border_color(border)
                .shadow(vec![
                    BoxShadow::new(
                        px(0.0),
                        px(5.0),
                        if is_light {
                            rgba(0x0f172a1c).into()
                        } else {
                            rgba(0x0000005c).into()
                        },
                    )
                    .blur_radius(px(14.0)),
                    BoxShadow::new(
                        px(0.0),
                        px(1.0),
                        if is_light {
                            rgba(0x0f172a10).into()
                        } else {
                            rgba(0x00000038).into()
                        },
                    )
                    .blur_radius(px(3.0)),
                ])
                .flex()
                .items_center()
                .gap(px(6.0))
                .overflow_hidden()
                .child(
                    svg()
                        .path(icon_path)
                        .size(px(13.0))
                        .flex_shrink_0()
                        .text_color(icon_color),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(text_color)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(text),
                ),
        )
        .with_animation(
            (id, epoch),
            NookimMotion::popover_animation(),
            move |el, v| el.opacity(v).top(px((top_px - 6.0) + 6.0 * v)),
        )
        .into_any_element()
}

pub fn render_toast_pill(toast: &ToastMessage, epoch: u64, theme: NookimTheme) -> AnyElement {
    let is_light = matches!(theme.mode, ThemeMode::AnodizedSilver);
    render_toast_capsule(
        "nookim-toast",
        epoch,
        toast.kind.icon_path(),
        toast.kind.icon_color(theme),
        toast.text.clone(),
        if is_light {
            theme.elevated_bg
        } else {
            theme.footer_bg
        },
        if is_light {
            rgba(0x1e293b24)
        } else {
            rgba(0xe2e8f026)
        },
        theme.text_primary,
        12.0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_toast_text_flattens_and_truncates() {
        assert_eq!(compact_toast_text("  已复制\n  内容 ", 20), "已复制 内容");
        let long = "这是一个非常非常非常非常非常非常非常长的提示文本";
        let out = compact_toast_text(long, 12);
        assert_eq!(out.chars().count(), 12);
        assert!(out.ends_with('…'));
    }

    #[test]
    fn toast_state_expires_after_duration() {
        let mut state = ToastState::new();
        state.success("已复制");
        assert!(state.active().is_some());
        let shown = state.current.as_ref().unwrap().1;
        assert!(!state.tick(shown + Duration::from_millis(500)));
        assert!(state.tick(shown + TOAST_DURATION));
        assert!(state.active().is_none());
    }
}
