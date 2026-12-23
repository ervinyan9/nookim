use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, svg,
};
use mod_scratchpad::{
    ContextAction, MAX_TABS, apply_action, compute_stats, detect_context_hints, format_json,
};

use crate::window::NookimWindow;

const QUICK_TOOLS: &[ContextAction] = &[
    ContextAction::JsonFormat,
    ContextAction::JsonMinify,
    ContextAction::Base64Decode,
    ContextAction::Base64Encode,
    ContextAction::UrlDecode,
    ContextAction::UrlEncode,
    ContextAction::UnicodeDecode,
    ContextAction::UnicodeEncode,
    ContextAction::TimestampToDate,
    ContextAction::CurrentTimestamp,
    ContextAction::JwtDecode,
    ContextAction::DedupeLines,
    ContextAction::SortLinesAsc,
    ContextAction::TrimLines,
    ContextAction::RemoveEmptyLines,
];

impl NookimWindow {
    pub(crate) fn apply_scratchpad_action(
        &mut self,
        action: ContextAction,
        cx: &mut Context<Self>,
    ) {
        let state = self.runtime.scratchpad.state();
        let active = state.active_index;
        let current = state
            .tabs
            .get(active)
            .map(|tab| tab.content.clone())
            .unwrap_or_default();

        match apply_action(action, &current) {
            Ok(next) => {
                self.runtime.scratchpad.update_content(active, next);
                self.scratchpad_error = None;
                self.status_hint = Some(format!("已执行：{}", action.label()));
            }
            Err(err) => {
                self.scratchpad_error = Some(err.clone());
                self.status_hint = Some(err);
            }
        }
        cx.notify();
    }

    pub(crate) fn render_scratchpad_stage(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let state = self.runtime.scratchpad.state();
        let active_idx = state.active_index.min(state.tabs.len().saturating_sub(1));
        let active_text = state
            .tabs
            .get(active_idx)
            .map(|tab| tab.content.clone())
            .unwrap_or_default();
        let stats = compute_stats(&active_text);
        let hints = detect_context_hints(&active_text);
        let trimmed = active_text.trim();
        let inline_json_err = if (trimmed.starts_with('{') || trimmed.starts_with('['))
            && !trimmed.is_empty()
        {
            format_json(trimmed)
                .err()
                .map(|e| format!("JSON 语法错误：第 {} 行第 {} 列 · {}", e.line, e.column, e.message))
        } else {
            None
        };
        let error_banner = self.scratchpad_error.clone().or(inline_json_err);

        let tab_bar = div()
            .px(px(10.0))
            .py(px(6.0))
            .border_b_1()
            .border_color(t.hairline)
            .flex()
            .items_center()
            .gap(px(5.0))
            .children(state.tabs.iter().enumerate().map(|(idx, tab)| {
                let is_sel = idx == active_idx;
                let title: SharedString = tab.title.clone().into();
                let can_close = state.tabs.len() > 1;
                div()
                    .id(("sp-tab", idx))
                    .h(px(26.0))
                    .px(px(9.0))
                    .rounded(px(6.0))
                    .bg(if is_sel {
                        t.selected_bg
                    } else {
                        gpui::rgba(0x00000000)
                    })
                    .border_1()
                    .border_color(if is_sel {
                        t.selected_border
                    } else {
                        gpui::rgba(0x00000000)
                    })
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.runtime.scratchpad.set_active_index(idx);
                        this.scratchpad_error = None;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(if is_sel {
                                t.text_primary
                            } else {
                                t.text_muted
                            })
                            .child(title),
                    )
                    .when(can_close && is_sel, |row| {
                        row.child(
                            div()
                                .id(("sp-tab-close", idx))
                                .text_size(px(11.0))
                                .text_color(t.text_muted)
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.runtime.scratchpad.remove_tab(idx);
                                    this.scratchpad_error = None;
                                    cx.stop_propagation();
                                    cx.notify();
                                }))
                                .child("×"),
                        )
                    })
            }))
            .when(state.tabs.len() < MAX_TABS, |bar| {
                bar.child(
                    div()
                        .id("sp-tab-add")
                        .w(px(24.0))
                        .h(px(24.0))
                        .rounded(px(6.0))
                        .bg(t.keycap_bg)
                        .border_1()
                        .border_color(t.keycap_border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(13.0))
                        .text_color(t.text_muted)
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.runtime.scratchpad.add_tab();
                            this.scratchpad_error = None;
                            cx.notify();
                        }))
                        .child("+"),
                )
            })
            .child(div().flex_1())
            .child(
                div()
                    .id("sp-paste-clip")
                    .px(px(8.0))
                    .py(px(3.5))
                    .rounded(px(5.0))
                    .bg(t.keycap_bg)
                    .border_1()
                    .border_color(t.keycap_border)
                    .text_size(px(11.0))
                    .text_color(t.text_primary)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Ok(Some(text)) = this.runtime.platform.read_clipboard_text() {
                            let st = this.runtime.scratchpad.state();
                            let idx = st.active_index;
                            this.runtime.scratchpad.update_content(idx, text);
                            this.scratchpad_error = None;
                            this.status_hint = Some("已载入剪贴板文本".into());
                        } else {
                            this.status_hint = Some("剪贴板暂无可用文本".into());
                        }
                        cx.notify();
                    }))
                    .child("载入剪贴板"),
            )
            .child(
                div()
                    .id("sp-copy-all")
                    .px(px(8.0))
                    .py(px(3.5))
                    .rounded(px(5.0))
                    .bg(t.keycap_bg)
                    .border_1()
                    .border_color(t.keycap_border)
                    .text_size(px(11.0))
                    .text_color(t.text_primary)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let content = this.runtime.scratchpad.active_content();
                        this.runtime.clipboard.mark_self_copied(&content);
                        let _ = this.runtime.platform.copy_text(&content);
                        this.status_hint = Some("已复制草稿内容".into());
                        cx.notify();
                    }))
                    .child("复制"),
            )
            .child(
                div()
                    .id("sp-autopaste")
                    .px(px(8.0))
                    .py(px(3.5))
                    .rounded(px(5.0))
                    .bg(t.selected_bg)
                    .border_1()
                    .border_color(t.selected_border)
                    .text_size(px(11.0))
                    .text_color(t.text_primary)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let content = this.runtime.scratchpad.active_content();
                        this.perform_auto_paste(content, cx);
                    }))
                    .child("回贴"),
            );

        let editor = div()
            .id("sp-editor-scroll")
            .flex_1()
            .min_h(px(0.0))
            .px(px(14.0))
            .py(px(10.0))
            .overflow_y_scroll()
            .child(if active_text.is_empty() {
                div()
                    .text_size(px(12.5))
                    .text_color(t.text_muted)
                    .child("直接打字或粘贴文本（仅本地 SQLite 保存，永不同步）· 支持 JSON 校验、Base64/URL/Unicode、时间戳、JWT 与批量行清洗")
                    .into_any_element()
            } else {
                div()
                    .text_size(px(12.5))
                    .text_color(t.text_primary)
                    .child(format!("{active_text}▎"))
                    .into_any_element()
            });

        let smart_bar = div()
            .px(px(10.0))
            .py(px(6.0))
            .border_t_1()
            .border_color(t.hairline)
            .flex()
            .flex_col()
            .gap(px(5.0))
            .when_some(error_banner, |col, msg| {
                col.child(
                    div()
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(5.0))
                        .bg(t.elevated_bg)
                        .border_1()
                        .border_color(t.signal_err)
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(11.0))
                        .text_color(t.signal_err)
                        .child(svg().path("icons/alert-triangle.svg").size(px(13.0)).text_color(t.signal_err))
                        .child(msg),
                )
            })
            .when(!hints.is_empty(), |col| {
                col.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(px(5.0))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(t.accent_metallic)
                                .child("智能推荐"),
                        )
                        .children(hints.iter().copied().enumerate().map(|(i, act)| {
                            div()
                                .id(("sp-hint", i))
                                .px(px(7.0))
                                .py(px(2.5))
                                .rounded(px(5.0))
                                .bg(t.selected_bg)
                                .border_1()
                                .border_color(t.selected_border)
                                .text_size(px(10.5))
                                .text_color(t.text_primary)
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.apply_scratchpad_action(act, cx);
                                }))
                                .child(act.label())
                        })),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(4.0))
                    .children(QUICK_TOOLS.iter().copied().enumerate().map(|(i, act)| {
                        div()
                            .id(("sp-tool", i))
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(t.keycap_bg)
                            .border_1()
                            .border_color(t.keycap_border)
                            .text_size(px(10.0))
                            .text_color(t.text_muted)
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.apply_scratchpad_action(act, cx);
                            }))
                            .child(act.label())
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(10.5))
                    .text_color(t.text_muted)
                    .child(format!(
                        "{} 词 · {} 字符（非空 {}）· {} 行 · {} B",
                        stats.words, stats.chars, stats.chars_no_space, stats.lines, stats.bytes
                    ))
                    .child(
                        div()
                            .id("sp-clear")
                            .cursor_pointer()
                            .text_color(t.text_muted)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let idx = this.runtime.scratchpad.state().active_index;
                                this.runtime.scratchpad.update_content(idx, String::new());
                                this.scratchpad_error = None;
                                this.status_hint = Some("已清空当前草稿页签".into());
                                cx.notify();
                            }))
                            .child("清空页签"),
                    ),
            );

        div()
            .flex_1()
            .flex()
            .flex_col()
            .min_h(px(0.0))
            .child(tab_bar)
            .child(editor)
            .child(smart_bar)
            .into_any_element()
    }
}
