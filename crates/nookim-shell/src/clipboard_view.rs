use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ObjectFit, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, img, prelude::FluentBuilder, px, svg,
};
use mod_clipboard::smart::{
    ClipboardKind, color_rgba_to_u32, format_json_pretty, parse_and_convert_color,
    parse_color_rgba, parse_unix_timestamp,
};

use crate::window::NookimWindow;

impl NookimWindow {
    pub(crate) fn render_clipboard_stage(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let records = &self.clipboard_records;

        if records.is_empty() {
            return gpui::div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .child(
                    svg()
                        .path("icons/clipboard.svg")
                        .size(px(24.0))
                        .text_color(t.text_muted),
                )
                .child(
                    gpui::div()
                        .text_xs()
                        .text_color(t.text_muted)
                        .child(if self.query.is_empty() {
                            "剪贴板历史为空 · 复制任意文本后自动收录（密码与密钥自动拦截）"
                        } else {
                            "未找到匹配的剪贴板记录"
                        }),
                )
                .into_any_element();
        }

        let sel_idx = self.clipboard_selected.min(records.len().saturating_sub(1));
        let selected_rec = records.get(sel_idx).cloned();

        let left_list = gpui::div()
            .id("clip-list-scroll")
            .w(px(292.0))
            .h_full()
            .p(px(8.0))
            .border_r_1()
            .border_color(t.hairline)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .children(records.iter().enumerate().map(|(idx, rec)| {
                let is_sel = idx == sel_idx;
                let swatch_hex = (rec.kind == ClipboardKind::Color)
                    .then(|| parse_color_rgba(&rec.content).map(color_rgba_to_u32))
                    .flatten();
                let image_thumb = (rec.kind == ClipboardKind::Image)
                    .then(|| rec.image_path.clone())
                    .flatten()
                    .filter(|p| p.is_file());
                let icon_path = match rec.kind {
                    ClipboardKind::Json => "icons/braces.svg",
                    ClipboardKind::Timestamp => "icons/clock.svg",
                    ClipboardKind::Url => "icons/globe.svg",
                    ClipboardKind::Color => "icons/sparkles.svg",
                    ClipboardKind::Image => "icons/crop.svg",
                    ClipboardKind::PlainText => "icons/clipboard.svg",
                };
                let preview: SharedString = rec.preview_line.clone().into();
                let meta: SharedString = if rec.kind == ClipboardKind::Image {
                    format!("{} · 图片", rec.source_app).into()
                } else {
                    format!(
                        "{} · {} · {} 字",
                        rec.source_app,
                        rec.kind.badge(),
                        rec.char_count
                    )
                    .into()
                };

                gpui::div()
                    .id(("clip-row", idx))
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
                    .flex_col()
                    .gap(px(3.0))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.clipboard_selected == idx {
                            this.auto_paste_selected_clipboard(window, cx);
                        } else {
                            this.clipboard_selected = idx;
                            cx.notify();
                        }
                    }))
                    .child(
                        gpui::div()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(if let Some(thumb_path) = image_thumb {
                                img(thumb_path)
                                    .w(px(28.0))
                                    .h(px(20.0))
                                    .flex_shrink_0()
                                    .rounded(px(3.5))
                                    .border_1()
                                    .border_color(t.window_border)
                                    .object_fit(ObjectFit::Cover)
                                    .into_any_element()
                            } else if let Some(hex) = swatch_hex {
                                gpui::div()
                                    .w(px(14.0))
                                    .h(px(14.0))
                                    .flex_shrink_0()
                                    .rounded(px(3.5))
                                    .bg(gpui::rgba(hex))
                                    .border_1()
                                    .border_color(t.window_border)
                                    .into_any_element()
                            } else {
                                svg()
                                    .path(icon_path)
                                    .size(px(14.0))
                                    .flex_shrink_0()
                                    .text_color(if is_sel {
                                        t.accent_metallic
                                    } else {
                                        t.text_muted
                                    })
                                    .into_any_element()
                            })
                            .child(
                                gpui::div()
                                    .flex_1()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_xs()
                                    .text_color(t.text_primary)
                                    .child(preview),
                            )
                            .when(rec.pinned, |row| {
                                row.child(
                                    svg()
                                        .path("icons/pin.svg")
                                        .size(px(12.0))
                                        .flex_shrink_0()
                                        .text_color(t.accent_metallic),
                                )
                            })
                            .when(idx < 9, |row| {
                                row.child(
                                    gpui::div()
                                        .w(px(18.0))
                                        .h(px(18.0))
                                        .flex_shrink_0()
                                        .rounded(px(4.0))
                                        .bg(if is_sel {
                                            t.accent_metallic
                                        } else {
                                            t.keycap_bg
                                        })
                                        .border_1()
                                        .border_color(if is_sel {
                                            t.accent_metallic
                                        } else {
                                            t.keycap_border
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(10.5))
                                        .text_color(if is_sel {
                                            t.switch_knob
                                        } else {
                                            t.text_muted
                                        })
                                        .child(SharedString::from((idx + 1).to_string())),
                                )
                            }),
                    )
                    .child(
                        gpui::div()
                            .pl(px(21.0))
                            .text_size(px(11.0))
                            .text_color(t.text_muted)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(meta),
                    )
            }));

        let right_preview = if let Some(rec) = selected_rec {
            let rec_id = rec.id;
            let pinned = rec.pinned;
            let action_shortcut = if cfg!(target_os = "macos") {
                "⌘K"
            } else {
                "Ctrl+K"
            };
            let convert_shortcut = if cfg!(target_os = "macos") {
                "⌘R"
            } else {
                "Ctrl+R"
            };
            let pin_shortcut = if cfg!(target_os = "macos") {
                "⌘P"
            } else {
                "Ctrl+P"
            };
            let image_path_preview = (rec.kind == ClipboardKind::Image)
                .then(|| rec.image_path.clone())
                .flatten()
                .filter(|p| p.is_file());
            let image_dims = match (rec.image_width, rec.image_height) {
                (Some(w), Some(h)) => Some((w, h)),
                _ => None,
            };
            let color_preview = (rec.kind == ClipboardKind::Color)
                .then(|| {
                    let hex = color_rgba_to_u32(parse_color_rgba(&rec.content)?);
                    let (source, converted) = parse_and_convert_color(&rec.content)?;
                    Some((hex, source, converted))
                })
                .flatten();
            let smart_banner: Option<String> = match rec.kind {
                ClipboardKind::Timestamp => parse_unix_timestamp(&rec.content)
                    .map(|(_, readable)| format!("本地时间：{readable}")),
                ClipboardKind::Json => {
                    Some(format!("已识别为有效 JSON · 按 {action_shortcut} 可美化或压缩回贴"))
                }
                ClipboardKind::Url => {
                    Some(format!("已识别为链接 · 按 {action_shortcut} 可直接浏览器打开"))
                }
                ClipboardKind::Color => color_preview
                    .as_ref()
                    .map(|(_, source, converted)| format!("{source} → {converted}")),
                ClipboardKind::Image => Some(match image_dims {
                    Some((w, h)) => format!("图片 · {w} × {h} px"),
                    None => "剪贴板图片".into(),
                }),
                ClipboardKind::PlainText => None,
            };

            let display_body: String = if rec.kind == ClipboardKind::Json {
                format_json_pretty(&rec.content).unwrap_or_else(|| rec.content.clone())
            } else {
                rec.content.clone()
            };
            let truncated_body: String = display_body.chars().take(1800).collect();

            gpui::div()
                .flex_1()
                .h_full()
                .p(px(12.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .min_w(px(0.0))
                // 顶部元信息与快捷置顶/删除操作
                .child(
                    gpui::div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            gpui::div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    gpui::div()
                                        .px(px(7.0))
                                        .py(px(2.0))
                                        .rounded(px(4.0))
                                        .bg(t.keycap_bg)
                                        .text_size(px(11.0))
                                        .text_color(t.text_primary)
                                        .child(rec.kind.badge()),
                                )
                                .child(
                                    gpui::div()
                                        .text_size(px(11.0))
                                        .text_color(t.text_muted)
                                        .child(SharedString::from(if rec.kind == ClipboardKind::Image {
                                            match image_dims {
                                                Some((w, h)) => format!("{} · {w} × {h} px", rec.source_app),
                                                None => rec.source_app.clone(),
                                            }
                                        } else {
                                            format!("{} · {} 字符", rec.source_app, rec.char_count)
                                        })),
                                ),
                        )
                        .child(
                            gpui::div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    gpui::div()
                                        .id("clip-btn-pin")
                                        .px(px(7.0))
                                        .py(px(3.0))
                                        .rounded(px(5.0))
                                        .bg(if pinned { t.selected_bg } else { t.keycap_bg })
                                        .border_1()
                                        .border_color(t.keycap_border)
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .text_size(px(11.0))
                                        .text_color(t.text_primary)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.toggle_clipboard_pin(rec_id, cx);
                                        }))
                                        .child(
                                            svg()
                                                .path("icons/pin.svg")
                                                .size(px(12.0))
                                                .text_color(t.accent_metallic),
                                        )
                                        .child(if pinned { "已置顶" } else { "置顶" }),
                                )
                                .child(
                                    gpui::div()
                                        .id("clip-btn-del")
                                        .px(px(6.0))
                                        .py(px(3.0))
                                        .rounded(px(5.0))
                                        .bg(t.keycap_bg)
                                        .border_1()
                                        .border_color(t.keycap_border)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.delete_clipboard_item(rec_id, cx);
                                        }))
                                        .child(
                                            svg()
                                                .path("icons/trash.svg")
                                                .size(px(12.0))
                                                .text_color(t.text_muted),
                                        ),
                                ),
                        ),
                )
                .when_some(smart_banner, |col, banner| {
                    let color_hex = color_preview.as_ref().map(|(hex, _, _)| *hex);
                    let convert_target = color_preview.as_ref().map(|(_, _, target)| target.clone());
                    let pin_path = image_path_preview.clone();
                    col.child(
                        gpui::div()
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .bg(t.selected_bg)
                            .border_1()
                            .border_color(t.hairline)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .text_xs()
                            .text_color(t.text_primary)
                            .child(
                                gpui::div()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .min_w(px(0.0))
                                    .child(if let Some(hex) = color_hex {
                                        gpui::div()
                                            .w(px(18.0))
                                            .h(px(18.0))
                                            .flex_shrink_0()
                                            .rounded(px(4.5))
                                            .bg(gpui::rgba(hex))
                                            .border_1()
                                            .border_color(t.window_border)
                                            .into_any_element()
                                    } else {
                                        svg()
                                            .path(if rec.kind == ClipboardKind::Image {
                                                "icons/pin.svg"
                                            } else {
                                                "icons/sparkles.svg"
                                            })
                                            .size(px(13.0))
                                            .flex_shrink_0()
                                            .text_color(t.accent_metallic)
                                            .into_any_element()
                                    })
                                    .child(banner),
                            )
                            .when_some(convert_target, |row, target| {
                                row.child(
                                    gpui::div()
                                        .id("clip-btn-color-convert")
                                        .px(px(7.0))
                                        .py(px(2.5))
                                        .rounded(px(5.0))
                                        .bg(t.keycap_bg)
                                        .border_1()
                                        .border_color(t.keycap_border)
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .flex_shrink_0()
                                        .text_size(px(11.0))
                                        .text_color(t.text_primary)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.perform_auto_paste(target.clone(), cx);
                                        }))
                                        .child("转换回贴")
                                        .child(
                                            gpui::div()
                                                .text_color(t.text_muted)
                                                .child(convert_shortcut),
                                        ),
                                )
                            })
                            .when_some(pin_path, |row, path| {
                                let ocr_path = path.clone();
                                let tr_path = path.clone();
                                row.child(
                                    gpui::div()
                                        .id("clip-btn-ocr-image")
                                        .px(px(7.0))
                                        .py(px(2.5))
                                        .rounded(px(5.0))
                                        .bg(t.keycap_bg)
                                        .border_1()
                                        .border_color(t.keycap_border)
                                        .text_size(px(11.0))
                                        .text_color(t.text_primary)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            if let Ok(bytes) = std::fs::read(&ocr_path) {
                                                this.switch_view(
                                                    crate::window::ActiveView::OcrTranslate,
                                                    window,
                                                    cx,
                                                );
                                                this.run_ocr_on_png(bytes, false, cx);
                                            }
                                        }))
                                        .child("识字"),
                                )
                                .child(
                                    gpui::div()
                                        .id("clip-btn-tr-image")
                                        .px(px(7.0))
                                        .py(px(2.5))
                                        .rounded(px(5.0))
                                        .bg(t.keycap_bg)
                                        .border_1()
                                        .border_color(t.keycap_border)
                                        .text_size(px(11.0))
                                        .text_color(t.accent_metallic)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            if let Ok(bytes) = std::fs::read(&tr_path) {
                                                this.switch_view(
                                                    crate::window::ActiveView::OcrTranslate,
                                                    window,
                                                    cx,
                                                );
                                                this.run_ocr_on_png(bytes, true, cx);
                                            }
                                        }))
                                        .child("翻译"),
                                )
                                .child(
                                    gpui::div()
                                        .id("clip-btn-pin-image")
                                        .px(px(7.0))
                                        .py(px(2.5))
                                        .rounded(px(5.0))
                                        .bg(t.keycap_bg)
                                        .border_1()
                                        .border_color(t.keycap_border)
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .flex_shrink_0()
                                        .text_size(px(11.0))
                                        .text_color(t.text_primary)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.pin_clipboard_image(&path, window, cx);
                                        }))
                                        .child("钉图到桌面")
                                        .child(
                                            gpui::div()
                                                .text_color(t.text_muted)
                                                .child(pin_shortcut),
                                        ),
                                )
                            }),
                    )
                })
                // 正文预览区（图片居中完整展示，文本支持独立滚动）
                .child(if let Some(img_path) = image_path_preview {
                    gpui::div()
                        .id("clip-image-preview")
                        .flex_1()
                        .min_h(px(0.0))
                        .p(px(10.0))
                        .rounded(px(7.0))
                        .bg(t.elevated_bg)
                        .border_1()
                        .border_color(t.hairline)
                        .flex()
                        .items_center()
                        .justify_center()
                        .overflow_hidden()
                        .child(
                            img(img_path)
                                .max_w_full()
                                .max_h_full()
                                .rounded(px(4.0))
                                .object_fit(ObjectFit::Contain),
                        )
                        .into_any_element()
                } else {
                    gpui::div()
                        .id("clip-preview-scroll")
                        .flex_1()
                        .p(px(10.0))
                        .rounded(px(7.0))
                        .bg(t.elevated_bg)
                        .border_1()
                        .border_color(t.hairline)
                        .overflow_y_scroll()
                        .text_xs()
                        .text_color(t.text_primary)
                        .child(truncated_body)
                        .into_any_element()
                })
        } else {
            gpui::div().flex_1()
        };

        gpui::div()
            .flex_1()
            .flex()
            .min_h(px(0.0))
            .child(left_list)
            .child(right_preview)
            .into_any_element()
    }
}
