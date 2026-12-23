use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, svg,
};
use mod_snippets::SnippetItem;

use crate::window::NookimWindow;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SnippetDraftField {
    Title,
    Trigger,
    Body,
}

#[derive(Debug, Clone)]
pub(crate) struct SnippetEditorDraft {
    pub(crate) id: Option<String>,
    pub(crate) title: String,
    pub(crate) trigger: String,
    pub(crate) body: String,
    pub(crate) active_field: SnippetDraftField,
}

impl SnippetEditorDraft {
    pub(crate) fn new_empty() -> Self {
        Self {
            id: None,
            title: String::new(),
            trigger: ";".into(),
            body: String::new(),
            active_field: SnippetDraftField::Title,
        }
    }

    pub(crate) fn from_item(item: &SnippetItem) -> Self {
        Self {
            id: Some(item.id.clone()),
            title: item.title.clone(),
            trigger: item.trigger.clone(),
            body: item.body.clone(),
            active_field: SnippetDraftField::Body,
        }
    }

    pub(crate) fn active_text_mut(&mut self) -> &mut String {
        match self.active_field {
            SnippetDraftField::Title => &mut self.title,
            SnippetDraftField::Trigger => &mut self.trigger,
            SnippetDraftField::Body => &mut self.body,
        }
    }
}

impl NookimWindow {
    pub(crate) fn save_snippet_draft(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.snippet_draft.take() else {
            return;
        };
        let title = draft.title.trim().to_string();
        let trigger = draft.trigger.trim().to_string();
        if title.is_empty() || trigger.is_empty() || draft.body.is_empty() {
            self.snippet_draft = Some(draft);
            self.status_hint = Some("标题、短码和正文均不能为空".into());
            cx.notify();
            return;
        }
        let id = draft.id.unwrap_or_else(|| {
            format!(
                "snip.{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0)
            )
        });
        self.runtime.snippets.upsert(SnippetItem {
            id,
            title: title.clone(),
            trigger,
            body: draft.body,
            tags: Vec::new(),
        });
        self.refresh();
        self.status_hint = Some(format!("已保存常用语：{title}"));
        cx.notify();
    }

    pub(crate) fn expand_and_paste_snippet(
        &mut self,
        id: &str,
        cx: &mut Context<Self>,
    ) {
        let clip = self
            .runtime
            .platform
            .read_clipboard_text()
            .ok()
            .flatten()
            .unwrap_or_default();
        if let Some(expanded) = self.runtime.snippets.expand_item(id, &clip) {
            self.perform_auto_paste(expanded, cx);
        } else {
            self.status_hint = Some("未找到该常用语".into());
            cx.notify();
        }
    }

    pub(crate) fn render_snippets_stage(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let items = &self.snippet_items;
        let sel_idx = self.snippet_selected.min(items.len().saturating_sub(1));
        let selected_item = items.get(sel_idx).cloned();

        let toolbar = div()
            .px(px(12.0))
            .py(px(7.0))
            .border_b_1()
            .border_color(t.hairline)
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.text_muted)
                    .child("仅在桌角输入框内敲短码展开（无全局键盘钩子）· 支持 {{date}} {{time}} {{datetime}} {{clipboard}}"),
            )
            .child(
                div()
                    .id("snip-new-btn")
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
                        this.snippet_draft = Some(SnippetEditorDraft::new_empty());
                        this.status_hint = Some("正在新建常用语 · 点击字段后直接输入".into());
                        cx.notify();
                    }))
                    .child("+ 新建"),
            );

        let left_list = div()
            .id("snip-list-scroll")
            .w(px(272.0))
            .h_full()
            .p(px(8.0))
            .border_r_1()
            .border_color(t.hairline)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .when(items.is_empty(), |col| {
                col.child(
                    div()
                        .py(px(24.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(t.text_muted)
                        .child("暂无匹配常用语"),
                )
            })
            .children(items.iter().enumerate().map(|(idx, item)| {
                let is_sel = idx == sel_idx;
                let id_for_click = item.id.clone();
                let title: SharedString = item.title.clone().into();
                let trig: SharedString = item.trigger.clone().into();
                div()
                    .id(("snip-row", idx))
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(7.0))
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
                    .justify_between()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.snippet_selected == idx && this.snippet_draft.is_none() {
                            this.expand_and_paste_snippet(&id_for_click, cx);
                        } else {
                            this.snippet_selected = idx;
                            this.snippet_draft = None;
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_xs()
                            .text_color(t.text_primary)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(title),
                    )
                    .child(self.render_keycap(trig, false))
            }));

        let right_pane = if let Some(draft) = &self.snippet_draft {
            let field_box = |id: &'static str,
                             label: &'static str,
                             value: &str,
                             field: SnippetDraftField,
                             active: SnippetDraftField,
                             cx: &mut Context<Self>| {
                let is_act = field == active;
                let val_str: SharedString = if value.is_empty() {
                    "点击后直接输入…".into()
                } else if is_act {
                    format!("{value}▎").into()
                } else {
                    value.to_string().into()
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(div().text_size(px(11.0)).text_color(t.text_muted).child(label))
                    .child(
                        div()
                            .id(id)
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(6.0))
                            .bg(t.elevated_bg)
                            .border_1()
                            .border_color(if is_act {
                                t.accent_metallic
                            } else {
                                t.hairline
                            })
                            .text_xs()
                            .text_color(if value.is_empty() {
                                t.text_muted
                            } else {
                                t.text_primary
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(d) = this.snippet_draft.as_mut() {
                                    d.active_field = field;
                                }
                                cx.notify();
                            }))
                            .child(val_str),
                    )
            };

            div()
                .flex_1()
                .p(px(14.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(field_box(
                    "snip-f-title",
                    "标题",
                    &draft.title,
                    SnippetDraftField::Title,
                    draft.active_field,
                    cx,
                ))
                .child(field_box(
                    "snip-f-trigger",
                    "短码（如 ;mail）",
                    &draft.trigger,
                    SnippetDraftField::Trigger,
                    draft.active_field,
                    cx,
                ))
                .child(field_box(
                    "snip-f-body",
                    "正文（支持 {{date}} {{time}} {{datetime}} {{clipboard}}）",
                    &draft.body,
                    SnippetDraftField::Body,
                    draft.active_field,
                    cx,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .id("snip-save-btn")
                                .px(px(12.0))
                                .py(px(5.0))
                                .rounded(px(6.0))
                                .bg(t.selected_bg)
                                .border_1()
                                .border_color(t.selected_border)
                                .text_xs()
                                .text_color(t.text_primary)
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save_snippet_draft(cx);
                                }))
                                .child("保存"),
                        )
                        .child(
                            div()
                                .id("snip-cancel-btn")
                                .px(px(12.0))
                                .py(px(5.0))
                                .rounded(px(6.0))
                                .bg(t.keycap_bg)
                                .border_1()
                                .border_color(t.keycap_border)
                                .text_xs()
                                .text_color(t.text_muted)
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.snippet_draft = None;
                                    cx.notify();
                                }))
                                .child("取消"),
                        ),
                )
                .into_any_element()
        } else if let Some(item) = selected_item {
            let id_paste = item.id.clone();
            let id_del = item.id.clone();
            let item_edit = item.clone();
            let body: SharedString = item.body.clone().into();
            div()
                .flex_1()
                .p(px(14.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    svg()
                                        .path("icons/copy.svg")
                                        .size(px(15.0))
                                        .text_color(t.accent_metallic),
                                )
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .text_color(t.text_primary)
                                        .child(item.title.clone()),
                                ),
                        )
                        .child(self.render_keycap(item.trigger.clone(), false)),
                )
                .child(
                    div()
                        .flex_1()
                        .p(px(10.0))
                        .rounded(px(8.0))
                        .bg(t.elevated_bg)
                        .border_1()
                        .border_color(t.hairline)
                        .text_xs()
                        .text_color(t.text_primary)
                        .child(body),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .id("snip-paste-btn")
                                .px(px(10.0))
                                .py(px(4.5))
                                .rounded(px(6.0))
                                .bg(t.selected_bg)
                                .border_1()
                                .border_color(t.selected_border)
                                .text_xs()
                                .text_color(t.text_primary)
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.expand_and_paste_snippet(&id_paste, cx);
                                }))
                                .child("展开并回贴"),
                        )
                        .child(
                            div()
                                .id("snip-edit-btn")
                                .px(px(10.0))
                                .py(px(4.5))
                                .rounded(px(6.0))
                                .bg(t.keycap_bg)
                                .border_1()
                                .border_color(t.keycap_border)
                                .text_xs()
                                .text_color(t.text_primary)
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.snippet_draft =
                                        Some(SnippetEditorDraft::from_item(&item_edit));
                                    cx.notify();
                                }))
                                .child("编辑"),
                        )
                        .child(
                            div()
                                .id("snip-del-btn")
                                .px(px(10.0))
                                .py(px(4.5))
                                .rounded(px(6.0))
                                .bg(t.keycap_bg)
                                .border_1()
                                .border_color(t.keycap_border)
                                .text_xs()
                                .text_color(t.signal_err)
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.runtime.snippets.delete(&id_del);
                                    this.refresh();
                                    this.status_hint = Some("已删除常用语".into());
                                    cx.notify();
                                }))
                                .child("删除"),
                        ),
                )
                .into_any_element()
        } else {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(t.text_muted)
                .child("选择一条常用语预览，或点击右上角「+ 新建」")
                .into_any_element()
        };

        div()
            .flex_1()
            .flex()
            .flex_col()
            .min_h(px(0.0))
            .child(toolbar)
            .child(
                div()
                    .flex_1()
                    .flex()
                    .min_h(px(0.0))
                    .child(left_list)
                    .child(right_pane),
            )
            .into_any_element()
    }
}
