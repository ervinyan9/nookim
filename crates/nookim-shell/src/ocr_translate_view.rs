use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, bounce, div, ease_in_out,
    prelude::FluentBuilder, px, rgba, svg,
};
use mod_clipboard::smart::ClipboardKind;
use mod_model_hub::{AssetStatus, ModelAssetId};
use mod_ocr_translate::TargetLang;

use crate::theme::ThemeMode;
use crate::toast::ToastKind;
use crate::window::NookimWindow;

pub struct ShellImageRequest {
    pub png_bytes: Vec<u8>,
    pub auto_translate: bool,
}

static PENDING_IMAGE_REQS: OnceLock<Mutex<Vec<ShellImageRequest>>> = OnceLock::new();

pub fn push_shell_image_request(png_bytes: Vec<u8>, auto_translate: bool) {
    let q = PENDING_IMAGE_REQS.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut guard) = q.lock() {
        guard.push(ShellImageRequest {
            png_bytes,
            auto_translate,
        });
    }
}

pub(crate) fn drain_shell_image_requests() -> Vec<ShellImageRequest> {
    let Some(q) = PENDING_IMAGE_REQS.get() else {
        return Vec::new();
    };
    q.lock()
        .map(|mut guard| std::mem::take(&mut *guard))
        .unwrap_or_default()
}

#[derive(Clone)]
pub(crate) struct OcrTranslateViewState {
    pub(crate) source_text: String,
    pub(crate) translated_text: String,
    pub(crate) target_lang: TargetLang,
    pub(crate) busy: bool,
    pub(crate) last_error: Option<String>,
    pub(crate) last_elapsed_ms: Option<u64>,
    pub(crate) last_image_png: Option<Arc<Vec<u8>>>,
    pub(crate) copy_feedback: Option<(bool, u64)>,
    pub(crate) copy_seq: u64,
}

impl Default for OcrTranslateViewState {
    fn default() -> Self {
        Self {
            source_text: String::new(),
            translated_text: String::new(),
            target_lang: TargetLang::Auto,
            busy: false,
            last_error: None,
            last_elapsed_ms: None,
            last_image_png: None,
            copy_feedback: None,
            copy_seq: 0,
        }
    }
}

fn compact_lang_label(lang: TargetLang) -> &'static str {
    match lang {
        TargetLang::Auto => "自动",
        TargetLang::ZhCn => "中文",
        TargetLang::En => "EN",
        TargetLang::Ja => "日本語",
    }
}

fn compact_model_name(id: ModelAssetId) -> &'static str {
    match id {
        ModelAssetId::PpOcrV5Mobile => "PP-OCRv5",
        ModelAssetId::HyMt3Q4Km => "Hy-MT3",
        ModelAssetId::HyMt2Light2Bit => "Hy-MT2",
    }
}

impl NookimWindow {
    pub(crate) fn mark_ocr_copied(&mut self, is_source: bool, cx: &mut Context<Self>) {
        self.ocr_state.copy_seq = self.ocr_state.copy_seq.wrapping_add(1);
        let seq = self.ocr_state.copy_seq;
        self.ocr_state.copy_feedback = Some((is_source, seq));
        cx.notify();

        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1200))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.ocr_state.copy_feedback == Some((is_source, seq)) {
                    this.ocr_state.copy_feedback = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn run_ocr_on_png(
        &mut self,
        png_bytes: Vec<u8>,
        auto_translate: bool,
        cx: &mut Context<Self>,
    ) {
        let shared = Arc::new(png_bytes);
        self.ocr_state.last_image_png = Some(shared.clone());
        self.ocr_state.busy = true;
        self.ocr_state.last_error = None;
        self.status_hint = None;
        cx.notify();

        let handle = self.runtime.ocr_translate.clone();
        let target_lang = self.ocr_state.target_lang;
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if auto_translate {
                        handle.ocr_and_translate_png(&shared, target_lang)
                    } else {
                        handle
                            .recognize_image_bytes(&shared)
                            .map(|ocr| (ocr, String::new()))
                    }
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.ocr_state.busy = false;
                match result {
                    Ok((ocr, translated)) => {
                        this.ocr_state.source_text = ocr.full_text;
                        this.ocr_state.last_elapsed_ms = Some(ocr.elapsed_ms);
                        if auto_translate {
                            this.ocr_state.translated_text = translated;
                        }
                        this.ocr_state.last_error = None;
                    }
                    Err(err) => {
                        this.ocr_state.last_error = Some(err.clone());
                        this.show_toast(ToastKind::Warn, err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn run_translate_text(&mut self, text: String, cx: &mut Context<Self>) {
        if text.trim().is_empty() {
            return;
        }
        self.ocr_state.source_text = text.clone();
        self.ocr_state.last_image_png = None;
        self.ocr_state.busy = true;
        self.ocr_state.last_error = None;
        self.status_hint = None;
        cx.notify();

        let handle = self.runtime.ocr_translate.clone();
        let target_lang = self.ocr_state.target_lang;
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { handle.translate_text(&text, target_lang) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.ocr_state.busy = false;
                match result {
                    Ok(translated) => {
                        this.ocr_state.translated_text = translated;
                        this.ocr_state.last_error = None;
                    }
                    Err(err) => {
                        this.ocr_state.last_error = Some(err.clone());
                        this.show_toast(ToastKind::Warn, err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn render_ocr_translate_stage(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let is_light = matches!(t.mode, ThemeMode::AnodizedSilver);
        let active_pill_bg = if is_light { t.elevated_bg } else { t.keycap_bg };
        let hover_btn_bg = if is_light { t.window_bg } else { t.selected_bg };

        let hub = self.runtime.model_hub.clone();
        let ocr_status = hub.asset_status(ModelAssetId::PpOcrV5Mobile);
        let tr_tier = self.runtime.ocr_translate.translate_tier();
        let tr_status = hub.asset_status(tr_tier);

        let show_ocr_chip = !matches!(ocr_status, AssetStatus::Ready)
            && (self.ocr_state.last_image_png.is_some()
                || matches!(
                    ocr_status,
                    AssetStatus::Downloading(_) | AssetStatus::Verifying | AssetStatus::Failed(_)
                ));
        let show_tr_chip = !matches!(tr_status, AssetStatus::Ready);

        let has_src = !self.ocr_state.source_text.trim().is_empty();
        let has_dst = !self.ocr_state.translated_text.trim().is_empty();
        let has_any = has_src || has_dst || self.ocr_state.last_image_png.is_some();
        let can_swap = has_dst && !self.ocr_state.busy;
        let can_refresh = (has_src || self.ocr_state.last_image_png.is_some()) && !self.ocr_state.busy;
        let screenshot_enabled = self.is_module_active("builtin.screenshot");
        let busy = self.ocr_state.busy;

        let lang_segmented = div()
            .flex()
            .items_center()
            .gap(px(7.0))
            .child(
                svg()
                    .path("icons/translate.svg")
                    .size(px(14.5))
                    .text_color(t.text_muted),
            )
            .child(
                div()
                    .p(px(2.5))
                    .rounded(px(7.0))
                    .bg(t.window_bg)
                    .border_1()
                    .border_color(t.hairline)
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .children(
                        [
                            TargetLang::Auto,
                            TargetLang::ZhCn,
                            TargetLang::En,
                            TargetLang::Ja,
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(i, lang)| {
                            let active = self.ocr_state.target_lang == lang;
                            div()
                                .id(("ocr-lang", i))
                                .h(px(23.0))
                                .px(px(8.5))
                                .rounded(px(5.0))
                                .bg(if active {
                                    active_pill_bg
                                } else {
                                    rgba(0x00000000)
                                })
                                .border_1()
                                .border_color(if active {
                                    t.keycap_border
                                } else {
                                    rgba(0x00000000)
                                })
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .text_size(px(11.0))
                                .text_color(if active {
                                    t.text_primary
                                } else {
                                    t.text_muted
                                })
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.ocr_state.target_lang = lang;
                                    let src = this.ocr_state.source_text.clone();
                                    if !src.trim().is_empty() && !this.ocr_state.busy {
                                        this.run_translate_text(src, cx);
                                    } else {
                                        cx.notify();
                                    }
                                }))
                                .when(lang == TargetLang::Auto, |el| {
                                    el.child(
                                        svg()
                                            .path("icons/sparkles.svg")
                                            .size(px(10.5))
                                            .text_color(if active {
                                                t.accent_metallic
                                            } else {
                                                t.text_muted
                                            }),
                                    )
                                })
                                .child(compact_lang_label(lang))
                        }),
                    ),
            );

        let icon_toolbar = div()
            .flex()
            .items_center()
            .gap(px(3.0))
            .when(screenshot_enabled, |bar| {
                bar.child(
                    div()
                        .id("ocr-btn-scan")
                        .w(px(27.0))
                        .h(px(27.0))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_btn_bg))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.trigger_screenshot_capture(window, cx);
                        }))
                        .child(
                            svg()
                                .path("icons/scan-text.svg")
                                .size(px(14.5))
                                .text_color(t.text_muted),
                        ),
                )
            })
            .child(
                div()
                    .id("ocr-load-clip")
                    .w(px(27.0))
                    .h(px(27.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_btn_bg))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Ok(Some(text)) = this.runtime.platform.read_clipboard_text()
                            && !text.trim().is_empty()
                        {
                            this.run_translate_text(text, cx);
                            return;
                        }
                        if let Some(rec) = this.runtime.clipboard.fresh_record()
                            && rec.kind == ClipboardKind::Image
                            && let Some(path) = rec.image_path
                            && let Ok(bytes) = std::fs::read(path)
                        {
                            this.run_ocr_on_png(bytes, true, cx);
                            return;
                        }
                        this.show_toast(ToastKind::Warn, "剪贴板为空");
                        cx.notify();
                    }))
                    .child(
                        svg()
                            .path("icons/clipboard.svg")
                            .size(px(14.0))
                            .text_color(t.text_muted),
                    ),
            )
            .child(
                div()
                    .id("ocr-btn-swap")
                    .w(px(27.0))
                    .h(px(27.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(if can_swap { 1.0 } else { 0.32 })
                    .when(can_swap, |el| {
                        el.cursor_pointer()
                            .hover(move |s| s.bg(hover_btn_bg))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let dst = this.ocr_state.translated_text.clone();
                                if !dst.trim().is_empty() && !this.ocr_state.busy {
                                    this.ocr_state.translated_text.clear();
                                    this.run_translate_text(dst, cx);
                                }
                            }))
                    })
                    .child(
                        svg()
                            .path("icons/swap.svg")
                            .size(px(14.5))
                            .text_color(t.text_muted),
                    ),
            )
            .child({
                let refresh_icon = svg()
                    .path("icons/refresh.svg")
                    .size(px(14.0))
                    .text_color(if busy {
                        t.accent_metallic
                    } else {
                        t.text_muted
                    });
                div()
                    .id("ocr-re-translate")
                    .w(px(27.0))
                    .h(px(27.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(if can_refresh || busy { 1.0 } else { 0.32 })
                    .when(can_refresh, |el| {
                        el.cursor_pointer()
                            .hover(move |s| s.bg(hover_btn_bg))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let src = this.ocr_state.source_text.clone();
                                if !src.trim().is_empty() {
                                    this.run_translate_text(src, cx);
                                } else if let Some(png) = this.ocr_state.last_image_png.clone() {
                                    this.run_ocr_on_png((*png).clone(), true, cx);
                                }
                            }))
                    })
                    .child(if busy {
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(refresh_icon)
                            .with_animation(
                                "ocr-refresh-pulse",
                                Animation::new(Duration::from_millis(950))
                                    .repeat()
                                    .with_easing(bounce(ease_in_out)),
                                |el, v| el.opacity(0.35 + 0.65 * v),
                            )
                            .into_any_element()
                    } else {
                        refresh_icon.into_any_element()
                    })
            })
            .when(has_any && !busy, |bar| {
                bar.child(
                    div()
                        .w(px(1.0))
                        .h(px(14.0))
                        .mx(px(2.0))
                        .bg(t.hairline),
                )
                .child(
                    div()
                        .id("ocr-btn-clear")
                        .w(px(27.0))
                        .h(px(27.0))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_btn_bg))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.ocr_state.source_text.clear();
                            this.ocr_state.translated_text.clear();
                            this.ocr_state.last_image_png = None;
                            this.ocr_state.last_error = None;
                            this.ocr_state.copy_feedback = None;
                            cx.notify();
                        }))
                        .child(
                            svg()
                                .path("icons/trash.svg")
                                .size(px(13.5))
                                .text_color(t.text_muted),
                        ),
                )
            });

        let control_header = div()
            .h(px(40.0))
            .px(px(11.0))
            .border_b_1()
            .border_color(t.hairline)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(lang_segmented)
            .child(icon_toolbar);

        let center_badge = div()
            .relative()
            .w(px(1.0))
            .h_full()
            .bg(t.hairline)
            .flex()
            .items_center()
            .child(
                div()
                    .absolute()
                    .left(px(-11.0))
                    .w(px(22.0))
                    .h(px(22.0))
                    .rounded_full()
                    .bg(t.window_bg)
                    .border_1()
                    .border_color(t.hairline)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(if busy {
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .path("icons/sparkles.svg")
                                    .size(px(11.5))
                                    .text_color(t.accent_metallic),
                            )
                            .with_animation(
                                "ocr-bridge-pulse",
                                Animation::new(Duration::from_millis(950))
                                    .repeat()
                                    .with_easing(bounce(ease_in_out)),
                                |el, v| el.opacity(0.3 + 0.7 * v),
                            )
                            .into_any_element()
                    } else {
                        svg()
                            .path("icons/arrow-right.svg")
                            .size(px(11.0))
                            .text_color(t.text_muted)
                            .into_any_element()
                    }),
            );

        let split_panes = div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .child(self.render_text_pane(
                "ocr-src",
                &self.ocr_state.source_text,
                "icons/scan-text.svg",
                true,
                false,
                cx,
            ))
            .child(center_badge)
            .child(self.render_text_pane(
                "ocr-dst",
                &self.ocr_state.translated_text,
                "icons/translate.svg",
                false,
                busy,
                cx,
            ));

        let unified_surface = div()
            .flex_1()
            .min_h(px(0.0))
            .rounded(px(10.0))
            .bg(t.elevated_bg)
            .border_1()
            .border_color(t.hairline)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(control_header)
            .when(show_ocr_chip || show_tr_chip, |card| {
                card.child(
                    div()
                        .px(px(11.0))
                        .py(px(5.0))
                        .border_b_1()
                        .border_color(t.hairline)
                        .bg(t.window_bg)
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .when(show_ocr_chip, |row| {
                            row.child(self.render_model_chip(
                                ModelAssetId::PpOcrV5Mobile,
                                &ocr_status,
                                cx,
                            ))
                        })
                        .when(show_tr_chip, |row| {
                            row.child(self.render_model_chip(tr_tier, &tr_status, cx))
                        }),
                )
            })
            .child(split_panes);

        div()
            .flex_1()
            .min_h(px(0.0))
            .px(px(12.0))
            .pt(px(2.0))
            .pb(px(12.0))
            .flex()
            .flex_col()
            .child(unified_surface)
            .into_any_element()
    }

    fn render_model_chip(
        &self,
        id: ModelAssetId,
        status: &AssetStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let short = compact_model_name(id);
        let (lead_icon, lead_color, meta_text, action_icon, is_downloading) = match status {
            AssetStatus::NotDownloaded => (
                "icons/sparkles.svg",
                t.accent_metallic,
                format!("{short} · {}", id.size_label()),
                "icons/save.svg",
                false,
            ),
            AssetStatus::Downloading(p) => (
                "icons/sparkles.svg",
                t.accent_metallic,
                format!("{short} · {:.0}%", p.fraction() * 100.0),
                "icons/x.svg",
                true,
            ),
            AssetStatus::Verifying => (
                "icons/sparkles.svg",
                t.accent_metallic,
                format!("{short} · SHA256"),
                "icons/x.svg",
                true,
            ),
            AssetStatus::Failed(_) => (
                "icons/alert-triangle.svg",
                t.signal_err,
                short.to_string(),
                "icons/refresh.svg",
                false,
            ),
            AssetStatus::Ready => (
                "icons/check.svg",
                t.signal_ok,
                short.to_string(),
                "icons/check.svg",
                false,
            ),
        };
        let btn_id = match id {
            ModelAssetId::PpOcrV5Mobile => "ocr-dl-ppocr",
            ModelAssetId::HyMt3Q4Km => "ocr-dl-hymt3",
            ModelAssetId::HyMt2Light2Bit => "ocr-dl-hymt2",
        };
        div()
            .h(px(24.0))
            .pl(px(8.0))
            .pr(px(4.0))
            .rounded(px(6.0))
            .bg(t.elevated_bg)
            .border_1()
            .border_color(t.keycap_border)
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_size(px(10.5))
            .text_color(t.text_primary)
            .child(
                svg()
                    .path(lead_icon)
                    .size(px(12.0))
                    .flex_shrink_0()
                    .text_color(lead_color),
            )
            .child(div().whitespace_nowrap().child(meta_text))
            .child(
                div()
                    .id(btn_id)
                    .w(px(18.0))
                    .h(px(18.0))
                    .rounded(px(4.0))
                    .bg(t.keycap_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_downloading {
                            this.runtime.model_hub.cancel_download(id);
                        } else {
                            this.runtime.model_hub.start_download_async(id);
                        }
                        cx.notify();
                    }))
                    .child(
                        svg()
                            .path(action_icon)
                            .size(px(11.0))
                            .text_color(t.text_primary),
                    ),
            )
            .into_any_element()
    }

    fn render_text_pane(
        &self,
        id: &'static str,
        content: &str,
        empty_icon: &'static str,
        is_source: bool,
        pulsing_empty: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let is_light = matches!(t.mode, ThemeMode::AnodizedSilver);
        let action_hover_bg = if is_light { t.elevated_bg } else { t.keycap_bg };
        let is_empty = content.trim().is_empty();
        let is_copied = self
            .ocr_state
            .copy_feedback
            .is_some_and(|(src, _)| src == is_source);
        let from_image = is_source && self.ocr_state.last_image_png.is_some();

        let copy_payload = content.to_string();
        let paste_payload = content.to_string();
        let display: SharedString = content.to_string().into();

        div()
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(if is_empty {
                let watermark = div()
                    .w(px(44.0))
                    .h(px(44.0))
                    .rounded(px(11.0))
                    .bg(t.window_bg)
                    .border_1()
                    .border_color(t.hairline)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path(empty_icon)
                            .size(px(19.0))
                            .text_color(if pulsing_empty {
                                t.accent_metallic
                            } else {
                                t.text_muted
                            }),
                    );
                div()
                    .id(id)
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(if pulsing_empty {
                        watermark
                            .with_animation(
                                "ocr-empty-pulse",
                                Animation::new(Duration::from_millis(1050))
                                    .repeat()
                                    .with_easing(bounce(ease_in_out)),
                                |el, v| el.opacity(0.32 + 0.58 * v),
                            )
                            .into_any_element()
                    } else {
                        watermark.opacity(0.46).into_any_element()
                    })
                    .into_any_element()
            } else {
                div()
                    .id(id)
                    .flex_1()
                    .min_h(px(0.0))
                    .px(px(15.0))
                    .pt(px(13.0))
                    .pb(px(42.0))
                    .overflow_y_scroll()
                    .text_size(px(13.5))
                    .line_height(px(21.0))
                    .text_color(t.text_primary)
                    .child(display)
                    .into_any_element()
            })
            .when(!is_empty && from_image, |pane| {
                pane.child(
                    div()
                        .absolute()
                        .left(px(13.0))
                        .bottom(px(11.0))
                        .opacity(0.45)
                        .child(
                            svg()
                                .path("icons/image.svg")
                                .size(px(13.0))
                                .text_color(t.text_muted),
                        ),
                )
            })
            .when(!is_empty, |pane| {
                pane.child(
                    div()
                        .absolute()
                        .right(px(10.0))
                        .bottom(px(9.0))
                        .p(px(2.0))
                        .rounded(px(7.0))
                        .bg(t.window_bg)
                        .border_1()
                        .border_color(t.keycap_border)
                        .flex()
                        .items_center()
                        .gap(px(2.0))
                        .child(
                            div()
                                .id(if is_source {
                                    "ocr-copy-src"
                                } else {
                                    "ocr-copy-dst"
                                })
                                .w(px(24.0))
                                .h(px(24.0))
                                .rounded(px(5.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(action_hover_bg))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.runtime.clipboard.mark_self_copied(&copy_payload);
                                    let _ = this.runtime.platform.copy_text(&copy_payload);
                                    this.mark_ocr_copied(is_source, cx);
                                }))
                                .child(
                                    svg()
                                        .path(if is_copied {
                                            "icons/check.svg"
                                        } else {
                                            "icons/copy.svg"
                                        })
                                        .size(px(12.5))
                                        .text_color(if is_copied {
                                            t.signal_ok
                                        } else {
                                            t.text_muted
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .id(if is_source {
                                    "ocr-paste-src"
                                } else {
                                    "ocr-paste-dst"
                                })
                                .w(px(24.0))
                                .h(px(24.0))
                                .rounded(px(5.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(action_hover_bg))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.perform_auto_paste(paste_payload.clone(), cx);
                                }))
                                .child(
                                    svg()
                                        .path("icons/enter.svg")
                                        .size(px(12.5))
                                        .text_color(t.text_primary),
                                ),
                        ),
                )
            })
            .into_any_element()
    }
}
