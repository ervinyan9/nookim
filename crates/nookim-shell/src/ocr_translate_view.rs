use std::sync::{Arc, Mutex, OnceLock};

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, svg,
};
use mod_model_hub::{AssetStatus, ModelAssetId};
use mod_ocr_translate::{TargetLang, TranslateWorkerStatus};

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
        }
    }
}

impl NookimWindow {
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
        self.status_hint = Some(if auto_translate {
            "正在本地识别文字并翻译…".into()
        } else {
            "正在本地识别文字…".into()
        });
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
                        this.status_hint = Some(format!("识别完成 · {} ms", ocr.elapsed_ms));
                    }
                    Err(err) => {
                        this.ocr_state.last_error = Some(err.clone());
                        this.status_hint = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn run_translate_text(
        &mut self,
        text: String,
        cx: &mut Context<Self>,
    ) {
        if text.trim().is_empty() {
            return;
        }
        self.ocr_state.source_text = text.clone();
        self.ocr_state.busy = true;
        self.ocr_state.last_error = None;
        self.status_hint = Some("正在本地翻译…".into());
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
                        this.status_hint = Some("本地翻译完成".into());
                    }
                    Err(err) => {
                        this.ocr_state.last_error = Some(err.clone());
                        this.status_hint = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn render_ocr_translate_stage(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let hub = self.runtime.model_hub.clone();
        let ocr_status = hub.asset_status(ModelAssetId::PpOcrV5Mobile);
        let tr_tier = self.runtime.ocr_translate.translate_tier();
        let tr_status = hub.asset_status(tr_tier);
        let worker_status = self.runtime.ocr_translate.worker_status();
        let worker_label = match worker_status {
            TranslateWorkerStatus::Stopped => "翻译引擎待命（按需启动，空闲自动回收）".to_string(),
            TranslateWorkerStatus::Starting => "正在拉起本地翻译引擎…".to_string(),
            TranslateWorkerStatus::Ready { port, backend } => {
                format!("引擎就绪 · {backend} (:{port})")
            }
            TranslateWorkerStatus::MissingModel => "缺少翻译模型（点击下方一键下载）".to_string(),
            TranslateWorkerStatus::MissingRuntime => "未检测到 llama-server 运行时".to_string(),
            TranslateWorkerStatus::Error(e) => format!("引擎提示：{e}"),
        };

        let lang_bar = div()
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
                    .flex()
                    .items_center()
                    .gap(px(4.0))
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
                                .px(px(7.5))
                                .py(px(3.0))
                                .rounded(px(5.0))
                                .bg(if active {
                                    t.selected_bg
                                } else {
                                    t.keycap_bg
                                })
                                .border_1()
                                .border_color(if active {
                                    t.selected_border
                                } else {
                                    t.keycap_border
                                })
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
                                .child(lang.label())
                        }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("ocr-load-clip")
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .bg(t.keycap_bg)
                            .border_1()
                            .border_color(t.keycap_border)
                            .text_size(px(11.0))
                            .text_color(t.text_primary)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Ok(Some(text)) = this.runtime.platform.read_clipboard_text()
                                    && !text.trim().is_empty()
                                {
                                    this.run_translate_text(text, cx);
                                } else {
                                    this.status_hint = Some("剪贴板暂无可用文本".into());
                                    cx.notify();
                                }
                            }))
                            .child("翻译剪贴板"),
                    )
                    .child(
                        div()
                            .id("ocr-re-translate")
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .bg(t.selected_bg)
                            .border_1()
                            .border_color(t.selected_border)
                            .text_size(px(11.0))
                            .text_color(t.text_primary)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let src = this.ocr_state.source_text.clone();
                                if !src.trim().is_empty() {
                                    this.run_translate_text(src, cx);
                                } else if let Some(png) = this.ocr_state.last_image_png.clone() {
                                    this.run_ocr_on_png((*png).clone(), true, cx);
                                }
                            }))
                            .child(if self.ocr_state.busy {
                                "处理中…"
                            } else {
                                "重新翻译"
                            }),
                    ),
            );

        let model_banners = div()
            .when(
                !matches!(ocr_status, AssetStatus::Ready)
                    || !matches!(tr_status, AssetStatus::Ready),
                |col| {
                    col.px(px(12.0))
                        .pt(px(8.0))
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .when(!matches!(ocr_status, AssetStatus::Ready), |c| {
                            c.child(self.render_model_banner(
                                ModelAssetId::PpOcrV5Mobile,
                                &ocr_status,
                                cx,
                            ))
                        })
                        .when(!matches!(tr_status, AssetStatus::Ready), |c| {
                            c.child(self.render_model_banner(tr_tier, &tr_status, cx))
                        })
                },
            );

        let panes = div()
            .flex_1()
            .min_h(px(0.0))
            .p(px(12.0))
            .flex()
            .gap(px(10.0))
            .child(self.render_text_pane(
                "ocr-src",
                "原文",
                &self.ocr_state.source_text,
                "截图点击「识字/翻译」、或在搜索框输入 tr <文本>",
                self.ocr_state.source_text.clone(),
                true,
                cx,
            ))
            .child(self.render_text_pane(
                "ocr-dst",
                "译文（全本地推理）",
                &self.ocr_state.translated_text,
                if self.ocr_state.busy {
                    "正在本地生成译文…"
                } else {
                    "译文将显示在这里"
                },
                self.ocr_state.translated_text.clone(),
                false,
                cx,
            ));

        let bottom = div()
            .px(px(12.0))
            .py(px(6.0))
            .border_t_1()
            .border_color(t.hairline)
            .flex()
            .items_center()
            .justify_between()
            .text_size(px(10.5))
            .text_color(t.text_muted)
            .child(worker_label)
            .when_some(self.ocr_state.last_error.clone(), |row, err| {
                row.child(
                    div()
                        .max_w(px(300.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_color(t.signal_err)
                        .child(err),
                )
            });

        div()
            .flex_1()
            .flex()
            .flex_col()
            .min_h(px(0.0))
            .child(lang_bar)
            .child(model_banners)
            .child(panes)
            .child(bottom)
            .into_any_element()
    }

    fn render_model_banner(
        &self,
        id: ModelAssetId,
        status: &AssetStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let (label, action_label, is_downloading) = match status {
            AssetStatus::NotDownloaded => (
                format!("{}（{}）尚未下载，运行时按需从镜像拉取", id.display_name(), id.size_label()),
                "立即下载",
                false,
            ),
            AssetStatus::Downloading(p) => (
                format!(
                    "正在从 {} 下载 {} · {:.0}% ({:.1} MB/s)",
                    p.source_label,
                    id.display_name(),
                    p.fraction() * 100.0,
                    p.speed_bps as f64 / (1024.0 * 1024.0)
                ),
                "取消",
                true,
            ),
            AssetStatus::Verifying => (
                format!("正在校验 {} SHA256…", id.display_name()),
                "取消",
                true,
            ),
            AssetStatus::Failed(e) => (
                format!("{} 下载失败：{e}", id.display_name()),
                "重试",
                false,
            ),
            AssetStatus::Ready => (format!("{} 已就绪", id.display_name()), "", false),
        };
        let btn_id = match id {
            ModelAssetId::PpOcrV5Mobile => "ocr-dl-ppocr",
            ModelAssetId::HyMt3Q4Km => "ocr-dl-hymt3",
            ModelAssetId::HyMt2Light2Bit => "ocr-dl-hymt2",
        };
        div()
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(6.0))
            .bg(t.elevated_bg)
            .border_1()
            .border_color(t.hairline)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(11.0))
                    .text_color(t.text_primary)
                    .child(
                        svg()
                            .path("icons/sparkles.svg")
                            .size(px(13.0))
                            .flex_shrink_0()
                            .text_color(t.accent_metallic),
                    )
                    .child(div().overflow_hidden().whitespace_nowrap().child(label)),
            )
            .child(
                div()
                    .id(btn_id)
                    .px(px(8.0))
                    .py(px(2.5))
                    .rounded(px(5.0))
                    .bg(t.keycap_bg)
                    .border_1()
                    .border_color(t.keycap_border)
                    .text_size(px(10.5))
                    .text_color(t.text_primary)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_downloading {
                            this.runtime.model_hub.cancel_download(id);
                        } else {
                            this.runtime.model_hub.start_download_async(id);
                        }
                        cx.notify();
                    }))
                    .child(action_label),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_text_pane(
        &self,
        id: &'static str,
        title: &'static str,
        content: &str,
        placeholder: &'static str,
        copy_payload: String,
        is_source: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let copy_btn_text = copy_payload.clone();
        let paste_btn_text = copy_payload;
        let display: SharedString = if content.is_empty() {
            placeholder.into()
        } else {
            content.to_string().into()
        };
        div()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .rounded(px(8.0))
            .bg(t.elevated_bg)
            .border_1()
            .border_color(t.hairline)
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .px(px(10.0))
                    .py(px(6.0))
                    .border_b_1()
                    .border_color(t.hairline)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.text_muted)
                            .child(title),
                    )
                    .when(!content.is_empty(), |row| {
                        row.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .id(if is_source { "ocr-copy-src" } else { "ocr-copy-dst" })
                                        .px(px(6.5))
                                        .py(px(2.0))
                                        .rounded(px(4.0))
                                        .bg(t.keycap_bg)
                                        .border_1()
                                        .border_color(t.keycap_border)
                                        .text_size(px(10.5))
                                        .text_color(t.text_primary)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.runtime.clipboard.mark_self_copied(&copy_btn_text);
                                            let _ = this.runtime.platform.copy_text(&copy_btn_text);
                                            this.status_hint = Some("已复制到剪贴板".into());
                                            cx.notify();
                                        }))
                                        .child("复制"),
                                )
                                .child(
                                    div()
                                        .id(if is_source { "ocr-paste-src" } else { "ocr-paste-dst" })
                                        .px(px(6.5))
                                        .py(px(2.0))
                                        .rounded(px(4.0))
                                        .bg(t.selected_bg)
                                        .border_1()
                                        .border_color(t.selected_border)
                                        .text_size(px(10.5))
                                        .text_color(t.text_primary)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.perform_auto_paste(paste_btn_text.clone(), cx);
                                        }))
                                        .child("回贴"),
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .id(id)
                    .flex_1()
                    .min_h(px(0.0))
                    .p(px(10.0))
                    .overflow_y_scroll()
                    .text_xs()
                    .text_color(if content.is_empty() {
                        t.text_muted
                    } else {
                        t.text_primary
                    })
                    .child(display),
            )
            .into_any_element()
    }
}
