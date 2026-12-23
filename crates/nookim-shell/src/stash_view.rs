use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, svg,
};
use mod_stash::StashKind;

use crate::window::NookimWindow;

impl NookimWindow {
    pub(crate) fn render_stash_stage(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let items = &self.stash_items;

        let toolbar = div()
            .px(px(12.0))
            .py(px(7.0))
            .border_b_1()
            .border_color(t.hairline)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.text_muted)
                    .child(format!(
                        "共 {} 项 · 过期自动清理（仅移除记录，绝不删原文件）",
                        items.len()
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("stash-capture-clip")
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
                                if let Ok(Some(text)) = this.runtime.platform.read_clipboard_text()
                                    && !text.trim().is_empty()
                                {
                                    this.runtime.stash.add_text(text, None);
                                    this.refresh();
                                    this.status_hint = Some("已暂存当前剪贴板文本".into());
                                } else {
                                    this.status_hint = Some("剪贴板暂无可暂存文本".into());
                                }
                                cx.notify();
                            }))
                            .child("暂存剪贴板"),
                    )
                    .when(!items.is_empty(), |row| {
                        row.child(
                            div()
                                .id("stash-clear-all")
                                .px(px(8.0))
                                .py(px(3.5))
                                .rounded(px(5.0))
                                .bg(t.keycap_bg)
                                .border_1()
                                .border_color(t.keycap_border)
                                .text_size(px(11.0))
                                .text_color(t.signal_err)
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.runtime.stash.clear();
                                    this.refresh();
                                    this.status_hint = Some("已清空暂存格记录".into());
                                    cx.notify();
                                }))
                                .child("清空"),
                        )
                    }),
            );

        if items.is_empty() {
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .min_h(px(0.0))
                .child(toolbar)
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .child(
                            svg()
                                .path("icons/folder.svg")
                                .size(px(24.0))
                                .text_color(t.text_muted),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(t.text_muted)
                                .child("暂存格为空 · 点击「暂存剪贴板」或搜索 stash 快速存入"),
                        ),
                )
                .into_any_element();
        }

        let list = div()
            .id("stash-list-scroll")
            .flex_1()
            .p(px(10.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .children(items.iter().enumerate().map(|(idx, item)| {
                let is_sel = idx == self.stash_selected;
                let title: SharedString = item.title.clone().into();
                let (icon_path, subtitle, is_file, copy_payload, file_path) = match &item.kind {
                    StashKind::File { path } => {
                        let s = path.to_string_lossy().to_string();
                        ("icons/folder.svg", s.clone(), true, s, Some(path.clone()))
                    }
                    StashKind::Text { content } => {
                        let preview = content.chars().take(72).collect::<String>();
                        ("icons/clipboard.svg", preview, false, content.clone(), None)
                    }
                };
                let id_drag = item.id.clone();
                let id_del = item.id.clone();
                let copy_for_btn = copy_payload.clone();
                let path_for_drag_fallback = copy_payload.clone();

                div()
                    .id(("stash-row", idx))
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .bg(if is_sel {
                        t.selected_bg
                    } else {
                        t.elevated_bg
                    })
                    .border_1()
                    .border_color(if is_sel {
                        t.selected_border
                    } else {
                        t.hairline
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.stash_selected = idx;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .child(
                                svg()
                                    .path(icon_path)
                                    .size(px(16.0))
                                    .flex_shrink_0()
                                    .text_color(if is_sel {
                                        t.accent_metallic
                                    } else {
                                        t.text_muted
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(t.text_primary)
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(t.text_muted)
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .child(subtitle),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .when(is_file, |acts| {
                                acts.child(
                                    div()
                                        .id(("stash-drag", idx))
                                        .px(px(7.0))
                                        .py(px(3.0))
                                        .rounded(px(5.0))
                                        .bg(t.keycap_bg)
                                        .border_1()
                                        .border_color(t.keycap_border)
                                        .text_size(px(10.5))
                                        .text_color(t.text_primary)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let raw = this.raw_window_id.unwrap_or(0);
                                            if let Err(err) = this
                                                .runtime
                                                .stash
                                                .drag_paths(raw, &[id_drag.clone()])
                                            {
                                                let _ = this
                                                    .runtime
                                                    .platform
                                                    .copy_text(&path_for_drag_fallback);
                                                this.status_hint = Some(format!(
                                                    "{err}（已降级复制路径）"
                                                ));
                                            }
                                            cx.notify();
                                        }))
                                        .child("拖出"),
                                )
                            })
                            .when_some(file_path, |acts, p| {
                                let target = p.parent().unwrap_or(&p).to_string_lossy().to_string();
                                acts.child(
                                    div()
                                        .id(("stash-reveal", idx))
                                        .px(px(7.0))
                                        .py(px(3.0))
                                        .rounded(px(5.0))
                                        .bg(t.keycap_bg)
                                        .border_1()
                                        .border_color(t.keycap_border)
                                        .text_size(px(10.5))
                                        .text_color(t.text_primary)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let _ = this.runtime.platform.open_external(&target);
                                            cx.notify();
                                        }))
                                        .child("目录"),
                                )
                            })
                            .child(
                                div()
                                    .id(("stash-copy", idx))
                                    .px(px(7.0))
                                    .py(px(3.0))
                                    .rounded(px(5.0))
                                    .bg(t.keycap_bg)
                                    .border_1()
                                    .border_color(t.keycap_border)
                                    .text_size(px(10.5))
                                    .text_color(t.text_primary)
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.runtime.clipboard.mark_self_copied(&copy_for_btn);
                                        let _ = this.runtime.platform.copy_text(&copy_for_btn);
                                        this.status_hint = Some("已复制到剪贴板".into());
                                        cx.notify();
                                    }))
                                    .child("复制"),
                            )
                            .child(
                                div()
                                    .id(("stash-rm", idx))
                                    .px(px(7.0))
                                    .py(px(3.0))
                                    .rounded(px(5.0))
                                    .bg(t.keycap_bg)
                                    .border_1()
                                    .border_color(t.keycap_border)
                                    .text_size(px(10.5))
                                    .text_color(t.signal_err)
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.runtime.stash.remove(&id_del);
                                        this.refresh();
                                        this.status_hint = Some("已移除暂存项".into());
                                        cx.notify();
                                    }))
                                    .child("移除"),
                            ),
                    )
            }));

        div()
            .flex_1()
            .flex()
            .flex_col()
            .min_h(px(0.0))
            .child(toolbar)
            .child(list)
            .into_any_element()
    }
}
